//! TLS session caching and resumption.
//!
//! Handshakes are expensive. This module lets you reuse sessions to save
//! CPU cycles and reduce latency.
//!
//! By default, we use an in-memory LRU cache, but you can plug in your own
//! implementation if you're running at scale or need to share sessions
//! across multiple instances.

use std::{
    borrow::Borrow,
    hash::{Hash, Hasher},
    num::NonZeroUsize,
    sync::Arc,
};

use btls::ssl::{SslSession, SslVersion};
use lru::LruCache;

use crate::{conn::descriptor::ConnectionId, sync::Mutex, tls::TlsVersion};

/// An opaque key identifying a TLS session cache entry.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key(pub(super) ConnectionId);

/// A TLS session that can be stored and retrieved from a session cache.
#[derive(Clone)]
pub struct TlsSession(pub(super) SslSession);

/// A trait for cache storing and retrieving TLS sessions.
///
/// # TLS 1.3 Session Handling
///
/// For TLS 1.3 sessions, implementations **should** remove the session after
/// retrieval to comply with [RFC 8446 Appendix C.4](https://tools.ietf.org/html/rfc8446#appendix-C.4),
/// which requires that session tickets are used at most once to prevent
/// concurrent handshakes from reusing the same session.
pub trait TlsSessionCache: Send + Sync {
    /// Store a TLS session associated with the given key.
    fn put(&self, key: Key, session: TlsSession);

    /// Retrieve a TLS session for the given key.
    ///
    /// For TLS 1.3, the session should be removed from the cache upon retrieval
    /// to ensure single-use semantics (see [RFC 8446 Appendix C.4]).
    fn pop(&self, key: &Key) -> Option<TlsSession>;
}

impl_into_shared!(
    /// Trait for converting types into a shared [`TlsSessionCache`].
    ///
    /// This allows accepting bare types, `Arc<T>`, or `Arc<dyn TlsSessionCache>`.
    pub trait IntoTlsSessionCache => TlsSessionCache
);

/// Untra: `SSLClientSessionCache::Config::max_entries` (ssl_client_session_cache.h:40).
pub(super) const MAX_ENTRIES: NonZeroUsize = NonZeroUsize::new(1024).unwrap();

/// The default LRU session cache.
///
/// Untra: `SSLClientSessionCache` of Chromium: an LRU of keys, at most two
/// sessions per key, the newest is offered first.
///
/// This is the built-in implementation of [`TlsSessionCache`] used when no
/// custom session store is configured.
pub struct LruTlsSessionCache {
    inner: Mutex<Sessions<Key, TlsSession>>,
}

struct Sessions<K: Hash + Eq, S>(LruCache<K, Entry<S>>);

/// Untra: `SSLClientSessionCache::Entry`: the newest session first, each with
/// its `SSL_SESSION_should_be_single_use`.
struct Entry<S>([Option<(S, bool)>; 2]);

// ===== impl TlsSession =====

impl TlsSession {
    /// Returns the TLS session ID.
    #[inline]
    pub fn id(&self) -> &[u8] {
        self.0.id()
    }

    /// Returns the time at which the session was established, in seconds since the Unix epoch.
    #[inline]
    pub fn time(&self) -> u64 {
        self.0.time()
    }

    /// Returns the sessions timeout, in seconds.
    ///
    /// A session older than this time should not be used for session resumption.
    #[inline]
    pub fn timeout(&self) -> u32 {
        self.0.timeout()
    }

    /// Returns the TLS protocol version negotiated for this session.
    #[inline]
    pub fn protocol_version(&self) -> TlsVersion {
        let version = self.0.protocol_version();
        if version == SslVersion::SSL3 {
            // SSLv3 (SSL 3.0) is obsolete and insecure, and is not supported by btls.
            // This branch should never be reached in normal operation. If it is,
            // it indicates a bug or an unsupported/legacy OpenSSL configuration.
            unreachable!(
                "Encountered unsupported protocol: SSLv3 (SSL 3.0) is obsolete and not accepted by btls"
            );
        }
        TlsVersion(version)
    }
}

impl Eq for TlsSession {}

impl PartialEq for TlsSession {
    #[inline]
    fn eq(&self, other: &TlsSession) -> bool {
        self.0.id() == other.0.id()
    }
}

impl Hash for TlsSession {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.id().hash(state);
    }
}

impl Borrow<[u8]> for TlsSession {
    #[inline]
    fn borrow(&self) -> &[u8] {
        self.0.id()
    }
}

// ===== impl Sessions =====

impl<K: Hash + Eq, S: Clone> Sessions<K, S> {
    fn new(max_entries: NonZeroUsize) -> Self {
        Sessions(LruCache::new(max_entries))
    }

    /// `SSLClientSessionCache::Insert` (ssl_client_session_cache.cc:113-131, 180-186).
    fn put(&mut self, key: K, session: S, single_use: bool) {
        let Entry(sessions) = self.0.get_or_insert_mut(key, || Entry([None, None]));
        if matches!(sessions[0], Some((_, true))) {
            sessions[1] = sessions[0].take();
        }
        sessions[0] = Some((session, single_use));
    }

    /// `SSLClientSessionCache::Lookup` (ssl_client_session_cache.cc:87-111, 188-198);
    /// an expired session is dropped by BoringSSL itself.
    fn pop(&mut self, key: &K) -> Option<S> {
        let Entry(sessions) = self.0.get_mut(key)?;
        let (session, single_use) = sessions[0].clone()?;
        if single_use {
            sessions[0] = sessions[1].take();
            if sessions[0].is_none() {
                self.0.pop(key);
            }
        }
        Some(session)
    }
}

// ===== impl LruTlsSessionCache =====

impl LruTlsSessionCache {
    /// Creates a new [`LruTlsSessionCache`] of at most `max_entries` keys.
    pub fn new(max_entries: NonZeroUsize) -> Self {
        LruTlsSessionCache {
            inner: Mutex::new(Sessions::new(max_entries)),
        }
    }
}

impl TlsSessionCache for LruTlsSessionCache {
    fn put(&self, key: Key, session: TlsSession) {
        // https://tools.ietf.org/html/rfc8446#appendix-C.4
        let single_use = session.protocol_version() == TlsVersion::TLS_1_3;
        self.inner.lock().put(key, session, single_use);
    }

    fn pop(&self, key: &Key) -> Option<TlsSession> {
        self.inner.lock().pop(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_two_tickets_and_the_newest_first() {
        let mut c = Sessions::new(MAX_ENTRIES);
        for ticket in 1..=4 {
            c.put("a", ticket, true);
        }
        assert_eq!([c.pop(&"a"), c.pop(&"a"), c.pop(&"a")], [Some(4), Some(3), None]);
        assert!(c.0.is_empty());
    }

    #[test]
    fn a_tls12_session_is_reused_and_replaced() {
        let mut c = Sessions::new(MAX_ENTRIES);
        c.put("a", 1, false);
        assert_eq!([c.pop(&"a"), c.pop(&"a")], [Some(1), Some(1)]);
        c.put("a", 2, true);
        assert_eq!([c.pop(&"a"), c.pop(&"a")], [Some(2), None]);
    }

    #[test]
    fn the_least_recently_used_key_is_evicted_over_the_limit() {
        let mut c = Sessions::new(MAX_ENTRIES);
        for key in 0..1024 {
            c.put(key, key, false);
        }
        // A lookup makes the oldest key the most recently used.
        assert_eq!(c.pop(&0), Some(0));
        c.put(1024, 1024, false);
        assert_eq!(c.0.len(), 1024);
        assert_eq!([c.pop(&0), c.pop(&1), c.pop(&2), c.pop(&1024)], [Some(0), None, Some(2), Some(1024)]);
    }
}
