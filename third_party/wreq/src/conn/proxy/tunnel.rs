// Untra: запрос CONNECT и авторизация туннеля по Chromium 157
// (Copyright 2012 The Chromium Authors, BSD-style license):
// net/http/proxy_client_socket.cc (`BuildTunnelRequest`),
// net/http/http_proxy_client_socket.cc (`DoProcessResponseCode`,
// `PrepareForAuthRestart`, `DidDrainBodyForAuthRestart`),
// net/http/http_proxy_connect_job.cc (`DoRestartWithAuthComplete`),
// net/http/http_response_headers.cc (`IsKeepAlive`).

use std::{
    future::poll_fn,
    marker::{PhantomData, Unpin},
    pin::Pin,
    task::{self, Poll},
};

use bytes::{Buf, BytesMut};
use http::{HeaderMap, HeaderValue, Uri};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tower::{BoxError, Service};

use super::Tunneling;
use crate::{ext::UriExt, proxy::TunnelAuth};

/// Tunnel Proxy via HTTP CONNECT
///
/// This is a connector that can be used by the `Client`. It wraps
/// another connector, and after getting an underlying connection, it creates
/// an HTTP CONNECT tunnel over it.
#[derive(Debug)]
pub struct TunnelConnector<C> {
    auth: Option<HeaderValue>,
    extra: Option<HeaderMap>,
    user_agent: Option<HeaderValue>,
    state: TunnelAuth,
    inner: C,
    proxy_dst: Uri,
}

#[derive(Debug)]
pub enum TunnelError {
    /// TCP or TLS to the proxy failed (`ERR_PROXY_CONNECTION_FAILED`).
    ConnectFailed(BoxError),
    Io(std::io::Error),
    MissingHost,
    /// 407 with a `Basic` challenge, and no (more) credentials to try.
    ProxyAuthRequired,
    /// 407 without a challenge we support (`ERR_PROXY_AUTH_UNSUPPORTED`).
    ProxyAuthUnsupported,
    /// Closed before any byte of the response on a fresh connection
    /// (`ERR_EMPTY_RESPONSE`, http_stream_parser.cc:856-865).
    TunnelEmptyResponse,
    /// Closed before any byte of the response on a reused connection
    /// (`ERR_CONNECTION_CLOSED`, http_stream_parser.cc:851-866).
    TunnelConnectionClosed,
    /// Closed in the middle of the response headers; the CONNECT URL is
    /// `https://` (`ERR_RESPONSE_HEADERS_TRUNCATED`, http_stream_parser.cc:882-885).
    TunnelHeadersTruncated,
    /// Not 200, not HTTP/1.x, or data after a 200 (`ERR_TUNNEL_CONNECTION_FAILED`).
    TunnelUnsuccessful,
    /// Response headers did not end within 256 KiB (`ERR_RESPONSE_HEADERS_TOO_BIG`,
    /// http_stream_parser.cc:947-950, `kMaxHeaderBufSize`, http_stream_parser.h:169).
    TunnelHeadersTooBig,
}

impl<C> TunnelConnector<C> {
    /// Create a new tunnel connector.
    ///
    /// This wraps an underlying connector, and stores the address of a
    /// tunneling proxy server.
    ///
    /// A `TunnelConnector` can then be called with any destination. The `proxy_dst` passed to
    /// `call` will not be used to create the underlying connection, but will
    /// be used in an HTTP CONNECT request sent to the proxy destination.
    pub fn new(proxy_dst: Uri, connector: C) -> Self {
        Self {
            auth: None,
            extra: None,
            user_agent: None,
            state: TunnelAuth::default(),
            inner: connector,
            proxy_dst,
        }
    }

    /// `Proxy-Authorization` value, sent after the proxy asks for `Basic`
    /// (or right away once it has, `state`).
    pub fn with_auth(mut self, mut auth: HeaderValue) -> Self {
        // just in case the user forgot
        auth.set_sensitive(true);
        self.auth = Some(auth);
        self
    }

    /// Add extra headers to be sent with the CONNECT request (after the
    /// Chrome set).
    pub fn with_headers(mut self, headers: HeaderMap) -> Self {
        match self.extra {
            Some(ref mut extra) => extra.extend(headers),
            None => self.extra = Some(headers),
        }
        self
    }

    /// Untra: `User-Agent` of the CONNECT request.
    pub(crate) fn with_user_agent(mut self, ua: HeaderValue) -> Self {
        self.user_agent = Some(ua);
        self
    }

    /// Untra: auth state shared by every connection to this proxy.
    pub(crate) fn with_state(mut self, state: TunnelAuth) -> Self {
        self.state = state;
        self
    }
}

impl<C> Service<Uri> for TunnelConnector<C>
where
    C: Service<Uri> + Clone + Send + 'static,
    C::Future: Send + 'static,
    C::Response: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    C::Error: Into<BoxError>,
{
    type Response = C::Response;
    type Error = TunnelError;
    type Future = Tunneling<C::Future, C::Response, Self::Error>;

    #[inline]
    fn poll_ready(&mut self, cx: &mut task::Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner
            .poll_ready(cx)
            .map_err(Into::into)
            .map_err(TunnelError::ConnectFailed)
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let connecting = self.inner.call(self.proxy_dst.clone());
        let inner = self.inner.clone();
        let proxy_dst = self.proxy_dst.clone();
        let req = Request {
            auth: self.auth.clone(),
            extra: self.extra.clone(),
            user_agent: self.user_agent.clone(),
        };
        let state = self.state.clone();

        Tunneling {
            fut: Box::pin(async move {
                let host = dst.host().ok_or(TunnelError::MissingHost)?;
                let port = dst.port_or_default();
                let conn = connecting
                    .await
                    .map_err(Into::into)
                    .map_err(TunnelError::ConnectFailed)?;
                establish(conn, inner, proxy_dst, host, port, &req, &state).await
            }),
            _marker: PhantomData,
        }
    }
}

struct Request {
    auth: Option<HeaderValue>,
    extra: Option<HeaderMap>,
    user_agent: Option<HeaderValue>,
}

/// Ответ прокси на CONNECT.
enum Reply {
    Established,
    /// 407: есть ли вызов `Basic`; можно ли послать повтор по этому же
    /// соединению (`PrepareForAuthRestart`).
    Challenge { basic: bool, reusable: bool },
}

async fn reconnect<C>(inner: &mut C, proxy_dst: &Uri) -> Result<C::Response, TunnelError>
where
    C: Service<Uri>,
    C::Error: Into<BoxError>,
{
    poll_fn(|cx| inner.poll_ready(cx))
        .await
        .map_err(Into::into)
        .map_err(TunnelError::ConnectFailed)?;
    inner
        .call(proxy_dst.clone())
        .await
        .map_err(Into::into)
        .map_err(TunnelError::ConnectFailed)
}

/// `HttpProxyConnectJob` над одним прокси: CONNECT, при 407 с `Basic` —
/// повтор с учётными данными (по тому же соединению, если можно, иначе по
/// новому), закрытое при повторе соединение — ещё одна попытка
/// (`has_restarted_`).
async fn establish<C>(
    mut conn: C::Response,
    mut inner: C,
    proxy_dst: Uri,
    host: &str,
    port: u16,
    req: &Request,
    state: &TunnelAuth,
) -> Result<C::Response, TunnelError>
where
    C: Service<Uri>,
    C::Response: AsyncRead + AsyncWrite + Unpin,
    C::Error: Into<BoxError>,
{
    let mut reused = false;
    let mut restarted = false;
    loop {
        let auth = req.auth.as_ref().filter(|_| state.preemptive());
        let head = tunnel_request(host, port, req.user_agent.as_ref(), auth, req.extra.as_ref());
        // `HttpProxyConnectJob::DoHttpProxyConnect`: таймер сбрасывается на 30 с
        // (http_proxy_connect_job.cc:64-66, :625-628) только на обмен с прокси.
        let reply = exchange_bounded(&mut conn, &head, reused).await;
        match reply {
            Ok(Reply::Established) => return Ok(conn),
            Ok(Reply::Challenge { basic, reusable }) => {
                if !basic {
                    return Err(TunnelError::ProxyAuthUnsupported);
                }
                if auth.is_some() {
                    // Отвергнутые данные убираются из кэша
                    // (`InvalidateRejectedAuthFromCache`), других нет.
                    state.set_preemptive(false);
                    return Err(TunnelError::ProxyAuthRequired);
                }
                if req.auth.is_none() {
                    return Err(TunnelError::ProxyAuthRequired);
                }
                state.set_preemptive(true);
                if reusable {
                    reused = true;
                } else {
                    conn = reconnect(&mut inner, &proxy_dst).await?;
                    reused = false;
                }
            }
            Err(e) if reused && !restarted && closed(&e) => {
                restarted = true;
                reused = false;
                conn = reconnect(&mut inner, &proxy_dst).await?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// `ERR_CONNECTION_CLOSED`/`RESET`/`ABORTED`/`SOCKET_NOT_CONNECTED`
/// (http_proxy_connect_job.cc:837-866); на свежем соединении закрытие без
/// ответа — `ERR_EMPTY_RESPONSE`, оно сюда не попадает.
fn closed(e: &TunnelError) -> bool {
    match e {
        TunnelError::TunnelConnectionClosed => true,
        TunnelError::Io(e) => matches!(
            SocketError::from_io(e),
            Some(SocketError::Reset | SocketError::Aborted | SocketError::NotConnected)
        ),
        _ => false,
    }
}

/// Untra: ошибка сокета Chrome для ошибки ввода-вывода
/// (`MapSystemError`, net/base/net_errors_posix.cc:37-40 и далее).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocketError {
    /// `ECONNRESET`, `EPIPE` — `ERR_CONNECTION_RESET`.
    Reset,
    /// `ECONNABORTED` — `ERR_CONNECTION_ABORTED`.
    Aborted,
    /// `ENOTCONN` — `ERR_SOCKET_NOT_CONNECTED`.
    NotConnected,
}

impl SocketError {
    pub(crate) fn from_io(e: &std::io::Error) -> Option<SocketError> {
        use std::io::ErrorKind::*;
        match e.kind() {
            ConnectionReset | BrokenPipe => Some(SocketError::Reset),
            ConnectionAborted => Some(SocketError::Aborted),
            NotConnected => Some(SocketError::NotConnected),
            _ => None,
        }
    }
}

/// `ProxyClientSocket::BuildTunnelRequest` и `HttpRequestHeaders::ToString`:
/// строка запроса, `Host`, `Proxy-Connection: keep-alive`, `User-Agent` (если
/// не пуст), затем дополнительные заголовки (`Proxy-Authorization`).
fn tunnel_request(
    host: &str,
    port: u16,
    user_agent: Option<&HeaderValue>,
    auth: Option<&HeaderValue>,
    extra: Option<&HeaderMap>,
) -> Vec<u8> {
    // `HostPortPair::ToString`: IPv6 в скобках (у `Uri::host` они уже есть).
    let mut buf = format!(
        "CONNECT {host}:{port} HTTP/1.1\r\n\
         Host: {host}:{port}\r\n\
         Proxy-Connection: keep-alive\r\n"
    )
    .into_bytes();
    let mut line = |name: &[u8], value: &[u8]| {
        buf.extend_from_slice(name);
        buf.extend_from_slice(b": ");
        buf.extend_from_slice(value);
        buf.extend_from_slice(b"\r\n");
    };
    if let Some(ua) = user_agent.filter(|v| !v.is_empty()) {
        line(b"User-Agent", ua.as_bytes());
    }
    if let Some(auth) = auth {
        line(b"Proxy-Authorization", auth.as_bytes());
    }
    if let Some(extra) = extra {
        for (name, value) in extra {
            let n = name.as_str();
            if ["host", "proxy-connection", "user-agent", "proxy-authorization"].contains(&n) {
                continue;
            }
            line(n.as_bytes(), value.as_bytes());
        }
    }
    buf.extend_from_slice(b"\r\n");
    buf
}

/// `kHttpProxyConnectJobTunnelTimeout` (десктоп).
const PROXY_TUNNEL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// `HttpStreamParser::kMaxHeaderBufSize` = 4 КиБ * 64.
const MAX_HEADER_BUF_SIZE: usize = 4 * 1024 * 64;

/// [`exchange`] не дольше `PROXY_TUNNEL_TIMEOUT`.
async fn exchange_bounded<T>(conn: &mut T, head: &[u8], reused: bool) -> Result<Reply, TunnelError>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    match tokio::time::timeout(PROXY_TUNNEL_TIMEOUT, exchange(conn, head, reused)).await {
        Ok(r) => r,
        Err(_) => Err(TunnelError::Io(std::io::ErrorKind::TimedOut.into())),
    }
}

/// Запрос и ответ CONNECT (`HttpProxyClientSocket::DoLoop`). `reused` —
/// повтор после 407 по тому же соединению (`is_reused_`).
async fn exchange<T>(conn: &mut T, head: &[u8], reused: bool) -> Result<Reply, TunnelError>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    conn.write_all(head).await.map_err(TunnelError::Io)?;
    conn.flush().await.map_err(TunnelError::Io)?;

    let mut buf = BytesMut::with_capacity(8192);
    loop {
        // `HttpStreamParser::HandleReadHeaderResult`: 0 байт — закрыто (TLS
        // без close_notify — тоже 0, как ssl_client_socket_impl.cc:1373-1378).
        if conn.read_buf(&mut buf).await.map_err(TunnelError::Io)? == 0 {
            return Err(if !buf.is_empty() {
                TunnelError::TunnelHeadersTruncated
            } else if reused {
                TunnelError::TunnelConnectionClosed
            } else {
                TunnelError::TunnelEmptyResponse
            });
        }
        // Chrome не ограничивает число заголовков, только размер: 256 КиБ
        // (`kMaxHeaderBufSize`, http_stream_parser.h:169); массив httparse растёт.
        let mut headers = vec![httparse::EMPTY_HEADER; 64];
        while matches!(
            httparse::Response::new(&mut headers).parse(&buf),
            Err(httparse::Error::TooManyHeaders)
        ) {
            let len = headers.len() * 2;
            headers.resize(len, httparse::EMPTY_HEADER);
        }
        let mut res = httparse::Response::new(&mut headers);
        // Не HTTP/1.x (у Chrome — разбор как HTTP/0.9 и версия ниже 1.0):
        // `ERR_TUNNEL_CONNECTION_FAILED`.
        let end = match res.parse(&buf) {
            Ok(httparse::Status::Partial) => {
                // http_stream_parser.cc:947-950: ERR_RESPONSE_HEADERS_TOO_BIG.
                if buf.len() >= MAX_HEADER_BUF_SIZE {
                    return Err(TunnelError::TunnelHeadersTooBig);
                }
                continue;
            }
            Ok(httparse::Status::Complete(end)) => end,
            Err(_) => return Err(TunnelError::TunnelUnsuccessful),
        };
        return match res.code {
            // Данные после заголовков 200 — `ERR_TUNNEL_CONNECTION_FAILED`.
            Some(200) if end == buf.len() => Ok(Reply::Established),
            Some(407) => {
                let basic = res.headers.iter().any(|h| {
                    h.name.eq_ignore_ascii_case("proxy-authenticate") && is_basic(h.value)
                });
                let keep_alive = keep_alive(res.version, res.headers);
                let body = body_length(res.headers);
                buf.advance(end);
                let reusable = match (keep_alive, body) {
                    (true, Some(body)) => drain(conn, &mut buf, body).await,
                    _ => false,
                };
                Ok(Reply::Challenge { basic, reusable })
            }
            _ => Err(TunnelError::TunnelUnsuccessful),
        };
    }
}

/// Схема вызова — `Basic` (`HttpAuthChallengeTokenizer`: схема до пробела).
fn is_basic(v: &[u8]) -> bool {
    let v = v.trim_ascii_start();
    let scheme = v.split(|b| *b == b' ' || *b == b'\t').next().unwrap_or(v);
    scheme.eq_ignore_ascii_case(b"basic")
}

/// `HttpResponseHeaders::IsKeepAlive`.
fn keep_alive(version: Option<u8>, headers: &[httparse::Header<'_>]) -> bool {
    for name in ["connection", "proxy-connection"] {
        for h in headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name)) {
            for token in h.value.split(|b| *b == b',') {
                let token = token.trim_ascii();
                if token.eq_ignore_ascii_case(b"keep-alive") {
                    return true;
                }
                if token.eq_ignore_ascii_case(b"close") {
                    return false;
                }
            }
        }
    }
    version != Some(0)
}

enum Body {
    Length(u64),
    Chunked,
}

/// `HttpStreamParser::CanFindEndOfResponse`: длина или `chunked`; иначе
/// тело до закрытия, и соединение не годится для повтора.
fn body_length(headers: &[httparse::Header<'_>]) -> Option<Body> {
    let te = headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
        .flat_map(|h| h.value.split(|b| *b == b','))
        .map(<[u8]>::trim_ascii)
        .next_back();
    if te.is_some_and(|t| t.eq_ignore_ascii_case(b"chunked")) {
        return Some(Body::Chunked);
    }
    if te.is_some() {
        return None;
    }
    let mut lengths = headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("content-length"))
        .map(|h| std::str::from_utf8(h.value).ok()?.trim().parse::<u64>().ok());
    match lengths.next() {
        None => None,
        Some(first) => first.filter(|n| lengths.all(|l| l == Some(*n))).map(Body::Length),
    }
}

/// Дочитать тело 407 и проверить, что соединение свободно
/// (`DoDrainBody`, `IsConnectedAndIdle`).
async fn drain<T>(conn: &mut T, buf: &mut BytesMut, body: Body) -> bool
where
    T: AsyncRead + Unpin,
{
    let ok = match body {
        Body::Length(n) => skip(conn, buf, n).await,
        Body::Chunked => drain_chunked(conn, buf).await,
    };
    ok && buf.is_empty() && idle(conn).await
}

async fn fill<T: AsyncRead + Unpin>(conn: &mut T, buf: &mut BytesMut) -> bool {
    matches!(conn.read_buf(buf).await, Ok(n) if n > 0)
}

async fn skip<T: AsyncRead + Unpin>(conn: &mut T, buf: &mut BytesMut, mut n: u64) -> bool {
    loop {
        let take = n.min(buf.len() as u64) as usize;
        buf.advance(take);
        n -= take as u64;
        if n == 0 {
            return true;
        }
        if !fill(conn, buf).await {
            return false;
        }
    }
}

async fn line<T: AsyncRead + Unpin>(conn: &mut T, buf: &mut BytesMut) -> Option<Vec<u8>> {
    loop {
        if let Some(i) = buf.windows(2).position(|w| w == b"\r\n") {
            let l = buf.split_to(i + 2);
            return Some(l[..i].to_vec());
        }
        if buf.len() > 8192 || !fill(conn, buf).await {
            return None;
        }
    }
}

async fn drain_chunked<T: AsyncRead + Unpin>(conn: &mut T, buf: &mut BytesMut) -> bool {
    loop {
        let Some(size) = line(conn, buf).await else { return false };
        let size = size.split(|b| *b == b';').next().unwrap_or(&size).trim_ascii();
        let Some(size) = std::str::from_utf8(size).ok().and_then(|s| u64::from_str_radix(s, 16).ok()) else {
            return false;
        };
        if size == 0 {
            // Трейлеры до пустой строки.
            loop {
                match line(conn, buf).await {
                    Some(l) if l.is_empty() => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
        }
        if !skip(conn, buf, size + 2).await {
            return false;
        }
    }
}

/// Нечего читать и не закрыто: чтение без ожидания не готово.
async fn idle<T: AsyncRead + Unpin>(conn: &mut T) -> bool {
    let mut byte = [0u8; 1];
    poll_fn(|cx| {
        let mut rb = ReadBuf::new(&mut byte);
        Poll::Ready(Pin::new(&mut *conn).poll_read(cx, &mut rb).is_pending())
    })
    .await
}

impl std::fmt::Display for TunnelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tunnel error: ")?;

        f.write_str(match self {
            TunnelError::MissingHost => "missing destination host",
            TunnelError::ProxyAuthRequired => "proxy authorization required",
            TunnelError::ProxyAuthUnsupported => "proxy authentication scheme not supported",
            TunnelError::TunnelEmptyResponse => "empty response from proxy",
            TunnelError::TunnelConnectionClosed => "proxy closed the reused connection",
            TunnelError::TunnelHeadersTruncated => "response headers truncated",
            TunnelError::TunnelUnsuccessful => "unsuccessful",
            TunnelError::TunnelHeadersTooBig => "response headers too big",
            TunnelError::ConnectFailed(_) => "failed to create underlying connection",
            TunnelError::Io(_) => "io error establishing tunnel",
        })
    }
}

impl std::error::Error for TunnelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TunnelError::Io(e) => Some(e),
            TunnelError::ConnectFailed(e) => Some(&**e),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_matches_build_tunnel_request() {
        let ua = HeaderValue::from_static("UA/1");
        let auth = HeaderValue::from_static("Basic dXNlcjpwYXNz");
        assert_eq!(
            tunnel_request("example.com", 443, Some(&ua), Some(&auth), None),
            b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\
              Proxy-Connection: keep-alive\r\nUser-Agent: UA/1\r\n\
              Proxy-Authorization: Basic dXNlcjpwYXNz\r\n\r\n"
                .to_vec()
        );
        assert_eq!(
            tunnel_request("[::1]", 8443, None, None, None),
            b"CONNECT [::1]:8443 HTTP/1.1\r\nHost: [::1]:8443\r\nProxy-Connection: keep-alive\r\n\r\n"
                .to_vec()
        );
    }

    /// Сервер-прокси на `duplex`: читает запрос CONNECT, отвечает `reply`.
    async fn run(reply: Vec<u8>) -> Result<Reply, TunnelError> {
        let (mut client, mut server) = tokio::io::duplex(1 << 20);
        let srv = async move {
            let mut buf = [0u8; 1024];
            let _ = server.read(&mut buf).await;
            let _ = server.write_all(&reply).await;
            let _ = server.flush().await;
            server
        };
        let head = tunnel_request("example.com", 443, None, None, None);
        let (r, _server) = tokio::join!(exchange(&mut client, &head, false), srv);
        r
    }

    // http_stream_parser.cc: число заголовков не ограничено, только размер буфера.
    #[tokio::test]
    async fn many_headers_in_200_are_accepted() {
        let mut reply = b"HTTP/1.1 200 Connection established\r\n".to_vec();
        for i in 0..200 {
            reply.extend_from_slice(format!("X-H{i}: v\r\n").as_bytes());
        }
        reply.extend_from_slice(b"\r\n");
        assert!(matches!(run(reply).await, Ok(Reply::Established)));
    }

    #[tokio::test]
    async fn many_headers_in_407_are_accepted() {
        let mut reply = b"HTTP/1.1 407 Proxy Authentication Required\r\n".to_vec();
        for i in 0..300 {
            reply.extend_from_slice(format!("X-H{i}: v\r\n").as_bytes());
        }
        reply.extend_from_slice(
            b"Proxy-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\n\r\n",
        );
        match run(reply).await {
            Ok(Reply::Challenge { basic: true, .. }) => {}
            other => panic!("{:?}", other.map(|_| ()).err()),
        }
    }

    // http_stream_parser.cc:947-950: заголовки без конца дольше 256 КиБ.
    #[tokio::test]
    async fn headers_over_256k_are_too_big() {
        let mut reply = b"HTTP/1.1 200 OK\r\n".to_vec();
        while reply.len() < MAX_HEADER_BUF_SIZE + 4096 {
            reply.extend_from_slice(b"X-Filler: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n");
        }
        assert!(matches!(run(reply).await, Err(TunnelError::TunnelHeadersTooBig)));
    }

    // http_proxy_connect_job.cc:64-66: ответ CONNECT не позже 30 с.
    #[tokio::test(start_paused = true)]
    async fn silent_proxy_times_out_after_30s() {
        let (client, _server) = tokio::io::duplex(1024);
        let started = tokio::time::Instant::now();
        let mut client = client;
        let head = tunnel_request("example.com", 443, None, None, None);
        let r = exchange_bounded(&mut client, &head, false).await;
        assert!(matches!(r, Err(TunnelError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut));
        assert_eq!(started.elapsed(), PROXY_TUNNEL_TIMEOUT);
    }
}
