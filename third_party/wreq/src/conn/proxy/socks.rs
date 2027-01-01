use std::{
    borrow::Cow,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use http::Uri;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_socks::{
    TargetAddr,
    tcp::{Socks4Stream, Socks5Stream},
};
use tower::Service;

use super::Tunneling;
use crate::{
    dns::{DnsResolver, GaiResolver, Name, resolve},
    error::BoxError,
    ext::UriExt,
};

/// `kSOCKSConnectJobTimeout` (socks_connect_job.cc:24). Chromium arms it only after
/// the transport to the proxy is up (`ResetTimer`, socks_connect_job.cc:169); the
/// transport itself is a nested `TcpConnectJob` with its own 4 minutes.
const SOCKS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

async fn handshake_with_timeout<T, F>(handshake: F) -> Result<T, SocksError>
where
    F: std::future::Future<Output = Result<T, SocksError>>,
{
    match tokio::time::timeout(SOCKS_HANDSHAKE_TIMEOUT, handshake).await {
        Ok(result) => result,
        Err(_) => Err(SocksError::HandshakeTimeout),
    }
}

#[derive(Debug)]
pub enum SocksError {
    ConnectFailed(BoxError),
    DnsResolveFailure(BoxError),
    Socks(tokio_socks::Error),
    Io(std::io::Error),
    Utf8(std::str::Utf8Error),
    /// The proxy did not finish the handshake in [`SOCKS_HANDSHAKE_TIMEOUT`].
    HandshakeTimeout,
    DnsFailure,
    MissingHost,
}

impl std::fmt::Display for SocksError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SOCKS error: ")?;

        // Untra: причина — в `source()`, текст её не повторяет.
        f.write_str(match self {
            Self::ConnectFailed(_) => "failed to create underlying connection",
            Self::Socks(_) => "error during SOCKS handshake",
            Self::Io(_) => "io error during SOCKS handshake",
            Self::Utf8(_) => "invalid UTF-8 during SOCKS authentication",
            Self::DnsResolveFailure(_) => "failed to resolve DNS for SOCKS target",
            Self::HandshakeTimeout => "handshake timeout",
            Self::DnsFailure => "could not resolve to acceptable address type",
            Self::MissingHost => "missing destination host",
        })
    }
}

// Untra: причина доступна по цепочке (запрет адреса из распознавателя,
// ошибка соединения с прокси), а не только в тексте.
impl std::error::Error for SocksError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ConnectFailed(e) | Self::DnsResolveFailure(e) => Some(&**e),
            Self::Socks(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::Utf8(e) => Some(e),
            Self::HandshakeTimeout => Some(&crate::error::TimedOut),
            Self::DnsFailure | Self::MissingHost => None,
        }
    }
}

impl From<std::io::Error> for SocksError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<std::str::Utf8Error> for SocksError {
    fn from(err: std::str::Utf8Error) -> Self {
        Self::Utf8(err)
    }
}

impl From<tokio_socks::Error> for SocksError {
    fn from(err: tokio_socks::Error) -> Self {
        Self::Socks(err)
    }
}

/// Represents the SOCKS protocol version.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Version {
    V4,
    V5,
}

/// Represents the DNS resolution strategy for SOCKS connections.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum DnsResolve {
    Local,
    Remote,
}

/// A connector that establishes connections through a SOCKS proxy.
pub struct SocksConnector<C, R = GaiResolver> {
    inner: C,
    resolver: R,
    proxy_dst: Uri,
    auth: Option<(Bytes, Bytes)>,
    version: Version,
    dns_resolve: DnsResolve,
}

impl<C, R> SocksConnector<C, R>
where
    R: DnsResolver + Clone,
{
    /// Create a new [`SocksConnector`].
    pub fn new(proxy_dst: Uri, inner: C, resolver: R) -> Self {
        SocksConnector {
            inner,
            resolver,
            proxy_dst,
            version: Version::V5,
            dns_resolve: DnsResolve::Local,
            auth: None,
        }
    }

    /// Sets the authentication credentials for the SOCKS proxy connection.
    #[inline]
    pub fn set_auth(&mut self, auth: Option<(Bytes, Bytes)>) {
        self.auth = auth;
    }

    /// Sets whether to use the SOCKS5 protocol for the proxy connection.
    #[inline]
    pub fn set_version(&mut self, version: Version) {
        self.version = version;
    }

    /// Sets whether to resolve DNS locally or let the proxy handle DNS resolution.
    #[inline]
    pub fn set_dns_mode(&mut self, dns_resolve: DnsResolve) {
        self.dns_resolve = dns_resolve;
    }
}

impl<C, R> Service<Uri> for SocksConnector<C, R>
where
    C: Service<Uri>,
    C::Future: Send + 'static,
    C::Response: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    C::Error: Into<BoxError>,
    R: DnsResolver + Clone + Send + 'static,
    R::Future: Send + 'static,
{
    type Response = C::Response;
    type Error = SocksError;
    type Future = Tunneling<C::Future, C::Response, Self::Error>;

    #[inline]
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner
            .poll_ready(cx)
            .map_err(Into::into)
            .map_err(SocksError::ConnectFailed)
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let connecting = self.inner.call(self.proxy_dst.clone());

        let version = self.version;
        let dns_resolve = self.dns_resolve;
        let auth = self.auth.clone();
        let mut resolver = self.resolver.clone();

        let fut = async move {
            let host = dst.host().ok_or(SocksError::MissingHost)?;
            let host = crate::util::strip_ipv6_brackets(host);
            let port = dst.port_or_default();

            // Attempt to tcp connect to the proxy server.
            // This will return a `tokio::net::TcpStream` if successful.
            let socket = connecting
                .await
                .map_err(Into::into)
                .map_err(SocksError::ConnectFailed)?;

            handshake_with_timeout(async move {
                // Resolve the target address using the provided resolver.
                let target_addr = match dns_resolve {
                    DnsResolve::Local => {
                        let mut socket_addr = resolve(&mut resolver, Name::new(host.into()))
                            .await
                            .map(|mut s| s.next())
                            .transpose()
                            .ok_or(SocksError::DnsFailure)?
                            .map_err(Into::into)
                            .map_err(SocksError::DnsResolveFailure)?;
                        socket_addr.set_port(port);
                        TargetAddr::Ip(socket_addr)
                    }
                    DnsResolve::Remote => TargetAddr::Domain(Cow::Borrowed(host), port),
                };

                match version {
                    Version::V4 => {
                        // For SOCKS4, we connect directly to the target address.
                        let stream = Socks4Stream::connect_with_socket(socket, target_addr).await?;
                        Ok(stream.into_inner())
                    }
                    Version::V5 => {
                        // For SOCKS5, we need to handle authentication if provided.
                        // The `auth` is an optional tuple of (username, password).
                        let stream = match auth {
                            Some((username, password)) => {
                                let username = std::str::from_utf8(&username)?;
                                let password = std::str::from_utf8(&password)?;
                                Socks5Stream::connect_with_password_and_socket(
                                    socket,
                                    target_addr,
                                    username,
                                    password,
                                )
                                .await?
                            }
                            None => Socks5Stream::connect_with_socket(socket, target_addr).await?,
                        };
                        Ok(stream.into_inner())
                    }
                }
            })
            .await
        };

        Tunneling {
            fut: Box::pin(fut),
            _marker: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io, time::Duration};

    use http::Uri;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
    use tower::Service;

    use super::{DnsResolve, SocksConnector, SocksError, Version};
    use crate::dns::GaiResolver;

    fn proxy() -> Uri {
        "socks5://127.0.0.1:1080".parse().unwrap()
    }

    /// Transport that comes up after `delay`; the far end is returned for the test to drive.
    fn transport(
        delay: Duration,
        far: tokio::sync::oneshot::Sender<DuplexStream>,
    ) -> impl Service<
        Uri,
        Response = DuplexStream,
        Error = io::Error,
        Future = impl std::future::Future<Output = Result<DuplexStream, io::Error>> + Send + 'static,
    > {
        let mut far = Some(far);
        tower::service_fn(move |_uri: Uri| {
            let far = far.take().unwrap();
            async move {
                tokio::time::sleep(delay).await;
                let (near, other) = tokio::io::duplex(1024);
                let _ = far.send(other);
                Ok::<_, io::Error>(near)
            }
        })
    }

    fn connector(
        delay: Duration,
        far: tokio::sync::oneshot::Sender<DuplexStream>,
    ) -> SocksConnector<impl Service<Uri, Response = DuplexStream, Error = io::Error, Future = impl std::future::Future<Output = Result<DuplexStream, io::Error>> + Send + 'static>, GaiResolver>
    {
        let mut socks = SocksConnector::new(proxy(), transport(delay, far), GaiResolver::new());
        socks.set_version(Version::V5);
        socks.set_dns_mode(DnsResolve::Remote);
        socks
    }

    /// SOCKS5 without authentication: accepts the greeting and the CONNECT request.
    async fn answer_socks5(mut far: DuplexStream) {
        let mut greeting = [0u8; 3];
        far.read_exact(&mut greeting).await.unwrap();
        far.write_all(&[5, 0]).await.unwrap();
        let mut request = [0u8; 4 + 1 + 14 + 2];
        far.read_exact(&mut request).await.unwrap();
        far.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
        // Keep the stream alive until the client has read the reply.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    /// A proxy that accepts the connection and never answers: 30 s after the transport.
    #[tokio::test(start_paused = true)]
    async fn silent_socks_handshake_times_out_after_30_seconds() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut socks = connector(Duration::from_secs(1), tx);
        let started = tokio::time::Instant::now();
        let err = socks
            .call("http://target.example/".parse().unwrap())
            .await
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(err, SocksError::HandshakeTimeout), "{err:?}");
        // `ERR_TIMED_OUT`, not `ERR_SOCKS_CONNECTION_FAILED` (connect_job.cc:244).
        let err = crate::Error::request(err);
        assert!(err.is_timeout());
        assert!(err.proxy_failure().is_none());
        assert_eq!(started.elapsed(), Duration::from_secs(1 + 30));
        drop(rx.await.unwrap());
    }

    /// The 30 s do not run while the transport to the proxy is still being set up.
    #[tokio::test(start_paused = true)]
    async fn slow_transport_is_not_cut_by_the_handshake_timeout() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut socks = connector(Duration::from_secs(100), tx);
        tokio::spawn(async move { answer_socks5(rx.await.unwrap()).await });
        let started = tokio::time::Instant::now();
        socks
            .call("http://target.example/".parse().unwrap())
            .await
            .map(|_| ())
            .unwrap();
        assert_eq!(started.elapsed(), Duration::from_secs(100));
    }
}
