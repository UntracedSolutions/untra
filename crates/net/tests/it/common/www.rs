//! Сервер для случаев «сертификат на соседнее имя `www`» (проба `HEAD` и переход).

use std::{
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use tokio::net::TcpListener;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};

/// Метод, хост, путь и заголовки по порядку.
pub type Seen = Arc<Mutex<Vec<(String, String, String, Vec<(String, String)>)>>>;

pub struct Server {
    pub port: u16,
    pub ca_pem: String,
    pub seen: Seen,
    /// Сколько проб дождались ответа; оборванная клиентом не считается.
    pub answered: Arc<AtomicUsize>,
}

/// Ошибка листа, кроме имени.
#[derive(Clone, Copy, PartialEq)]
pub enum Leaf {
    Good,
    Expired,
    SelfSigned,
    /// Назначение — только клиент TLS.
    ClientOnly,
}

/// Сервер с сертификатом на `names`; на HEAD отвечает `status` и `headers` через `delay`, на прочее — [`page`].
pub async fn serve(names: &[&str], leaf_is: Leaf, status: u16, headers: &'static [(&'static str, &'static str)], delay: Duration) -> Server {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name.push(rcgen::DnType::CommonName, "untra test CA");
    let ca_pem = ca.self_signed(&ca_key).unwrap().pem();
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap();
    if leaf_is == Leaf::Expired {
        leaf.not_before = rcgen::date_time_ymd(2020, 1, 1);
        leaf.not_after = rcgen::date_time_ymd(2021, 1, 1);
    }
    if leaf_is == Leaf::ClientOnly {
        leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    }
    let cert = if leaf_is == Leaf::SelfSigned { leaf.self_signed(&key) } else { leaf.signed_by(&key, &issuer) }.unwrap();
    let mut cfg = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .unwrap();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(cfg));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Seen::default();
    let log = seen.clone();
    let answered = Arc::new(AtomicUsize::new(0));
    let count = answered.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let (acceptor, log, count) = (acceptor.clone(), log.clone(), count.clone());
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else { return };
                let handle = service_fn(move |req: Request<Incoming>| {
                    let headers_in = req
                        .headers()
                        .iter()
                        .map(|(n, v)| (n.to_string(), v.to_str().unwrap_or("?").to_string()))
                        .collect();
                    let path = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
                    let host = req.uri().host().unwrap_or_default().to_string();
                    let body = page(req.method().as_str(), &path, port);
                    let probe = req.method() == hyper::Method::HEAD;
                    log.lock().unwrap().push((req.method().to_string(), host, path, headers_in));
                    let count = count.clone();
                    async move {
                        let mut r = Response::builder().status(200).header("content-type", "text/html");
                        if probe {
                            tokio::time::sleep(delay).await;
                            count.fetch_add(1, SeqCst);
                            r = Response::builder().status(status);
                            for (n, v) in headers {
                                r = r.header(*n, *v);
                            }
                        }
                        Ok::<_, Infallible>(r.body(Full::new(Bytes::from(if probe { String::new() } else { body }))).unwrap())
                    }
                });
                let _ = auto::Builder::new(TokioExecutor::new()).serve_connection(TokioIo::new(tls), handle).await;
            });
        }
    });
    Server { port, ca_pem, seen, answered }
}

pub const HOSTS: [&str; 2] = ["untra-probe.com", "www.untra-probe.com"];

/// `/start` — страница с ссылкой, формой `POST` и, при `?frame`, кадром на `HOSTS[0]`; прочее — метод и путь в заголовке.
fn page(method: &str, path: &str, port: u16) -> String {
    let to = format!("https://{}:{port}/path/x?q=1#frag", HOSTS[0]);
    match path {
        "/start" => format!(
            "<!DOCTYPE html><title>start</title><body style=\"margin:0\"><a id=l href=\"{to}\" style=\"display:block;width:200px;height:50px\">go</a><form id=f method=post action=\"{to}\"><input name=q value=1></form>"
        ),
        "/start?frame" => format!("<!DOCTYPE html><title>start</title><body><iframe src=\"{to}\"></iframe>"),
        _ => format!("<!DOCTYPE html><title>{method} {path}</title><body>ok"),
    }
}
