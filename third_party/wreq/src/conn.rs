mod tls_info;
mod verbose;

pub(crate) use tls_info::tls_details;

pub(super) mod connector;
pub(super) mod descriptor;
pub(super) mod http;
pub(super) mod net;
pub(super) mod proxy;

use std::{
    fmt::{self, Debug, Formatter},
    io,
    io::IoSlice,
    pin::Pin,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

use ::http::{Extensions, HeaderMap};
#[cfg(any(feature = "tokio-rt", feature = "compio-rt"))]
use net::TcpConnector;
use pin_project_lite::pin_project;
use tls_info::TlsInfoFactory;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_btls::SslStream;
use tower::{
    BoxError,
    util::{BoxCloneSyncService, BoxCloneSyncServiceLayer},
};

use crate::{
    dns::DynResolver,
    proxy::matcher::Intercept,
    sync::Mutex,
    tls::{AlpnProtocol, TlsInfo},
};

/// HTTP connector with dynamic DNS resolver.
pub type HttpConnector = http::HttpConnector<DynResolver, TcpConnector>;

/// Boxed connector service for establishing connections.
pub type BoxedConnectorService = BoxCloneSyncService<Unnameable, Conn, BoxError>;

/// Boxed layer for building a boxed connector service.
pub type BoxedConnectorLayer =
    BoxCloneSyncServiceLayer<BoxedConnectorService, Unnameable, Conn, BoxError>;

/// A wrapper type for [`descriptor::ConnectionDescriptor`] used to erase its concrete type.
///
/// [`Unnameable`] allows passing connection requests through trait objects or
/// type-erased interfaces where the concrete type of the request is not important.
/// This is mainly used internally to simplify service composition and dynamic dispatch.
pub struct Unnameable(pub(super) descriptor::ConnectionDescriptor);

/// A trait alias for types that can be used as async connections.
///
/// This trait is automatically implemented for any type that satisfies the required bounds:
/// - [`AsyncRead`] + [`AsyncWrite`]: For I/O operations
/// - [`Connection`]: For connection metadata
/// - [`Send`] + [`Sync`] + [`Unpin`] + `'static`: For async/await compatibility
trait AsyncConn: AsyncRead + AsyncWrite + Connection + Send + Sync + Unpin + 'static {}

/// An async connection that can also provide TLS information.
///
/// This extends [`AsyncConn`] with the ability to extract TLS certificate information
/// when available. Useful for connections that may be either plain TCP or TLS-encrypted.
trait AsyncConnWithInfo: AsyncConn + TlsInfoFactory {}

impl<T> AsyncConn for T where T: AsyncRead + AsyncWrite + Connection + Send + Sync + Unpin + 'static {}

impl<T> AsyncConnWithInfo for T where T: AsyncConn + TlsInfoFactory {}

pin_project! {
    /// Note: the `is_proxy` member means *is plain text HTTP proxy*.
    /// This tells core whether the URI should be written in
    /// * origin-form (`GET /just/a/path HTTP/1.1`), when `proxy == None`, or
    /// * absolute-form (`GET http://foo.bar/and/a/path HTTP/1.1`), otherwise.
    pub struct Conn {
        tls_info: bool,
        proxy: Option<Intercept>,
        shared: Arc<crate::conn_info::ConnShared>,
        stream: SharedStream,
    }
}

/// UNTRA: поток соединения под замком. Пул держит слабую ссылку ([`IdleProbe`]) и проверяет
/// свободный сокет, только пока поток жив: закрытый поток не поднимается из слабой ссылки,
/// и номер сокета, доставшийся другому соединению, не читается. Замок берут ввод-вывод
/// соединения и проверка пула, оба — на время одного вызова.
pub(super) struct SharedStream(Arc<Mutex<Box<dyn AsyncConnWithInfo>>>);

impl From<Box<dyn AsyncConnWithInfo>> for SharedStream {
    #[inline]
    fn from(stream: Box<dyn AsyncConnWithInfo>) -> Self {
        SharedStream(Arc::new(Mutex::new(stream)))
    }
}

impl SharedStream {
    #[inline]
    fn with<R>(&self, f: impl FnOnce(Pin<&mut Box<dyn AsyncConnWithInfo>>) -> R) -> R {
        let mut stream = self.0.lock();
        f(Pin::new(&mut *stream))
    }
}

/// UNTRA: слабая ссылка пула на поток соединения (см. [`SharedStream`]).
#[derive(Clone)]
struct IdleProbe(Weak<Mutex<Box<dyn AsyncConnWithInfo>>>);

impl Debug for IdleProbe {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.pad("IdleProbe(..)")
    }
}

/// UNTRA: что показал сокет свободного соединения — `StreamSocket::IsConnected` и
/// `IsConnectedAndIdle` Chromium 157 (socket_posix.cc:264-299, tcp_socket_win.cc:680-730).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocketIdle {
    /// Соединение живо, данных нет (`recv(MSG_PEEK)` — EWOULDBLOCK).
    Idle,
    /// Соединение живо, но пришли данные: в сокете или непрочитанные в буферах TLS.
    Data,
    /// EOF или ошибка сокета; поток соединения уже закрыт.
    Closed,
    /// Сокет не проверяется (не TCP): решает только состояние соединения HTTP.
    Unknown,
}

/// UNTRA: неблокирующий `recv(MSG_PEEK)` одного байта прямо на сокете, мимо готовности
/// реактора: реактор мог ещё не узнать о байтах или EOF, которые уже лежат в ядре.
/// Как `SocketPosix::IsConnectedAndIdle` (socket_posix.cc:281-299, `HANDLE_EINTR`) и
/// `TCPSocketWin::IsConnectedAndIdle` (tcp_socket_win.cc:707-730): сокет неблокирующий,
/// нет данных — EWOULDBLOCK / WSAEWOULDBLOCK.
#[allow(dead_code)]
pub(crate) fn peek_idle(socket: socket2::SockRef<'_>) -> SocketIdle {
    let mut byte = [std::mem::MaybeUninit::<u8>::uninit(); 1];
    loop {
        match socket.peek(&mut byte) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Ok(0) => return SocketIdle::Closed,
            Ok(_) => return SocketIdle::Data,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return SocketIdle::Idle,
            Err(_) => return SocketIdle::Closed,
        }
    }
}

pin_project! {
    /// A wrapper around `SslStream` that adapts it for use as a generic async connection.
    ///
    /// This type enables unified handling of plain TCP and TLS-encrypted streams by providing
    /// implementations of `Connection`, `Read`, `Write`, and `TlsInfoFactory`.
    /// It is mainly used internally to abstract over different connection types.
    pub struct TlsConn<T> {
        #[pin]
        stream: SslStream<T>,
    }
}

/// Describes a type returned by a connector.
pub trait Connection {
    /// Return metadata describing the connection.
    fn connected(&self) -> Connected;

    /// UNTRA: состояние сокета свободного соединения (см. [`SocketIdle`]).
    fn idle_state(&self) -> SocketIdle {
        SocketIdle::Unknown
    }
}

/// Indicates the negotiated ALPN protocol.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Alpn {
    H2,
    None,
}

/// A pill that can be poisoned to indicate that a connection should not be reused.
#[derive(Clone)]
struct PoisonPill(Arc<AtomicBool>);

/// A boxed asynchronous connection with associated information.
#[derive(Debug)]
struct Extra(Box<dyn ExtraInner>);

/// Inner trait for extra connection information.
trait ExtraInner: Send + Sync + Debug {
    fn clone_box(&self) -> Box<dyn ExtraInner>;
    fn set(&self, res: &mut Extensions);
}

// This indirection allows the `Connected` to have a type-erased "extra" value,
// while that type still knows its inner extra type. This allows the correct
// TypeId to be used when inserting into `res.extensions_mut()`.
#[derive(Debug, Clone)]
struct ExtraEnvelope<T>(T);

/// Chains two `ExtraInner` implementations together, inserting both into
/// the extensions.
#[derive(Debug)]
struct ExtraChain<T>(Box<dyn ExtraInner>, T);

/// Information about an HTTP proxy identity.
#[derive(Debug, Default, Clone)]
struct ProxyIdentity {
    is_proxied: bool,
    headers: Option<HeaderMap>,
}

/// Extra information about the connected transport.
///
/// This can be used to inform recipients about things like if ALPN
/// was used, or if connected to an HTTP proxy.
#[derive(Debug, Clone)]
pub struct Connected {
    alpn: Alpn,
    proxy: Box<ProxyIdentity>,
    extra: Option<Extra>,
    poisoned: PoisonPill,
    shared: Option<Arc<crate::conn_info::ConnShared>>,
    idle: Option<IdleProbe>,
}

// ==== impl Conn ====

impl Connection for Conn {
    fn connected(&self) -> Connected {
        let mut connected = self
            .stream
            .with(|s| s.connected())
            .extra(crate::conn_info::ConnectionInfo(self.shared.clone()))
            .with_shared(self.shared.clone());
        connected.idle = Some(IdleProbe(Arc::downgrade(&self.stream.0)));

        if let Some(proxy) = &self.proxy {
            connected = connected.proxy(proxy.clone());
        }

        if self.tls_info {
            if let Some(tls_info) = self.stream.with(|s| s.tls_info()) {
                connected.extra(tls_info)
            } else {
                connected
            }
        } else {
            connected
        }
    }

    fn idle_state(&self) -> SocketIdle {
        self.stream.with(|s| s.idle_state())
    }
}

impl AsyncRead for Conn {
    #[inline]
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let this = self.project();
        let r = this.stream.with(|s| AsyncRead::poll_read(s, cx, buf));
        if let Poll::Ready(Ok(())) = &r {
            this.shared.on_read(buf.filled().len().saturating_sub(before));
        }
        r
    }
}

impl AsyncWrite for Conn {
    #[inline]
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context,
        buf: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        let this = self.project();
        let r = this.stream.with(|s| AsyncWrite::poll_write(s, cx, buf));
        if let Poll::Ready(Ok(n)) = &r {
            this.shared.on_write(*n);
        }
        r
    }

    #[inline]
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<Result<usize, io::Error>> {
        let this = self.project();
        let r = this.stream.with(|s| AsyncWrite::poll_write_vectored(s, cx, bufs));
        if let Poll::Ready(Ok(n)) = &r {
            this.shared.on_write(*n);
        }
        r
    }

    #[inline]
    fn is_write_vectored(&self) -> bool {
        self.stream.with(|s| s.is_write_vectored())
    }

    #[inline]
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Result<(), io::Error>> {
        self.stream.with(|s| AsyncWrite::poll_flush(s, cx))
    }

    #[inline]
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Result<(), io::Error>> {
        self.stream.with(|s| AsyncWrite::poll_shutdown(s, cx))
    }
}

// ===== impl TlsConn =====

impl<T> Connection for TlsConn<T>
where
    T: Connection,
{
    fn connected(&self) -> Connected {
        let connected = self.stream.get_ref().connected();
        if self
            .stream
            .ssl()
            .selected_alpn_protocol()
            .is_some_and(|alpn| AlpnProtocol::HTTP2.eq(alpn))
        {
            connected.negotiated_h2()
        } else {
            connected
        }
    }

    /// `SSLClientSocketImpl::IsConnectedAndIdle` (ssl_client_socket_impl.cc:456-475): сначала
    /// непрочитанное в буферах TLS, затем сокет под ним. `SSL_pending` видит только
    /// расшифрованное; неполную запись, уже вычитанную BoringSSL, проверка не замечает.
    fn idle_state(&self) -> SocketIdle {
        tls_idle_state(&self.stream)
    }
}

/// Непрочитанное в буферах TLS — данные пришли; иначе — сокет под TLS.
pub(crate) fn tls_idle_state<T: Connection>(stream: &SslStream<T>) -> SocketIdle {
    if stream.ssl().pending() > 0 {
        return match stream.get_ref().idle_state() {
            SocketIdle::Closed => SocketIdle::Closed,
            _ => SocketIdle::Data,
        };
    }
    stream.get_ref().idle_state()
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncRead for TlsConn<T> {
    #[inline]
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<tokio::io::Result<()>> {
        AsyncRead::poll_read(self.project().stream, cx, buf)
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TlsConn<T> {
    #[inline]
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context,
        buf: &[u8],
    ) -> Poll<Result<usize, tokio::io::Error>> {
        AsyncWrite::poll_write(self.project().stream, cx, buf)
    }

    #[inline]
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<Result<usize, io::Error>> {
        AsyncWrite::poll_write_vectored(self.project().stream, cx, bufs)
    }

    #[inline]
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    #[inline]
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Result<(), tokio::io::Error>> {
        AsyncWrite::poll_flush(self.project().stream, cx)
    }

    #[inline]
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Result<(), tokio::io::Error>> {
        AsyncWrite::poll_shutdown(self.project().stream, cx)
    }
}

impl<T> TlsInfoFactory for TlsConn<T>
where
    SslStream<T>: TlsInfoFactory,
{
    #[inline]
    fn tls_info(&self) -> Option<TlsInfo> {
        self.stream.tls_info()
    }
}

// ===== impl PoisonPill =====

impl fmt::Debug for PoisonPill {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        // print the address of the pill—this makes debugging issues much easier
        write!(
            f,
            "PoisonPill@{:p} {{ poisoned: {} }}",
            self.0,
            self.0.load(Ordering::Relaxed)
        )
    }
}

impl PoisonPill {
    /// Create a healthy (not poisoned) pill.
    #[inline]
    fn healthy() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
}

// ===== impl Connected =====

impl Connected {
    /// Create new `Connected` type with empty metadata.
    pub fn new() -> Connected {
        Connected {
            alpn: Alpn::None,
            proxy: Box::new(ProxyIdentity::default()),
            extra: None,
            poisoned: PoisonPill::healthy(),
            shared: None,
            idle: None,
        }
    }

    /// UNTRA: состояние сокета соединения для пула (см. [`SocketIdle`]); поток уже закрыт —
    /// [`SocketIdle::Closed`].
    pub(crate) fn idle_state(&self) -> SocketIdle {
        let Some(probe) = &self.idle else {
            return SocketIdle::Unknown;
        };
        match probe.0.upgrade() {
            Some(stream) => stream.lock().idle_state(),
            None => SocketIdle::Closed,
        }
    }

    /// Untra: общие сведения о соединении.
    pub(crate) fn shared(&self) -> Option<&Arc<crate::conn_info::ConnShared>> {
        self.shared.as_ref()
    }

    pub(crate) fn with_shared(mut self, shared: Arc<crate::conn_info::ConnShared>) -> Connected {
        self.shared = Some(shared);
        self
    }

    /// Set extra connection information to be set in the extensions of every `Response`.
    pub fn extra<T: Clone + Send + Sync + Debug + 'static>(mut self, extra: T) -> Connected {
        if let Some(prev) = self.extra {
            self.extra = Some(Extra(Box::new(ExtraChain(prev.0, extra))));
        } else {
            self.extra = Some(Extra(Box::new(ExtraEnvelope(extra))));
        }
        self
    }

    /// Copies the extra connection information into an `Extensions` map.
    #[inline]
    pub fn set_extras(&self, extensions: &mut Extensions) {
        if let Some(extra) = &self.extra {
            extra.set(extensions);
        }
    }

    /// Set that the proxy was used for this connected transport.
    pub fn proxy(mut self, proxy: Intercept) -> Connected {
        self.proxy.is_proxied = true;

        if let Some(headers) = proxy.custom_headers() {
            self.proxy.headers.replace(headers.clone());
        }

        self
    }

    /// Determines if the connected transport is to an HTTP proxy.
    #[inline]
    pub fn is_proxied(&self) -> bool {
        self.proxy.is_proxied
    }

    /// Get the custom proxy headers for the connected transport.
    #[inline]
    pub fn proxy_headers(&self) -> Option<&HeaderMap> {
        self.proxy.headers.as_ref()
    }

    /// Set that the connected transport negotiated HTTP/2 as its next protocol.
    #[inline]
    pub fn negotiated_h2(mut self) -> Connected {
        self.alpn = Alpn::H2;
        self
    }

    /// Determines if the connected transport negotiated HTTP/2 as its next protocol.
    #[inline]
    pub fn is_negotiated_h2(&self) -> bool {
        self.alpn == Alpn::H2
    }

    /// Determine if this connection is poisoned
    #[inline]
    pub fn poisoned(&self) -> bool {
        self.poisoned.0.load(Ordering::Relaxed)
    }

    /// Poison this connection
    ///
    /// A poisoned connection will not be reused for subsequent requests by the pool
    #[allow(unused)]
    #[inline]
    pub fn poison(&self) {
        self.poisoned.0.store(true, Ordering::Relaxed);
        debug!(
            "connection was poisoned. this connection will not be reused for subsequent requests"
        );
    }
}

// ===== impl Extra =====

impl Extra {
    #[inline]
    fn set(&self, res: &mut Extensions) {
        self.0.set(res);
    }
}

impl Clone for Extra {
    fn clone(&self) -> Extra {
        Extra(self.0.clone_box())
    }
}

// ===== impl ExtraEnvelope =====

impl<T> ExtraInner for ExtraEnvelope<T>
where
    T: Clone + Send + Sync + Debug + 'static,
{
    fn clone_box(&self) -> Box<dyn ExtraInner> {
        Box::new(self.clone())
    }

    fn set(&self, res: &mut Extensions) {
        res.insert(self.0.clone());
    }
}

// ===== impl ExtraChain =====

impl<T: Clone> Clone for ExtraChain<T> {
    fn clone(&self) -> Self {
        ExtraChain(self.0.clone_box(), self.1.clone())
    }
}

impl<T> ExtraInner for ExtraChain<T>
where
    T: Clone + Send + Sync + Debug + 'static,
{
    fn clone_box(&self) -> Box<dyn ExtraInner> {
        Box::new(self.clone())
    }

    fn set(&self, res: &mut Extensions) {
        self.0.set(res);
        res.insert(self.1.clone());
    }
}
