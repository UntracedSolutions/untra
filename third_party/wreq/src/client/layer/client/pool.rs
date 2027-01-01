use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    error::Error as StdError,
    fmt::{self, Debug},
    future::Future,
    hash::Hash,
    num::NonZeroUsize,
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::{Arc, Weak},
    task::{self, Poll, ready},
    time::{Duration, Instant},
};

use lru::LruCache;
use tokio::sync::oneshot;
use wreq_proto::rt::{Executor as _, Timer as _};

use crate::{
    rt::{Executor, Timer},
    sync::Mutex,
};

pub struct Pool<T, K: Key> {
    // If the pool is disabled, this is None.
    inner: Option<Arc<Mutex<PoolInner<T, K>>>>,
    // Socket limits; None if the pool is disabled. Lock order: `inner`, then
    // `sockets`.
    sockets: Option<Arc<Mutex<Sockets<K>>>>,
}

// Before using a pooled connection, make sure the sender is not dead.
//
// This is a trait to allow the `client::pool::tests` to work for `i32`.
//
// See https://github.com/hyperium/hyper/issues/1429
pub trait Poolable: Unpin + Send + Sized + 'static {
    fn is_open(&self) -> bool;
    /// Reserve this connection.
    ///
    /// Allows for HTTP/2 to return a shared reservation.
    fn reserve(self) -> Reservation<Self>;
    fn can_share(&self) -> bool;
    /// UNTRA: the pooled copy belongs to a connection that also serves
    /// requests (a shared HTTP/2 session) — not an idle socket.
    fn in_use(&self) -> bool {
        false
    }
}

pub trait Key: Eq + Hash + Clone + Debug + Unpin + Send + 'static {}

impl<T> Key for T where T: Eq + Hash + Clone + Debug + Unpin + Send + 'static {}

/// A marker to identify what version a pooled connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Ver {
    Auto,
    Http2,
}

/// When checking out a pooled connection, it might be that the connection
/// only supports a single reservation, or it might be usable for many.
///
/// Specifically, HTTP/1 requires a unique reservation, but HTTP/2 can be
/// used for multiple requests.
// FIXME: allow() required due to `impl Trait` leaking types to this lint
pub enum Reservation<T> {
    /// This connection could be used multiple times, the first one will be
    /// reinserted into the `idle` pool, and the second will be given to
    /// the `Checkout`.
    Shared(T, T),
    /// This connection requires unique access. It will be returned after
    /// use is complete.
    Unique(T),
}

/// Simple type alias in case the key type needs to be adjusted.
// pub type Key = (http::uri::Scheme, http::uri::Authority); //Arc<String>;
struct PoolInner<T, K: Key> {
    // A flag that a connection is being established, and the connection
    // should be shared. This prevents making multiple HTTP/2 connections
    // to the same host.
    connecting: HashSet<K>,
    // These are internal Conns sitting in the event loop in the KeepAlive
    // state, waiting to receive a new Request to send on the socket.
    idle: LruCache<K, Vec<Idle<T>>>,
    max_idle_per_host: usize,
    // These are outstanding Checkouts that are waiting for a socket to be
    // able to send a Request one. This is used when "racing" for a new
    // connection.
    //
    // The Client starts 2 tasks, 1 to connect a new socket, and 1 to wait
    // for the Pool to receive an idle Conn. When a Conn becomes idle,
    // this list is checked for any parked Checkouts, and tries to notify
    // them that the Conn could be used instead of waiting for a brand new
    // connection.
    waiters: HashMap<K, VecDeque<oneshot::Sender<T>>>,
    // A oneshot channel is used to allow the interval to be notified when
    // the Pool completely drops. That way, the interval can cancel immediately.
    idle_interval_ref: Option<oneshot::Sender<Infallible>>,
    exec: Executor,
    timer: Timer,
    timeout: Option<Duration>,
    sockets: Option<Arc<Mutex<Sockets<K>>>>,
}

// This is because `Weak::new()` *allocates* space for `T`, even if it
// doesn't need it!
struct WeakOpt<T>(Option<Weak<T>>);

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub idle_timeout: Option<Duration>,
    pub max_idle_per_host: usize,
    pub max_pool_size: Option<NonZeroUsize>,
}

impl Config {
    pub fn is_enabled(&self) -> bool {
        self.max_idle_per_host > 0
    }
}

impl<T, K: Key> Pool<T, K> {
    pub fn new(config: Config, exec: Executor, timer: Timer) -> Pool<T, K> {
        Self::with_socket_limits(config, exec, timer, MAX_SOCKETS_PER_GROUP, MAX_SOCKETS_PER_POOL)
    }

    fn with_socket_limits(
        config: Config,
        exec: Executor,
        timer: Timer,
        per_group: usize,
        per_pool: usize,
    ) -> Pool<T, K> {
        let sockets = config
            .is_enabled()
            .then(|| Arc::new(Mutex::new(Sockets::new(per_group, per_pool))));
        let inner = if config.is_enabled() {
            Some(Arc::new(Mutex::new(PoolInner {
                sockets: sockets.clone(),
                connecting: HashSet::default(),
                idle: config
                    .max_pool_size
                    .map_or_else(LruCache::unbounded, LruCache::new),
                idle_interval_ref: None,
                max_idle_per_host: config.max_idle_per_host,
                waiters: HashMap::default(),
                exec,
                timer,
                timeout: config.idle_timeout,
            })))
        } else {
            None
        };

        Pool { inner, sockets }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }
}

impl<T: Poolable, K: Key> Pool<T, K> {
    /// Returns a `Checkout` which is a future that resolves if an idle
    /// connection becomes available.
    pub fn checkout(&self, key: K) -> Checkout<T, K> {
        Checkout {
            key,
            pool: self.clone(),
            waiter: None,
        }
    }

    /// Ensure that there is only ever 1 connecting task for HTTP/2
    /// connections. This does nothing for HTTP/1.
    pub fn connecting(&self, key: K, ver: Ver) -> Option<Connecting<T, K>> {
        if ver == Ver::Http2 {
            if let Some(ref enabled) = self.inner {
                let mut inner = enabled.lock();
                return if inner.connecting.insert(key.clone()) {
                    let connecting = Connecting {
                        key,
                        pool: WeakOpt::downgrade(enabled),
                    };
                    Some(connecting)
                } else {
                    trace!("HTTP/2 connecting already in progress for {:?}", key);
                    None
                };
            }
        }

        // else
        Some(Connecting {
            key,
            // in HTTP/1's case, there is never a lock, so we don't
            // need to do anything in Drop.
            pool: WeakOpt::none(),
        })
    }

    pub fn pooled(&self, mut connecting: Connecting<T, K>, value: T) -> Pooled<T, K> {
        let (value, pool_ref) = if let Some(ref enabled) = self.inner {
            match value.reserve() {
                Reservation::Shared(to_insert, to_return) => {
                    let mut inner = enabled.lock();
                    inner.put(&connecting.key, to_insert, enabled);
                    // Do this here instead of Drop for Connecting because we
                    // already have a lock, no need to lock the mutex twice.
                    inner.connected(&connecting.key);
                    drop(inner);
                    // prevent the Drop of Connecting from repeating inner.connected()
                    connecting.pool = WeakOpt::none();

                    // Shared reservations don't need a reference to the pool,
                    // since the pool always keeps a copy.
                    (to_return, WeakOpt::none())
                }
                Reservation::Unique(value) => {
                    // Unique reservations must take a reference to the pool
                    // since they hope to reinsert once the reservation is
                    // completed
                    (value, WeakOpt::downgrade(enabled))
                }
            }
        } else {
            // If pool is not enabled, skip all the things...

            // The Connecting should have had no pool ref
            debug_assert!(connecting.pool.upgrade().is_none());

            (value, WeakOpt::none())
        };

        Pooled {
            key: connecting.key.clone(),
            is_reused: false,
            pool: pool_ref,
            value: Some(value),
        }
    }

    fn reuse(&self, key: &K, value: T) -> Pooled<T, K> {
        debug!("reuse idle connection for {:?}", key);
        // TODO: unhack this
        // In Pool::pooled(), which is used for inserting brand new connections,
        // there's some code that adjusts the pool reference taken depending
        // on if the Reservation can be shared or is unique. By the time
        // reuse() is called, the reservation has already been made, and
        // we just have the final value, without knowledge of if this is
        // unique or shared. So, the hack is to just assume Ver::Http2 means
        // shared... :(
        let mut pool_ref = WeakOpt::none();
        if !value.can_share() {
            if let Some(ref enabled) = self.inner {
                pool_ref = WeakOpt::downgrade(enabled);
            }
        }

        Pooled {
            is_reused: true,
            key: key.clone(),
            pool: pool_ref,
            value: Some(value),
        }
    }
}

/// Pop off this list, looking for a usable connection that hasn't expired.
struct IdlePopper<'a, T, K> {
    #[allow(dead_code)]
    key: &'a K,
    list: &'a mut Vec<Idle<T>>,
}

impl<'a, T: Poolable + 'a, K: Debug> IdlePopper<'a, T, K> {
    fn pop(self, expiration: &Expiration, now: Instant) -> Option<Idle<T>> {
        while let Some(entry) = self.list.pop() {
            // If the connection has been closed, or is older than our idle
            // timeout, simply drop it and keep looking...
            if !entry.value.is_open() {
                trace!("removing closed connection for {:?}", self.key);
                continue;
            }
            // TODO: Actually, since the `idle` list is pushed to the end always,
            // that would imply that if *this* entry is expired, then anything
            // "earlier" in the list would *have* to be expired also... Right?
            //
            // In that case, we could just break out of the loop and drop the
            // whole list...
            if expiration.expires(entry.idle_at, now) {
                trace!("removing expired connection for {:?}", self.key);
                continue;
            }

            let value = match entry.value.reserve() {
                Reservation::Shared(to_reinsert, to_checkout) => {
                    self.list.push(Idle {
                        idle_at: now,
                        value: to_reinsert,
                    });
                    to_checkout
                }
                Reservation::Unique(unique) => unique,
            };

            return Some(Idle {
                idle_at: entry.idle_at,
                value,
            });
        }

        None
    }
}

impl<T: Poolable, K: Key> PoolInner<T, K> {
    fn now(&self) -> Instant {
        self.timer.now()
    }

    fn put(&mut self, key: &K, value: T, __pool_ref: &Arc<Mutex<PoolInner<T, K>>>) {
        if value.can_share() && self.idle.peek(key).is_some() {
            trace!("put; existing idle HTTP/2 connection for {:?}", key);
            return;
        }
        trace!("put; add idle connection for {:?}", key);
        let mut remove_waiters = false;
        let mut value = Some(value);
        if let Some(waiters) = self.waiters.get_mut(key) {
            while let Some(tx) = waiters.pop_front() {
                if !tx.is_closed() {
                    let reserved = value.take().expect("value already sent");
                    let reserved = match reserved.reserve() {
                        Reservation::Shared(to_keep, to_send) => {
                            value = Some(to_keep);
                            to_send
                        }
                        Reservation::Unique(uniq) => uniq,
                    };
                    match tx.send(reserved) {
                        Ok(()) => {
                            if value.is_none() {
                                break;
                            } else {
                                continue;
                            }
                        }
                        Err(e) => {
                            value = Some(e);
                        }
                    }
                }

                trace!("put; removing canceled waiter for {:?}", key);
            }
            remove_waiters = waiters.is_empty();
        }

        if remove_waiters {
            self.waiters.remove(key);
        }

        if let Some(value) = value {
            // A shared HTTP/2 entry stays: the session is not an idle socket.
            if !value.can_share()
                && self
                    .sockets
                    .as_ref()
                    .is_some_and(|sockets| sockets.lock().pool_stalled())
            {
                trace!("put; socket pool stalled, closing idle connection for {:?}", key);
                drop(value);
                return;
            }
            // borrow-check scope...
            {
                let now = self.now();
                let idle_list = self
                    .idle
                    .get_or_insert_mut(key.clone(), Vec::<Idle<T>>::default);

                if self.max_idle_per_host <= idle_list.len() {
                    trace!("max idle per host for {:?}, dropping connection", key);
                    return;
                }

                debug!("pooling idle connection for {:?}", key);
                idle_list.push(Idle {
                    value,
                    idle_at: now,
                });
            }

            self.spawn_idle_interval(__pool_ref);
        } else {
            trace!("put; found waiter for {:?}", key)
        }
    }

    /// `TransportClientSocketPool::CloseOneIdleSocket`: takes the oldest idle
    /// connection of the least recently used group out of the pool; sessions
    /// in use are not idle sockets and stay.
    fn close_one_idle(&mut self) -> Option<T> {
        let (key, at) = self.idle.iter().rev().find_map(|(key, list)| {
            list.iter()
                .position(|idle| !idle.value.in_use())
                .map(|at| (key.clone(), at))
        })?;
        let value = self.idle.peek_mut(&key).map(|list| list.remove(at).value);
        if self.idle.peek(&key).is_some_and(Vec::is_empty) {
            self.idle.pop(&key);
        }
        value
    }

    /// A `Connecting` task is complete. Not necessarily successfully,
    /// but the lock is going away, so clean up.
    fn connected(&mut self, key: &K) {
        let existed = self.connecting.remove(key);
        debug_assert!(existed, "Connecting dropped, key not in pool.connecting");
        // cancel any waiters. if there are any, it's because
        // this Connecting task didn't complete successfully.
        // those waiters would never receive a connection.
        self.waiters.remove(key);
    }

    fn spawn_idle_interval(&mut self, pool_ref: &Arc<Mutex<PoolInner<T, K>>>) {
        if self.idle_interval_ref.is_some() {
            return;
        }

        let dur = if let Some(dur) = self.timeout {
            dur
        } else {
            return;
        };

        if dur == Duration::ZERO {
            return;
        }

        if self.timer.is_empty() {
            return;
        }

        // While someone might want a shorter duration, and it will be respected
        // at checkout time, there's no need to wake up and proactively evict
        // faster than this.
        //
        // The value of 90ms was chosen as a balance between responsiveness and
        // efficiency. A shorter interval could lead to unnecessary wake-ups and
        // increased CPU usage, while a longer interval might delay the eviction
        // of idle connections. This value has been empirically determined to
        // work well in typical use cases.
        const MIN_CHECK: Duration = Duration::from_millis(90);

        let dur = dur.max(MIN_CHECK);

        let (tx, rx) = oneshot::channel();
        self.idle_interval_ref = Some(tx);

        let interval = IdleTask {
            timer: self.timer.clone(),
            duration: dur,
            pool: WeakOpt::downgrade(pool_ref),
            pool_drop_notifier: rx,
        };

        self.exec.execute(interval.run());
    }
}

impl<T, K: Key> PoolInner<T, K> {
    /// Any `FutureResponse`s that were created will have made a `Checkout`,
    /// and possibly inserted into the pool that it is waiting for an idle
    /// connection. If a user ever dropped that future, we need to clean out
    /// those parked senders.
    fn clean_waiters(&mut self, key: &K) {
        let mut remove_waiters = false;
        if let Some(waiters) = self.waiters.get_mut(key) {
            waiters.retain(|tx| !tx.is_closed());
            remove_waiters = waiters.is_empty();
        }
        if remove_waiters {
            self.waiters.remove(key);
        }
    }
}

impl<T: Poolable, K: Key> PoolInner<T, K> {
    /// This should *only* be called by the IdleTask
    fn clear_expired(&mut self) {
        let dur = self.timeout.expect("interval assumes timeout");
        let now = self.now();

        let mut keys_to_remove = Vec::new();
        for (key, values) in self.idle.iter_mut() {
            values.retain(|entry| {
                if !entry.value.is_open() {
                    trace!("idle interval evicting closed for {:?}", key);
                    return false;
                }

                // Avoid `Instant::sub` to avoid issues like rust-lang/rust#86470.
                if now.saturating_duration_since(entry.idle_at) > dur {
                    trace!("idle interval evicting expired for {:?}", key);
                    return false;
                }

                // Otherwise, keep this value...
                true
            });

            // If the list is empty, remove the key.
            if values.is_empty() {
                keys_to_remove.push(key.clone());
            }
        }

        for key in keys_to_remove {
            trace!("idle interval removing empty key {:?}", key);
            self.idle.pop(&key);
        }
    }
}

impl<T, K: Key> Clone for Pool<T, K> {
    fn clone(&self) -> Pool<T, K> {
        Pool {
            inner: self.inner.clone(),
            sockets: self.sockets.clone(),
        }
    }
}

/// A wrapped poolable value that tries to reinsert to the Pool on Drop.
// Note: The bounds `T: Poolable` is needed for the Drop impl.
pub struct Pooled<T: Poolable, K: Key> {
    value: Option<T>,
    is_reused: bool,
    key: K,
    pool: WeakOpt<Mutex<PoolInner<T, K>>>,
}

impl<T: Poolable, K: Key> Pooled<T, K> {
    pub fn is_reused(&self) -> bool {
        self.is_reused
    }

    pub fn is_pool_enabled(&self) -> bool {
        self.pool.0.is_some()
    }

    fn as_ref(&self) -> &T {
        self.value.as_ref().expect("not dropped")
    }

    fn as_mut(&mut self) -> &mut T {
        self.value.as_mut().expect("not dropped")
    }
}

impl<T: Poolable, K: Key> Deref for Pooled<T, K> {
    type Target = T;
    fn deref(&self) -> &T {
        self.as_ref()
    }
}

impl<T: Poolable, K: Key> DerefMut for Pooled<T, K> {
    fn deref_mut(&mut self) -> &mut T {
        self.as_mut()
    }
}

impl<T: Poolable, K: Key> Drop for Pooled<T, K> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            if !value.is_open() {
                // If we *already* know the connection is done here,
                // it shouldn't be re-inserted back into the pool.
                return;
            }

            if let Some(pool) = self.pool.upgrade() {
                let mut inner = pool.lock();
                inner.put(&self.key, value, &pool);
            } else if !value.can_share() {
                trace!("pool dropped, dropping pooled ({:?})", self.key);
            }
            // Ver::Http2 is already in the Pool (or dead), so we wouldn't
            // have an actual reference to the Pool.
        }
    }
}

impl<T: Poolable, K: Key> Debug for Pooled<T, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pooled").field("key", &self.key).finish()
    }
}

struct Idle<T> {
    idle_at: Instant,
    value: T,
}

pub struct Checkout<T, K: Key> {
    key: K,
    pool: Pool<T, K>,
    waiter: Option<oneshot::Receiver<T>>,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    PoolDisabled,
    CheckoutNoLongerWanted,
    CheckedOutClosedValue,
}

impl Error {
    pub(super) fn is_canceled(&self) -> bool {
        matches!(self, Error::CheckedOutClosedValue)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::PoolDisabled => "pool is disabled",
            Error::CheckedOutClosedValue => "checked out connection was closed",
            Error::CheckoutNoLongerWanted => "request was canceled",
        })
    }
}

impl StdError for Error {}

impl<T: Poolable, K: Key> Checkout<T, K> {
    fn poll_waiter(
        &mut self,
        cx: &mut task::Context<'_>,
    ) -> Poll<Option<Result<Pooled<T, K>, Error>>> {
        if let Some(mut rx) = self.waiter.take() {
            match Pin::new(&mut rx).poll(cx) {
                Poll::Ready(Ok(value)) => {
                    if value.is_open() {
                        Poll::Ready(Some(Ok(self.pool.reuse(&self.key, value))))
                    } else {
                        Poll::Ready(Some(Err(Error::CheckedOutClosedValue)))
                    }
                }
                Poll::Pending => {
                    self.waiter = Some(rx);
                    Poll::Pending
                }
                Poll::Ready(Err(_canceled)) => {
                    Poll::Ready(Some(Err(Error::CheckoutNoLongerWanted)))
                }
            }
        } else {
            Poll::Ready(None)
        }
    }

    fn checkout(&mut self, cx: &mut task::Context<'_>) -> Option<Pooled<T, K>> {
        let entry = {
            let mut inner = self.pool.inner.as_ref()?.lock();
            let expiration = Expiration::new(inner.timeout);
            let now = inner.now();
            let maybe_entry = inner.idle.get_mut(&self.key).and_then(|list| {
                trace!("take? {:?}: expiration = {:?}", self.key, expiration.0);
                // A block to end the mutable borrow on list,
                // so the map below can check is_empty()
                {
                    let popper = IdlePopper {
                        key: &self.key,
                        list,
                    };
                    popper.pop(&expiration, now)
                }
                .map(|e| (e, list.is_empty()))
            });

            let (entry, empty) = if let Some((e, empty)) = maybe_entry {
                (Some(e), empty)
            } else {
                // No entry found means nuke the list for sure.
                (None, true)
            };

            if empty {
                inner.idle.pop(&self.key);
            }

            if entry.is_none() && self.waiter.is_none() {
                let (tx, mut rx) = oneshot::channel();
                trace!("checkout waiting for idle connection: {:?}", self.key);
                inner
                    .waiters
                    .entry(self.key.clone())
                    .or_insert_with(VecDeque::new)
                    .push_back(tx);

                // register the waker with this oneshot
                assert!(Pin::new(&mut rx).poll(cx).is_pending());
                self.waiter = Some(rx);
            }

            entry
        };

        entry.map(|e| self.pool.reuse(&self.key, e.value))
    }
}

impl<T: Poolable, K: Key> Future for Checkout<T, K> {
    type Output = Result<Pooled<T, K>, Error>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Self::Output> {
        if let Some(pooled) = ready!(self.poll_waiter(cx)?) {
            return Poll::Ready(Ok(pooled));
        }

        if let Some(pooled) = self.checkout(cx) {
            Poll::Ready(Ok(pooled))
        } else if !self.pool.is_enabled() {
            Poll::Ready(Err(Error::PoolDisabled))
        } else {
            // There's a new waiter, already registered in self.checkout()
            debug_assert!(self.waiter.is_some());
            Poll::Pending
        }
    }
}

impl<T, K: Key> Drop for Checkout<T, K> {
    fn drop(&mut self) {
        if self.waiter.take().is_some() {
            trace!("checkout dropped for {:?}", self.key);
            if let Some(mut inner) = self.pool.inner.as_ref().map(|i| i.lock()) {
                inner.clean_waiters(&self.key);
            }
        }
    }
}

pub struct Connecting<T: Poolable, K: Key> {
    key: K,
    pool: WeakOpt<Mutex<PoolInner<T, K>>>,
}

impl<T: Poolable, K: Key> Connecting<T, K> {
    pub fn alpn_h2(self, pool: &Pool<T, K>) -> Option<Self> {
        debug_assert!(
            self.pool.0.is_none(),
            "Connecting::alpn_h2 but already Http2"
        );

        pool.connecting(self.key.clone(), Ver::Http2)
    }
}

impl<T: Poolable, K: Key> Drop for Connecting<T, K> {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade() {
            // No need to panic on drop, that could abort!
            let mut inner = pool.lock();
            inner.connected(&self.key);
        }
    }
}

struct Expiration(Option<Duration>);

impl Expiration {
    fn new(dur: Option<Duration>) -> Expiration {
        Expiration(dur)
    }

    fn expires(&self, instant: Instant, now: Instant) -> bool {
        match self.0 {
            // Avoid `Instant::elapsed` to avoid issues like rust-lang/rust#86470.
            Some(timeout) => now.saturating_duration_since(instant) > timeout,
            None => false,
        }
    }
}

struct IdleTask<T, K: Key> {
    timer: Timer,
    duration: Duration,
    pool: WeakOpt<Mutex<PoolInner<T, K>>>,
    // This allows the IdleTask to be notified as soon as the entire
    // Pool is fully dropped, and shutdown. This channel is never sent on,
    // but Err(Canceled) will be received when the Pool is dropped.
    pool_drop_notifier: oneshot::Receiver<Infallible>,
}

impl<T: Poolable + 'static, K: Key> IdleTask<T, K> {
    async fn run(self) {
        use futures_util::future;

        let mut sleep = self.timer.sleep_until(self.timer.now() + self.duration);
        let mut on_pool_drop = self.pool_drop_notifier;
        loop {
            match future::select(&mut on_pool_drop, &mut sleep).await {
                future::Either::Left(_) => {
                    // pool dropped, bah-bye
                    break;
                }
                future::Either::Right(((), _)) => {
                    if let Some(inner) = self.pool.upgrade() {
                        let mut inner = inner.lock();
                        trace!("idle interval checking for expired");
                        inner.clear_expired();
                        drop(inner);
                    }

                    let deadline = self.timer.now() + self.duration;
                    self.timer.reset(&mut sleep, deadline);
                }
            }
        }

        trace!("pool closed, canceling idle interval");
    }
}

impl<T> WeakOpt<T> {
    fn none() -> Self {
        WeakOpt(None)
    }

    fn downgrade(arc: &Arc<T>) -> Self {
        WeakOpt(Some(Arc::downgrade(arc)))
    }

    fn upgrade(&self) -> Option<Arc<T>> {
        self.0.as_ref().and_then(Weak::upgrade)
    }
}

// ===== Socket limits (Chrome 157, UNTRA) =====

/// Chrome 157 `ClientSocketPoolManager`: `g_max_sockets_per_group` for
/// `NORMAL_SOCKET_POOL`.
pub const MAX_SOCKETS_PER_GROUP: usize = 6;
/// Chrome 157 `ClientSocketPoolManager`: `g_socket_soft_cap_per_pool` for
/// `NORMAL_SOCKET_POOL`.
pub const MAX_SOCKETS_PER_POOL: usize = 256;
/// Chrome 157 `HttpStreamFactory::Job::kHTTP2ThrottleMs`.
pub const HTTP2_THROTTLE: Duration = Duration::from_millis(300);

/// `HttpServerProperties::kMaxServerInfoEntries` (http_server_properties.h:99).
const MAX_SERVER_INFO_ENTRIES: NonZeroUsize = NonZeroUsize::new(500).unwrap();

/// `kMaxServersRequiringHttp11Entries` (http_server_properties.h:101).
const MAX_HTTP_11_REQUIRED_ENTRIES: NonZeroUsize = NonZeroUsize::new(100).unwrap();

/// Sockets of the pool: live connections (connecting, active and idle) per
/// group and in total, the FIFO queue of requests waiting for a slot, and the
/// HTTP/2 knowledge of `HttpServerProperties` (`GetSupportsSpdy`,
/// `RequiresHTTP11`).
struct Sockets<K: Key> {
    per_group: usize,
    per_pool: usize,
    groups: HashMap<K, usize>,
    total: usize,
    waiters: VecDeque<(K, oneshot::Sender<SocketSlot<K>>)>,
    supports_h2: LruCache<K, ()>,
    requires_http_11: LruCache<K, ()>,
    // Groups with a connect in progress to a server believed to support
    // HTTP/2 (the "blocking request" of `SpdySessionPool::RequestSession`),
    // and the throttled requests waiting for it.
    h2_blocking: HashMap<K, Vec<oneshot::Sender<Infallible>>>,
}

/// A socket slot of a group: held for the whole life of a connection, from
/// the start of the connect to the close of the socket.
pub struct SocketSlot<K: Key> {
    key: K,
    sockets: WeakOpt<Mutex<Sockets<K>>>,
}

/// The connect of the blocking request to a server believed to support HTTP/2.
pub struct H2Blocking<K: Key> {
    key: K,
    sockets: WeakOpt<Mutex<Sockets<K>>>,
}

pub enum H2Throttle<K: Key> {
    /// Not throttled.
    None,
    /// This request connects; the others of the group are throttled.
    Blocking(H2Blocking<K>),
    /// Another request connects: wait for it, at most `HTTP2_THROTTLE`.
    Throttled(oneshot::Receiver<Infallible>),
}

enum SlotError {
    Group,
    Pool,
}

impl<K: Key> Sockets<K> {
    fn new(per_group: usize, per_pool: usize) -> Self {
        Sockets {
            per_group,
            per_pool,
            groups: HashMap::default(),
            total: 0,
            waiters: VecDeque::new(),
            supports_h2: LruCache::new(MAX_SERVER_INFO_ENTRIES),
            requires_http_11: LruCache::new(MAX_HTTP_11_REQUIRED_ENTRIES),
            h2_blocking: HashMap::default(),
        }
    }

    fn group(&self, key: &K) -> usize {
        self.groups.get(key).copied().unwrap_or(0)
    }

    fn take(&mut self, key: &K, this: &Arc<Mutex<Sockets<K>>>) -> Result<SocketSlot<K>, SlotError> {
        if self.group(key) >= self.per_group {
            return Err(SlotError::Group);
        }
        if self.total >= self.per_pool {
            return Err(SlotError::Pool);
        }
        *self.groups.entry(key.clone()).or_insert(0) += 1;
        self.total += 1;
        Ok(SocketSlot {
            key: key.clone(),
            sockets: WeakOpt::downgrade(this),
        })
    }

    fn release(&mut self, key: &K) {
        if let Some(n) = self.groups.get_mut(key) {
            *n -= 1;
            if *n == 0 {
                self.groups.remove(key);
            }
        }
        self.total -= 1;
    }

    /// Hands free slots to the waiting requests in the order of arrival,
    /// skipping the ones whose group is full.
    fn grant(&mut self, this: &Arc<Mutex<Sockets<K>>>) {
        let mut i = 0;
        while i < self.waiters.len() && self.total < self.per_pool {
            if self.waiters[i].1.is_closed() {
                self.waiters.remove(i);
                continue;
            }
            if self.group(&self.waiters[i].0) >= self.per_group {
                i += 1;
                continue;
            }
            let Some((key, tx)) = self.waiters.remove(i) else {
                break;
            };
            let Ok(slot) = self.take(&key, this) else {
                break;
            };
            if let Err(mut slot) = tx.send(slot) {
                slot.sockets = WeakOpt::none();
                self.release(&key);
            }
        }
    }

    /// `TransportClientSocketPool::IsStalled`: the pool limit is reached and
    /// a request waits on it, not on its group limit.
    fn pool_stalled(&self) -> bool {
        self.total >= self.per_pool
            && self
                .waiters
                .iter()
                .any(|(key, tx)| !tx.is_closed() && self.group(key) < self.per_group)
    }
}

impl<K: Key> Drop for SocketSlot<K> {
    fn drop(&mut self) {
        if let Some(sockets) = self.sockets.upgrade() {
            let mut locked = sockets.lock();
            locked.release(&self.key);
            locked.grant(&sockets);
        }
    }
}

impl<K: Key> Debug for SocketSlot<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SocketSlot").field("key", &self.key).finish()
    }
}

impl<K: Key> Drop for H2Blocking<K> {
    fn drop(&mut self) {
        if let Some(sockets) = self.sockets.upgrade() {
            // Dropping the senders resumes the throttled requests.
            let throttled = sockets.lock().h2_blocking.remove(&self.key);
            drop(throttled);
        }
    }
}

impl<T: Poolable, K: Key> Pool<T, K> {
    /// Waits for a socket slot of the group: at most `MAX_SOCKETS_PER_GROUP`
    /// per group and `MAX_SOCKETS_PER_POOL` in the pool, the rest wait in
    /// order of arrival. At the pool limit an idle socket of any group is
    /// closed first (`CloseOneIdleSocket`). `None` — the pool is disabled.
    pub fn socket_slot(
        &self,
        key: K,
    ) -> Option<impl Future<Output = SocketSlot<K>> + Send + 'static> {
        let sockets = self.sockets.clone()?;
        let inner = self.inner.clone()?;
        Some(async move {
            loop {
                let rx = {
                    let mut locked = sockets.lock();
                    match locked.take(&key, &sockets) {
                        Ok(slot) => return slot,
                        Err(SlotError::Pool) => {
                            drop(locked);
                            let evicted = inner.lock().close_one_idle();
                            if evicted.is_some() {
                                drop(evicted);
                                continue;
                            }
                            locked = sockets.lock();
                        }
                        Err(SlotError::Group) => {}
                    }
                    let (tx, rx) = oneshot::channel();
                    locked.waiters.retain(|(_, tx)| !tx.is_closed());
                    locked.waiters.push_back((key.clone(), tx));
                    // A slot may have been freed between the locks.
                    locked.grant(&sockets);
                    rx
                };
                if let Ok(slot) = rx.await {
                    return slot;
                }
            }
        })
    }

    /// `HttpServerProperties::SetSupportsSpdy` after a connect; `key` — the
    /// server (`ConnectionId::server_info`), not the group.
    pub fn set_supports_h2(&self, key: &K, h2: bool) {
        if let Some(sockets) = &self.sockets {
            let mut locked = sockets.lock();
            if h2 {
                locked.supports_h2.put(key.clone(), ());
            } else {
                locked.supports_h2.pop(key);
            }
        }
    }

    /// `HttpServerProperties::SetHTTP11Required`, to be called when the server
    /// says so; does not keep the pool alive.
    pub fn http_11_required_marker(&self, server: K) -> impl FnOnce() + Send + 'static {
        let sockets = self.sockets.as_ref().map_or_else(WeakOpt::none, WeakOpt::downgrade);
        move || {
            if let Some(sockets) = sockets.upgrade() {
                sockets.lock().requires_http_11.put(server, ());
            }
        }
    }

    /// `HttpServerProperties::RequiresHTTP11`.
    pub fn requires_http_11(&self, server: impl FnOnce() -> K) -> bool {
        let Some(sockets) = &self.sockets else {
            return false;
        };
        let mut locked = sockets.lock();
        !locked.requires_http_11.is_empty() && locked.requires_http_11.get(&server()).is_some()
    }

    /// `HttpStreamFactory::Job::ShouldThrottleConnectForSpdy`: to a server
    /// believed to support HTTP/2 only the first request connects, the others
    /// wait for its session (at most `HTTP2_THROTTLE`). The knowledge is per
    /// `server`, the session — per group `key` (`SpdySessionKey`).
    pub fn h2_throttle(&self, key: &K, server: &K) -> H2Throttle<K> {
        let Some(sockets) = &self.sockets else {
            return H2Throttle::None;
        };
        let mut locked = sockets.lock();
        if locked.supports_h2.get(server).is_none() {
            return H2Throttle::None;
        }
        match locked.h2_blocking.get_mut(key) {
            Some(throttled) => {
                let (tx, rx) = oneshot::channel();
                throttled.retain(|tx| !tx.is_closed());
                throttled.push(tx);
                H2Throttle::Throttled(rx)
            }
            None => {
                locked.h2_blocking.insert(key.clone(), Vec::new());
                H2Throttle::Blocking(H2Blocking {
                    key: key.clone(),
                    sockets: WeakOpt::downgrade(sockets),
                })
            }
        }
    }

    pub(super) fn timer(&self) -> Option<Timer> {
        self.inner.as_ref().map(|inner| inner.lock().timer.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fmt::Debug,
        future::Future,
        hash::Hash,
        num::NonZero,
        pin::Pin,
        task::{self, Poll},
        time::Duration,
    };

    use super::{Connecting, Key, Pool, Poolable, Reservation, WeakOpt};
    use crate::{
        rt::{Executor, Timer},
        sync::MutexGuard,
    };

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct KeyImpl(http::uri::Scheme, http::uri::Authority);

    /// Test unique reservations.
    #[derive(Debug, PartialEq, Eq)]
    struct Uniq<T>(T);

    impl<T: Send + 'static + Unpin> Poolable for Uniq<T> {
        fn is_open(&self) -> bool {
            true
        }

        fn reserve(self) -> Reservation<Self> {
            Reservation::Unique(self)
        }

        fn can_share(&self) -> bool {
            false
        }
    }

    /// UNTRA: a connection for the socket limit tests.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Conn {
        id: u32,
        busy: bool,
        share: bool,
    }

    impl Poolable for Conn {
        fn is_open(&self) -> bool {
            true
        }

        fn reserve(self) -> Reservation<Self> {
            if self.share {
                Reservation::Shared(self.clone(), self)
            } else {
                Reservation::Unique(self)
            }
        }

        fn can_share(&self) -> bool {
            self.share
        }

        fn in_use(&self) -> bool {
            self.busy
        }
    }

    fn conn(id: u32, busy: bool, share: bool) -> Conn {
        Conn { id, busy, share }
    }

    fn pool_limits<T, K: Key>(per_group: usize, per_pool: usize) -> Pool<T, K> {
        Pool::with_socket_limits(
            super::Config {
                idle_timeout: None,
                max_idle_per_host: usize::MAX,
                max_pool_size: None,
            },
            Executor::default(),
            Timer::empty(),
            per_group,
            per_pool,
        )
    }

    /// `HttpServerProperties` keeps 500 servers and drops the least recently used.
    #[test]
    fn the_least_recently_used_http2_server_is_forgotten_over_the_limit() {
        let pool = pool_limits::<Uniq<i32>, KeyImpl>(6, 256);
        let known = |s: &str| !matches!(pool.h2_throttle(&host_key(s), &host_key(s)), super::H2Throttle::None);
        for i in 0..500 {
            pool.set_supports_h2(&host_key(&format!("s{i}")), true);
        }
        assert!(known("s0"));
        pool.set_supports_h2(&host_key("s500"), true);
        assert_eq!(["s0", "s1", "s2", "s500"].map(known), [true, false, true, true]);
        pool.set_supports_h2(&host_key("s2"), false);
        assert!(!known("s2"));
    }

    /// `HttpServerProperties` keeps 100 servers that require HTTP/1.1.
    #[test]
    fn the_least_recently_used_http_11_server_is_forgotten_over_the_limit() {
        let pool = pool_limits::<Uniq<i32>, KeyImpl>(6, 256);
        let required = |s: &str| pool.requires_http_11(|| host_key(s));
        assert!(!required("s0"));
        for i in 0..100 {
            pool.http_11_required_marker(host_key(&format!("s{i}")))();
        }
        assert!(required("s0"));
        pool.http_11_required_marker(host_key("s100"))();
        assert_eq!(["s0", "s1", "s2", "s100"].map(required), [true, false, true, true]);
    }

    fn poll_now<F: Future + Unpin>(f: &mut F) -> Option<F::Output> {
        let waker = futures_util::task::noop_waker();
        let mut cx = task::Context::from_waker(&waker);
        match Pin::new(f).poll(&mut cx) {
            Poll::Ready(v) => Some(v),
            Poll::Pending => None,
        }
    }

    #[test]
    fn socket_limits_group_pool_and_fifo() {
        let pool: Pool<Conn, KeyImpl> = pool_limits(2, 3);
        let (a, b, c) = (host_key("a"), host_key("b"), host_key("c"));
        let slot = |k: &KeyImpl| Box::pin(pool.socket_slot(k.clone()).expect("enabled"));
        let a1 = poll_now(&mut slot(&a)).expect("a1");
        let _a2 = poll_now(&mut slot(&a)).expect("a2");
        let b1 = poll_now(&mut slot(&b)).expect("b1");
        // Group `a` is full, the pool is full.
        let mut wait_a = slot(&a);
        let mut wait_c1 = slot(&c);
        let mut wait_c2 = slot(&c);
        assert!(poll_now(&mut wait_a).is_none());
        assert!(poll_now(&mut wait_c1).is_none());
        assert!(poll_now(&mut wait_c2).is_none());
        // A freed pool slot goes to the first waiter whose group has room.
        drop(b1);
        assert!(poll_now(&mut wait_a).is_none());
        let c1 = poll_now(&mut wait_c1);
        assert!(c1.is_some());
        assert!(poll_now(&mut wait_c2).is_none());
        // A freed slot of `a`: the waiting `a` comes before the later `c`.
        drop(a1);
        let a3 = poll_now(&mut wait_a);
        assert!(a3.is_some());
        assert!(poll_now(&mut wait_c2).is_none());
    }

    #[test]
    fn close_one_idle_skips_sessions_in_use() {
        let pool: Pool<Conn, KeyImpl> = pool_limits(6, 256);
        drop(pool.pooled(c(host_key("a")), conn(1, true, false)));
        drop(pool.pooled(c(host_key("b")), conn(2, false, false)));
        assert_eq!(pool.locked().close_one_idle(), Some(conn(2, false, false)));
        assert_eq!(pool.locked().close_one_idle(), None);
    }

    #[test]
    fn stalled_pool_keeps_shared_session() {
        let pool: Pool<Conn, KeyImpl> = pool_limits(1, 1);
        let _a = poll_now(&mut Box::pin(pool.socket_slot(host_key("a")).expect("enabled")));
        // `b` waits on the pool limit: the pool is stalled.
        let mut wait_b = Box::pin(pool.socket_slot(host_key("b")).expect("enabled"));
        assert!(poll_now(&mut wait_b).is_none());
        // An idle HTTP/1 connection is closed, a shared HTTP/2 session stays.
        drop(pool.pooled(c(host_key("c")), conn(1, false, false)));
        // A shared HTTP/2 entry comes from a registered `Connecting`, as in `connect_to`.
        let d = pool.connecting(host_key("d"), super::Ver::Http2).expect("first HTTP/2 connect");
        drop(pool.pooled(d, conn(2, false, true)));
        assert!(pool.locked().idle.peek(&host_key("c")).is_none_or(Vec::is_empty));
        assert_eq!(pool.locked().idle.peek(&host_key("d")).map(Vec::len), Some(1));
    }

    fn c<T: Poolable, K: Key>(key: K) -> Connecting<T, K> {
        Connecting {
            key,
            pool: WeakOpt::none(),
        }
    }

    fn host_key(s: &str) -> KeyImpl {
        KeyImpl(http::uri::Scheme::HTTP, s.parse().expect("host key"))
    }

    fn pool_no_timer<T, K: Key>() -> Pool<T, K> {
        pool_max_idle_no_timer(usize::MAX)
    }

    fn pool_max_idle_no_timer<T, K: Key>(max_idle: usize) -> Pool<T, K> {
        Pool::new(
            super::Config {
                idle_timeout: Some(Duration::from_millis(100)),
                max_idle_per_host: max_idle,
                max_pool_size: None,
            },
            Executor::default(),
            Timer::empty(),
        )
    }

    impl<T: Poolable, K: Key> Pool<T, K> {
        fn locked(&self) -> MutexGuard<'_, super::PoolInner<T, K>> {
            self.inner.as_ref().expect("enabled").lock()
        }
    }

    #[tokio::test]
    async fn test_pool_checkout_smoke() {
        let pool = pool_no_timer();
        let key = host_key("foo");
        let pooled = pool.pooled(c(key.clone()), Uniq(41));

        drop(pooled);

        match pool.checkout(key).await {
            Ok(pooled) => assert_eq!(*pooled, Uniq(41)),
            Err(_) => panic!("not ready"),
        };
    }

    /// Helper to check if the future is ready after polling once.
    struct PollOnce<'a, F>(&'a mut F);

    impl<F, T, U> Future for PollOnce<'_, F>
    where
        F: Future<Output = Result<T, U>> + Unpin,
    {
        type Output = Option<()>;

        fn poll(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Self::Output> {
            match Pin::new(&mut self.0).poll(cx) {
                Poll::Ready(Ok(_)) => Poll::Ready(Some(())),
                Poll::Ready(Err(_)) => Poll::Ready(Some(())),
                Poll::Pending => Poll::Ready(None),
            }
        }
    }

    #[tokio::test]
    async fn test_pool_checkout_returns_none_if_expired() {
        let pool = pool_no_timer();
        let key = host_key("foo");
        let pooled = pool.pooled(c(key.clone()), Uniq(41));

        drop(pooled);
        let timeout = pool.locked().timeout.unwrap();
        tokio::time::sleep(timeout).await;
        let mut checkout = pool.checkout(key);
        let poll_once = PollOnce(&mut checkout);
        let is_not_ready = poll_once.await.is_none();
        assert!(is_not_ready);
    }

    #[tokio::test]
    async fn test_pool_checkout_removes_expired() {
        let pool = pool_no_timer();
        let key = host_key("foo");

        pool.pooled(c(key.clone()), Uniq(41));
        pool.pooled(c(key.clone()), Uniq(5));
        pool.pooled(c(key.clone()), Uniq(99));

        assert_eq!(
            pool.locked().idle.get(&key).map(|entries| entries.len()),
            Some(3)
        );
        let timeout = pool.locked().timeout.unwrap();
        tokio::time::sleep(timeout).await;

        let mut checkout = pool.checkout(key.clone());
        let poll_once = PollOnce(&mut checkout);
        // checkout.await should clean out the expired
        poll_once.await;
        assert!(pool.locked().idle.get(&key).is_none());
    }

    #[test]
    fn test_pool_max_idle_per_host() {
        let pool = pool_max_idle_no_timer(2);
        let key = host_key("foo");

        pool.pooled(c(key.clone()), Uniq(41));
        pool.pooled(c(key.clone()), Uniq(5));
        pool.pooled(c(key.clone()), Uniq(99));

        // pooled and dropped 3, max_idle should only allow 2
        assert_eq!(
            pool.locked().idle.get(&key).map(|entries| entries.len()),
            Some(2)
        );
    }

    #[tokio::test]
    async fn test_pool_timer_removes_expired_realtime() {
        test_pool_timer_removes_expired_inner().await
    }

    #[tokio::test(start_paused = true)]
    async fn test_pool_timer_removes_expired_faketime() {
        test_pool_timer_removes_expired_inner().await
    }

    async fn test_pool_timer_removes_expired_inner() {
        let pool = Pool::new(
            super::Config {
                idle_timeout: Some(Duration::from_millis(10)),
                max_idle_per_host: usize::MAX,
                max_pool_size: None,
            },
            Executor::default(),
            Timer::default(),
        );

        let key = host_key("foo");

        pool.pooled(c(key.clone()), Uniq(41));
        pool.pooled(c(key.clone()), Uniq(5));
        pool.pooled(c(key.clone()), Uniq(99));

        assert_eq!(
            pool.locked().idle.get(&key).map(|entries| entries.len()),
            Some(3)
        );

        // Let the timer tick passed the expiration...
        tokio::time::sleep(Duration::from_millis(30)).await;

        // But minimum interval is higher, so nothing should have been reaped
        assert_eq!(
            pool.locked().idle.get(&key).map(|entries| entries.len()),
            Some(3)
        );

        // Now wait passed the minimum interval more
        tokio::time::sleep(Duration::from_millis(70)).await;

        assert!(pool.locked().idle.get(&key).is_none());
    }

    #[tokio::test]
    async fn test_pool_checkout_task_unparked() {
        use futures_util::{FutureExt, future::join};

        let pool = pool_no_timer();
        let key = host_key("foo");
        let pooled = pool.pooled(c(key.clone()), Uniq(41));

        let checkout = join(pool.checkout(key), async {
            // the checkout future will park first,
            // and then this lazy future will be polled, which will insert
            // the pooled back into the pool
            //
            // this test makes sure that doing so will unpark the checkout
            drop(pooled);
        })
        .map(|(entry, _)| entry);

        assert_eq!(*checkout.await.unwrap(), Uniq(41));
    }

    #[tokio::test]
    async fn test_pool_checkout_drop_cleans_up_waiters() {
        let pool = pool_no_timer::<Uniq<i32>, KeyImpl>();
        let key = host_key("foo");

        let mut checkout1 = pool.checkout(key.clone());
        let mut checkout2 = pool.checkout(key.clone());

        let poll_once1 = PollOnce(&mut checkout1);
        let poll_once2 = PollOnce(&mut checkout2);

        // first poll needed to get into Pool's parked
        poll_once1.await;
        assert_eq!(pool.locked().waiters.get(&key).unwrap().len(), 1);
        poll_once2.await;
        assert_eq!(pool.locked().waiters.get(&key).unwrap().len(), 2);

        // on drop, clean up Pool
        drop(checkout1);
        assert_eq!(pool.locked().waiters.get(&key).unwrap().len(), 1);

        drop(checkout2);
        assert!(!pool.locked().waiters.contains_key(&key));
    }

    #[derive(Debug)]
    struct CanClose {
        #[allow(unused)]
        val: i32,
        closed: bool,
    }

    impl Poolable for CanClose {
        fn is_open(&self) -> bool {
            !self.closed
        }

        fn reserve(self) -> Reservation<Self> {
            Reservation::Unique(self)
        }

        fn can_share(&self) -> bool {
            false
        }
    }

    #[test]
    fn pooled_drop_if_closed_doesnt_reinsert() {
        let pool = pool_no_timer();
        let key = host_key("foo");
        pool.pooled(
            c(key.clone()),
            CanClose {
                val: 57,
                closed: true,
            },
        );

        assert!(pool.locked().idle.get(&key).is_none());
    }

    #[tokio::test]
    async fn test_pool_size_limit() {
        let pool = Pool::new(
            super::Config {
                idle_timeout: Some(Duration::from_millis(100)),
                max_idle_per_host: usize::MAX,
                max_pool_size: Some(NonZero::new(2).expect("max pool size")),
            },
            Executor::default(),
            Timer::default(),
        );
        let key1 = host_key("foo");
        let key2 = host_key("bar");
        let key3 = host_key("baz");

        pool.pooled(c(key1.clone()), Uniq(41));
        pool.pooled(c(key2.clone()), Uniq(5));
        pool.pooled(c(key3.clone()), Uniq(99));

        assert!(pool.locked().idle.get(&key1).is_none());
        assert!(pool.locked().idle.get(&key2).is_some());
        assert!(pool.locked().idle.get(&key3).is_some());
    }
}
