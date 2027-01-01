use std::{
    hash::{BuildHasher, Hash, Hasher},
    num::NonZeroU64,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

use http::{Uri, Version};
use lru::DefaultHasher;

use crate::{conn::net::SocketBindOptions, group::Group, proxy::Matcher, tls::TlsOptions};

/// A key that uniquely identifies a group of interchangeable connections for pooling.
///
/// This ID is derived from all parameters that define a connection endpoint,
/// such as URI, proxy, and local socket bindings. Connections with the same
/// ID are considered equivalent and can be reused.
#[derive(Debug, Clone)]
pub(crate) struct ConnectionId(Arc<(Group, AtomicU64)>);

/// A blueprint for creating a new client connection, containing all necessary parameters.
///
/// This descriptor bundles the target `Uri`, HTTP version, `TlsOptions`, proxy settings,
/// and other configurations needed to establish a connection.
#[must_use]
#[derive(Clone)]
pub(crate) struct ConnectionDescriptor {
    uri: Uri,
    version: Option<Version>,
    proxy: Option<Matcher>,
    tls_options: Option<TlsOptions>,
    socket_bind: Option<SocketBindOptions>,
    connection_id: ConnectionId,
}

// ===== impl ConnectionId =====

impl ConnectionId {
    fn new(group: Group) -> Self {
        ConnectionId(Arc::new((group, AtomicU64::new(u64::MIN))))
    }

    /// Untra: the key of what is known about the server
    /// (`HttpServerProperties::CreateServerInfoKey`): `NetworkAnonymizationKey`
    /// without the privacy mode.
    pub(crate) fn server_info(&self) -> Self {
        self.0.0.without_privacy_mode().map_or_else(|| self.clone(), Self::new)
    }

    /// Untra: the key of the TLS session cache (`SSLClientSessionCache::Key`):
    /// no HTTP version, so WebSocket and HTTPS connections share sessions.
    pub(crate) fn tls_session(&self) -> Self {
        self.0.0.without_version().map_or_else(|| self.clone(), Self::new)
    }
}

impl Hash for ConnectionId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let hash = self.0.1.load(Ordering::Relaxed);
        if hash != 0 {
            state.write_u64(hash);
            return;
        }

        static HASHER: LazyLock<DefaultHasher> = LazyLock::new(DefaultHasher::default);
        let computed_hash = NonZeroU64::new(HASHER.hash_one(&self.0.0))
            .map(NonZeroU64::get)
            .unwrap_or(1);

        let _ = self.0.1.compare_exchange(
            u64::MIN,
            computed_hash,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        state.write_u64(computed_hash);
    }
}

impl PartialEq for ConnectionId {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.0.0.eq(&other.0.0)
    }
}

impl Eq for ConnectionId {}

// ===== impl ConnectionDescriptor =====

impl ConnectionDescriptor {
    /// Create a new [`ConnectionDescriptor`].
    pub(crate) fn new(
        uri: Uri,
        mut group: Group,
        proxy: Option<Matcher>,
        version: Option<Version>,
        tls_options: Option<TlsOptions>,
        socket_bind: Option<SocketBindOptions>,
    ) -> ConnectionDescriptor {
        let connection_id = {
            group
                .uri(uri.clone())
                .version(version)
                .proxy(proxy.clone())
                .socket_bind(socket_bind.clone());
            ConnectionId::new(group)
        };

        ConnectionDescriptor {
            uri,
            proxy,
            version,
            tls_options,
            socket_bind,
            connection_id,
        }
    }

    /// Returns a [`ConnectionId`] group ID for this descriptor.
    #[inline]
    pub(crate) fn id(&self) -> ConnectionId {
        self.connection_id.clone()
    }

    /// Returns a reference to the [`Uri`].
    #[inline]
    pub(crate) fn uri(&self) -> &Uri {
        &self.uri
    }

    /// Return the negotiated HTTP version, if any.
    pub(crate) fn version(&self) -> Option<Version> {
        self.version
    }

    /// Return a reference to the [`TlsOptions`].
    #[inline]
    pub(crate) fn tls_options(&self) -> Option<&TlsOptions> {
        self.tls_options.as_ref()
    }

    /// Return a reference to the [`Matcher`].
    #[inline]
    pub(crate) fn proxy(&self) -> Option<&Matcher> {
        self.proxy.as_ref()
    }

    /// Untra: the connection to the HTTPS proxy itself, set up like Chrome's
    /// for a proxy (connect_job_params_factory.cc:186-203): same TLS options
    /// and local binding, its own session cache entry, ALPN `http/1.1` only
    /// (CONNECT and GET to the proxy go over HTTP/1.1; Chrome's state after
    /// `MaybeForceHTTP11`, http_server_properties.cc:302-313).
    pub(crate) fn for_proxy(&self, proxy_uri: Uri) -> ConnectionDescriptor {
        ConnectionDescriptor::new(
            proxy_uri,
            self.connection_id.0.0.for_proxy(),
            None,
            Some(Version::HTTP_11),
            self.tls_options.clone(),
            self.socket_bind.clone(),
        )
    }

    /// Untra: the connection to a server that requires HTTP/1.1: ALPN
    /// `http/1.1` only (`MaybeForceHTTP11`, connect_job_params_factory.cc:82),
    /// its own group. The TLS session cache entry is the same.
    pub(crate) fn http_11_required(&self) -> ConnectionDescriptor {
        ConnectionDescriptor {
            version: Some(Version::HTTP_11),
            connection_id: ConnectionId::new(self.connection_id.0.0.http_11_required()),
            ..self.clone()
        }
    }

    /// Return a reference to the [`SocketBindOptions`].
    #[inline]
    pub(crate) fn socket_bind_options(&self) -> Option<&SocketBindOptions> {
        self.socket_bind.as_ref()
    }
}
