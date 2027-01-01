use std::{
    fmt::Debug,
    sync::Arc,
    time::Instant,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use btls::x509::{X509StoreContext, X509VerifyError};
use http::{Uri, uri::Scheme};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_btls::SslStream;
use tower::{BoxError, Service};

use super::{EstablishedConn, HttpsConnector, MaybeHttpsStream};
use crate::{
    conn_info::ConnShared,
    conn::{Connection, descriptor::ConnectionDescriptor},
    ext::UriExt,
};

/// Untra: the handshake failed because the peer certificate did not verify
/// (`SSL_R_CERTIFICATE_VERIFY_FAILED`: chain, validity or name), Chrome's
/// `IsCertificateError`. Shows as the wrapped error.
#[derive(Debug)]
pub(crate) struct CertificateError {
    error: btls::ssl::Error,
    /// The certificate is for another name.
    pub(crate) name_mismatch: Option<CertificateNameMismatch>,
}

/// Untra: the peer certificate does not cover the host of the request, see
/// [`crate::Error::certificate_name_mismatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateNameMismatch {
    /// The same chain passes every other check (trust, validity, purpose).
    pub only_error: bool,
    /// DNS names of the certificate's `subjectAltName`, as written there.
    pub dns_names: Vec<String>,
}

impl CertificateNameMismatch {
    /// The connection stays refused; this only tells why. BoringSSL checks the
    /// name before dates and signatures and stops there, so the same chain is
    /// verified again against the same store without a name.
    fn of(ssl: &btls::ssl::SslRef) -> Option<Self> {
        let e = ssl.verify_result().err()?;
        if e != X509VerifyError::HOSTNAME_MISMATCH && e != X509VerifyError::IP_ADDRESS_MISMATCH {
            return None;
        }
        let leaf = ssl.peer_certificate()?;
        let only_error = ssl.peer_cert_chain().is_some_and(|chain| {
            X509StoreContext::new()
                .and_then(|mut ctx| {
                    ctx.init(ssl.ssl_context().cert_store(), &leaf, chain, |c| c.verify_cert())
                })
                .unwrap_or(false)
        });
        let dns_names = leaf
            .subject_alt_names()
            .iter()
            .flatten()
            .filter_map(|n| n.dnsname().map(str::to_owned))
            .collect();
        Some(CertificateNameMismatch { only_error, dns_names })
    }
}

impl CertificateError {
    fn is(e: &btls::ssl::Error) -> bool {
        e.ssl_error().is_some_and(|stack| {
            stack.errors().iter().any(|e| {
                e.library_reason(btls_sys::ERR_LIB_SSL)
                    == Some(btls_sys::SSL_R_CERTIFICATE_VERIFY_FAILED as std::ffi::c_int)
            })
        })
    }
}

impl std::fmt::Display for CertificateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, f)
    }
}

impl std::error::Error for CertificateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// Untra: whether Chromium connects once more after this handshake error
/// (`SSLConnectJob::DoSSLConnectComplete`, ssl_connect_job.cc:483):
/// `ERR_CONNECTION_CLOSED`, `ERR_CONNECTION_RESET`, `ERR_SSL_PROTOCOL_ERROR` and
/// `ERR_SSL_VERSION_OR_CIPHER_MISMATCH` by `MapOpenSSLError`
/// (openssl_ssl_util.cc). Not for the errors of the certificate, of TCP, of a
/// proxy and of time.
pub(crate) fn is_retried(e: &BoxError) -> bool {
    let Some(e) = e.downcast_ref::<btls::ssl::Error>() else {
        return false;
    };
    if let Some(io) = e.io_error() {
        use std::io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
        return matches!(io.kind(), BrokenPipe | ConnectionReset | UnexpectedEof);
    }
    // EOF, or no error of BoringSSL: `ERR_CONNECTION_CLOSED`, `ERR_SSL_PROTOCOL_ERROR`.
    let Some(reason) = e.ssl_error().and_then(|stack| {
        stack
            .errors()
            .iter()
            .find_map(|e| e.library_reason(btls_sys::ERR_LIB_SSL))
    }) else {
        return true;
    };
    // `MapOpenSSLErrorSSL`, `SSLClientSocketImpl::MapLastOpenSSLError`: all
    // the reasons with an error of their own; `access_denied` without a client
    // certificate is `ERR_SSL_PROTOCOL_ERROR`.
    !matches!(
        reason,
        btls_sys::SSL_R_READ_TIMEOUT_EXPIRED
            | btls_sys::SSL_R_UNKNOWN_CERTIFICATE_TYPE
            | btls_sys::SSL_R_UNKNOWN_CIPHER_TYPE
            | btls_sys::SSL_R_UNKNOWN_KEY_EXCHANGE_TYPE
            | btls_sys::SSL_R_UNKNOWN_SSL_VERSION
            | btls_sys::SSL_R_SSLV3_ALERT_BAD_CERTIFICATE
            | btls_sys::SSL_R_SSLV3_ALERT_UNSUPPORTED_CERTIFICATE
            | btls_sys::SSL_R_SSLV3_ALERT_CERTIFICATE_REVOKED
            | btls_sys::SSL_R_SSLV3_ALERT_CERTIFICATE_EXPIRED
            | btls_sys::SSL_R_SSLV3_ALERT_CERTIFICATE_UNKNOWN
            | btls_sys::SSL_R_TLSV1_ALERT_CERTIFICATE_REQUIRED
            | btls_sys::SSL_R_TLSV1_ALERT_UNKNOWN_CA
            | btls_sys::SSL_R_SSLV3_ALERT_DECOMPRESSION_FAILURE
            | btls_sys::SSL_R_SSLV3_ALERT_BAD_RECORD_MAC
            | btls_sys::SSL_R_TLSV1_ALERT_DECRYPT_ERROR
            | btls_sys::SSL_R_TLSV1_ALERT_UNRECOGNIZED_NAME
            | btls_sys::SSL_R_SERVER_CERT_CHANGED
            | btls_sys::SSL_R_WRONG_VERSION_ON_EARLY_DATA
            | btls_sys::SSL_R_TLS13_DOWNGRADE
            | btls_sys::SSL_R_ECH_REJECTED
            | btls_sys::SSL_R_KEY_USAGE_BIT_INCORRECT
            | btls_sys::SSL_R_NO_COMMON_SIGNATURE_ALGORITHMS
    )
}

/// Untra: Chromium 157, ssl_connect_job.cc:45 kSSLHandshakeTimeout.
const TLS_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

type BoxFuture<T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send>>;

async fn perform_handshake<T>(
    ssl: btls::ssl::Ssl,
    conn: T,
    shared: Option<Arc<ConnShared>>,
) -> Result<MaybeHttpsStream<T>, BoxError>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = SslStream::new(ssl, conn)?;
    if let Some(s) = &shared {
        s.mark(|t| t.ssl_start = Some(Instant::now()));
    }
    let handshake = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, Pin::new(&mut stream).connect())
        .await
        .map_err(|_| crate::error::TimedOut)?;
    if let Err(e) = handshake {
        return Err(if CertificateError::is(&e) {
            Box::new(CertificateError {
                error: e,
                name_mismatch: CertificateNameMismatch::of(stream.ssl()),
            })
        } else {
            e.into()
        });
    }
    if let Some(s) = &shared {
        s.mark(|t| t.ssl_end = Some(Instant::now()));
        s.set_tls(Some(crate::conn::tls_details(&stream)));
    }
    Ok(MaybeHttpsStream::Https(stream))
}

impl<T, S> Service<Uri> for HttpsConnector<S>
where
    S: Service<Uri, Response = T> + Send,
    S::Error: Into<BoxError>,
    S::Future: Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Connection + Unpin + Debug + Sync + Send + 'static,
{
    type Response = MaybeHttpsStream<T>;
    type Error = BoxError;
    type Future = BoxFuture<Self::Response, Self::Error>;

    #[inline]
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let connect = self.http.call(uri.clone());
        let tls = self.tls.clone();
        let shared = self.shared.clone();

        let f = async move {
            let conn = connect.await.map_err(Into::into)?;

            // Early return if it is not a tls scheme
            if uri.scheme() != Some(&Scheme::HTTPS) {
                return Ok(MaybeHttpsStream::Http(conn));
            }

            let ssl = tls.setup_ssl(uri)?;
            perform_handshake(ssl, conn, shared).await
        };

        Box::pin(f)
    }
}

impl<T, S> Service<ConnectionDescriptor> for HttpsConnector<S>
where
    S: Service<Uri, Response = T> + Send + Clone + 'static,
    S::Error: Into<BoxError>,
    S::Future: Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Connection + Unpin + Debug + Sync + Send + 'static,
{
    type Response = MaybeHttpsStream<T>;
    type Error = BoxError;
    type Future = BoxFuture<Self::Response, Self::Error>;

    #[inline]
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, descriptor: ConnectionDescriptor) -> Self::Future {
        let uri = descriptor.uri().clone();
        let connect = self.http.call(uri.clone());
        let mut http = self.http.clone();
        let tls = self.tls.clone();
        let shared = self.shared.clone();

        let f = async move {
            let conn = connect.await.map_err(Into::into)?;

            // Early return if it is not a tls scheme
            if uri.is_http() {
                return Ok(MaybeHttpsStream::Http(conn));
            }

            let ssl = tls.setup_ssl2(descriptor.clone())?;
            match perform_handshake(ssl, conn, shared.clone()).await {
                Err(e) if is_retried(&e) => {}
                done => return done,
            }

            // Untra: once more from the TCP connection.
            std::future::poll_fn(|cx| http.poll_ready(cx)).await.map_err(Into::into)?;
            let conn = http.call(uri).await.map_err(Into::into)?;
            let ssl = tls.setup_ssl2(descriptor)?;
            perform_handshake(ssl, conn, shared).await
        };

        Box::pin(f)
    }
}

impl<T, S, IO> Service<EstablishedConn<IO>> for HttpsConnector<S>
where
    S: Service<Uri, Response = T> + Send + Clone + 'static,
    S::Error: Into<BoxError>,
    S::Future: Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Connection + Unpin + Debug + Sync + Send + 'static,
    IO: AsyncRead + AsyncWrite + Unpin + Send + Sync + Debug + 'static,
{
    type Response = MaybeHttpsStream<IO>;
    type Error = BoxError;
    type Future = BoxFuture<Self::Response, Self::Error>;

    #[inline]
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, conn: EstablishedConn<IO>) -> Self::Future {
        let tls = self.tls.clone();
        let shared = self.shared.clone();
        let fut = async move {
            // Early return if it is not a tls scheme
            if conn.descriptor.uri().is_http() {
                return Ok(MaybeHttpsStream::Http(conn.io));
            }

            let ssl = tls.setup_ssl2(conn.descriptor)?;
            perform_handshake(ssl, conn.io, shared).await
        };

        Box::pin(fut)
    }
}
