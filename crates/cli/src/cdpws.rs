//! Заголовки сессии `Network.setExtraHTTPHeaders` и события `Network.webSocket*` режима `untra cdp`.
//!
//! Заголовки: состояние по сессиям CDP (`Sessions`), итог — [`Tap`] страницы; [`TapLoader`] вставляет их в запросы
//! страницы как `InspectorNetworkAgent::PrepareRequest` (`inspector_network_agent.cc:1548`): одноимённый заголовок автора
//! заменяется (`SetHttpHeaderField`), `Referer` — реферер запроса с политикой `kAlways`. Действуют только у сессии с
//! `Network.enable` (агент вне `instrumenting_agents` запросов не видит), `Network.disable` их сбрасывает (`:2434`).
//!
//! События сокетов: настоящие команды страницы и события сети соединения (`WebSocketCommand`/`WebSocketEvent`) пишутся
//! в журнал [`Tap`] на потоке страницы (поток страницы — `untra cdp`, процесс движка — `engine.rs`) и забираются бэкендом
//! заданием [`crate::pageop`]. События рукопожатия (`webSocketWillSendHandshakeRequest`,
//! `webSocketHandshakeResponseReceived`) строятся по заголовкам, которые `untra-net` отдаёт в `WsConnection`; у отказа
//! рукопожатия (нет `101`) ответа нет: запрос, `webSocketFrameError`, `webSocketClosed`. Сокет, который страница не
//! закрыла, при удалении или переходе его кадра отдаёт один `webSocketClosed`, при уходе главного документа — ничего.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use serde_json::{Value, json};
use untra_cdp::CdpError;
use untra_page::{
    Destination, NetWatch, ReferrerPolicy, Request, RequestMode, ResourceLoader, WebSocketCommand, WebSocketCommands, WebSocketEvent, WebSocketEvents,
    WebSocketRequest,
};
use untra_profile::agent::AgentOverride;

use crate::cdpnet::base64;
use crate::netloader::WebSocketOut;
use crate::netloader::facts::NetFacts;

/// Запись журнала сокетов; вид — `SockRec::CREATED` …
#[derive(Clone, Debug, PartialEq)]
pub struct SockRec {
    pub id: u64,
    pub at: SystemTime,
    pub kind: u8,
    pub opcode: u8,
    pub mask: bool,
    /// Адрес (создание), полезная нагрузка (кадр: текст как есть, двоичное — base64) или текст ошибки.
    pub data: String,
    /// Номер части `data`: кадр больше [`RECORD_PART`] — в нескольких записях подряд.
    pub part: u32,
    /// Это не последняя часть.
    pub more: bool,
}

/// Предел `data` одной записи и пачки записей для другого процесса: пачка помещается в кадр связи (64 МиБ).
const RECORD_PART: usize = 32 << 20;

/// Предел сообщения отладчику: очередь записи сервера DevTools (`kSendBufferSizeForDevTools`, devtools_http_handler.cc:100).
/// Больше `QueuedWriteIOBuffer::Append` (net/server/http_connection.cc:118) молча отбрасывает, соединение живёт. У нас
/// считается одна нагрузка, без обвязки события и ждущих в очереди сообщений.
const MAX_PAYLOAD: usize = 256 << 20;

/// Нагрузка кадра для отладчика; `None` — в JSON больше [`MAX_PAYLOAD`]. Длина — как пишет Chrome (`JSONEncoder`,
/// crdtp/json.cc): всё вне ASCII — `\\uXXXX` на единицу UTF-16.
fn text_payload(t: &str) -> Option<String> {
    // На байт UTF-8 — от 1 до 6 байт JSON.
    let fits = t.len() <= MAX_PAYLOAD / 6 || t.len() <= MAX_PAYLOAD && json_len(t) <= MAX_PAYLOAD;
    fits.then(|| t.to_string())
}

/// Байты строки в JSON; у символа вне ASCII длину даёт первый байт UTF-8.
fn json_len(t: &str) -> usize {
    let len = |b: u8| match b {
        b'"' | b'\\' | 8 | 9 | 10 | 12 | 13 => 2,
        b' '..=0x7f => 1,
        0x80..0xc0 => 0,
        0xf0.. => 12,
        _ => 6,
    };
    t.bytes().map(len).sum()
}

fn binary_payload(b: &[u8]) -> Option<String> {
    (b.len() <= MAX_PAYLOAD / 4 * 3).then(|| base64(b))
}

impl SockRec {
    pub const CREATED: u8 = 0;
    pub const SENT: u8 = 1;
    pub const RECEIVED: u8 = 2;
    pub const ERROR: u8 = 3;
    pub const CLOSED: u8 = 4;
    /// Принятое рукопожатие: данные — JSON `{url, request, status, response}` (пары имя-значение).
    pub const HANDSHAKE: u8 = 5;
}

/// Итог заголовков сессий и включённость сокетов страницы.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Effective {
    pub headers: Vec<(String, String)>,
    pub sockets: bool,
}

/// Состояние сессии: `Network` включён и заголовки, заданные `setExtraHTTPHeaders`.
#[derive(Default)]
struct Session {
    enabled: bool,
    headers: Vec<(String, String)>,
}

/// `Network.setExtraHTTPHeaders` по сессиям цели (у Chrome — `NetworkHandler` и агент на сессию).
#[derive(Default)]
pub struct Sessions(Mutex<BTreeMap<String, Session>>);

impl Sessions {
    fn change(&self, session: &str, f: impl FnOnce(&mut Session)) -> Effective {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f(m.entry(session.to_string()).or_default());
        effective(&m)
    }

    pub fn set(&self, session: &str, headers: Vec<(String, String)>) -> Effective {
        self.change(session, |s| s.headers = headers)
    }

    pub fn enable(&self, session: &str) -> Effective {
        self.change(session, |s| s.enabled = true)
    }

    /// `Network.disable`: заголовки сбрасываются (`inspector_network_agent.cc:2434`, `network_handler.cc:1466`).
    pub fn disable(&self, session: &str) -> Effective {
        self.change(session, |s| *s = Session::default())
    }

    /// Заголовки включённых сессий сейчас.
    pub fn headers(&self) -> Vec<(String, String)> {
        effective(&self.0.lock().unwrap_or_else(|e| e.into_inner())).headers
    }

    pub fn close(&self, session: &str) -> Effective {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.remove(session);
        effective(&m)
    }
}

/// `setUserAgentOverride` по сессиям цели (ADR 161); от `Network.enable` не зависит.
#[derive(Default)]
pub struct Agents(Mutex<AgentSessions>);

#[derive(Default)]
struct AgentSessions {
    /// В порядке присоединения (`DevToolsAgentHostImpl::sessions_`).
    sessions: Vec<(String, AgentOverride)>,
    /// `navigator.platform` — настройка страницы, общая у сессий (`SetNavigatorPlatformOverride`): её ставит последняя команда
    /// и снимает отсоединение любой сессии (`InspectorEmulationAgent::disable`).
    platform: String,
}

impl AgentSessions {
    /// UA с метаданными и язык — каждый от последней присоединённой сессии, где он задан.
    fn effective(&self) -> Option<Arc<AgentOverride>> {
        let mut out = AgentOverride { platform: self.platform.clone(), ..Default::default() };
        for (_, a) in &self.sessions {
            if !a.user_agent.is_empty() {
                (out.user_agent, out.metadata) = (a.user_agent.clone(), a.metadata.clone());
            }
            if !a.accept_language.is_empty() {
                out.accept_language.clone_from(&a.accept_language);
            }
        }
        (!out.is_empty()).then(|| Arc::new(out))
    }
}

/// Итог отдаётся `deliver` под замком учёта: итоги доходят до страницы в том порядке, в каком получены.
impl Agents {
    fn sessions(&self) -> std::sync::MutexGuard<'_, AgentSessions> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn open(&self, session: &str) {
        self.sessions().sessions.push((session.to_string(), AgentOverride::default()));
    }

    /// Команда сессии целиком; `None` — снятие. Команда, кончившаяся после отсоединения своей сессии, ничего не меняет.
    pub fn set(&self, session: &str, agent: Option<Arc<AgentOverride>>, deliver: impl FnOnce(Option<Arc<AgentOverride>>)) {
        let agent = agent.as_deref().cloned().unwrap_or_default();
        let mut m = self.sessions();
        let Some(i) = m.sessions.iter().position(|(s, _)| s == session) else { return };
        m.platform.clone_from(&agent.platform);
        m.sessions[i].1 = agent;
        deliver(m.effective());
    }

    /// Сессия отсоединилась; `deliver` — если итог стал другим.
    pub fn close(&self, session: &str, deliver: impl FnOnce(Option<Arc<AgentOverride>>)) {
        let mut m = self.sessions();
        let before = m.effective();
        let Some(i) = m.sessions.iter().position(|(s, _)| s == session) else { return };
        m.sessions.remove(i);
        m.platform.clear();
        let after = m.effective();
        if after != before {
            deliver(after);
        }
    }
}

fn effective(m: &BTreeMap<String, Session>) -> Effective {
    let mut out = Effective::default();
    for s in m.values().filter(|s| s.enabled) {
        out.sockets = true;
        for (n, v) in &s.headers {
            put(&mut out.headers, n, v);
        }
    }
    out
}

/// `SetHttpHeaderField`: одноимённый (без учёта регистра) заменяется на месте, новый — в конец.
fn put(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    match headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some(h) => *h = (name.to_string(), value.to_string()),
        None => headers.push((name.to_string(), value.to_string())),
    }
}

/// `net::HttpUtil::IsValidHeaderName`: непустой токен RFC 7230.
fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// `net::HttpUtil::IsValidHeaderValue`: без CR, LF и NUL.
fn valid_value(v: &str) -> bool {
    !v.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
}

/// Параметр `headers` команды: проверки и тексты ошибок `NetworkHandler::SetExtraHTTPHeaders` (`network_handler.cc:2606`).
pub fn parse_headers(p: &Value) -> Result<Vec<(String, String)>, CdpError> {
    let obj = p.get("headers").and_then(Value::as_object).ok_or_else(|| CdpError::invalid_params("Invalid parameters: headers: object expected"))?;
    let mut out = Vec::new();
    for (n, v) in obj {
        let v = v.as_str().ok_or_else(|| CdpError::invalid_params("Invalid header value, string expected"))?;
        if !valid_name(n) {
            return Err(CdpError::invalid_params("Invalid header name"));
        }
        if !valid_value(v) {
            return Err(CdpError::invalid_params("Invalid header value"));
        }
        out.push((n.clone(), v.to_string()));
    }
    Ok(out)
}

/// Что страница делает для CDP: заголовки в запросах и журнал сокетов. Общий у потока страницы и её загрузчика.
#[derive(Default)]
pub struct Tap {
    headers: Mutex<Vec<(String, String)>>,
    sockets: AtomicBool,
    next: AtomicU64,
    log: Mutex<Vec<SockRec>>,
    /// Живые соединения страницы по номеру (адрес — для текста запроса рукопожатия), независимо от журнала: сокет,
    /// открытый до `Network.enable`, после него отдаёт кадры; закрытый — убирается и больше не пишет.
    live: Mutex<std::collections::HashMap<u64, String>>,
    /// Уходит главный документ: его сокеты кончаются без `webSocketClosed`.
    leaving: AtomicBool,
    /// Записей журнала всего: растёт — у страницы есть новое ([`crate::fullpage::FullPage::activity`]).
    count: AtomicU64,
    /// Команда `setUserAgentOverride` страницы (ADR 161).
    agent: Mutex<Option<Arc<AgentOverride>>>,
}

thread_local! {
    /// Отвод потока страницы: ставит `FullPage`, читает загрузчик соединений на этом же потоке.
    static CURRENT: RefCell<Option<Arc<Tap>>> = const { RefCell::new(None) };
    static WORKER: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

impl Tap {
    pub fn install(self: &Arc<Self>) {
        CURRENT.with_borrow_mut(|c| *c = Some(self.clone()));
    }

    /// Отвод страницы этого потока: учёт живых сокетов ведётся всегда,
    /// журнал — только при включённых сокетах.
    pub fn current() -> Option<Arc<Tap>> {
        CURRENT.with_borrow(|c| c.clone())
    }

    /// Заголовки сессий для сокета потока без своего отвода (воркер): у Chrome сокет воркера получает заголовки
    /// сессии страницы, а события `Network.webSocket*` уходят только в сессию самого воркера (её у нас нет).
    pub fn worker_headers() -> Vec<(String, String)> {
        WORKER.with_borrow(|c| c.clone())
    }

    fn with_worker_headers<T>(&self, f: impl FnOnce() -> T) -> T {
        let prev = WORKER.with_borrow_mut(|c| std::mem::replace(c, self.headers()));
        let r = f();
        WORKER.with_borrow_mut(|c| *c = prev);
        r
    }

    pub fn set(&self, e: Effective) {
        *self.headers.lock().unwrap_or_else(|x| x.into_inner()) = e.headers;
        self.sockets.store(e.sockets, SeqCst);
        if !e.sockets {
            self.log.lock().unwrap_or_else(|x| x.into_inner()).clear();
        }
    }

    pub fn set_agent(&self, agent: Option<Arc<AgentOverride>>) {
        *self.agent.lock().unwrap_or_else(|x| x.into_inner()) = agent;
    }

    fn agent(&self) -> Option<Arc<AgentOverride>> {
        self.agent.lock().unwrap_or_else(|x| x.into_inner()).clone()
    }

    /// Заголовки сессий сейчас (для запроса рукопожатия соединения).
    pub fn headers(&self) -> Vec<(String, String)> {
        self.headers.lock().unwrap_or_else(|x| x.into_inner()).clone()
    }

    /// Рукопожатие принято (`WebSocketWillSendHandshakeRequest` и `WebSocketHandshakeResponseReceived`): заголовки
    /// запроса и ответа — как их дала сеть.
    pub fn handshake(&self, id: u64, h: &crate::netloader::WsShake) {
        let url = self.live.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned().unwrap_or_default();
        let data = json!({"url": url, "request": h.request, "status": h.status, "response": h.response}).to_string();
        self.record(id, SockRec::HANDSHAKE, 0, false, data);
    }

    pub fn count(&self) -> u64 {
        self.count.load(SeqCst)
    }

    /// Журнал сокетов, накопленный с прошлого вызова; `until` — по этот момент.
    pub fn take(&self, until: Option<SystemTime>) -> Vec<SockRec> {
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        let n = until.and_then(|t| log.iter().position(|r| r.at > t)).unwrap_or(log.len());
        log.drain(..n).collect()
    }

    /// То же пачкой для другого процесса; второе — осталось ещё.
    pub fn take_batch(&self, until: Option<SystemTime>) -> (Vec<SockRec>, bool) {
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        let n = until.and_then(|t| log.iter().position(|r| r.at > t)).unwrap_or(log.len());
        let mut size = 0;
        let batch = log[..n].iter().take_while(|r| {
            let first = size == 0;
            // Прочие поля записи — меньше 64 байт.
            size += r.data.len() + 64;
            first || size <= RECORD_PART
        });
        let k = batch.count();
        (log.drain(..k).collect(), k < n)
    }

    /// Сокеты включены (`Network.enable` хотя бы одной сессии).
    pub fn on(&self) -> bool {
        self.sockets.load(SeqCst)
    }

    fn record(&self, id: u64, kind: u8, opcode: u8, mask: bool, data: String) {
        // Без `Network.enable` содержимое кадров не копится; сокет, закрытый или отсутствующий, не пишет.
        if !self.on() || !self.live.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&id) {
            return;
        }
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        let (at, mut data, mut part) = (SystemTime::now(), data, 0);
        while data.len() > RECORD_PART {
            let rest = data.split_off(data.floor_char_boundary(RECORD_PART));
            log.push(SockRec { id, at, kind, opcode, mask, data, part, more: true });
            data = rest;
            part += 1;
        }
        log.push(SockRec { id, at, kind, opcode, mask, data, part, more: false });
        drop(log);
        self.count.fetch_add(1, SeqCst);
    }

    /// Кадр данных; нагрузка собирается, только если её примет журнал.
    fn payload(&self, id: u64, kind: u8, opcode: u8, data: impl FnOnce() -> Option<String>) {
        if self.on() && let Some(data) = data() {
            self.record(id, kind, opcode, kind == SockRec::SENT, data);
        }
    }

    /// Соединение создано (`WebSocketCreated`); номер — для остальных записей.
    pub fn created(&self, url: &str) -> u64 {
        let id = self.next.fetch_add(1, SeqCst) + 1;
        self.live.lock().unwrap_or_else(|e| e.into_inner()).insert(id, url.to_string());
        self.record(id, SockRec::CREATED, 0, false, url.to_string());
        id
    }

    /// Команда страницы сокету: кадр данных (`DidSendWebSocketMessage`); `Close` кадром данных не сообщается.
    pub fn sent(&self, id: u64, c: &WebSocketCommand) {
        match c {
            WebSocketCommand::Text(t) => self.payload(id, SockRec::SENT, 1, || text_payload(t)),
            WebSocketCommand::Binary(b) => self.payload(id, SockRec::SENT, 2, || binary_payload(b)),
            WebSocketCommand::Close { .. } | WebSocketCommand::Consumed(_) => {}
        }
    }

    /// Событие сети сокету: кадр (`DidReceiveWebSocketMessage`), сбой (`DidReceiveWebSocketMessageError`), закрытие.
    pub fn received(&self, id: u64, e: &WebSocketEvent) {
        match e {
            WebSocketEvent::Text(t) => self.payload(id, SockRec::RECEIVED, 1, || text_payload(t)),
            WebSocketEvent::Binary(b) => self.payload(id, SockRec::RECEIVED, 2, || binary_payload(b)),
            WebSocketEvent::Fail(m) => {
                self.record(id, SockRec::ERROR, 0, false, m.clone());
                self.close(id);
            }
            WebSocketEvent::Drop { .. } => self.close(id),
            WebSocketEvent::Open { .. } | WebSocketEvent::Sent(_) | WebSocketEvent::ClosingHandshake => {}
        }
    }

    /// `f` убирает главный документ: о сокетах ушедшей страницы Chrome не сообщает (съёмка 157).
    pub fn leave<T>(&self, f: impl FnOnce() -> T) -> T {
        self.leaving.store(true, SeqCst);
        let r = f();
        self.leaving.store(false, SeqCst);
        r
    }

    /// Страница бросила соединение: удаление кадра или переход в нём — `webSocketClosed`, уход главного документа — ничего.
    pub fn dropped(&self, id: u64) {
        if self.leaving.load(SeqCst) { self.forget(id) } else { self.close(id) }
    }

    /// Соединение убрано без события.
    pub fn forget(&self, id: u64) {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    /// Соединение кончилось (закрытие или обрыв, сбой): `webSocketClosed` ровно один раз.
    pub fn close(&self, id: u64) {
        let was = self.live.lock().unwrap_or_else(|e| e.into_inner()).remove(&id).is_some();
        if was && self.on() {
            self.log.lock().unwrap_or_else(|e| e.into_inner()).push(SockRec { id, at: SystemTime::now(), kind: SockRec::CLOSED, opcode: 0, mask: false, data: String::new(), part: 0, more: false });
            self.count.fetch_add(1, SeqCst);
        }
    }

    /// Ошибка сети, с которой Chrome 157 (съёмка) отвергает запрос из-за заголовков сессии: запрещённый заголовок —
    /// `ERR_INVALID_ARGUMENT`; у навигации `Referer`, который политика реферера сократила бы, — `ERR_BLOCKED_BY_CLIENT`
    /// (`url_request.cc:755-772`). `data:`, `blob:` и прочие адреса вне сети грузятся.
    fn refuses(&self, r: &Request) -> Option<&'static str> {
        if !matches!(r.url.scheme(), "http" | "https") {
            return None;
        }
        let headers = self.headers();
        if let Some(err) = refused(&headers, r) {
            return Some(err);
        }
        let navigation = matches!(r.mode, RequestMode::Navigate);
        let referrer = headers.iter().find(|(n, _)| navigation && n.eq_ignore_ascii_case("referer"));
        let cut = referrer.and_then(|(_, v)| untra_page::Url::parse(v).ok()).is_some_and(|u| {
            let downgrade = u.scheme() == "https" && r.url.scheme() != "https";
            u.origin() != r.url.origin() && (downgrade || u.as_str() != format!("{}/", u.origin().ascii_serialization()))
        });
        cut.then_some("net::ERR_BLOCKED_BY_CLIENT")
    }

    /// `PrepareRequest`: заголовки сессий в запрос; итог — вставленные пары.
    fn prepare(&self, r: &mut Request) -> Vec<(String, String)> {
        let navigation = matches!(r.mode, RequestMode::Navigate);
        let worker = worker_main(r);
        let mut put_in = Vec::new();
        for (n, v) in session_pairs(&self.headers(), r) {
            if n.eq_ignore_ascii_case("referer") {
                let url = untra_page::Url::parse(&v).is_ok();
                // Навигацию переопределяет браузер (`ApplyOverrides`): только допустимый URL. Реферер главного скрипта
                // воркера остаётся обычным. Подресурс с недопустимым URL уходит без реферера.
                if worker || (navigation && !url) {
                    continue;
                }
                r.referrer = url.then_some(v);
                r.referrer_policy = ReferrerPolicy::UnsafeUrl;
            } else {
                put(&mut r.headers, &n, &v);
                put_in.push((n, v));
            }
        }
        put_in
    }
}

/// Заголовки сессии, какими они уходят в запросе: у подресурса значение — `ByteString` Blink (Latin-1, прочие символы —
/// `?`), у документа — UTF-8 как есть; `Accept` навигации браузер ставит свой.
fn session_pairs(headers: &[(String, String)], r: &Request) -> Vec<(String, String)> {
    let navigation = matches!(r.mode, RequestMode::Navigate);
    let value = |v: &str| if navigation { v.to_string() } else { v.chars().map(|c| if u32::from(c) < 0x100 { c } else { '?' }).collect() };
    headers.iter().filter(|(n, _)| !(navigation && n.eq_ignore_ascii_case("accept"))).map(|(n, v)| (n.clone(), value(v))).collect()
}

thread_local! {
    /// Заголовки сессий запроса, который сейчас отдаётся загрузчику сети ([`with_session`]).
    static SESSION: RefCell<Option<Vec<(String, String)>>> = const { RefCell::new(None) };
}

/// `f` отдаёт запрос загрузчику сети, `headers` в нём — заголовки сессий: у сети свой путь для них, мимо запретов Fetch на
/// заголовки страницы ([`take_session`]).
fn with_session<T>(headers: Vec<(String, String)>, f: impl FnOnce() -> T) -> T {
    let prev = SESSION.with_borrow_mut(|c| c.replace(headers));
    let r = f();
    SESSION.with_borrow_mut(|c| *c = prev);
    r
}

/// Запрос, отпущенный после паузы `Fetch.requestPaused` с другого потока: заголовки сессий — те пары, которые в нём остались.
pub(crate) fn resume<T>(tap: Option<&Arc<Tap>>, request: Request, f: impl FnOnce(Request) -> T) -> T {
    if SESSION.with_borrow(Option::is_some) {
        return f(request);
    }
    let headers = tap.map_or_else(Vec::new, |t| session_pairs(&t.headers(), &request));
    with_session(headers, || f(request))
}

/// Какие из заголовков подресурса `request` — сессий отладчика. У навигации заголовков страницы нет, отдельный путь не нужен:
/// пусто.
pub(crate) fn take_session(request: &Request) -> Vec<(String, String)> {
    if matches!(request.mode, RequestMode::Navigate) {
        return Vec::new();
    }
    let mut session = SESSION.with_borrow(|c| c.clone()).unwrap_or_default();
    session.retain(|p| request.headers.contains(p));
    session
}

/// Главный скрипт воркера: его запрашивает браузер (`worker_script_fetcher.cc`) в режиме `same-origin`. Зависимости графа
/// модулей — то же назначение в режиме `cors` — запрашивает Blink (съёмка Chrome 157).
fn worker_main(r: &Request) -> bool {
    matches!((r.destination, r.mode), (Destination::Worker, RequestMode::SameOrigin))
}

/// Загрузчик страницы: заголовки сессий в запросах.
pub struct TapLoader {
    inner: Arc<dyn ResourceLoader>,
    tap: Arc<Tap>,
}

impl TapLoader {
    pub fn new(inner: Arc<dyn ResourceLoader>, tap: Arc<Tap>) -> TapLoader {
        TapLoader { inner, tap }
    }
}

/// Запрещённый заголовок среди заголовков сессии запроса: сеть Chrome его не начинает. Проверяют обе стороны: страница —
/// чтобы запрос не начался, брокер — потому что процессу движка не доверяет (ADR 008).
pub(crate) fn refused(headers: &[(String, String)], r: &Request) -> Option<&'static str> {
    let navigation = matches!(r.mode, RequestMode::Navigate);
    headers.iter().any(|(n, v)| untra_net::session_header_refused(n, v, navigation)).then_some("net::ERR_INVALID_ARGUMENT")
}

impl ResourceLoader for TapLoader {
    fn start(&self, mut request: Request, reply: untra_page::Reply) {
        // На потоке воркера заголовки сессии страницы получает только его главный скрипт (съёмка Chrome 157): запросы самого
        // воркера принадлежат его сессии, которой у нас нет.
        if Tap::current().is_none() && !worker_main(&request) {
            // UA — тот, с которым воркер создан: позже команда страницы его не меняет.
            request.agent = untra_page::agent();
            return with_session(Vec::new(), || self.inner.start(request, reply));
        }
        if let Some(err) = self.tap.refuses(&request) {
            reply.send(Err(untra_page::LoadError(err.into())));
            return;
        }
        let headers = self.tap.prepare(&mut request);
        request.agent = self.tap.agent();
        with_session(headers, || self.inner.start(request, reply));
    }

    /// Рукопожатие, и у воркера, — с командой страницы на этот момент (съёмка Chrome 157).
    fn websocket(&self, mut request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        request.agent = self.tap.agent();
        self.tap.with_worker_headers(|| self.inner.websocket(request, events))
    }

    fn net_watch(&self, watch: &NetWatch) {
        self.inner.net_watch(watch);
    }
}

/// События соединения страницы: запись в журнал, затем страница.
pub struct TapOut {
    pub events: WebSocketEvents,
    pub tap: Arc<Tap>,
    pub id: u64,
}

/// Команды соединения у страницы: их сброс — конец соединения ([`Tap::dropped`]).
pub struct TapSocket {
    pub tap: Arc<Tap>,
    pub id: u64,
}

impl Drop for TapSocket {
    fn drop(&mut self) {
        self.tap.dropped(self.id);
    }
}

impl Drop for TapOut {
    /// Задача соединения кончилась: исход уже записан ею самой или [`TapSocket`], который страница бросает раньше канала
    /// команд; сокет перестаёт быть живым.
    fn drop(&mut self) {
        self.tap.forget(self.id);
    }
}

impl WebSocketOut for TapOut {
    async fn event(&self, e: WebSocketEvent) {
        self.tap.received(self.id, &e);
        self.events.send(e);
    }

    async fn message(&self, e: WebSocketEvent, held: untra_net::WsHeld) -> Option<untra_net::WsHeld> {
        self.tap.received(self.id, &e);
        self.events.message(e, held).await
    }

    async fn handshake(&self, h: crate::netloader::WsShake) {
        self.tap.handshake(self.id, &h);
    }
}

/// Пары имя-значение объектом JSON (повтор имени — значения через `\n`).
fn header_object(v: &Value) -> Value {
    let mut o = serde_json::Map::new();
    for p in v.as_array().into_iter().flatten() {
        if let (Some(n), Some(x)) = (p[0].as_str(), p[1].as_str()) {
            // Повтор имени: значения склеиваются через `\n` (как у Chrome).
            let v = match o.get(n).and_then(Value::as_str) {
                Some(prev) => format!("{prev}\n{x}"),
                None => x.to_string(),
            };
            o.insert(n.to_string(), json!(v));
        }
    }
    Value::Object(o)
}

/// Текст заголовков как строки `Имя: значение\r\n` после первой строки.
fn header_text(first: &str, v: &Value) -> String {
    let mut t = format!("{first}\r\n");
    for p in v.as_array().into_iter().flatten() {
        if let (Some(n), Some(x)) = (p[0].as_str(), p[1].as_str()) {
            t.push_str(&format!("{n}: {x}\r\n"));
        }
    }
    t.push_str("\r\n");
    t
}

/// События `Network.webSocket*` по записям журнала: `ts` — монотонное время запроса по системному `SystemTime` записи.
pub fn events(recs: &[SockRec], base: Instant) -> Vec<crate::cdpnet::Timed> {
    let (now, wall) = (Instant::now(), SystemTime::now());
    let ts = |at: SystemTime| now.saturating_duration_since(base).as_secs_f64() - wall.duration_since(at).map_or(0.0, |d| d.as_secs_f64());
    let mut out = Vec::new();
    // Начало кадра и сколько частей в нём. Кадр без начала или конца (ответ с ними потерян) не сообщается.
    let (mut start, mut parts) = (String::new(), 0);
    for r in recs {
        if r.part == 0 {
            start.clear();
            parts = 0;
        }
        if r.part != parts {
            continue;
        }
        if r.more {
            start += &r.data;
            parts += 1;
            continue;
        }
        parts = 0;
        let id = format!("{}.{}", std::process::id(), r.id + 1);
        let (m, p) = match r.kind {
            SockRec::CREATED => ("Network.webSocketCreated", json!({"requestId": id, "url": r.data, "initiator": {"type": "script"}})),
            SockRec::SENT | SockRec::RECEIVED => (
                if r.kind == SockRec::SENT { "Network.webSocketFrameSent" } else { "Network.webSocketFrameReceived" },
                json!({"requestId": id, "timestamp": ts(r.at), "response": {"opcode": r.opcode, "mask": r.mask, "payloadData": std::mem::take(&mut start) + &r.data}}),
            ),
            SockRec::ERROR => ("Network.webSocketFrameError", json!({"requestId": id, "timestamp": ts(r.at), "errorMessage": r.data})),
            SockRec::HANDSHAKE => {
                let h: Value = serde_json::from_str(&r.data).unwrap_or(Value::Null);
                let url = h["url"].as_str().unwrap_or_default();
                let wall_time = r.at.duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                let request = header_object(&h["request"]);
                let status = h["status"].as_u64().unwrap_or(101);
                let text = if status == 101 { "Switching Protocols" } else { "" };
                let will = (
                    "Network.webSocketWillSendHandshakeRequest",
                    json!({"requestId": id, "timestamp": ts(r.at), "wallTime": wall_time, "request": {"headers": request}}),
                );
                // Отказ рукопожатия: у Chrome ответа нет, только запрос (затем FrameError и Closed).
                if status == 0 {
                    will
                } else {
                    out.push((ts(r.at), vec![(will.0.to_string(), will.1)]));
                    (
                        "Network.webSocketHandshakeResponseReceived",
                        json!({"requestId": id, "timestamp": ts(r.at), "response": {
                            "status": status,
                            "statusText": text,
                            "headers": header_object(&h["response"]),
                            "headersText": header_text(&format!("HTTP/1.1 {status} {text}"), &h["response"]),
                            "requestHeaders": request,
                            "requestHeadersText": header_text(&format!("GET {url} HTTP/1.1"), &h["request"]),
                        }}),
                    )
                }
            }
            _ => ("Network.webSocketClosed", json!({"requestId": id, "timestamp": ts(r.at)})),
        };
        out.push((ts(r.at), vec![(m.to_string(), p)]));
    }
    out
}

/// Заголовки сессий в `requestWillBeSent`: Chrome показывает их в `request.headers` (`PrepareRequest` выполняется до
/// события): одноимённый заменяется, прочие добавляются. У запроса браузера (документ, главный скрипт воркера) UA и язык
/// команды, с которой он ушёл (`facts`), сильнее.
pub(crate) fn show_extra(events: &mut [(String, Value)], extra: &[(String, String)], facts: &NetFacts) {
    if extra.is_empty() {
        return;
    }
    for (_, p) in events.iter_mut().filter(|(m, _)| m == "Network.requestWillBeSent") {
        let sent = p["requestId"].as_str().and_then(|id| facts.of(id)).filter(|f| f.worker_script || f.document);
        let own = sent.and_then(|f| f.agent);
        let Some(h) = p.pointer_mut("/request/headers").and_then(Value::as_object_mut) else { continue };
        for (n, v) in extra {
            if let Some(k) = h.keys().find(|k| k.eq_ignore_ascii_case(n)).cloned() {
                let kept = own.as_deref().is_some_and(|a| match k.as_str() {
                    "User-Agent" => a.user_agent().is_some(),
                    "Accept-Language" => !a.accept_language.is_empty(),
                    _ => false,
                });
                if kept {
                    continue;
                }
                h.remove(&k);
            }
            h.insert(n.clone(), json!(v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    #[test]
    fn headers_need_enable_and_clear_on_disable() {
        let s = Sessions::default();
        assert_eq!(s.set("a", h(&[("X", "1")])), Effective::default());
        assert_eq!(s.enable("a"), Effective { headers: h(&[("X", "1")]), sockets: true });
        assert_eq!(s.set("a", h(&[])).headers, h(&[]));
        s.set("a", h(&[("X", "1")]));
        assert_eq!(s.disable("a"), Effective::default());
        assert_eq!(s.enable("a"), Effective { headers: vec![], sockets: true });
    }

    /// Съёмка Chrome 157 (`sessions`), `platform` после отсоединения — по исходнику.
    #[test]
    fn agents_overlay_by_attach_order_and_leave_with_the_session() {
        let agent = |ua: &str, language: &str, platform: &str| {
            Some(Arc::new(AgentOverride { user_agent: ua.into(), accept_language: language.into(), platform: platform.into(), metadata: None }))
        };
        let s = Agents::default();
        let set = |session: &str, a| {
            let mut got = None;
            s.set(session, a, |e| got = e);
            got
        };
        let close = |session: &str| {
            let mut got = None;
            s.close(session, |e| got = Some(e));
            got
        };
        for session in ["b", "a", "idle"] {
            s.open(session);
        }
        let full = untra_profile::derive::UaData { model: "M".into(), ..Default::default() };
        let first = AgentOverride { metadata: Some(full), ..agent("First/1", "fr", "P").as_deref().unwrap().clone() };
        assert_eq!(set("b", Some(Arc::new(first.clone()))).as_deref(), Some(&first));
        assert_eq!(set("a", agent("Second/2", "", "")), agent("Second/2", "fr", ""));
        assert_eq!(set("b", agent("First/again", "", "P")), agent("Second/2", "", "P"));
        assert_eq!(close("a"), Some(agent("First/again", "", "")));
        assert_eq!(close("idle"), None);
        assert_eq!(close("b"), Some(None));
        assert_eq!(close("b"), None);
    }

    /// Команда отсоединённой сессии и повторное отсоединение не трогают `platform`, заданный после него другой сессией.
    #[test]
    fn a_closed_session_leaves_the_platform_of_others() {
        let agent = |platform: &str| Some(Arc::new(AgentOverride { platform: platform.into(), ..Default::default() }));
        let s = Agents::default();
        s.open("a");
        s.open("b");
        s.set("a", agent("A"), |e| assert_eq!(e, agent("A")));
        s.close("a", |e| assert_eq!(e, None));
        s.set("b", agent("B"), |e| assert_eq!(e, agent("B")));
        s.set("a", agent("late"), |e| panic!("{e:?}"));
        s.close("a", |e| panic!("{e:?}"));
    }

    #[test]
    fn same_name_replaced_in_place_and_sessions_merge() {
        let s = Sessions::default();
        s.enable("a");
        s.enable("b");
        s.set("a", h(&[("X-A", "1"), ("Accept-Language", "a")]));
        let e = s.set("b", h(&[("accept-language", "b")]));
        assert_eq!(e.headers, h(&[("X-A", "1"), ("accept-language", "b")]));
        assert!(s.close("b").headers.contains(&("Accept-Language".into(), "a".into())));
        assert!(!s.close("a").sockets);
    }

    #[test]
    fn validation_follows_chrome() {
        assert!(parse_headers(&json!({"headers": {"X-A": "1"}})).is_ok());
        assert!(parse_headers(&json!({"headers": {"X-A": 1}})).is_err());
        assert!(parse_headers(&json!({"headers": {"bad name": "1"}})).is_err());
        assert!(parse_headers(&json!({"headers": {"X": "a\nb"}})).is_err());
        assert!(parse_headers(&json!({})).is_err());
    }

    #[test]
    fn frames_are_recorded_like_chrome() {
        let t = Tap::default();
        t.sockets.store(true, SeqCst);
        let id = t.created("ws://h/s");
        t.sent(id, &WebSocketCommand::Text("txt".into()));
        t.sent(id, &WebSocketCommand::Binary(vec![1, 2, 255]));
        t.sent(id, &WebSocketCommand::Binary(vec![]));
        t.received(id, &WebSocketEvent::Binary(vec![9, 0, 200]));
        t.received(id, &WebSocketEvent::Text(String::new()));
        t.received(id, &WebSocketEvent::Drop { was_clean: true, code: 1000, reason: String::new() });
        let r = t.take(None);
        let k: Vec<_> = r.iter().map(|r| (r.kind, r.opcode, r.mask, r.data.as_str())).collect();
        assert_eq!(k, [(0, 0, false, "ws://h/s"), (1, 1, true, "txt"), (1, 2, true, "AQL/"), (1, 2, true, ""), (2, 2, false, "CQDI"), (2, 1, false, ""), (4, 0, false, "")]);
        assert!(t.take(None).is_empty());
    }

    /// События подряд, без времени записей.
    fn flat_events(recs: &[SockRec]) -> Vec<(String, Value)> {
        events(recs, Instant::now()).into_iter().flat_map(|(_, evs)| evs).collect()
    }

    /// Начало большого кадра потеряно (ответ `TakeSockets` не дождались): остаток не выходит как целый кадр.
    #[test]
    fn rest_of_a_lost_frame_is_dropped() {
        let t = Tap::default();
        t.sockets.store(true, SeqCst);
        let id = t.created("ws://h/s");
        t.take(None);
        t.received(id, &WebSocketEvent::Text("a".repeat(3 * RECORD_PART)));
        t.received(id, &WebSocketEvent::Text("z".into()));
        let head = t.take_batch(None).0;
        assert_eq!(head.last().map(|r| r.more), Some(true));
        let rest = t.take(None);
        let events = |recs: &[SockRec]| -> Vec<_> { flat_events(recs).iter().map(|e| e.1["response"]["payloadData"].as_str().map(str::len)).collect() };
        assert_eq!(events(&head), [], "конца кадра нет");
        assert_eq!(events(&rest), [Some(1)], "начала кадра нет");
    }

    /// Длина нагрузки — как в JSON у Chrome: не-ASCII — `\uXXXX`.
    #[test]
    fn payload_limit_counts_chrome_json() {
        for (t, json) in [("a \u{7f}", 3), ("\"\\\n\r\t\u{8}\u{c}", 14), ("\0\u{1}\u{b}\u{1f}", 24), ("яࠀ€\u{ffff}", 24), ("😀", 12), ("", 0)] {
            assert_eq!(json_len(t), json, "{t:?}");
        }
        let n = MAX_PAYLOAD / 6;
        assert!(text_payload(&"я".repeat(n)).is_some());
        assert!(text_payload(&"я".repeat(n + 1)).is_none());
        assert!(text_payload(&"a".repeat(MAX_PAYLOAD + 1)).is_none());
    }

    /// Большая нагрузка делится на записи, пачка не больше предела, событие — одно и целое; сверх предела Chrome — ничего.
    #[test]
    fn big_frames_are_split_and_joined() {
        let t = Tap::default();
        t.sockets.store(true, SeqCst);
        let id = t.created("ws://h/s");
        let big = format!("a{}", "я".repeat(RECORD_PART));
        t.received(id, &WebSocketEvent::Text(big.clone()));
        t.received(id, &WebSocketEvent::Text("z".into()));
        t.received(id, &WebSocketEvent::Binary(vec![0; MAX_PAYLOAD / 4 * 3 + 1]));
        t.received(id, &WebSocketEvent::Text("\u{1}".repeat(MAX_PAYLOAD / 6 + 1)));
        t.close(id);
        let (mut recs, mut batches) = (Vec::new(), 0);
        loop {
            let (r, more) = t.take_batch(None);
            assert!(r.iter().map(|r| r.data.len()).sum::<usize>() <= RECORD_PART);
            recs.extend(r);
            batches += 1;
            if !more {
                break;
            }
        }
        assert_eq!(batches, 4);
        let events = flat_events(&recs);
        let names: Vec<_> = events.iter().map(|e| e.0.trim_start_matches("Network.webSocket")).collect();
        assert_eq!(names, ["Created", "FrameReceived", "FrameReceived", "Closed"]);
        assert!(events[1].1["response"]["payloadData"] == big);
        assert_eq!(events[2].1["response"]["payloadData"], "z");
    }
}
