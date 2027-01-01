//! Отказы соединения и повторы запроса как в Chrome 157: PING сессии HTTP/2
//! (`SpdySession::MaybeSendPrefacePing`, `CheckPingStatus`, net/spdy/spdy_session.cc:2448-2539),
//! переход на HTTP/1.1 по `HTTP_1_1_REQUIRED` (`HttpNetworkTransaction::HandleHttp11Required`),
//! 408 на соединении из пула (`DoReadHeadersComplete`, net/http/http_network_transaction.cc:1673),
//! второе рукопожатие TLS (`SSLConnectJob::DoSSLConnectComplete`, net/socket/ssl_connect_job.cc:483).
//! Сервер на каждом соединении ведёт себя по своему сценарию и записывает всё, что прислал клиент.

use crate::{
    common::{self, http_proxy, read_head, socks5_proxy},
    conn_key::sub,
};

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Instant, sleep, timeout},
};
use tokio_rustls::{LazyConfigAcceptor, rustls};
use untra_net::{Client, ClientBuilder, Credentials, Destination, FetchRequest, RequestMode};

/// Поведение сервера на одном соединении; последнее в сценарии — и на всех следующих.
#[derive(Clone, Copy, PartialEq)]
enum Conn {
    /// 200 на каждый запрос.
    Ok,
    /// 200 на первый запрос, дальше сервер только читает.
    Silent,
    /// RST_STREAM(HTTP_1_1_REQUIRED) на каждый запрос.
    ResetHttp11,
    /// GOAWAY(HTTP_1_1_REQUIRED) с этим last_stream_id на каждый запрос.
    GoAwayHttp11(u32),
    /// 200 на запрос и следом GOAWAY(HTTP_1_1_REQUIRED).
    OkGoAwayHttp11,
    /// Сервер говорит только HTTP/1.1; коды ответов по порядку, последний — и на все следующие.
    Http1(&'static [u16]),
    /// Вместо рукопожатия — эти байты на ClientHello и конец соединения.
    Refuse(&'static [u8]),
    /// RST на ClientHello.
    Reset,
}

/// Кадр клиента: тип, флаги, поток, тело.
type Frame = (u8, u8, u32, Vec<u8>);

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const GOAWAY: u8 = 7;
const ACK: u8 = 1;
const END_STREAM: u8 = 1;
/// Код ошибки HTTP_1_1_REQUIRED.
const HTTP_1_1_REQUIRED: [u8; 4] = [0, 0, 0, 13];

/// Что клиент прислал по одному соединению.
#[derive(Default)]
struct Seen {
    /// ALPN из ClientHello.
    alpn: Vec<String>,
    frames: Vec<Frame>,
    /// Запросы HTTP/1.1: голова и тело.
    requests: Vec<(String, Vec<u8>)>,
}

type Log = Arc<Mutex<Vec<Seen>>>;

struct Server {
    addr: SocketAddr,
    ca_pem: String,
    log: Log,
}

fn h2_frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

async fn serve_h2(mut io: impl AsyncRead + AsyncWrite + Unpin, conn: Conn, id: usize, log: Log) -> std::io::Result<()> {
    io.write_all(&h2_frame(SETTINGS, 0, 0, &[])).await?;
    let mut preface = [0u8; 24];
    io.read_exact(&mut preface).await?;
    let mut requests = 0;
    loop {
        let mut head = [0u8; 9];
        io.read_exact(&mut head).await?;
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let (kind, flags) = (head[3], head[4]);
        let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
        let mut payload = vec![0u8; len];
        io.read_exact(&mut payload).await?;
        log.lock().unwrap()[id].frames.push((kind, flags, stream, payload.clone()));
        if conn == Conn::Silent && requests > 0 {
            continue;
        }
        let out = match kind {
            SETTINGS if flags & ACK == 0 => h2_frame(SETTINGS, ACK, 0, &[]),
            PING if flags & ACK == 0 => h2_frame(PING, ACK, 0, &payload),
            HEADERS | DATA if flags & END_STREAM != 0 => {
                requests += 1;
                let ok = h2_frame(HEADERS, 0x5, stream, &[0x88]);
                let go_away = |last: u32| h2_frame(GOAWAY, 0, 0, &[last.to_be_bytes(), HTTP_1_1_REQUIRED].concat());
                match conn {
                    Conn::ResetHttp11 => h2_frame(RST_STREAM, 0, stream, &HTTP_1_1_REQUIRED),
                    Conn::GoAwayHttp11(last) => go_away(last),
                    Conn::OkGoAwayHttp11 => [ok, go_away(stream)].concat(),
                    _ => ok,
                }
            }
            _ => continue,
        };
        io.write_all(&out).await?;
    }
}

/// Ответ на ClientHello вместо рукопожатия.
async fn refuse(mut tcp: TcpStream, answer: Option<&[u8]>) -> std::io::Result<()> {
    let mut head = [0u8; 5];
    tcp.read_exact(&mut head).await?;
    let mut hello = vec![0u8; usize::from(u16::from_be_bytes([head[3], head[4]]))];
    tcp.read_exact(&mut hello).await?;
    let Some(answer) = answer else {
        return tcp.set_zero_linger();
    };
    tcp.write_all(answer).await?;
    tcp.shutdown().await
}

async fn serve_http1(mut io: impl AsyncRead + AsyncWrite + Unpin, codes: &[u16], id: usize, log: Log) -> std::io::Result<()> {
    for i in 0.. {
        let head = read_head(&mut io).await;
        if head.is_empty() {
            break;
        }
        let len = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).map_or(0, |l| l.parse().unwrap());
        let mut body = vec![0u8; len];
        io.read_exact(&mut body).await?;
        log.lock().unwrap()[id].requests.push((head, body));
        let code = codes[i.min(codes.len() - 1)];
        io.write_all(format!("HTTP/1.1 {code} X\r\nContent-Length: 2\r\n\r\nok").as_bytes()).await?;
    }
    Ok(())
}

async fn server(script: &'static [Conn]) -> Server {
    let mut config = None;
    let tls = common::tls_with(|c| config = Some(c.clone()));
    let config = Arc::new(config.unwrap());
    let mut http1 = rustls::ServerConfig::clone(&config);
    http1.alpn_protocols = vec![b"http/1.1".to_vec()];
    let http1 = Arc::new(http1);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        for id in 0.. {
            let Ok((tcp, _)) = l.accept().await else { return };
            let conn = script[id.min(script.len() - 1)];
            seen.lock().unwrap().push(Seen::default());
            let (config, http1, log) = (config.clone(), http1.clone(), seen.clone());
            tokio::spawn(async move {
                match conn {
                    Conn::Refuse(answer) => return refuse(tcp, Some(answer)).await,
                    Conn::Reset => return refuse(tcp, None).await,
                    _ => {}
                }
                let hello = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp).await?;
                let alpn = hello.client_hello().alpn().map(|a| a.map(|p| String::from_utf8_lossy(p).into_owned()).collect());
                log.lock().unwrap()[id].alpn = alpn.unwrap_or_default();
                match conn {
                    Conn::Http1(codes) => serve_http1(hello.into_stream(http1).await?, codes, id, log).await,
                    _ => serve_h2(hello.into_stream(config).await?, conn, id, log).await,
                }
            });
        }
    });
    Server { addr, ca_pem: tls.ca_pem, log }
}

impl Server {
    fn builder(&self) -> ClientBuilder {
        let resolve: untra_net::ResolveOverride = format!("a.test:{}:{}", self.addr.port(), self.addr.ip()).parse().unwrap();
        Client::builder(common::profile()).allow_private(true).resolve(resolve)
    }

    fn client(&self) -> Client {
        self.trusting().build().unwrap()
    }

    fn trusting(&self) -> ClientBuilder {
        self.builder().ca_pem(self.ca_pem.clone().into_bytes())
    }

    fn request(&self) -> FetchRequest {
        FetchRequest::navigate(format!("https://a.test:{}/", self.addr.port()))
    }

    fn post(&self) -> FetchRequest {
        let mut req = self.request();
        req.method = "POST".into();
        req.body = Some(b"a=1".to_vec());
        req.navigation_content_type = Some("application/x-www-form-urlencoded".into());
        req
    }

    fn alpn(&self, id: usize) -> Vec<String> {
        self.log.lock().unwrap()[id].alpn.clone()
    }

    /// Запросы HTTP/1.1 соединения.
    fn requests(&self, id: usize) -> Vec<(String, Vec<u8>)> {
        self.log.lock().unwrap()[id].requests.clone()
    }

    fn connections(&self) -> usize {
        self.log.lock().unwrap().len()
    }

    /// Кадры соединения, кроме настройки сессии (SETTINGS, WINDOW_UPDATE).
    fn frames(&self, id: usize) -> Vec<Frame> {
        let log = self.log.lock().unwrap();
        log[id].frames.iter().filter(|f| matches!(f.0, DATA | HEADERS | RST_STREAM | PING | GOAWAY)).cloned().collect()
    }

    /// То же: только тип и поток.
    fn kinds(&self, id: usize) -> Vec<(u8, u32)> {
        self.frames(id).iter().map(|f| (f.0, f.2)).collect()
    }
}

/// Простой дольше `kSpdyDefaultConnectionAtRiskOfLossSeconds` (10 с).
const IDLE: Duration = Duration::from_millis(10_200);

/// После 10 с без чтения PING уходит следом за HEADERS (`CreateHeaders` зовёт
/// `MaybeSendPrefacePing`, когда HEADERS уже снят с очереди, spdy_session.cc:1088);
/// сервер ответил — сессия та же, следующий запрос без PING.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_ping_goes_with_a_request_after_a_pause() {
    let s = server(&[Conn::Ok]).await;
    let c = s.client();
    assert_eq!(c.fetch(s.request()).await.expect("первый").status, 200);
    sleep(IDLE).await;
    assert_eq!(c.fetch(s.request()).await.expect("после простоя").status, 200);
    assert_eq!(c.fetch(s.request()).await.expect("сразу следом").status, 200);
    assert_eq!(s.connections(), 1);
    assert_eq!(s.kinds(0), [(HEADERS, 1), (HEADERS, 3), (PING, 0), (HEADERS, 5)]);
    let ping = s.frames(0).into_iter().find(|f| f.0 == PING).unwrap();
    assert_eq!((ping.1, ping.3), (0, 1u64.to_be_bytes().to_vec()), "номер PING — с 1 (`next_ping_id_`)");
}

/// Ответа нет 10 с (`kHungIntervalSeconds`) — GOAWAY(0, PROTOCOL_ERROR, "Failed ping."), сессия закрыта,
/// запрос повторён на новом соединении (`ERR_HTTP2_PING_FAILED`, http_network_transaction.cc:2286).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_unanswered_ping_moves_the_request_to_a_new_connection() {
    let s = server(&[Conn::Silent, Conn::Ok]).await;
    let c = s.client();
    assert_eq!(c.fetch(s.request()).await.expect("первый").status, 200);
    sleep(IDLE).await;
    let start = Instant::now();
    let r = timeout(Duration::from_secs(20), c.fetch(s.request())).await.expect("запрос завис").expect("повтор");
    assert_eq!(r.status, 200);
    assert!(start.elapsed() >= Duration::from_secs(10), "срок ответа на PING: {:?}", start.elapsed());
    assert_eq!(s.connections(), 2);
    assert_eq!(s.kinds(0), [(HEADERS, 1), (HEADERS, 3), (PING, 0), (GOAWAY, 0)]);
    let mut goaway = vec![0, 0, 0, 0, 0, 0, 0, 1];
    goaway.extend_from_slice(b"Failed ping.");
    assert_eq!(s.frames(0)[3].3, goaway);
    assert_eq!(s.kinds(1), [(HEADERS, 1)]);
    assert_eq!(s.alpn(1), ["h2", "http/1.1"]);
}

/// RST_STREAM или GOAWAY (при любом last_stream_id) с HTTP_1_1_REQUIRED: сессия закрыта без GOAWAY
/// клиента, запрос с телом повторён по HTTP/1.1 — в ALPN только он; дальше сервер получает HTTP/1.1
/// сразу (`DoDrainSession`, spdy_session.cc:2723; `MaybeForceHTTP11`). Помнится это на ключ сети:
/// из документа другого сайта h2 предлагается снова.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_http_1_1_required_moves_the_server_to_http1() {
    let scripts: [&'static [Conn]; 3] = [
        &[Conn::ResetHttp11, Conn::Http1(&[200])],
        &[Conn::GoAwayHttp11(1), Conn::Http1(&[200])],
        &[Conn::GoAwayHttp11(0), Conn::Http1(&[200])],
    ];
    for (i, script) in scripts.into_iter().enumerate() {
        let s = server(script).await;
        let c = s.client();
        assert_eq!(c.fetch(s.post()).await.expect("повтор").status, 200, "сценарий {i}");
        assert_eq!(s.connections(), 2, "сценарий {i}");
        assert_eq!(s.alpn(0), ["h2", "http/1.1"]);
        assert_eq!(s.kinds(0), [(HEADERS, 1), (DATA, 1)], "сценарий {i}");
        assert_eq!(s.alpn(1), ["http/1.1"], "сценарий {i}");
        let sent = s.requests(1);
        assert_eq!(sent.len(), 1);
        assert!(sent[0].0.starts_with("POST / HTTP/1.1\r\n"), "{}", sent[0].0);
        assert_eq!(sent[0].1, b"a=1");

        assert_eq!(c.fetch(s.request()).await.expect("следующий").status, 200);
        assert_eq!((s.connections(), s.requests(1).len()), (2, 2), "сценарий {i}");

        let image = sub("https://b.test", Destination::Image, RequestMode::NoCors, Credentials::Include);
        let mut req = FetchRequest::subresource(format!("https://a.test:{}/i", s.addr.port()), image);
        req.top_frame = Some("https://b.test".into());
        assert_eq!(c.fetch(req).await.expect("другой сайт").status, 200);
        assert_eq!(s.connections(), 3, "сценарий {i}");
        assert_eq!(s.alpn(2), ["h2", "http/1.1"], "сценарий {i}");
    }
}

/// То же у сессии без запросов: повторять нечего, следующий запрос — сразу по HTTP/1.1.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_http_1_1_required_is_remembered_without_a_request() {
    let s = server(&[Conn::OkGoAwayHttp11, Conn::Http1(&[200])]).await;
    let c = s.client();
    assert_eq!(c.fetch(s.request()).await.expect("первый").status, 200);
    sleep(Duration::from_millis(200)).await;
    assert_eq!(c.fetch(s.request()).await.expect("второй").status, 200);
    assert_eq!(s.connections(), 2);
    assert_eq!(s.kinds(0), [(HEADERS, 1)]);
    assert_eq!(s.alpn(1), ["http/1.1"]);
}

/// 408 на соединении из пула: оно закрыто, тот же запрос с телом — на новом.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http1_408_on_a_reused_connection_is_resent() {
    let s = server(&[Conn::Http1(&[200, 408, 200]), Conn::Http1(&[200])]).await;
    let c = s.client();
    assert_eq!(c.fetch(s.request()).await.expect("первый").status, 200);
    assert_eq!(c.fetch(s.post()).await.expect("повтор").status, 200);
    assert_eq!(s.connections(), 2);
    let (first, second) = (s.requests(0), s.requests(1));
    assert_eq!((first.len(), second.len()), (2, 1));
    assert_eq!(second[0], first[1], "повтор тем же запросом");
    assert_eq!(second[0].1, b"a=1");

    assert_eq!(c.fetch(s.request()).await.expect("следующий").status, 200);
    assert_eq!((s.connections(), s.requests(0).len(), s.requests(1).len()), (2, 2, 2), "первое соединение закрыто");
}

/// 408 на свежем соединении — ответ странице: и на первый запрос, и на повторённый.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http1_408_on_a_fresh_connection_is_the_response() {
    let s = server(&[Conn::Http1(&[408])]).await;
    assert_eq!(s.client().fetch(s.request()).await.expect("свежее").status, 408);
    assert_eq!((s.connections(), s.requests(0).len()), (1, 1));

    let s = server(&[Conn::Http1(&[200, 408]), Conn::Http1(&[408])]).await;
    let c = s.client();
    assert_eq!(c.fetch(s.request()).await.expect("первый").status, 200);
    assert_eq!(c.fetch(s.request()).await.expect("повтор").status, 408);
    assert_eq!((s.connections(), s.requests(0).len(), s.requests(1).len()), (2, 2, 1));
}

/// Фатальный alert.
macro_rules! alert {
    ($code:literal) => {
        Conn::Refuse(&[21, 3, 3, 0, 2, 2, $code])
    };
}

/// Конец соединения, RST, ошибка протокола или версии на ClientHello — ещё одна попытка с нового TCP, только одна.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_tls_handshake_is_repeated_once() {
    // handshake_failure, protocol_version, internal_error, access_denied; ответ не TLS.
    let cases: [(&'static [Conn], &'static [Conn]); 7] = [
        (&[Conn::Refuse(&[]), Conn::Ok], &[Conn::Refuse(&[])]),
        (&[Conn::Reset, Conn::Ok], &[Conn::Reset]),
        (&[alert!(40), Conn::Ok], &[alert!(40)]),
        (&[alert!(70), Conn::Ok], &[alert!(70)]),
        (&[alert!(80), Conn::Ok], &[alert!(80)]),
        (&[alert!(49), Conn::Ok], &[alert!(49)]),
        (&[Conn::Refuse(b"HTTP/1.1 400 Bad Request\r\n\r\n"), Conn::Ok], &[Conn::Refuse(b"HTTP/1.1 400 Bad Request\r\n\r\n")]),
    ];
    for (i, (once, always)) in cases.into_iter().enumerate() {
        let s = server(once).await;
        assert_eq!(s.client().fetch(s.post()).await.expect("вторая попытка").status, 200, "случай {i}");
        assert_eq!(s.connections(), 2, "случай {i}");
        assert_eq!(s.kinds(1), [(HEADERS, 1), (DATA, 1)], "случай {i}");

        let s = server(always).await;
        s.client().fetch(s.request()).await.expect_err("обе попытки неудачны");
        assert_eq!(s.connections(), 2, "случай {i}");
    }
}

/// Ошибки со своим кодом Chrome (`MapOpenSSLErrorSSL`) и ошибка сертификата — без второй попытки.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_tls_errors_are_not_repeated() {
    // bad_record_mac, bad_certificate, unknown_ca, decrypt_error, unrecognized_name.
    let scripts: [&'static [Conn]; 5] = [
        &[alert!(20), Conn::Ok],
        &[alert!(42), Conn::Ok],
        &[alert!(48), Conn::Ok],
        &[alert!(51), Conn::Ok],
        &[alert!(112), Conn::Ok],
    ];
    for (i, script) in scripts.into_iter().enumerate() {
        let s = server(script).await;
        s.client().fetch(s.request()).await.expect_err("отказ сервера");
        assert_eq!(s.connections(), 1, "случай {i}");
    }
    let s = server(&[Conn::Ok]).await;
    s.builder().build().unwrap().fetch(s.request()).await.expect_err("чужой корень");
    assert_eq!(s.connections(), 1);
}

/// За прокси вторая попытка идёт по новому туннелю. Рукопожатие с самим прокси повторяется само,
/// туннель из-за него — нет.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_tls_handshake_behind_a_proxy_takes_a_new_tunnel() {
    let s = server(&[Conn::Refuse(&[]), Conn::Ok]).await;
    let (proxy, log) = http_proxy(HashMap::from([("a.test".to_string(), s.addr)])).await;
    let c = s.trusting().proxy(format!("http://user:pass@{proxy}")).build().unwrap();
    assert_eq!(c.fetch(s.request()).await.expect("HTTP-прокси").status, 200);
    assert_eq!(s.connections(), 2);
    assert_eq!(log.lock().unwrap().auth_ok, [false, true, true]);

    let s = server(&[Conn::Refuse(&[]), Conn::Ok]).await;
    let (proxy, log) = socks5_proxy(HashMap::from([("a.test".to_string(), s.addr)])).await;
    let c = s.trusting().proxy(format!("socks5h://user:pass@{proxy}")).build().unwrap();
    assert_eq!(c.fetch(s.request()).await.expect("SOCKS").status, 200);
    assert_eq!((s.connections(), log.lock().unwrap().targets.len()), (2, 2));

    let s = server(&[Conn::Refuse(&[])]).await;
    let c = s.trusting().proxy(format!("https://user:pass@{}", s.addr)).build().unwrap();
    c.fetch(s.request()).await.expect_err("прокси недоступен");
    assert_eq!(s.connections(), 2);
}
