//! TCP-сервер: HTTP-маршруты `/json/*` и WebSocket `/devtools/browser/<id>`.

use crate::dispatch::{Connection, LiveRoutes, PageCall, Step};
use crate::held::{Held, Item, Put, Waiting};
use crate::hub::{Backlog, Charge, Events, Hub, Queued, TargetEvent, never_dropped};
use crate::http::{self, Head};
use crate::types::{Backend, CdpError, Config, PageReply, TargetInfo};
use crate::ws::{self, Frame, Opcode};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

/// Срок на голову запроса и на недоприсланный кадр WebSocket.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// Простой постоянного HTTP-соединения между запросами.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
/// Предел тела обычного запроса.
const MAX_BODY: usize = 1 << 20;
/// Отложенных событий (ждут команду, что может изменить их маршрут) не больше (дальше — отбрасываются, как при переполнении очереди).
const MAX_PENDING: usize = crate::hub::QUEUE;
const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
/// Предел одновременных соединений.
pub const MAX_CONNECTIONS: usize = 256;
/// Предел соединений, ещё не приславших разобранную и авторизованную голову запроса. Место из `MAX_CONNECTIONS`
/// (или `--max-connections`) занимается только после авторизации. Каждое такое соединение живёт не дольше
/// `HEAD_TIMEOUT` (плюс отказ до 2 с), но за эти секунды молчащие клиенты могли бы занять все места: поэтому при
/// переполнении закрывается самое старое неавторизованное соединение, а не отказывается новое, — клиент с токеном
/// присылает голову сразу и до вытеснения доходит. Отдельных задач отказа нет: ответ 401/503 идёт из задачи соединения.
pub const MAX_PRE_AUTH_CONNECTIONS: usize = 512;

pub struct Server {
    listener: TcpListener,
    cfg: Arc<Config>,
    backend: Arc<dyn Backend>,
    hub: Arc<Hub>,
    slots: Arc<Semaphore>,
    pre_auth: Arc<PreAuth>,
    access: Arc<http::Access>,
    human: Option<Arc<crate::human::HumanInput>>,
    handoff: Option<Arc<crate::handoff::Handoff>>,
}

impl Server {
    pub async fn bind(addr: SocketAddr, cfg: Config, backend: Arc<dyn Backend>) -> io::Result<Server> {
        Ok(Server { listener: TcpListener::bind(addr).await?, cfg: Arc::new(cfg), backend, hub: Hub::new(), slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)), pre_auth: Arc::new(PreAuth::default()), access: Arc::new(http::Access::default()), human: None, handoff: None })
    }

    /// Привязка к `127.0.0.1:<port>` (порт 0 — любой свободный): умолчание, наружу не слушаем.
    pub async fn bind_local(port: u16, cfg: Config, backend: Arc<dyn Backend>) -> io::Result<Server> {
        Self::bind(SocketAddr::from(([127, 0, 0, 1], port)), cfg, backend).await
    }

    /// Предел одновременных соединений (умолчание — `MAX_CONNECTIONS`); сверх него — 503 и закрытие.
    pub fn with_max_connections(mut self, n: usize) -> Server {
        self.slots = Arc::new(Semaphore::new(n));
        self
    }

    /// Токен доступа: каждый HTTP- и WebSocket-запрос обязан нести его (`Authorization: Bearer` или `?token=`), иначе 401.
    pub fn with_token(mut self, token: Vec<u8>) -> Server {
        let a = Arc::try_unwrap(std::mem::take(&mut self.access)).unwrap_or_default();
        self.access = Arc::new(a.with_token(token));
        self
    }

    /// Дополнительные разрешённые Origin WebSocket (`--remote-allow-origins`): точное совпадение или `*`.
    pub fn with_allowed_origins(mut self, list: &[String]) -> Server {
        let a = Arc::try_unwrap(std::mem::take(&mut self.access)).unwrap_or_default();
        self.access = Arc::new(a.with_origins(list));
        self
    }

    /// Человекоподобный `Input.dispatchMouseEvent` на всех соединениях сервера (ADR 016 п. 7); без вызова — как у Chrome.
    pub fn with_human_input(mut self, human: crate::human::HumanInput) -> Server {
        self.human = Some(Arc::new(human));
        self
    }

    /// Окно просмотра для человека: маршруты `/handoff/<цель>` (страница, снимок, «Готово») по токену.
    /// Сервер с окном — только окно: WebSocket лишь `/devtools/page/<цель>?t=<токен>` открытой вкладки,
    /// `/devtools/browser/*` и `/json/*` — 404 (без токена вкладку не видно и не тронуть).
    pub fn with_handoff(mut self, handoff: Arc<crate::handoff::Handoff>) -> Server {
        self.handoff = Some(handoff);
        self
    }

    /// Шина событий: страница/вызывающий шлёт сюда `TargetEvent` (создание цели, `Page.lifecycleEvent`).
    pub fn hub(&self) -> Arc<Hub> {
        self.hub.clone()
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Обслуживает соединения, пока задачу не отменят или клиент не пришлёт `Browser.close` (тогда `Ok`: браузер
    /// гасит вызывающий). Окно просмотра ([`Self::with_handoff`]) браузером не распоряжается.
    pub async fn serve(self) -> io::Result<()> {
        loop {
            let accepted = tokio::select! {
                () = self.hub.quitting(), if self.handoff.is_none() => return Ok(()),
                c = self.listener.accept() => c,
            };
            let (sock, _) = match accepted {
                Ok(c) => c,
                Err(e) if transient_accept_error(&e) => {
                    // Нехватка дескрипторов или оборванное до accept соединение — не повод гасить сервер.
                    eprintln!("untra cdp: accept: {e} (retrying)");
                    tokio::time::sleep(ACCEPT_RETRY).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let (pre, evicted) = PreAuth::enter(&self.pre_auth);
            let _ = sock.set_nodelay(true);
            let (cfg, backend, hub) = (self.cfg.clone(), self.backend.clone(), self.hub.clone());
            let ctx = Ctx { human: self.human.clone(), handoff: self.handoff.clone(), access: self.access.clone(), slots: self.slots.clone(), pre: Some(pre) };
            tokio::spawn(async move {
                // Вытесненное соединение закрывается вместе с отбрасыванием `handle`.
                tokio::select! {
                    _ = handle(sock, cfg, backend, hub, ctx) => {}
                    () = evicted.wait() => {}
                }
            });
        }
    }
}

/// Пауза после временной ошибки `accept`.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// Временные ошибки `accept`: соединение оборвано до приёма, прерывание, нехватка дескрипторов или памяти ядра.
fn transient_accept_error(e: &io::Error) -> bool {
    if matches!(e.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset | io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) {
        return true;
    }
    // EMFILE, ENFILE, ENOMEM, ENOBUFS (Linux) / WSAEMFILE, WSAENOBUFS (Windows).
    matches!(e.raw_os_error(), Some(24 | 23 | 12 | 105 | 10024 | 10055))
}

/// Отказ с закрытием: ответ, `shutdown` и короткое вычитывание остатка запроса — иначе закрытие с непрочитанными
/// данными превращается в RST, который может опередить ответ у клиента.
async fn refuse(mut sock: TcpStream, status: &str, body: &str) {
    let go = async {
        sock.write_all(&text(status, body)).await?;
        sock.shutdown().await?;
        let mut sink = [0u8; 1024];
        while sock.read(&mut sink).await? > 0 {}
        io::Result::Ok(())
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), go).await;
}

/// `EscapeForHTML` Chromium: `& < > " '`.
fn escape_html(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// `DevToolsHttpHandler::SerializeDescriptor`.
fn target_json(t: &TargetInfo, host: &str, cfg: &Config) -> Value {
    let app = if matches!(t.kind.as_str(), "service_worker" | "shared_worker") { "worker_app" } else { "inspector" };
    json!({
        "description": "",
        "devtoolsFrontendUrl": format!(
            "https://chrome-devtools-frontend.appspot.com/serve_rev/{}/{app}.html?ws={host}/devtools/page/{}", cfg.revision, t.id),
        "id": t.id,
        "title": escape_html(&t.title),
        "type": t.kind,
        "url": t.url,
        "webSocketDebuggerUrl": format!("ws://{host}/devtools/page/{}", t.id),
    })
}

fn text(status: &str, body: &str) -> Vec<u8> {
    http::response(status, "text/html", body.as_bytes())
}

fn msg(status: &str, body: &str) -> Vec<u8> {
    http::send_json(status, None, body)
}

/// Ответ на обычный HTTP-запрос (`OnHttpRequest` + `OnJsonRequest` Chrome 157).
fn route(head: &Head, host: &str, cfg: &Config, backend: &dyn Backend, hub: &Hub) -> Vec<u8> {
    if head.header("host").is_some_and(|h| !http::host_allowed(h)) {
        return text("500 Internal Server Error", "Host header is specified and is not an IP address or localhost.");
    }
    let Some(rest) = head.path.strip_prefix("/json") else {
        // `/` (страница обнаружения) и `/devtools/*` (встроенный фронтенд) не обслуживаются.
        return text("404 Not Found", "");
    };
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.split('#').next().unwrap_or("");
    let (command, target_id) = if path.is_empty() {
        ("list", "")
    } else if let Some(c) = path.strip_prefix('/') {
        c.split_once('/').unwrap_or((c, ""))
    } else {
        return msg("404 Not Found", &format!("Malformed query: {}", head.path));
    };
    let for_tab = query.split('&').any(|c| c == "for_tab");
    match command {
        "version" => http::send_json(
            "200 OK",
            Some(&json!({
                "Browser": cfg.product,
                "File-Path-Style": cfg.file_path_style,
                "Protocol-Version": "1.3",
                "User-Agent": cfg.user_agent,
                "V8-Version": cfg.v8_version,
                "WebKit-Version": cfg.webkit_version,
                "webSocketDebuggerUrl": format!("ws://{host}/devtools/browser/{}", cfg.browser_id),
            })),
            "",
        ),
        "list" => http::send_json(
            "200 OK",
            Some(&Value::Array(backend.targets().iter().filter(|t| for_tab || t.kind != "tab").map(|t| target_json(t, host, cfg)).collect())),
            "",
        ),
        "new" => {
            if !head.method.eq_ignore_ascii_case("PUT") {
                return msg(
                    "405 Method Not Allowed",
                    &format!("Using unsafe HTTP verb {} to invoke /json/new. This action supports only PUT verb.", head.method),
                );
            }
            let first = query.split('&').find(|c| !c.is_empty() && !c.starts_with("token=")).unwrap_or("");
            let decoded = http::percent_decode(first);
            let url = if http::valid_url(&decoded) { decoded.as_str() } else { "about:blank" };
            match backend.create_page(url, None) {
                Ok(t) => {
                    hub.publish(None, TargetEvent::Created(t.clone()));
                    http::send_json("200 OK", Some(&target_json(&t, host, cfg)), "")
                }
                Err(_) => msg("500 Internal Server Error", "Could not create new page"),
            }
        }
        "activate" | "close" => {
            let Some(target) = backend.targets().into_iter().find(|t| t.id == target_id) else {
                return msg("404 Not Found", &format!("No such target id: {target_id}"));
            };
            if command == "activate" {
                msg("200 OK", "Target activated")
            } else if backend.close_page(target_id) {
                hub.close_target(target);
                msg("200 OK", "Target is closing")
            } else {
                msg("500 Internal Server Error", &format!("Could not close target id: {target_id}"))
            }
        }
        c => msg("404 Not Found", &format!("Unknown command: {c}")),
    }
}

/// `/handoff/<цель>[/shot|/done]?t=<токен>`: без подходящего токена — 404, как будто маршрута нет.
fn route_handoff(head: &Head, backend: &dyn Backend, handoff: Option<&crate::handoff::Handoff>) -> Vec<u8> {
    let none = || text("404 Not Found", "");
    if head.header("host").is_some_and(|h| !http::host_allowed(h)) {
        return text("500 Internal Server Error", "Host header is specified and is not an IP address or localhost.");
    }
    let Some(h) = handoff else { return none() };
    let rest = head.path.strip_prefix("/handoff/").unwrap_or("");
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (target, action) = path.split_once('/').unwrap_or((path, ""));
    let token = crate::handoff::token_of(query);
    if !h.allows(target, token) {
        return none();
    }
    let private = |ct: &str, body: &[u8], extra: &str| {
        let mut v = format!(
            "HTTP/1.1 200 OK\r\nContent-Length:{}\r\nContent-Type:{ct}\r\nCache-Control:no-store\r\nReferrer-Policy:no-referrer\r\nContent-Security-Policy:frame-ancestors 'none'\r\n{extra}\r\n",
            body.len()
        )
        .into_bytes();
        v.extend_from_slice(body);
        v
    };
    match (head.method.as_str(), action) {
        ("GET", "") => private("text/html; charset=utf-8", h.page(target, token).as_bytes(), ""),
        ("GET", "shot") => {
            let r = backend.page_command(target, "Page.captureScreenshot", &json!({"format": "jpeg", "quality": 70}));
            let jpeg = r.ok().and_then(|v| v.get("data").and_then(Value::as_str).and_then(crate::handoff::base64_decode));
            let Some(jpeg) = jpeg else { return text("503 Service Unavailable", "No screenshot") };
            // Размер окна в CSS-пикселях: человек кликает по снимку, а ввод идёт в координатах страницы.
            let size = backend
                .page_command(target, "Page.getLayoutMetrics", &json!({}))
                .ok()
                .and_then(|m| Some((m["cssVisualViewport"]["clientWidth"].as_f64()?, m["cssVisualViewport"]["clientHeight"].as_f64()?)));
            let extra = size.map(|(w, h)| format!("X-Viewport:{}x{}\r\n", w.round(), h.round())).unwrap_or_default();
            private("image/jpeg", &jpeg, &extra)
        }
        ("POST", "done") if h.finish(target, token) => private("text/plain", b"done", ""),
        _ => none(),
    }
}


/// Неавторизованные соединения по возрасту; переполнение вытесняет самое старое (`MAX_PRE_AUTH_CONNECTIONS`).
#[derive(Default)]
struct PreAuth {
    queue: std::sync::Mutex<VecDeque<(u64, tokio::sync::oneshot::Sender<()>)>>,
    next: std::sync::atomic::AtomicU64,
}

/// Место неавторизованного соединения; освобождается при отбрасывании.
struct PreGuard {
    owner: Arc<PreAuth>,
    id: u64,
}

/// Сигнал вытеснения: срабатывает, только если соединение вытеснено (снятие места сигнала не даёт).
struct Evicted(tokio::sync::oneshot::Receiver<()>);

impl Evicted {
    async fn wait(self) {
        if self.0.await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl PreAuth {
    fn enter(this: &Arc<PreAuth>) -> (PreGuard, Evicted) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let id = this.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut q = this.queue.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() >= MAX_PRE_AUTH_CONNECTIONS {
            if let Some((_, old)) = q.pop_front() {
                let _ = old.send(());
            }
        }
        q.push_back((id, tx));
        (PreGuard { owner: this.clone(), id }, Evicted(rx))
    }
}

impl Drop for PreGuard {
    fn drop(&mut self) {
        self.owner.queue.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _)| *id != self.id);
    }
}

/// Общее для соединений: ввод человека, окно просмотра, доступ.
struct Ctx {
    human: Option<Arc<crate::human::HumanInput>>,
    handoff: Option<Arc<crate::handoff::Handoff>>,
    access: Arc<http::Access>,
    /// Места авторизованных соединений.
    slots: Arc<Semaphore>,
    /// Место до авторизации; отдаётся при получении места из `slots`.
    pre: Option<PreGuard>,
}

async fn handle(mut sock: TcpStream, cfg: Arc<Config>, backend: Arc<dyn Backend>, hub: Arc<Hub>, ctx: Ctx) -> io::Result<()> {
    let Ctx { human, handoff, access, slots, mut pre } = ctx;
    let mut slot: Option<tokio::sync::OwnedSemaphorePermit> = None;
    let local = sock.local_addr()?;
    let mut buf = Vec::new();
    let mut first = true;
    // HTTP/1.1 — соединение постоянное (клиенты Node переиспользуют сокет `/json/version` для WebSocket).
    let head = loop {
        // Ожидание первого байта запроса: первый запрос — `HEAD_TIMEOUT`, следующие — `KEEPALIVE_IDLE`;
        // затем вся голова должна прийти за `HEAD_TIMEOUT`.
        if buf.is_empty() {
            let idle = if first { HEAD_TIMEOUT } else { KEEPALIVE_IDLE };
            match tokio::time::timeout(idle, sock.readable()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(_) => return Ok(()),
            }
        }
        let read_head = async {
            loop {
                match http::parse_head(&buf) {
                    Ok(Some(h)) => return Ok(Some(h)),
                    Ok(None) => {}
                    Err(()) => return Ok(None),
                }
                let mut chunk = [0u8; 4096];
                let n = sock.read(&mut chunk).await?;
                if n == 0 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                buf.extend_from_slice(&chunk[..n]);
            }
        };
        let (head, used) = match tokio::time::timeout(HEAD_TIMEOUT, read_head).await {
            Ok(Ok(Some(h))) => h,
            Ok(Ok(None)) => return sock.write_all(&text("400 Bad Request", "")).await,
            Ok(Err(e)) => return if first { Err(e) } else { Ok(()) },
            Err(_) => return Ok(()),
        };
        first = false;
        buf.drain(..used);
        // Токен — на каждом запросе сервера CDP (у окна просмотра свои токены вкладок).
        if handoff.is_none() && !access.authorized(&head) {
            refuse(sock, "401 Unauthorized", "Unauthorized: a token is required (Authorization: Bearer or ?token=)").await;
            return Ok(());
        }
        // Место соединения — только после разбора головы и авторизации.
        if slot.is_none() {
            let Ok(p) = slots.clone().try_acquire_owned() else {
                refuse(sock, "503 Service Unavailable", "Too many connections").await;
                return Ok(());
            };
            slot = Some(p);
            drop(pre.take());
        }
        let host = head.header("host").map(str::to_string).unwrap_or_else(|| local.to_string());
        let upgrade = http::has_token(head.header("connection"), "upgrade") && http::has_token(head.header("upgrade"), "websocket");
        if upgrade && head.header("host").is_none_or(http::host_allowed) {
            break head;
        }
        // Тело запроса вычитывается по `Content-Length` (иначе оно стало бы началом следующего запроса).
        if head.header("transfer-encoding").is_some() {
            return sock.write_all(&text("400 Bad Request", "")).await;
        }
        let body_len = match head.header("content-length").map(str::parse::<usize>) {
            None => 0,
            Some(Ok(n)) if n <= MAX_BODY => n,
            Some(_) => return sock.write_all(&text("400 Bad Request", "")).await,
        };
        let read_body = async {
            while buf.len() < body_len {
                let mut chunk = [0u8; 4096];
                let n = sock.read(&mut chunk).await?;
                if n == 0 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Ok(())
        };
        match tokio::time::timeout(HEAD_TIMEOUT, read_body).await {
            Ok(Ok(())) => {}
            _ => return Ok(()),
        }
        buf.drain(..body_len);
        let reply = if handoff.is_some() && !head.path.starts_with("/handoff/") {
            // Сервер окна просмотра: `/json/*` выдал бы цели и адреса WebSocket без токена.
            text("404 Not Found", "")
        } else if head.path.starts_with("/handoff/") {
            // Окно просмотра: чужой Origin — отказ (запрос из чужой страницы), остальное — по токену.
            if head.header("origin").is_some_and(|o| !http::same_origin_as_server(o, local)) {
                text("403 Forbidden", "Origin not allowed")
            } else {
                let (head2, backend2, handoff2) = (head.clone(), backend.clone(), handoff.clone());
                match tokio::task::spawn_blocking(move || route_handoff(&head2, backend2.as_ref(), handoff2.as_deref())).await {
                    Ok(r) => r,
                    Err(_) => text("500 Internal Server Error", "Internal error"),
                }
            }
        } else {
            // `Backend` синхронный и может долго работать (создание страницы): не на рабочем потоке tokio.
            let (head2, cfg2, backend2, hub2) = (head.clone(), cfg.clone(), backend.clone(), hub.clone());
            match tokio::task::spawn_blocking(move || route(&head2, &host, &cfg2, backend2.as_ref(), &hub2)).await {
                Ok(r) => r,
                Err(_) => text("500 Internal Server Error", "Internal error"),
            }
        };
        sock.write_all(&reply).await?;
        if upgrade || http::has_token(head.header("connection"), "close") {
            return Ok(());
        }
    };
    if let Some(origin) = head.header("origin").filter(|o| !access.origin_allowed(o, local)) {
        let msg = format!(
            "Rejected an incoming WebSocket connection from the {origin} origin. Use the command line flag --remote-allow-origins={origin} to allow connections from this origin or --remote-allow-origins=* to allow all origins."
        );
        return sock.write_all(&text("403 Forbidden", &msg)).await;
    }
    if head.method != "GET" {
        return sock.write_all(&text("400 Bad Request", "")).await;
    }
    if !matches!(head.header("sec-websocket-version"), Some("8" | "13")) {
        return sock.write_all(&text("500 Internal Server Error", "Invalid request format. The version is not valid.")).await;
    }
    let Some(key) = head.header("sec-websocket-key").filter(|k| !k.is_empty()) else {
        return sock
            .write_all(&text("500 Internal Server Error", "Invalid request format. Sec-WebSocket-Key is empty or isn't specified."))
            .await;
    };
    // Подписка — до проверки цели: закрытие после проверки приходит соединению событием. И до ответа 101: клиент,
    // дождавшийся рукопожатия, вправе тут же вызвать действие, чьё событие он обязан получить.
    let (sub, rx) = hub.subscribe();
    let conn = if let Some(h) = handoff.as_deref() {
        // Окно просмотра: только сессия вкладки, открытой для человека, и только с её токеном (за постоянное время).
        let rest = head.path.strip_prefix("/devtools/page/").unwrap_or("");
        let (id, query) = rest.split_once('?').unwrap_or((rest, ""));
        if !h.allows(id, crate::handoff::token_of(query)) || !backend.targets().iter().any(|t| t.id == id) {
            Err(text("404 Not Found", ""))
        } else {
            Ok(Connection::for_page(cfg, backend, id.to_string()))
        }
    } else if head.path.starts_with(&format!("/devtools/browser/{}", cfg.browser_id)) {
        Ok(Connection::new(cfg, backend))
    } else if let Some(rest) = head.path.strip_prefix("/devtools/page/") {
        // В запросе может идти `?token=`: к id цели он не относится.
        let id = rest.split_once('?').map_or(rest, |(id, _)| id);
        if !backend.targets().iter().any(|t| t.id == id) {
            Err(text("500 Internal Server Error", &format!("No such target id: {id}")))
        } else {
            Ok(Connection::for_page(cfg, backend, id.to_string()))
        }
    } else {
        Err(text("404 Not Found", ""))
    };
    let conn = match conn {
        Ok(c) => c.with_human_input(human),
        Err(refusal) => {
            hub.unsubscribe(sub);
            return sock.write_all(&refusal).await;
        }
    };
    let accept = ws::accept_key(key);
    let resp = format!(
        "HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if let Err(e) = sock.write_all(resp.as_bytes()).await {
        hub.unsubscribe(sub);
        return Err(e);
    }
    let r = session(sock, buf, conn.with_hub(hub.clone(), sub), rx, &hub, sub).await;
    hub.unsubscribe(sub);
    r
}

/// Сообщений клиента, принятых, но ещё не начатых (ждут очереди сессии или соединения), не больше: дальше сокет не
/// читается, пока очередь не разойдётся (давление TCP, а не потеря).
const MAX_QUEUED: usize = 4096;

/// Итог работы вне цикла соединения.
enum Done {
    /// Команда сессии цели, её номер приёма и результат.
    Page(Box<PageCall>, u64, Result<PageReply, CdpError>),
    /// Браузерная команда вернула соединение и свои сообщения; `true` — они раньше отложенного за её время
    /// ([`Connection::closes`]).
    Browser(Box<Connection>, Vec<String>, bool),
}

/// Кончившаяся команда сессии цели — как в [`Done::Page`].
type Finished = (Box<PageCall>, u64, Result<PageReply, CdpError>);

/// Принятая команда сессии цели, ещё не начатая.
struct Job {
    call: Box<PageCall>,
    /// Номер приёма в соединении.
    seq: u64,
    /// Номер последней `Fetch.*` той же сессии, не обработанной к приходу команды: до её конца команда не начинается.
    after: Option<u64>,
}

/// Мелкие кадры пишутся вместе, кусками не больше этого.
const OUT_CHUNK: usize = 64 << 10;

/// Кадры на одну запись; их байты — в неотправленном соединения, пока сокет их не принял. Записанный кусок сразу отдаёт
/// память, как `pending_data_` у Chrome (`QueuedWriteIOBuffer::DidConsume`, `net/server/http_connection.cc:133-151`): иначе
/// у медленно читающего клиента уже отправленное лежало бы рядом с новым, занявшим его место в пределе.
struct Out {
    chunks: VecDeque<Vec<u8>>,
    charge: Charge,
}

impl Out {
    fn new(backlog: &Backlog) -> Out {
        Out { chunks: VecDeque::new(), charge: backlog.hold(0) }
    }

    fn text(&mut self, t: &str) {
        let f = ws::encode_frame(Opcode::Text, t.as_bytes());
        self.charge.grow(f.len());
        match self.chunks.back_mut() {
            Some(c) if c.len() + f.len() <= OUT_CHUNK => c.extend_from_slice(&f),
            _ => self.chunks.push_back(f),
        }
    }

    fn texts(&mut self, msgs: &[String]) {
        for m in msgs {
            self.text(m);
        }
    }

    /// Записать всё; место освобождается по мере записи.
    async fn write(&mut self, sock: &mut TcpStream) -> io::Result<()> {
        while let Some(c) = self.chunks.front() {
            let mut at = 0;
            while at < c.len() {
                let n = sock.write(&c[at..]).await?;
                if n == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                self.charge.shrink(n);
                at += n;
            }
            self.chunks.pop_front();
        }
        Ok(())
    }
}

/// Соединение WebSocket: команды читаются и начинаются по мере прихода, как `DevToolsSession::DispatchProtocolMessage`
/// (`content/browser/devtools/devtools_session.cc:287-377`) — ответ на долгую команду (`Page.navigate` отвечает по
/// фиксации, `page_handler.cc:1111-1115`; `Runtime.evaluate` с `awaitPromise`) не держит следующие, ответы идут не по
/// порядку `id`. Ждут предыдущих только команды одной очереди сессии цели (`PageCall::lane`); браузерные команды исполняются по
/// одной с соединением целиком (как обработчики на потоке UI).
struct Pipe<'a> {
    sock: TcpStream,
    /// `None` — соединение у браузерной команды.
    conn: Option<Connection>,
    /// Снимок маршрутов, пока соединение у браузерной команды.
    live: Option<LiveRoutes>,
    /// Отложенное до ответа браузерной команды, в порядке публикации.
    pending: Vec<Pending>,
    /// Очереди сессий, чья команда меняет маршруты их событий.
    held: Held,
    /// Принятые сообщения, ещё не разобранные (соединение было у браузерной команды).
    incoming: VecDeque<String>,
    /// Очереди сессий: начатая команда сессии и ждущие за ней.
    lanes: HashMap<String, VecDeque<Job>>,
    busy: HashSet<String>,
    queued: usize,
    /// Счётчик приёма команд сессий.
    seq: u64,
    /// Принятые, но не обработанные команды `Fetch.*` (номера приёма) и последняя такая у каждой сессии.
    open_fetch: HashSet<u64>,
    last_fetch: HashMap<String, u64>,
    /// Итоги команд сессий, ещё не разобранные: завершились, пока соединение было у браузерной команды.
    finished: Vec<Finished>,
    tasks: JoinSet<Done>,
    rx: Events,
    /// Неотправленное соединению: очередь `rx`, отложенное и недописанное.
    backlog: Backlog,
    hub: &'a Arc<Hub>,
    sub: u64,
}

enum Pending {
    Event(Queued),
    /// Готовый ответ сессии: команда, отсоединяющая её, его уже не отменит.
    Reply(String, String, Charge),
}

/// Конец соединения.
#[derive(Debug, PartialEq)]
enum End {
    /// Кадр закрытия с этим кодом.
    Code(u16),
    /// Без кадра закрытия: `Browser.close` или гибель цели прямого соединения (`HttpServer::Close`,
    /// `net/server/http_server.cc:144-162`; съёмка 157).
    Cut,
}

/// Чем кончилась обработка: `Some` — закрыть соединение.
type Flow = io::Result<Option<End>>;

fn crashed(_: tokio::task::JoinError) -> io::Error {
    io::Error::other("command handler crashed")
}

impl<'a> Pipe<'a> {
    fn new(sock: TcpStream, conn: Connection, rx: Events, hub: &'a Arc<Hub>, sub: u64) -> Pipe<'a> {
        let backlog = rx.backlog().clone();
        Pipe {
            sock,
            conn: Some(conn),
            live: None,
            pending: Vec::new(),
            held: Held::new(backlog.clone()),
            incoming: VecDeque::new(),
            lanes: HashMap::new(),
            busy: HashSet::new(),
            queued: 0,
            seq: 0,
            open_fetch: HashSet::new(),
            last_fetch: HashMap::new(),
            finished: Vec::new(),
            tasks: JoinSet::new(),
            rx,
            backlog,
            hub,
            sub,
        }
    }

    /// Сообщения события `e` — сколько влезает в предел неотправленного.
    fn offer(&self, msgs: Vec<String>, e: &TargetEvent, out: &mut Out) {
        for t in msgs {
            if self.backlog.admits(e, t.len()) {
                out.text(&t);
            } else {
                self.hub.record_loss(self.sub, e);
            }
        }
    }

    /// Событие шины → сообщения в `out` или в отложенные.
    fn route(&mut self, q: Queued, out: &mut Out) {
        if let Some(live) = &mut self.live {
            // Соединение у браузерной команды: страничные события присоединённых до неё сессий уходят сразу, прочее
            // (`Created`/`Destroyed`/`Browser`, события, которые снимок кому-то из сессий цели не доставил, и всё
            // следующее той же цели) — перед её ответом. Сверх `MAX_PENDING` — потеря; ответ на команду не теряется.
            match live.route(&q.ev) {
                Some(msgs) => {
                    let Queued { ev, charge, told: _told } = q;
                    drop(charge);
                    self.offer(msgs, &ev, out);
                }
                None if matches!(&*q.ev, TargetEvent::Reply { .. }) => {
                    let backlog = &self.backlog;
                    self.pending.extend(live.answer(&q.ev).into_iter().map(|(k, t)| {
                        let charge = backlog.hold(t.len());
                        Pending::Reply(k, t, charge)
                    }));
                }
                None if self.pending.len() < MAX_PENDING || never_dropped(&q.ev) => self.pending.push(Pending::Event(q)),
                None => self.hub.record_loss(self.sub, &q.ev),
            }
            return;
        }
        // Место события переходит к его сообщениям. `told` — до конца обработки: сессии новой цели к нему присоединены.
        let Queued { ev: e, charge, told: _told } = q;
        let bytes = charge.bytes();
        drop(charge);
        let Some(conn) = self.conn.as_mut() else { return };
        match &*e {
            TargetEvent::Page { target, .. } => {
                for key in conn.sessions_of(target).filter(|k| !Connection::never_for(k, &e)) {
                    match self.held.event(key, &e, bytes, conn.page_text(key, &e), MAX_PENDING) {
                        Put::Now(t) if self.backlog.admits(&e, t.len()) => out.text(&t),
                        Put::Kept => {}
                        Put::Now(_) | Put::Lost => self.hub.record_loss(self.sub, &e),
                    }
                }
            }
            TargetEvent::Reply { .. } | TargetEvent::Crashed(_) => {
                for (key, t) in conn.answer(&e) {
                    self.say(&key, vec![t], out);
                }
            }
            TargetEvent::Enabled { method, .. } => {
                if let Some((key, msgs)) = conn.enabled(&e) {
                    self.held.forget(&key, |e| Connection::replays(method, e));
                    self.say(&key, msgs, out);
                }
            }
            TargetEvent::Destroyed(id) => {
                let keys: Vec<String> = conn.sessions_of(id).map(str::to_string).collect();
                for key in keys {
                    if let Some(items) = self.held.remove(&key) {
                        self.write_held(&key, items, out);
                    }
                }
                if let Some(conn) = self.conn.as_mut() {
                    out.texts(&conn.on_event(&e));
                }
            }
            TargetEvent::Created(_) | TargetEvent::Changed(..) | TargetEvent::Browser { .. } => {
                let msgs = conn.on_event(&e);
                self.offer(msgs, &e, out);
            }
        }
    }

    /// Сообщения сессии `key` — за её очередью, если она есть.
    fn say(&mut self, key: &str, msgs: Vec<String>, out: &mut Out) {
        for t in msgs {
            if let Some(t) = self.held.text(key, t) {
                out.text(&t);
            }
        }
    }

    /// Очередь сессии — по состоянию соединения сейчас. Событие, о котором решено только теперь, входит в предел готовым
    /// текстом: экранированный он до шести раз длиннее того, чем оно ждало.
    fn write_held(&self, key: &str, items: Vec<Waiting>, out: &mut Out) {
        let Some(conn) = &self.conn else { return };
        for (i, charge) in items {
            drop(charge);
            match i {
                Item::Text(t) => out.text(&t),
                Item::Event(e) => self.offer(conn.page_text(key, &e).into_iter().collect(), &e, out),
            }
        }
    }

    /// Всё, что уже в очереди шины (команда публикует синхронно, до своего завершения). Опубликованное следом — следующей
    /// записью: страница, шлющая события без остановки, иначе не дала бы ей начаться.
    fn drain(&mut self, out: &mut Out) {
        for _ in 0..self.rx.len() {
            let Ok(q) = self.rx.try_next() else { return };
            self.route(q, out);
        }
    }

    /// Принять команду сессии цели. `Fetch.*` обрабатывает браузер в момент прихода (`FetchHandler` на потоке UI,
    /// `fetch_handler.cc:427-437`): команды той же сессии, пришедшие после неё, начинаются только после её конца
    /// (`Fetch.enable` до `Page.navigate` — перехват уже включён к началу навигации), а сама она очередь сессии не ждёт.
    fn accept(&mut self, call: Box<PageCall>, out: &mut Out) {
        self.seq += 1;
        let seq = self.seq;
        let after = if call.is_fetch() {
            self.open_fetch.insert(seq);
            self.last_fetch.insert(call.key().to_string(), seq);
            None
        } else {
            self.last_fetch.get(call.key()).copied().filter(|s| self.open_fetch.contains(s))
        };
        let job = Job { call, seq, after };
        let lane = job.call.lane();
        if self.busy.contains(&lane) || self.lanes.get(&lane).is_some_and(|q| !q.is_empty()) || !self.ready(&job) {
            self.queued += 1;
            self.lanes.entry(lane).or_default().push_back(job);
            return;
        }
        self.start(job, out);
    }

    fn ready(&self, job: &Job) -> bool {
        job.after.is_none_or(|s| !self.open_fetch.contains(&s))
    }

    /// Начать команду: очередь свободна, предшествующие `Fetch.*` сессии обработаны.
    fn start(&mut self, job: Job, out: &mut Out) {
        let Job { mut call, seq, .. } = job;
        let Some(conn) = self.conn.as_mut() else {
            // Команды начинаются только при соединении на месте (`pump`, `page_done`).
            debug_assert!(false, "команда сессии без соединения");
            return;
        };
        if let Some(msgs) = conn.launch(&mut call) {
            self.say(call.key(), msgs, out);
            return self.fetch_over(call.key(), seq);
        }
        self.busy.insert(call.lane());
        if call.changes_routes() {
            self.held.block(call.key());
        }
        self.tasks.spawn_blocking(move || {
            let r = call.run_started();
            Done::Page(call, seq, r)
        });
    }

    /// Команда `Fetch.*` обработана: ждавшие её команды сессии готовы ([`Self::advance`]).
    fn fetch_over(&mut self, key: &str, seq: u64) {
        if self.open_fetch.remove(&seq) && self.last_fetch.get(key) == Some(&seq) {
            self.last_fetch.remove(key);
        }
    }

    /// Начать готовые команды свободных очередей сессии `key` в порядке прихода. Одним циклом: команд, кончающихся без
    /// исполнения (сессию отсоединили), подряд бывают тысячи.
    fn advance(&mut self, key: &str, out: &mut Out) {
        while self.conn.is_some() {
            let free = self.lanes.iter().filter(|(lane, _)| !self.busy.contains(*lane));
            let ready = free.filter_map(|(lane, q)| q.front().filter(|j| j.call.key() == key && self.ready(j)).map(|j| (j.seq, lane)));
            let Some(lane) = ready.min().map(|(_, lane)| lane.clone()) else { return };
            let Some(q) = self.lanes.get_mut(&lane) else { return };
            let Some(job) = q.pop_front() else { return };
            if q.is_empty() {
                self.lanes.remove(&lane);
            }
            self.queued -= 1;
            self.start(job, out);
        }
    }

    /// Разбор принятых сообщений, пока соединение здесь.
    async fn pump(&mut self) -> Flow {
        while let Some(conn) = self.conn.as_mut() {
            let Some(msg) = self.incoming.pop_front() else { break };
            self.queued -= 1;
            let mut out = Out::new(&self.backlog);
            match conn.begin(&msg) {
                Step::Done(msgs) => out.texts(&msgs),
                Step::Page(call) => self.accept(call, &mut out),
                Step::Browser(req) => {
                    // Готовое к приходу команды — раньше её действия: отсоединённой сессии уже не ответить.
                    let ready = self.ready_pages()?;
                    self.finished.extend(ready);
                    if let Some(end) = self.finish_kept().await? {
                        return Ok(Some(end));
                    }
                    self.drain(&mut out);
                    let Some(mut conn) = self.conn.take() else { break };
                    let closes = conn.closes(&req);
                    let first = closes.is_some();
                    // Событиям цели, у сессии которой уже есть очередь, порядок даёт только соединение; событиям
                    // закрываемой — ответ команды.
                    let held = self.held.waiting().filter_map(|k| conn.target_of(k)).map(str::to_string).chain(closes).collect();
                    self.live = Some(conn.live_routes(held));
                    self.tasks.spawn_blocking(move || {
                        let r = conn.browser_step(req);
                        Done::Browser(Box::new(conn), r, first)
                    });
                }
            }
            out.write(&mut self.sock).await?;
        }
        Ok(None)
    }

    /// Команды сессий, уже кончившиеся, но ещё не разобранные: `select!` между ними и пришедшим сообщением порядка не даёт.
    fn ready_pages(&mut self) -> io::Result<Vec<Finished>> {
        let mut ready = Vec::new();
        while let Some(d) = self.tasks.try_join_next() {
            // Браузерная команда здесь не идёт: соединение на месте или уже возвращено.
            if let Done::Page(call, seq, r) = d.map_err(crashed)? {
                ready.push((call, seq, r));
            }
        }
        Ok(ready)
    }

    /// Команда сессии кончилась без соединения: её итог ждёт его.
    fn keep(&mut self, call: Box<PageCall>, seq: u64, mut r: Result<PageReply, CdpError>) {
        // Браузерная команда может ждать эту страницу — держать её до записи ответа нельзя.
        if let Ok(r) = &mut r {
            r.until_sent = None;
        }
        self.finished.push((call, seq, r));
    }

    /// Итог команды сессии цели: события, пришедшие до него, затем её события и ответ — одной записью
    /// (иначе Nagle/delayed ACK — десятки мс); `PageReply::after` — после записи.
    async fn page_done(&mut self, call: Box<PageCall>, seq: u64, r: Result<PageReply, CdpError>) -> Flow {
        let mut out = Out::new(&self.backlog);
        self.drain(&mut out);
        self.settle(call, seq, r, &mut out);
        if self.hub.losses(self.sub).1 {
            return Ok(Some(End::Code(1013)));
        }
        out.write(&mut self.sock).await?;
        let Some(conn) = self.conn.as_mut() else { return Ok(None) };
        conn.flush_deferred();
        Ok(self.end())
    }

    /// Итог команды — в `out`; её очередь идёт дальше.
    fn settle(&mut self, call: Box<PageCall>, seq: u64, r: Result<PageReply, CdpError>, out: &mut Out) {
        let (key, lane, changes, fetch) = (call.key().to_string(), call.lane(), call.changes_routes(), call.is_fetch());
        let Some(conn) = self.conn.as_mut() else { return };
        let replies = conn.finish(*call, r);
        if changes && let Some(items) = self.held.unblock(&key) {
            self.write_held(&key, items, out);
        }
        self.say(&key, replies, out);
        self.busy.remove(&lane);
        if fetch {
            self.fetch_over(&key, seq);
        }
        self.advance(&key, out);
    }

    /// Соединение оборвано: начатые команды, навигации и остановки, ждавшие очереди (подействовали при приходе),
    /// доводятся без ответа, их события страницы получают прочие соединения. Никто этого не ждёт: место соединения
    /// свободно сразу, а с концом среды tokio задача отбрасывается.
    fn leave(&mut self) {
        if let Some(conn) = self.conn.as_mut() {
            conn.flush_deferred();
        }
        if let Some(live) = self.live.take() {
            tokio::task::spawn_blocking(move || live.close_sessions());
        }
        for (call, _, r) in self.finished.drain(..) {
            call.ended_unanswered(r, self.hub);
        }
        // Отброшенный `JoinSet` отменил бы и команды, до которых пул потоков ещё не дошёл.
        let (mut tasks, hub) = (std::mem::take(&mut self.tasks), self.hub.clone());
        if !tasks.is_empty() {
            tokio::spawn(async move {
                while let Some(d) = tasks.join_next().await {
                    match d {
                        Ok(Done::Page(call, _, r)) => call.ended_unanswered(r, &hub),
                        Ok(Done::Browser(mut conn, ..)) => conn.flush_deferred(),
                        Err(_) => {}
                    }
                }
            });
        }
        let mut jobs: Vec<Job> = self.lanes.drain().flat_map(|(_, q)| q).filter(|j| j.call.arrived()).collect();
        if jobs.is_empty() {
            return;
        }
        jobs.sort_by_key(|j| j.seq);
        let hub = self.hub.clone();
        tokio::task::spawn_blocking(move || {
            for j in jobs {
                j.call.run_unanswered(&hub);
            }
        });
    }

    /// Браузерная команда вернула соединение: отложенные события, её сообщения (`first` — раньше событий); затем ждавшее
    /// соединения.
    async fn browser_done(&mut self, conn: Connection, mut replies: Vec<String>, first: bool) -> Flow {
        for (call, seq, r) in self.ready_pages()? {
            self.keep(call, seq, r);
        }
        let mut out = Out::new(&self.backlog);
        if first {
            out.texts(&std::mem::take(&mut replies));
        }
        self.drain(&mut out);
        let announced = self.live.take().map(|l| l.announced()).unwrap_or_default();
        let mut late = Vec::new();
        self.conn = Some(conn);
        if self.hub.losses(self.sub).1 {
            return Ok(Some(End::Code(1013)));
        }
        for p in std::mem::take(&mut self.pending) {
            match p {
                Pending::Event(q) => match &*q.ev {
                    TargetEvent::Changed(TargetInfo { id, .. }, _) | TargetEvent::Destroyed(id) if announced.contains(id) => late.push(q),
                    _ => self.route_pending(q, &mut out),
                },
                Pending::Reply(key, t, charge) => {
                    drop(charge);
                    self.say(&key, vec![t], &mut out);
                }
            }
        }
        // Готовое у сессий, которые команда закрыла, — раньше их `detachedFromTarget` (`target_handler.cc:528-540`).
        if let Some(conn) = &self.conn {
            for (key, items) in self.held.take_gone(|k| conn.target_of(k).is_some()) {
                self.write_held(&key, items, &mut out);
            }
        }
        out.texts(&replies);
        for q in late {
            self.route_pending(q, &mut out);
        }
        out.write(&mut self.sock).await?;
        let Some(conn) = self.conn.as_mut() else { return Ok(None) };
        conn.flush_deferred();
        if let Some(end) = self.end() {
            return Ok(Some(end));
        }
        if let Some(end) = self.finish_kept().await? {
            return Ok(Some(end));
        }
        self.pump().await
    }

    /// Отложенное событие; команды, кончившиеся до гибели цели, отвечают раньше отсоединения.
    fn route_pending(&mut self, q: Queued, out: &mut Out) {
        if let TargetEvent::Destroyed(id) = &*q.ev {
            let (done, rest) = std::mem::take(&mut self.finished).into_iter().partition(|(c, ..)| c.target() == id);
            self.finished = rest;
            for (call, seq, r) in done {
                self.settle(call, seq, r, out);
            }
        }
        self.route(q, out);
    }

    /// Итоги, ждавшие соединения; при обрыве недописанные остаются для [`Self::leave`].
    async fn finish_kept(&mut self) -> Flow {
        while !self.finished.is_empty() {
            let (call, seq, r) = self.finished.remove(0);
            if let Some(end) = self.page_done(call, seq, r).await? {
                return Ok(Some(end));
            }
        }
        Ok(None)
    }

    async fn done(&mut self, d: Done) -> Flow {
        match d {
            Done::Page(call, seq, r) if self.conn.is_none() => {
                self.keep(call, seq, r);
                Ok(None)
            }
            Done::Page(call, seq, r) => self.page_done(call, seq, r).await,
            Done::Browser(conn, replies, first) => self.browser_done(*conn, replies, first).await,
        }
    }

    /// События шины пачкой одной записью.
    async fn event(&mut self, first: Queued) -> Flow {
        let mut out = Out::new(&self.backlog);
        self.route(first, &mut out);
        self.drain(&mut out);
        if self.hub.losses(self.sub).1 {
            return Ok(Some(End::Code(1013)));
        }
        out.write(&mut self.sock).await?;
        Ok(self.end())
    }

    fn end(&self) -> Option<End> {
        self.conn.as_ref().filter(|c| c.closing()).map(|_| End::Cut)
    }

    async fn finish(&mut self, end: End) -> io::Result<()> {
        match end {
            End::Code(code) => self.sock.write_all(&ws::encode_frame(Opcode::Close, &code.to_be_bytes())).await,
            End::Cut => Ok(()),
        }
    }
}

async fn session(sock: TcpStream, buf: Vec<u8>, conn: Connection, rx: Events, hub: &Arc<Hub>, sub: u64) -> io::Result<()> {
    let mut p = Pipe::new(sock, conn, rx, hub, sub);
    let r = serve_socket(&mut p, buf).await;
    let quits = p.conn.as_ref().is_some_and(Connection::quits);
    p.leave();
    if quits {
        hub.quit();
    }
    r
}

async fn serve_socket(p: &mut Pipe<'_>, mut buf: Vec<u8>) -> io::Result<()> {
    let mut partial: Option<(Opcode, Vec<u8>)> = None;
    loop {
        let mut flow = None;
        while p.queued < MAX_QUEUED {
            let frame = match ws::parse_frame(&buf) {
                Ok(Some((f, n))) => {
                    buf.drain(..n);
                    f
                }
                Ok(None) => break,
                Err(_) => return p.sock.write_all(&ws::encode_frame(Opcode::Close, &1002u16.to_be_bytes())).await,
            };
            if let Some(msg) = assemble(&mut partial, frame, &mut p.sock).await? {
                p.queued += 1;
                p.incoming.push_back(msg);
                flow = p.pump().await?;
                if flow.is_some() {
                    break;
                }
            }
        }
        if let Some(end) = flow {
            return p.finish(end).await;
        }
        let reading = p.queued < MAX_QUEUED;
        let mut chunk = [0u8; 16384];
        let stalled = async {
            if reading && (partial.is_some() || !buf.is_empty()) {
                tokio::time::sleep(FRAME_TIMEOUT).await
            } else {
                std::future::pending::<()>().await
            }
        };
        let flow = tokio::select! {
            () = stalled => return Ok(()),
            n = p.sock.read(&mut chunk), if reading => {
                let n = n?;
                if n == 0 {
                    return Ok(());
                }
                buf.extend_from_slice(&chunk[..n]);
                None
            }
            Some(d) = p.tasks.join_next(), if !p.tasks.is_empty() => {
                let d = d.map_err(crashed)?;
                p.done(d).await?
            }
            ev = p.rx.next() => match ev {
                // None — подписка снята: разрыв.
                None => Some(End::Code(1013)),
                Some(ev) => p.event(ev).await?,
            }
        };
        if let Some(end) = flow {
            return p.finish(end).await;
        }
    }
}

/// Собирает сообщение из кадров; управляющие кадры обрабатывает сама. `Err` — закрыть.
async fn assemble(partial: &mut Option<(Opcode, Vec<u8>)>, f: Frame, sock: &mut TcpStream) -> io::Result<Option<String>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "websocket protocol");
    match f.opcode {
        Opcode::Ping => {
            sock.write_all(&ws::encode_frame(Opcode::Pong, &f.payload)).await?;
            Ok(None)
        }
        Opcode::Pong => Ok(None),
        Opcode::Close => {
            let _ = sock.write_all(&ws::encode_frame(Opcode::Close, &f.payload)).await;
            Err(io::Error::new(io::ErrorKind::ConnectionAborted, "closed"))
        }
        Opcode::Text | Opcode::Binary => {
            if partial.is_some() {
                return Err(bad());
            }
            if f.fin {
                return String::from_utf8(f.payload).map(Some).map_err(|_| bad());
            }
            *partial = Some((f.opcode, f.payload));
            Ok(None)
        }
        Opcode::Continuation => {
            let (op, mut data) = partial.take().ok_or_else(bad)?;
            if data.len() + f.payload.len() > ws::MAX_MESSAGE {
                return Err(bad());
            }
            data.extend_from_slice(&f.payload);
            if f.fin {
                return String::from_utf8(data).map(Some).map_err(|_| bad());
            }
            *partial = Some((op, data));
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Condvar, Mutex};

    /// Записанное отдаёт не только место в пределе, но и память: сверх недописанного держится не больше куска.
    #[tokio::test]
    async fn written_frames_free_their_memory() {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut peer = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let (mut sock, _) = l.accept().await.unwrap();
        let backlog = Backlog::default();
        let mut out = Out::new(&backlog);
        for _ in 0..32 {
            out.text(&"x".repeat(1 << 20));
        }
        for _ in 0..100_000 {
            out.text("мелкое");
        }
        let all = out.charge.bytes();
        // Клиент читает половину и останавливается.
        let half = async {
            let mut buf = vec![0; 1 << 16];
            let mut got = 0;
            while got < all / 2 {
                got += peer.read(&mut buf).await.unwrap();
            }
        };
        tokio::select! {
            r = out.write(&mut sock) => panic!("запись кончилась без читателя: {r:?}"),
            () = half => {}
        }
        let left = out.charge.bytes();
        assert!(left <= all / 2, "осталось {left} из {all}");
        let held: usize = out.chunks.iter().map(Vec::capacity).sum();
        assert!(held <= left + (2 << 20), "в памяти {held}, недописано {left}");
    }

    /// Цель `A`. `Later.*` откладывает ответ, `Fetch.busy` (своя очередь) идёт до закрытия цели и кончается ошибкой.
    struct Fake {
        open: Mutex<bool>,
        closed: Condvar,
        token: Mutex<u64>,
        /// Исполненные команды сессий.
        ran: Mutex<Vec<String>>,
        /// [`Backend::announces_closed_targets`].
        silent: std::sync::atomic::AtomicBool,
        /// Сколько раз ещё запрос списка целей опубликует `Created`.
        echo: Mutex<(usize, Option<Arc<Hub>>)>,
    }

    impl Backend for Fake {
        fn targets(&self) -> Vec<TargetInfo> {
            if let (n @ 1.., Some(hub)) = &mut *self.echo.lock().unwrap() {
                *n -= 1;
                hub.publish(None, TargetEvent::Created(TargetInfo { id: "A".into(), ..Default::default() }));
            }
            self.open.lock().unwrap().then(|| TargetInfo { id: "A".into(), kind: "page".into(), ..Default::default() }).into_iter().collect()
        }
        fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
            Err("нет".into())
        }
        fn close_page(&self, _: &str) -> bool {
            let was = std::mem::take(&mut *self.open.lock().unwrap());
            self.closed.notify_all();
            was
        }
        fn announces_closed_targets(&self) -> bool {
            !self.silent.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn page_session_command_later(&self, _: &str, _: &str, method: &str, _: &Value, token: u64) -> Result<PageReply, CdpError> {
            self.ran.lock().unwrap().push(method.into());
            if method == "Fetch.busy" {
                let _closed = self.closed.wait_while(self.open.lock().unwrap(), |open| *open).unwrap();
                return Err(CdpError::server("target closed"));
            }
            let later = method.starts_with("Later.");
            if later {
                *self.token.lock().unwrap() = token;
            }
            Ok(PageReply { result: json!({}), later, ..Default::default() })
        }
    }

    /// Соединение без цикла `serve_socket`: порядок прихода команд, итогов и событий задаёт тест.
    struct Rig<'a> {
        pipe: Pipe<'a>,
        client: TcpStream,
        fake: Arc<Fake>,
        session: String,
    }

    impl<'a> Rig<'a> {
        async fn new(hub: &'a Arc<Hub>) -> Rig<'a> {
            let fake = Arc::new(Fake { open: Mutex::new(true), closed: Condvar::new(), token: Mutex::default(), ran: Mutex::default(), silent: Default::default(), echo: Mutex::default() });
            let cfg = Config {
                product: "Chrome/157.0.8103.78".into(),
                user_agent: "UA".into(),
                file_path_style: "posix".into(),
                v8_version: "15.7.1".into(),
                webkit_version: "537.36 (@abc)".into(),
                revision: "@abc".into(),
                browser_id: "bid".into(),
                browser_context_id: "CTX".into(),
            };
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
            let (sub, rx) = hub.subscribe();
            let conn = Connection::new(Arc::new(cfg), fake.clone()).with_hub(hub.clone(), sub);
            let pipe = Pipe::new(listener.accept().await.unwrap().0, conn, rx, hub, sub);
            let mut rig = Rig { pipe, client, fake, session: String::new() };
            rig.arrive(json!({"id": 1, "method": "Target.attachToTarget", "params": {"targetId": "A", "flatten": true}})).await;
            rig.next_done().await;
            assert_eq!(rig.read().await["method"], "Target.attachedToTarget");
            rig.session = rig.read().await["result"]["sessionId"].as_str().unwrap().to_string();
            rig
        }

        async fn arrive(&mut self, msg: Value) {
            self.pipe.queued += 1;
            self.pipe.incoming.push_back(msg.to_string());
            assert_eq!(self.pipe.pump().await.unwrap(), None);
        }

        /// Команда сессии цели.
        async fn command(&mut self, id: u64, method: &str) {
            self.arrive(json!({"id": id, "sessionId": self.session, "method": method})).await;
        }

        async fn detach(&mut self, id: u64) {
            self.arrive(json!({"id": id, "method": "Target.detachFromTarget", "params": {"sessionId": self.session}})).await;
        }

        async fn next_done(&mut self) {
            let d = self.take_done().await;
            assert_eq!(self.pipe.done(d).await.unwrap(), None);
        }

        /// Итог кончившейся команды — мимо соединения.
        async fn take_done(&mut self) -> Done {
            self.pipe.tasks.join_next().await.unwrap().unwrap()
        }

        /// Итог снова готов, соединением не разобран.
        async fn ready(&mut self, d: Done) {
            let task = self.pipe.tasks.spawn(async move { d });
            while !task.is_finished() {
                tokio::task::yield_now().await;
            }
        }

        /// Ответ отложенной команды — в очереди шины, соединение его ещё не брало.
        fn answer_later(&self) {
            let token = *self.fake.token.lock().unwrap();
            self.pipe.hub.publish(None, TargetEvent::Reply { target: "A".into(), token, result: Ok(json!({})) });
        }

        async fn read(&mut self) -> Value {
            let mut h = [0u8; 2];
            self.client.read_exact(&mut h).await.unwrap();
            let len = match h[1] {
                126 => self.client.read_u16().await.unwrap() as usize,
                n => n as usize,
            };
            let mut p = vec![0u8; len];
            self.client.read_exact(&mut p).await.unwrap();
            serde_json::from_slice(&p).unwrap()
        }

        /// Всё записанное клиенту: методы событий и номера ответов.
        async fn sent(mut self) -> Vec<String> {
            // Конец — ответом на команду, которую соединение отвечает сразу.
            self.arrive(json!({"id": 99, "sessionId": "нет", "method": "X.y"})).await;
            let mut out = Vec::new();
            loop {
                let m = self.read().await;
                if m["id"] == 99 {
                    return out;
                }
                out.push(m["method"].as_str().map_or_else(|| m["id"].to_string(), str::to_string));
            }
        }
    }

    /// События, на каждое из которых публикуется следующее: проход берёт лишь бывшее в очереди к его началу, и запись не ждёт
    /// конца потока.
    #[tokio::test]
    async fn endless_events_do_not_hold_the_write() {
        let hub = Hub::new();
        let mut rig = Rig::new(&hub).await;
        *rig.fake.echo.lock().unwrap() = (1000, Some(hub.clone()));
        hub.publish(None, TargetEvent::Created(TargetInfo { id: "A".into(), ..Default::default() }));
        let first = rig.pipe.rx.next().await.unwrap();
        assert_eq!(rig.pipe.event(first).await.unwrap(), None);
        // Первое событие и опубликованное за его разбор; третье ждёт следующего прохода.
        assert_eq!((rig.fake.echo.lock().unwrap().0, rig.pipe.rx.len()), (998, 1));
    }

    /// Отложенный ответ опубликован до прихода `detachFromTarget`, но соединением ещё не взят: он раньше отсоединения.
    #[tokio::test]
    async fn published_reply_precedes_detach() {
        let hub = Hub::new();
        let mut rig = Rig::new(&hub).await;
        rig.command(2, "Later.go").await;
        rig.next_done().await;
        rig.answer_later();
        rig.detach(3).await;
        rig.next_done().await;
        assert_eq!(rig.sent().await, ["2", "Target.detachedFromTarget", "3"]);
    }

    /// Команда кончилась до прихода `detachFromTarget`, но итог ещё не разобран: ответ не теряется.
    #[tokio::test]
    async fn finished_command_precedes_detach() {
        let hub = Hub::new();
        let mut rig = Rig::new(&hub).await;
        rig.command(2, "Now.go").await;
        let d = rig.take_done().await;
        rig.ready(d).await;
        rig.detach(3).await;
        rig.next_done().await;
        assert_eq!(rig.sent().await, ["2", "Target.detachedFromTarget", "3"]);
    }

    /// `Target.closeTarget` и `Page.close` отвечают первыми, затем готовое за время закрытия, затем отсоединение;
    /// оборванная закрытием команда молчит (съёмка 157).
    #[tokio::test]
    async fn close_answers_first() {
        // `taken` — итоги 3 и 4 соединение разобрало до ответа закрытия; иначе они только готовы.
        for (by_page, taken) in [(false, false), (false, true), (true, false), (true, true)] {
            let hub = Hub::new();
            let mut rig = Rig::new(&hub).await;
            rig.command(2, "Later.go").await;
            rig.next_done().await;
            rig.command(3, "Now.go").await;
            let done = rig.take_done().await;
            // Команду 4 обрывает закрытие, 2 ответа не дождалась, итог 3 приходит, пока цель закрывается.
            rig.command(4, "Fetch.busy").await;
            if by_page {
                rig.command(5, "Page.close").await;
            } else {
                rig.arrive(json!({"id": 5, "method": "Target.closeTarget", "params": {"targetId": "A"}})).await;
            }
            let (a, b) = (rig.take_done().await, rig.take_done().await);
            let (busy, close) = if matches!(a, Done::Browser(..)) { (b, a) } else { (a, b) };
            for d in [done, busy] {
                if taken {
                    assert_eq!(rig.pipe.done(d).await.unwrap(), None);
                } else {
                    rig.ready(d).await;
                }
            }
            assert_eq!(rig.pipe.done(close).await.unwrap(), None);
            assert_eq!(rig.sent().await, ["5", "3", "Target.detachedFromTarget"], "Page.close: {by_page}, разобраны: {taken}");
        }
    }

    /// Цель исчезла мимо шины, пока команда шла (вкладка окна handoff): отсоединения не будет, ответ — ошибка.
    #[tokio::test]
    async fn unannounced_close_answers_the_running_command() {
        let hub = Hub::new();
        let mut rig = Rig::new(&hub).await;
        rig.fake.silent.store(true, std::sync::atomic::Ordering::Relaxed);
        rig.command(2, "Fetch.busy").await;
        assert!(rig.fake.close_page("A"));
        rig.next_done().await;
        rig.arrive(json!({"id": 99, "sessionId": "нет", "method": "X.y"})).await;
        let r = rig.read().await;
        assert_eq!((&r["id"], &r["error"]["message"]), (&json!(2), &json!("target closed")), "{r}");
    }

    /// Команда, до которой пул потоков не дошёл к обрыву соединения, исполняется: браузер её уже принял.
    #[test]
    fn accepted_command_runs_after_disconnect() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(1).enable_all().build().unwrap();
        rt.block_on(async {
            let hub = Hub::new();
            let mut rig = Rig::new(&hub).await;
            // Единственный поток пула занят, пока соединение не кончится.
            let (free, busy) = std::sync::mpsc::channel::<()>();
            let holder = tokio::task::spawn_blocking(move || busy.recv());
            rig.command(2, "Now.go").await;
            let Rig { mut pipe, fake, .. } = rig;
            pipe.leave();
            drop(pipe);
            free.send(()).unwrap();
            holder.await.unwrap().unwrap();
            // Пул исполняет по порядку: эта работа — после команды, если её не отменили.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(*fake.ran.lock().unwrap(), ["Now.go"]);
        });
    }

    /// Ответ отложенной команды, пришедший, пока цель закрывается, — после ответа `closeTarget`, до отсоединения.
    #[test]
    fn reply_during_close_follows_its_answer() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(1).enable_all().build().unwrap();
        rt.block_on(async {
            let hub = Hub::new();
            let mut rig = Rig::new(&hub).await;
            rig.command(2, "Later.go").await;
            rig.next_done().await;
            // Единственный поток пула занят: закрытие началось, но не исполняется, пока ответ в пути.
            let (free, busy) = std::sync::mpsc::channel::<()>();
            let holder = tokio::task::spawn_blocking(move || busy.recv());
            rig.arrive(json!({"id": 5, "method": "Target.closeTarget", "params": {"targetId": "A"}})).await;
            rig.answer_later();
            let reply = rig.pipe.rx.next().await.unwrap();
            assert_eq!(rig.pipe.event(reply).await.unwrap(), None);
            free.send(()).unwrap();
            holder.await.unwrap().unwrap();
            rig.next_done().await;
            assert_eq!(rig.sent().await, ["5", "2", "Target.detachedFromTarget"]);
        });
    }
}
