//! Очередь записи HTTP/2 как у Chrome 157 (`SpdyWriteQueue`,
//! net/spdy/spdy_write_queue.cc): кадры выходят по уровню `RequestPriority`
//! (старший непустой первым, внутри уровня — по порядку постановки); номер
//! потока назначается при записи его HEADERS (`SpdySession::DoWrite` →
//! `ActivateCreatedStream`); смена приоритета переносит ещё не записанные
//! кадры потока в конец нового уровня (`ChangePriorityOfWritesForStream`,
//! spdy_session.cc:1231-1253); WINDOW_UPDATE сессии — раньше WINDOW_UPDATE
//! потока, решённых на тех же байтах (spdy_session.cc:3026,
//! spdy_stream.cc:486). Сервер на сырых кадрах пишет, что прислал клиент.
//!
//! Очередь копится, пока сервер не читает: тело POST уровня IDLE забивает
//! сокет, следующие запросы ждут в очереди клиента. Буферы сокета закреплены с
//! обеих сторон (иначе ядро их растит и сокет открывается сам), забитость
//! проверяется по ядру ([`Wire`]), постановка в очередь — по простою ([`idle`]).

use crate::common;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use untra_net::{
    Client, Credentials, Destination, FetchRequest, PriorityHandle, ReferrerPolicy, RequestMode, RequestPriority,
    Subresource,
};

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const PRIORITY: u8 = 2;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const WINDOW_UPDATE: u8 = 8;
const END_STREAM: u8 = 0x1;
const ACK: u8 = 0x1;
/// HPACK `:status: 200` (статическая таблица, индекс 8).
const STATUS_200: &[u8] = &[0x88];

/// Тело POST: больше буферов сокета на loopback, сокет забит надолго.
const POST_BODY: usize = 32 * 1024 * 1024;
/// Время, за которое клиент ставит запрос в очередь соединения: тесты без
/// забитого сокета; не Linux — и время, за которое он забивается.
const SETTLE: Duration = Duration::from_millis(300);

/// Буфер приёма сервера и буфер отправки клиента (`SO_RCVBUF`, `SO_SNDBUF`).
const SOCKET_BUFFER: usize = 128 * 1024;

/// Заведомо больше наименьшего `SO_SNDBUF` ядра (4,5 КиБ).
#[cfg(target_os = "linux")]
const FROZEN: u64 = 16 * 1024;

/// Всем задачам нечего делать: часы tokio стоят и идут, только когда runtime
/// простаивает. Нужен однопоточный runtime. Кругов два: события сокетов и срок
/// приходят одним пробуждением, и тест опрашивается раньше разбуженных задач.
async fn idle() {
    tokio::time::pause();
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    tokio::time::resume();
}

/// Соединение клиента с сервером на порту `port` глазами ядра: оба конца — в
/// этом процессе, дескриптор клиента через интерфейс net не виден.
#[cfg(target_os = "linux")]
struct Wire {
    port: u16,
    client: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl Wire {
    /// Находит сокет клиента и закрепляет его буфер отправки.
    fn pin(port: u16) -> Wire {
        use rustix::process::{PidfdFlags, PidfdGetfdFlags, getpid, pidfd_getfd, pidfd_open};
        let link = format!("socket:[{}]", Self::row(port)[9]);
        let fd = std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(Result::ok)
            .find(|e| std::fs::read_link(e.path()).is_ok_and(|l| l.as_os_str() == link.as_str()))
            .and_then(|e| e.file_name().to_str()?.parse().ok())
            .expect("дескриптор сокета клиента");
        let process = pidfd_open(getpid(), PidfdFlags::empty()).unwrap();
        let client = pidfd_getfd(process, fd, PidfdGetfdFlags::empty()).unwrap();
        let wire = Wire { port, client };
        wire.set_send_buffer(SOCKET_BUFFER);
        wire
    }

    /// 0 — наименьший у ядра: полный сокет записи не примет, даже если окно
    /// сервера приоткроется на пробе ядра.
    fn set_send_buffer(&self, size: usize) {
        rustix::net::sockopt::set_socket_send_buffer_size(&self.client, size).unwrap();
    }

    /// Строка `/proc/net/tcp` клиента: установленное соединение на порт сервера.
    fn row(port: u16) -> Vec<String> {
        let table = std::fs::read_to_string("/proc/net/tcp").unwrap();
        let end = format!(":{port:04X}");
        table
            .lines()
            .skip(1)
            .map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>())
            .find(|f| f[3] == "01" && f[2].ends_with(&end))
            .expect("соединение в /proc/net/tcp")
    }

    /// Сокет клиента принимает запись.
    fn is_writable(&self) -> bool {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut fds = [PollFd::new(&self.client, PollFlags::OUT)];
        poll(&mut fds, 0).unwrap();
        fds[0].revents().contains(PollFlags::OUT)
    }

    /// Окно сервера закрыто: ядро клиента ждёт его пробами (таймер 4), в пути ничего нет.
    fn is_window_closed(&self) -> bool {
        Self::row(self.port)[5].starts_with("04:")
    }

    /// Байт в буфере отправки клиента: растёт только от его записи, убывает от
    /// подтверждений. С буфером сервера не складывать: сегмент, принятый, но не
    /// подтверждённый, стоит в обоих.
    fn queued_bytes(&self) -> u64 {
        let client = Self::row(self.port);
        u64::from_str_radix(client[4].split(':').next().unwrap(), 16).unwrap()
    }
}

/// Кадр клиента: тип, флаги, поток, тело.
type Frame = (u8, u8, u32, Vec<u8>);

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

fn settings(params: &[(u16, u32)]) -> Vec<u8> {
    let mut p = Vec::new();
    for (id, v) in params {
        p.extend_from_slice(&id.to_be_bytes());
        p.extend_from_slice(&v.to_be_bytes());
    }
    frame(SETTINGS, 0, 0, &p)
}

fn window_update(stream: u32, incr: u32) -> Vec<u8> {
    frame(WINDOW_UPDATE, 0, stream, &incr.to_be_bytes())
}

async fn read_frame<R: AsyncRead + Unpin>(rd: &mut R) -> Option<Frame> {
    let mut head = [0u8; 9];
    rd.read_exact(&mut head).await.ok()?;
    let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
    let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
    let mut payload = vec![0u8; len];
    rd.read_exact(&mut payload).await.ok()?;
    Some((head[3], head[4], stream, payload))
}

fn u32_at(p: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]])
}

/// Приоритет HEADERS (флаг PRIORITY) или PRIORITY: зависимость, вес на
/// проводе, исключительный.
fn priority_of(kind: u8, flags: u8, payload: &[u8]) -> Option<(u32, u8, bool)> {
    let p = match kind {
        HEADERS if flags & 0x20 != 0 => {
            if flags & 0x8 != 0 {
                &payload[1..]
            } else {
                payload
            }
        }
        PRIORITY => payload,
        _ => return None,
    };
    let d = u32_at(p, 0);
    Some((d & 0x7fff_ffff, p[4], d >> 31 == 1))
}

/// Chromium `spdy::Spdy3PriorityToHttp2Weight` на проводе (вес − 1).
fn wire_weight(urgency: u8) -> u8 {
    let w = (255.9_f32 / 7.0 * f32::from(7 - urgency)) as u16 + 1;
    u8::try_from(w - 1).unwrap()
}

/// Сервер h2 (TLS, ALPN h2) на одно соединение: SETTINGS `params`, затем
/// `serve` с прочитанной преамбулой клиента.
async fn listen<F, Fut>(params: Vec<(u16, u32)>, serve: F) -> (SocketAddr, common::Tls)
where
    F: FnOnce(tokio_rustls::server::TlsStream<tokio::net::TcpStream>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    listen_on(TcpListener::bind("127.0.0.1:0").await.unwrap(), params, serve)
}

/// То же на готовом слушателе.
fn listen_on<F, Fut>(l: TcpListener, params: Vec<(u16, u32)>, serve: F) -> (SocketAddr, common::Tls)
where
    F: FnOnce(tokio_rustls::server::TlsStream<tokio::net::TcpStream>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let tls = common::tls();
    let addr = l.local_addr().unwrap();
    let acceptor = tls.acceptor.clone();
    tokio::spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        let mut io = acceptor.accept(tcp).await.unwrap();
        io.write_all(&settings(&params)).await.unwrap();
        let mut preface = [0u8; 24];
        io.read_exact(&mut preface).await.unwrap();
        serve(io).await;
    });
    (addr, tls)
}

fn client(addr: SocketAddr, tls: &common::Tls) -> Client {
    let resolve: untra_net::ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    Client::builder(common::profile())
        .ca_pem(tls.ca_pem.clone().into_bytes())
        .allow_private(true)
        .resolve(resolve)
        .build()
        .unwrap()
}

fn doc(addr: SocketAddr) -> String {
    format!("https://a.test:{}/", addr.port())
}

fn sub(doc: &str, destination: Destination) -> Subresource {
    Subresource {
        destination,
        mode: RequestMode::NoCors,
        credentials: Credentials::SameOrigin,
        initiator: url::Url::parse(doc).unwrap().origin().ascii_serialization(),
        referrer: Some(doc.to_string()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: Vec::new(),
        redirect: untra_net::RedirectMode::Follow,
        source: untra_net::RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

/// Сервер, который перестаёт читать после HEADERS первого потока: окна
/// отправки клиента — 2^31 − 1 (SETTINGS_INITIAL_WINDOW_SIZE и
/// WINDOW_UPDATE сессии), тело POST упирается в сокет. По `release` читает
/// всё и пишет кадры клиента в журнал; отвечает `200` всем, когда пришли
/// END_STREAM всех `requests` потоков: до того ни один не закрыт.
struct Blocked {
    addr: SocketAddr,
    tls: common::Tls,
    blocked: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
    frames: Arc<Mutex<Vec<Frame>>>,
    /// Забитый сокет и байт в буфере отправки.
    #[cfg(target_os = "linux")]
    wire: Option<(Wire, u64)>,
}

impl Blocked {
    /// Ждёт, пока тело POST забьёт сокет: клиенту нечего делать, сокет не
    /// принимает запись, окно сервера закрыто.
    async fn fill(&mut self) {
        (&mut self.blocked).await.unwrap();
        #[cfg(target_os = "linux")]
        {
            let wire = Wire::pin(self.addr.port());
            let start = std::time::Instant::now();
            loop {
                idle().await;
                let (writable, closed) = (wire.is_writable(), wire.is_window_closed());
                if !writable && closed {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "сокет клиента не забился: принимает запись — {writable}, окно сервера закрыто — {closed}"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            wire.set_send_buffer(0);
            idle().await;
            let bytes = wire.queued_bytes();
            self.wire = Some((wire, bytes));
        }
        #[cfg(not(target_os = "linux"))]
        tokio::time::sleep(SETTLE).await;
    }

    /// Ждёт, пока клиент поставит всё в очередь; сокет всё это время забит.
    async fn queued(&self) {
        idle().await;
        #[cfg(target_os = "linux")]
        {
            let (wire, bytes) = self.wire.as_ref().expect("сначала fill");
            assert!(!wire.is_writable(), "сокет клиента открылся, хотя сервер не читает");
            // Полнее наименьшего буфера сокет был всё время — ядро записи не принимало.
            let now = wire.queued_bytes();
            assert!(
                (FROZEN..=*bytes).contains(&now),
                "клиент писал в сокет, хотя сервер не читает: было {bytes} байт, стало {now}"
            );
        }
    }
}

async fn blocked_server(requests: usize) -> Blocked {
    blocked_server_with(vec![], requests).await
}

/// То же с добавочными параметрами SETTINGS.
async fn blocked_server_with(mut params: Vec<(u16, u32)>, requests: usize) -> Blocked {
    params.push((4, 0x7fff_ffff));
    let (blocked_tx, blocked) = oneshot::channel();
    let (release, release_rx) = oneshot::channel::<()>();
    let frames: Arc<Mutex<Vec<Frame>>> = Arc::default();
    let log = frames.clone();
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    // До listen: сокет соединения наследует размер.
    socket.set_recv_buffer_size(SOCKET_BUFFER as u32).unwrap();
    socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
    let (addr, tls) = listen_on(socket.listen(1).unwrap(), params, move |io| async move {
        let (mut rd, mut wr) = tokio::io::split(io);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(b) = out_rx.recv().await {
                // Без flush конец остаётся в буфере TLS, если сокет был забит.
                if wr.write_all(&b).await.is_err() || wr.flush().await.is_err() {
                    return;
                }
            }
        });
        let _ = out_tx.send(window_update(0, 0x7fff_ffff - 65535));
        while let Some((kind, flags, _, _)) = read_frame(&mut rd).await {
            if kind == SETTINGS && flags & ACK == 0 {
                let _ = out_tx.send(frame(SETTINGS, ACK, 0, &[]));
            }
            if kind == HEADERS {
                break;
            }
        }
        let _ = blocked_tx.send(());
        let _ = release_rx.await;
        let mut ended = Vec::new();
        while let Some(f) = read_frame(&mut rd).await {
            let (kind, flags, stream) = (f.0, f.1, f.2);
            log.lock().unwrap().push(f);
            if matches!(kind, HEADERS | DATA) && flags & END_STREAM != 0 {
                ended.push(stream);
                if ended.len() == requests {
                    for id in &ended {
                        let _ = out_tx.send(frame(HEADERS, 0x4 | END_STREAM, *id, STATUS_200));
                    }
                }
            }
        }
    });
    Blocked {
        addr,
        tls,
        blocked,
        release,
        frames,
        #[cfg(target_os = "linux")]
        wire: None,
    }
}

/// Запрос в своей задаче, в `PriorityHandle::scope`, если ручка есть.
fn spawn_fetch(c: &Arc<Client>, req: FetchRequest, h: Option<PriorityHandle>) -> JoinHandle<u16> {
    let c = c.clone();
    tokio::spawn(async move {
        match h {
            Some(h) => h.scope(c.fetch(req)).await,
            None => c.fetch(req).await,
        }
        .expect("ответ")
        .status
    })
}

/// POST уровня IDLE с телом [`POST_BODY`]: поток 1 забивает сокет.
fn spawn_post(c: &Arc<Client>, doc: &str, h: &PriorityHandle) -> JoinHandle<u16> {
    h.set(RequestPriority::Idle).unwrap();
    let req = FetchRequest {
        method: "POST".into(),
        body: Some(vec![0; POST_BODY]),
        ..FetchRequest::subresource(format!("{doc}post"), sub(doc, Destination::Empty))
    };
    spawn_fetch(c, req, Some(h.clone()))
}

/// Журнал после `release`: HEADERS, PRIORITY и DATA клиента, кроме DATA
/// потока 1 до первого другого кадра (они могли уйти в сокет до постановки запросов).
async fn finish(s: Blocked, tasks: Vec<JoinHandle<u16>>) -> Vec<Frame> {
    s.queued().await;
    #[cfg(target_os = "linux")]
    s.wire.as_ref().expect("сначала fill").0.set_send_buffer(SOCKET_BUFFER);
    s.release.send(()).unwrap();
    for t in tasks {
        assert_eq!(t.await.unwrap(), 200);
    }
    let mut frames = s.frames.lock().unwrap().clone();
    frames.retain(|f| matches!(f.0, HEADERS | PRIORITY | DATA));
    let first = frames.iter().position(|f| !(f.0 == DATA && f.2 == 1)).expect("кадры кроме DATA потока 1");
    frames[first..].to_vec()
}

type Summary = (u8, u32, Option<(u32, u8, bool)>);

/// Сводка журнала: HEADERS и PRIORITY — (вид, поток, приоритет), подряд идущие
/// DATA одного потока — одной записью (вид, поток, None).
fn summary(frames: &[Frame]) -> Vec<Summary> {
    let mut out: Vec<Summary> = Vec::new();
    for (kind, flags, stream, payload) in frames {
        match *kind {
            DATA if out.last() == Some(&(DATA, *stream, None)) => {}
            DATA => out.push((DATA, *stream, None)),
            HEADERS | PRIORITY => out.push((*kind, *stream, priority_of(*kind, *flags, payload))),
            _ => {}
        }
    }
    out
}

/// Старший уровень — первым, номер потока — при записи HEADERS: картинка
/// (LOW) поставлена раньше навигации (HIGHEST), а на проводе навигация —
/// поток 3 перед картинкой — поток 5; оба — раньше оставшегося тела POST
/// (IDLE).
#[tokio::test]
async fn h2_write_queue_highest_level_first() {
    let mut s = blocked_server(3).await;
    let doc = doc(s.addr);
    let c = Arc::new(client(s.addr, &s.tls));
    let post = spawn_post(&c, &doc, &PriorityHandle::new());
    s.fill().await;
    let image = spawn_fetch(&c, FetchRequest::subresource(format!("{doc}img"), sub(&doc, Destination::Image)), None);
    s.queued().await;
    let nav = spawn_fetch(&c, FetchRequest::navigate(&doc), None);
    let frames = finish(s, vec![post, image, nav]).await;
    assert_eq!(
        summary(&frames),
        [
            (HEADERS, 3, Some((0, wire_weight(0), true))),
            (HEADERS, 5, Some((3, wire_weight(2), true))),
            (DATA, 1, None),
        ]
    );
}

/// `PriorityHandle::set` переносит ещё не записанные кадры потока в конец
/// нового уровня: картинка (LOW → HIGHEST) обгоняет скрипт (MEDIUM), HEADERS
/// несёт новый приоритет, кадра PRIORITY у незаписанного потока нет; тело
/// POST (IDLE → HIGHEST) встаёт за картинкой и уходит целиком раньше скрипта.
#[tokio::test]
async fn h2_write_queue_set_moves_writes() {
    let mut s = blocked_server(3).await;
    let doc = doc(s.addr);
    let c = Arc::new(client(s.addr, &s.tls));
    let post_h = PriorityHandle::new();
    let post = spawn_post(&c, &doc, &post_h);
    s.fill().await;
    let image_h = PriorityHandle::new();
    let image = spawn_fetch(
        &c,
        FetchRequest::subresource(format!("{doc}img"), sub(&doc, Destination::Image)),
        Some(image_h.clone()),
    );
    s.queued().await;
    let script = spawn_fetch(&c, FetchRequest::subresource(format!("{doc}js"), sub(&doc, Destination::Script)), None);
    s.queued().await;
    image_h.set(RequestPriority::Highest).unwrap();
    post_h.set(RequestPriority::Highest).unwrap();
    let frames = finish(s, vec![post, image, script]).await;
    let streams: Vec<Frame> = frames.iter().filter(|f| f.0 != PRIORITY).cloned().collect();
    assert_eq!(
        summary(&streams),
        [
            // Картинка — HIGHEST за потоком 1, уже ставшим HIGHEST.
            (HEADERS, 3, Some((1, wire_weight(0), true))),
            (DATA, 1, None),
            (HEADERS, 5, Some((3, wire_weight(1), true))),
        ]
    );
    let end = frames.iter().position(|f| f.0 == DATA && f.2 == 1 && f.1 & END_STREAM != 0);
    let script_at = frames.iter().position(|f| f.0 == HEADERS && f.2 == 5);
    assert!(end < script_at, "тело POST целиком раньше скрипта");
    assert!(
        frames.iter().all(|f| f.0 != PRIORITY || f.2 == 1),
        "PRIORITY только у записанного потока: {:?}",
        summary(&frames)
    );
}

/// Байты, освобождённые разом, решают WINDOW_UPDATE сессии и потока: сессии —
/// первым (`SpdySession::IncreaseRecvWindowSize` раньше
/// `SpdyStream::IncreaseRecvWindowSize`, spdy_session.cc:3026,
/// spdy_stream.cc:486). Поток A — 4718592 байт, поток B — 193 кадра по 16384:
/// на последнем неподтверждённых байт сессии 7880704 > 15 МиБ / 2, потока B
/// 3162112 > 6 МиБ / 2. Конец B сервер шлёт, когда получил WINDOW_UPDATE B.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_window_update_session_before_stream() {
    const CHUNK: usize = 16384;
    const A: usize = 288 * CHUNK;
    const B: usize = 193 * CHUNK;
    let updates: Arc<Mutex<Vec<(u32, u32)>>> = Arc::default();
    let log = updates.clone();
    let (addr, tls) = listen(vec![], move |io| async move {
        let (mut rd, mut wr) = tokio::io::split(io);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(b) = out_rx.recv().await {
                // Без flush конец остаётся в буфере TLS, если сокет был забит.
                if wr.write_all(&b).await.is_err() || wr.flush().await.is_err() {
                    return;
                }
            }
        });
        let chunk = frame(DATA, 0, 0, &[0; CHUNK]);
        let data = |stream: u32, n: usize, end: bool| {
            let mut o = Vec::new();
            for i in 0..n {
                let mut f = chunk.clone();
                f[5..9].copy_from_slice(&stream.to_be_bytes());
                if end && i + 1 == n {
                    f[4] = END_STREAM;
                }
                o.extend(f);
            }
            o
        };
        let mut streams = Vec::new();
        while let Some((kind, flags, stream, payload)) = read_frame(&mut rd).await {
            match kind {
                SETTINGS if flags & ACK == 0 => {
                    let _ = out_tx.send(frame(SETTINGS, ACK, 0, &[]));
                }
                HEADERS => {
                    streams.push(stream);
                    let _ = out_tx.send(frame(HEADERS, 0x4, stream, STATUS_200));
                    let _ = out_tx.send(if streams.len() == 1 {
                        data(stream, A / CHUNK, true)
                    } else {
                        data(stream, B / CHUNK, false)
                    });
                }
                WINDOW_UPDATE => {
                    log.lock().unwrap().push((stream, u32_at(&payload, 0) & 0x7fff_ffff));
                    if streams.len() == 2 && stream == streams[1] {
                        let _ = out_tx.send(data(stream, 1, true));
                    }
                }
                _ => {}
            }
        }
    })
    .await;
    let c = client(addr, &tls);
    let a = c.fetch(FetchRequest::navigate(doc(addr))).await.expect("ответ A");
    assert_eq!(a.body.len(), A);
    let b = c.fetch(FetchRequest::navigate(format!("{}b", doc(addr)))).await.expect("ответ B");
    assert_eq!(b.body.len(), B + CHUNK);
    let updates = updates.lock().unwrap().clone();
    let at = updates.iter().position(|u| *u == (3, 3_162_112)).unwrap_or_else(|| panic!("WINDOW_UPDATE B: {updates:?}"));
    assert_eq!(updates[at - 1], (0, 7_880_704), "сессия перед потоком: {updates:?}");
}

/// Ждущие места (SETTINGS_MAX_CONCURRENT_STREAMS = 1) открываются по уровню, а
/// не по порядку запросов (`SpdySession::GetNextPendingStreamRequest`,
/// spdy_session.cc:1805): картинка, скрипт, навигация — на проводе навигация,
/// скрипт, картинка. Отменённый до открытия запрос не пишет ничего.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_pending_open_by_priority() {
    let log: Arc<Mutex<Vec<Summary>>> = Arc::default();
    let frames = log.clone();
    let (opened_tx, opened) = oneshot::channel();
    let (release, release_rx) = oneshot::channel::<()>();
    let (addr, tls) = listen(vec![(3, 1)], move |mut io| async move {
        let mut first = Some((opened_tx, release_rx));
        while let Some((kind, flags, stream, payload)) = read_frame(&mut io).await {
            if kind == SETTINGS && flags & ACK == 0 {
                io.write_all(&frame(SETTINGS, ACK, 0, &[])).await.unwrap();
            }
            if !matches!(kind, HEADERS | DATA | RST_STREAM) {
                continue;
            }
            log.lock().unwrap().push((kind, stream, priority_of(kind, flags, &payload)));
            if let Some((opened_tx, release_rx)) = first.take() {
                opened_tx.send(()).unwrap();
                release_rx.await.unwrap();
            }
            if kind == HEADERS {
                io.write_all(&frame(HEADERS, 0x4 | END_STREAM, stream, STATUS_200)).await.unwrap();
            }
        }
    })
    .await;
    let doc = doc(addr);
    let c = Arc::new(client(addr, &tls));
    let mut tasks = vec![spawn_fetch(&c, FetchRequest::navigate(&doc), None)];
    opened.await.unwrap();
    let mut waiting = Vec::new();
    for req in [
        FetchRequest::subresource(format!("{doc}img"), sub(&doc, Destination::Image)),
        FetchRequest::navigate(format!("{doc}cancelled")),
        FetchRequest::subresource(format!("{doc}js"), sub(&doc, Destination::Script)),
        FetchRequest::navigate(format!("{doc}frame")),
    ] {
        tokio::time::sleep(SETTLE).await;
        waiting.push(spawn_fetch(&c, req, None));
    }
    tokio::time::sleep(SETTLE).await;
    let cancelled = waiting.remove(1);
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    tokio::time::sleep(SETTLE).await;
    release.send(()).unwrap();
    tasks.extend(waiting);
    for t in tasks {
        assert_eq!(t.await.unwrap(), 200);
    }
    let seen: Vec<_> = frames.lock().unwrap().iter().map(|(k, id, p)| (*k, *id, p.map(|p| p.1))).collect();
    assert_eq!(
        seen,
        [
            (HEADERS, 1, Some(wire_weight(0))),
            (HEADERS, 3, Some(wire_weight(0))),
            (HEADERS, 5, Some(wire_weight(1))),
            (HEADERS, 7, Some(wire_weight(2))),
        ]
    );
}

/// POST, отменённый в очереди до записи HEADERS: ни HEADERS, ни DATA, ни
/// RST_STREAM; его место (предел 2) и номер получает ждущий запрос
/// (`SpdySession::CloseCreatedStream`, spdy_session.cc:1266, :1872).
#[tokio::test]
async fn h2_cancelled_unsent_post() {
    let mut s = blocked_server_with(vec![(3, 2)], 2).await;
    let doc = doc(s.addr);
    let c = Arc::new(client(s.addr, &s.tls));
    let post = spawn_post(&c, &doc, &PriorityHandle::new());
    s.fill().await;
    let unsent = FetchRequest {
        method: "POST".into(),
        body: Some(vec![1; 100_000]),
        ..FetchRequest::subresource(format!("{doc}unsent"), sub(&doc, Destination::Empty))
    };
    let unsent = spawn_fetch(&c, unsent, None);
    s.queued().await;
    let image = spawn_fetch(&c, FetchRequest::subresource(format!("{doc}img"), sub(&doc, Destination::Image)), None);
    s.queued().await;
    unsent.abort();
    assert!(unsent.await.unwrap_err().is_cancelled());
    let log = s.frames.clone();
    let frames = finish(s, vec![post, image]).await;
    assert_eq!(summary(&frames), [(HEADERS, 3, Some((0, wire_weight(2), true))), (DATA, 1, None)]);
    assert!(log.lock().unwrap().iter().all(|f| f.0 != RST_STREAM), "RST_STREAM незаписанного потока");
}

/// Обрыв соединения при непустой очереди: записываемый, стоящие в очереди и
/// ждущий места запросы получают ошибку, никто не виснет.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_connection_lost_with_queue() {
    let (blocked_tx, blocked) = oneshot::channel();
    let (release, release_rx) = oneshot::channel::<()>();
    let (addr, tls) = listen(vec![(3, 3), (4, 0x7fff_ffff)], move |mut io| async move {
        io.write_all(&window_update(0, 0x7fff_ffff - 65535)).await.unwrap();
        while read_frame(&mut io).await.expect("HEADERS").0 != HEADERS {}
        blocked_tx.send(()).unwrap();
        release_rx.await.unwrap();
    })
    .await;
    let doc = doc(addr);
    let c = Arc::new(client(addr, &tls));
    let post = |path: &str| FetchRequest {
        method: "POST".into(),
        body: Some(vec![0; POST_BODY]),
        ..FetchRequest::subresource(format!("{doc}{path}"), sub(&doc, Destination::Empty))
    };
    let spawn = |req| {
        let c = c.clone();
        tokio::spawn(async move { c.fetch(req).await.map(|r| r.status) })
    };
    let mut tasks = vec![spawn(post("a"))];
    blocked.await.unwrap();
    for req in [
        post("b"),
        FetchRequest::subresource(format!("{doc}img"), sub(&doc, Destination::Image)),
        FetchRequest::navigate(&doc),
    ] {
        tokio::time::sleep(SETTLE).await;
        tasks.push(spawn(req));
    }
    tokio::time::sleep(SETTLE).await;
    assert!(tasks.iter().all(|t| !t.is_finished()));
    release.send(()).unwrap();
    for t in tasks {
        let r = tokio::time::timeout(Duration::from_secs(30), t).await.expect("запрос завис");
        assert!(r.expect("паника").is_err());
    }
}

/// Кадры сервера для потоков, которых у клиента уже нет (завершённый и
/// отменённый): ни RST_STREAM, ни GOAWAY, окно соединения восполняется,
/// следующий запрос идёт по той же сессии (`active_streams_`,
/// spdy_session.cc:2890, :3007, :3193).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_frames_on_closed_streams() {
    /// Кадров DATA на поток: вместе — больше половины окна сессии (15 МБ).
    const CHUNKS: usize = 300;
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    let (seen_tx, seen_rx) = oneshot::channel::<()>();
    let (log_tx, log_rx) = oneshot::channel::<Vec<Frame>>();
    let (addr, tls) = listen(vec![], move |mut io| async move {
        let mut log = Vec::new();
        while read_frame(&mut io).await.expect("HEADERS 1").0 != HEADERS {}
        io.write_all(&frame(HEADERS, 0x4 | END_STREAM, 1, STATUS_200)).await.unwrap();
        while read_frame(&mut io).await.expect("HEADERS 3").0 != HEADERS {}
        cancel_tx.send(()).unwrap();
        while read_frame(&mut io).await.expect("RST_STREAM 3").0 != RST_STREAM {}
        for id in [1, 3] {
            // `:status: 200`, `x-a: 1` с записью в таблицу HPACK.
            io.write_all(&frame(HEADERS, 0x4, id, b"\x88\x40\x03x-a\x011")).await.unwrap();
            for _ in 0..CHUNKS {
                io.write_all(&frame(DATA, 0, id, &[0; 16384])).await.unwrap();
            }
            io.write_all(&frame(HEADERS, 0x4 | END_STREAM, id, b"\xbe")).await.unwrap();
        }
        // Кадры идут по порядку: ACK на PING — всё перед ним клиент разобрал.
        io.write_all(&frame(PING, 0, 0, &[0; 8])).await.unwrap();
        io.flush().await.unwrap();
        loop {
            let f = read_frame(&mut io).await.expect("ACK на PING");
            if (f.0, f.1) == (PING, ACK) {
                break;
            }
            log.push(f);
        }
        seen_tx.send(()).unwrap();
        loop {
            let f = read_frame(&mut io).await.expect("HEADERS 5");
            log.push(f);
            if log.last().unwrap().0 == HEADERS {
                break;
            }
        }
        io.write_all(&frame(HEADERS, 0x4 | END_STREAM, 5, STATUS_200)).await.unwrap();
        log_tx.send(log).unwrap();
        while read_frame(&mut io).await.is_some() {}
    })
    .await;
    let doc = doc(addr);
    let c = Arc::new(client(addr, &tls));
    let req = |path: &str| FetchRequest::subresource(format!("{doc}{path}"), sub(&doc, Destination::Image));
    assert_eq!(spawn_fetch(&c, req("a"), None).await.unwrap(), 200);
    let cancelled = spawn_fetch(&c, req("b"), None);
    cancel_rx.await.unwrap();
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    seen_rx.await.unwrap();
    assert_eq!(spawn_fetch(&c, req("c"), None).await.unwrap(), 200);
    let log = log_rx.await.unwrap();
    let kinds: Vec<_> = log.iter().map(|f| (f.0, f.2)).filter(|f| f.0 != SETTINGS && *f != (WINDOW_UPDATE, 0)).collect();
    assert_eq!(kinds, [(HEADERS, 5)]);
    let window: u32 = log.iter().filter(|f| f.0 == WINDOW_UPDATE).map(|f| u32_at(&f.3, 0)).sum();
    assert!(window as usize > CHUNKS * 16384, "окно соединения не восполнено: {window}");
}

/// Вес HEADERS главного скрипта воркера — из его срочности 4 (`net::IDLE`), как у прочих видов
/// (`SpdySession::CreateHeaders`). Съёмка Chrome 157, Linux и Windows: 110 у `Worker` и `SharedWorker`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_script_weight_follows_urgency() {
    let main = |d| (d, RequestMode::SameOrigin, false, 4);
    // Синхронные: `importScripts` и XHR (там же — 256).
    let sync = |d, mode| (d, mode, true, 0);
    for (d, mode, synchronous, urgency) in
        [main(Destination::Worker), main(Destination::SharedWorker), sync(Destination::Script, RequestMode::NoCors), sync(Destination::Empty, RequestMode::Cors)]
    {
        let log: Arc<Mutex<Vec<Summary>>> = Arc::default();
        let frames = log.clone();
        let (addr, tls) = listen(Vec::new(), move |mut io| async move {
            while let Some((kind, flags, stream, payload)) = read_frame(&mut io).await {
                if kind == SETTINGS && flags & ACK == 0 {
                    io.write_all(&frame(SETTINGS, ACK, 0, &[])).await.unwrap();
                }
                if kind == HEADERS {
                    log.lock().unwrap().push((kind, stream, priority_of(kind, flags, &payload)));
                    io.write_all(&frame(HEADERS, 0x4 | END_STREAM, stream, STATUS_200)).await.unwrap();
                }
            }
        })
        .await;
        let doc = doc(addr);
        let main = Subresource { mode, synchronous, ..sub(&doc, d) };
        assert_eq!(client(addr, &tls).fetch(FetchRequest::subresource(format!("{doc}w.js"), main)).await.unwrap().status, 200);
        assert_eq!(*frames.lock().unwrap(), [(HEADERS, 1, Some((0, wire_weight(urgency), true)))], "{d:?}");
    }
}
