//! Приоритет потока HTTP/2 на запрос (ADR 030): свой сервер на 127.0.0.1
//! читает кадры HEADERS и сообщает их приоритет. Правило зависимости —
//! Chromium `Http2PriorityDependencies` (поток зависит от последнего открытого
//! потока той же срочности или ближайшей более высокой, иначе от 0); вес — по
//! срочности (`Spdy3PriorityToHttp2Weight`). Сверка с Chrome — ворота `./x net`.

use crate::common;

use std::{collections::HashMap, net::SocketAddr, sync::Arc};

use common::*;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::JoinHandle,
};
use untra_net::{
    Client, Credentials, Destination, FetchRequest, PriorityHandle, ReferrerPolicy, RequestMode, RequestPriority,
    ResolveOverride, Subresource,
};

/// Кадр HEADERS или PRIORITY клиента: вид, поток и приоритет (зависимость,
/// вес на проводе, исключительный), если он есть.
#[derive(Debug)]
struct Seen {
    kind: u8,
    stream: u32,
    priority: Option<(u32, u8, bool)>,
}

const HEADERS: u8 = 1;
const PRIORITY: u8 = 2;
const SETTINGS: u8 = 4;

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// Сервер HTTP/2 на готовом соединении: пустой SETTINGS, подтверждение SETTINGS
/// клиента, о каждом HEADERS — в канал; на поток из второго канала отвечает
/// `:status: 200` (HPACK, статическая таблица, индекс 8) с END_STREAM.
fn serve_frames<S>(io: S) -> (UnboundedReceiver<Seen>, UnboundedSender<u32>)
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(io);
    let (seen_tx, seen_rx) = unbounded_channel();
    let (out_tx, mut out_rx) = unbounded_channel::<Vec<u8>>();
    let (respond_tx, mut respond_rx) = unbounded_channel::<u32>();
    tokio::spawn(async move {
        while let Some(b) = out_rx.recv().await {
            if wr.write_all(&b).await.is_err() {
                return;
            }
        }
    });
    let out = out_tx.clone();
    tokio::spawn(async move {
        while let Some(id) = respond_rx.recv().await {
            // END_STREAM | END_HEADERS
            let _ = out.send(frame(HEADERS, 0x5, id, &[0x88]));
        }
    });
    tokio::spawn(async move {
        let _ = out_tx.send(frame(SETTINGS, 0, 0, &[]));
        let mut preface = [0u8; 24];
        if rd.read_exact(&mut preface).await.is_err() {
            return;
        }
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
        loop {
            let mut head = [0u8; 9];
            if rd.read_exact(&mut head).await.is_err() {
                return;
            }
            let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
            let (kind, flags) = (head[3], head[4]);
            let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
            let mut payload = vec![0u8; len];
            if rd.read_exact(&mut payload).await.is_err() {
                return;
            }
            match kind {
                SETTINGS if flags & 0x1 == 0 => {
                    let _ = out_tx.send(frame(SETTINGS, 0x1, 0, &[]));
                }
                HEADERS => {
                    let mut p = &payload[..];
                    if flags & 0x8 != 0 {
                        p = &p[1..];
                    }
                    let priority = (flags & 0x20 != 0).then(|| {
                        let d = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
                        (d & 0x7fff_ffff, p[4], d & 0x8000_0000 != 0)
                    });
                    let _ = seen_tx.send(Seen { kind, stream, priority });
                }
                PRIORITY => {
                    let d = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let priority = Some((d & 0x7fff_ffff, payload[4], d & 0x8000_0000 != 0));
                    let _ = seen_tx.send(Seen { kind, stream, priority });
                }
                _ => {}
            }
        }
    });
    (seen_rx, respond_tx)
}

/// Chromium `spdy::Spdy3PriorityToHttp2Weight` на проводе (вес − 1).
fn wire_weight(urgency: u8) -> u8 {
    let w = (255.9_f32 / 7.0 * f32::from(7 - urgency)) as u16 + 1;
    u8::try_from(w - 1).unwrap()
}

fn sub(doc: &str, destination: Destination, mode: RequestMode, async_or_defer: bool) -> Subresource {
    Subresource {
        destination,
        mode,
        credentials: Credentials::SameOrigin,
        initiator: url::Url::parse(doc).unwrap().origin().ascii_serialization(),
        referrer: Some(doc.to_string()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer,
        synchronous: false,
        headers: Vec::new(),
        redirect: untra_net::RedirectMode::Follow,
        source: untra_net::RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

/// Клиент Untra против своего сервера кадров (TLS, ALPN h2): запросы
/// посылаются по одному (следующий — после того, как сервер увидел HEADERS
/// предыдущего), ответы — по команде, поэтому открытые потоки известны.
#[tokio::test]
async fn per_request_priority_reaches_the_wire() {
    let (mut h, doc) = Untra::start().await;

    // Документ (срочность 0): открытых потоков нет — от 0.
    let (n, p) = h.send(FetchRequest::navigate(&doc)).await;
    assert_eq!(p, (0, wire_weight(0), true));
    let s = |d, m, a| FetchRequest::subresource(format!("{doc}x"),sub(&doc, d, m, a));
    let (a, pa) = h.send(s(Destination::Script, RequestMode::NoCors, false)).await;
    let (b, pb) = h.send(s(Destination::Style, RequestMode::NoCors, false)).await;
    let (c, pc) = h.send(s(Destination::Image, RequestMode::NoCors, false)).await;
    let (d, pd) = h.send(s(Destination::Script, RequestMode::NoCors, true)).await;
    let (e, pe) = h.send(s(Destination::Empty, RequestMode::Cors, false)).await;
    let (_, pf) = h.send(s(Destination::Script, RequestMode::NoCors, true)).await;
    // Документ ещё открыт: скрипт (1) — за ним, стиль (0) — тоже за ним (та же
    // срочность), картинка (2) — за скриптом, `async` (3) — за картинкой,
    // fetch (1) — за последним потоком срочности 1, второй `async` — за первым.
    assert_eq!(pa, (n, wire_weight(1), true));
    assert_eq!(pb, (n, wire_weight(0), true));
    assert_eq!(pc, (a, wire_weight(2), true));
    assert_eq!(pd, (c, wire_weight(3), true));
    assert_eq!(pe, (a, wire_weight(1), true));
    assert_eq!(pf, (d, wire_weight(3), true));

    // Закрытые потоки выпадают: после ответа на fetch и картинку новая картинка
    // зависит от скрипта; после ответа на документ, стиль и скрипт запрос
    // срочности 1 зависит от 0, картинка — от открытой картинки.
    h.done(&[e, c]).await;
    let (g, pg) = h.send(s(Destination::Image, RequestMode::NoCors, false)).await;
    assert_eq!(pg, (a, wire_weight(2), true));
    h.done(&[n, b, a]).await;
    let (_, ph) = h.send(s(Destination::Empty, RequestMode::Cors, false)).await;
    assert_eq!(ph, (0, wire_weight(1), true));
    let (_, pi) = h.send(s(Destination::Image, RequestMode::NoCors, false)).await;
    assert_eq!(pi, (g, wire_weight(2), true));
}

/// Пропатченный `http2` (third_party/http2) через `wreq` на одном соединении
/// HTTP/2 (prior knowledge): запрос без расширения `StreamPriority` — приоритет
/// соединения (`headers_stream_dependency`), с ним — свой вес и зависимость;
/// потоки без расширения в дерево зависимостей не входят.
#[tokio::test]
async fn http2_extension_and_fallback() {
    use wreq::http2::{Http2Options, StreamDependency, StreamId, StreamPriority};
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let mut server = Some(tokio::spawn(async move { serve_frames(l.accept().await.unwrap().0) }));
    let opts = Http2Options::builder()
        .headers_stream_dependency(StreamDependency::new(StreamId::from(0), 200, false))
        .build();
    let client = wreq::Client::builder()
        .no_proxy()
        .http2_only()
        .http2_options(opts)
        .build()
        .unwrap();
    let url = format!("http://{addr}/");
    let mut seen = None;
    let mut keep = Vec::new();
    let mut send = async |p: Option<StreamPriority>| {
        let (c, req) = client.get(url.as_str()).build_split();
        let mut req = req.unwrap();
        if let Some(p) = p {
            req.extensions_mut().insert(p);
        }
        keep.push(tokio::spawn(async move { c.execute(req).await.map(|r| r.status()) }));
        if let Some(h) = server.take() {
            seen = Some(h.await.unwrap());
        }
        let s = seen.as_mut().unwrap().0.recv().await.unwrap();
        (s.stream, s.priority)
    };
    let (_, p1) = send(None).await;
    assert_eq!(p1, Some((0, 200, false)));
    let (s2, p2) = send(Some(StreamPriority::new(1, 219, true))).await;
    assert_eq!(p2, Some((0, 219, true)), "поток без расширения не родитель");
    let (_, p3) = send(Some(StreamPriority::new(2, 182, true))).await;
    assert_eq!(p3, Some((s2, 182, true)));
    let (_, p4) = send(None).await;
    assert_eq!(p4, Some((0, 200, false)));
}

/// Клиент Untra и соединение сервера кадров: открытые запросы по потоку.
struct Untra {
    client: Arc<Client>,
    conn_rx: UnboundedReceiver<(UnboundedReceiver<Seen>, UnboundedSender<u32>)>,
    conn: Option<(UnboundedReceiver<Seen>, UnboundedSender<u32>)>,
    pending: HashMap<u32, JoinHandle<u16>>,
}

impl Untra {
    /// Сервер кадров (TLS, ALPN h2) на 127.0.0.1 и клиент Untra к нему; URL документа.
    async fn start() -> (Untra, String) {
        let tls = tls();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = l.local_addr().unwrap();
        let acceptor = tls.acceptor.clone();
        let (conn_tx, conn_rx) = unbounded_channel();
        tokio::spawn(async move {
            let (tcp, _) = l.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let _ = conn_tx.send(serve_frames(tls));
        });
        let resolve: ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
        let client = Arc::new(
            Client::builder(profile())
                .ca_pem(tls.ca_pem.into_bytes())
                .allow_private(true)
                .resolve(resolve)
                .build()
                .unwrap(),
        );
        let doc = format!("https://a.test:{}/", addr.port());
        let h = Untra {
            client,
            conn_rx,
            conn: None,
            pending: HashMap::new(),
        };
        (h, doc)
    }

    /// Посылает запрос и ждёт его HEADERS на сервере: поток и приоритет.
    async fn send(&mut self, req: FetchRequest) -> (u32, (u32, u8, bool)) {
        self.send_scoped(req, None).await
    }

    /// [`Untra::send`] внутри `PriorityHandle::scope`.
    async fn send_scoped(&mut self, req: FetchRequest, h: Option<PriorityHandle>) -> (u32, (u32, u8, bool)) {
        let c = self.client.clone();
        let task = tokio::spawn(async move {
            match h {
                Some(h) => h.scope(c.fetch(req)).await,
                None => c.fetch(req).await,
            }
            .unwrap()
            .status
        });
        if self.conn.is_none() {
            self.conn = Some(self.conn_rx.recv().await.unwrap());
        }
        let seen = self.conn.as_mut().unwrap().0.recv().await.unwrap();
        assert_eq!(seen.kind, HEADERS, "поток {}", seen.stream);
        self.pending.insert(seen.stream, task);
        (seen.stream, seen.priority.expect("HEADERS без приоритета"))
    }

    /// Следующие `n` кадров PRIORITY: (поток, зависимость, вес, исключительный).
    async fn priority_frames(&mut self, n: usize) -> Vec<(u32, u32, u8, bool)> {
        let mut out = Vec::new();
        while out.len() < n {
            let seen = self.conn.as_mut().unwrap().0.recv().await.unwrap();
            assert_eq!(seen.kind, PRIORITY, "поток {}", seen.stream);
            let (d, w, e) = seen.priority.unwrap();
            out.push((seen.stream, d, w, e));
        }
        out
    }

    /// Отвечает на потоки и ждёт, пока клиент получит ответы (потоки закрыты).
    async fn done(&mut self, ids: &[u32]) {
        for id in ids {
            self.conn.as_ref().unwrap().1.send(*id).unwrap();
            let task = self.pending.remove(id).unwrap();
            assert_eq!(task.await.unwrap(), 200);
        }
    }
}

/// Смена приоритета загрузки (Chromium `SpdySession::UpdateStreamPriority`):
/// открытый поток переходит в дереве зависимостей
/// (`Http2PriorityDependencies::OnStreamUpdate`), кадры PRIORITY — по
/// изменениям; заданный до отправки приоритет — в HEADERS.
#[tokio::test]
async fn priority_change_sends_priority_frames() {
    let (mut h, doc) = Untra::start().await;
    let s = |d, m| FetchRequest::subresource(format!("{doc}x"), sub(&doc, d, m, false));
    let (n, _) = h.send(FetchRequest::navigate(&doc)).await;
    let script = PriorityHandle::new();
    let (a, pa) = h.send_scoped(s(Destination::Script, RequestMode::NoCors), Some(script.clone())).await;
    assert_eq!(pa, (n, wire_weight(1), true));
    let (c, pc) = h.send(s(Destination::Image, RequestMode::NoCors)).await;
    assert_eq!(pc, (a, wire_weight(2), true));

    // Тот же уровень (MEDIUM — срочность 1): ничего. Скрипт в LOWEST (3):
    // его потомок (картинка) — к его прежнему родителю, сам — за картинкой.
    script.set(RequestPriority::Medium).unwrap();
    script.set(RequestPriority::Lowest).unwrap();
    assert_eq!(
        h.priority_frames(2).await,
        [(c, n, wire_weight(2), true), (a, c, wire_weight(3), true)]
    );

    // Задан до отправки: картинка с HIGHEST — за документом, с весом
    // срочности 0, без кадра PRIORITY.
    let image = PriorityHandle::new();
    image.set(RequestPriority::Highest).unwrap();
    let (_, pi) = h.send_scoped(s(Destination::Image, RequestMode::NoCors), Some(image)).await;
    assert_eq!(pi, (n, wire_weight(0), true));

    // Закрытый поток: ничего; следующая смена открытого потока — кадры без него.
    h.done(&[a]).await;
    script.set(RequestPriority::Highest).unwrap();
    let (_, pj) = h.send(s(Destination::Image, RequestMode::NoCors)).await;
    assert_eq!(pj, (c, wire_weight(2), true), "после закрытого потока — HEADERS, не PRIORITY");
}
