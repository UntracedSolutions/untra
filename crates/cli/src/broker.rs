//! Брокер ↔ процесс движка (ADR 008 п. 1–2, ADR 070): брокер запускает `untra engine` на
//! сессию, отдаёт ему конец `socketpair` стандартным вводом и обслуживает его запросы сети
//! (`NetLoader` брокера) и `document.cookie` (клиент сети брокера). Страница процесса для
//! клиента MCP — [`EnginePage`], тот же `PageBackend`, что у страницы на потоке.

use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use untra_mcp::{CapturePage, Clicked, ConsoleEntry, ConsoleLog, ElementState, Evaluated, InputMode, Navigated, NetRecord, PageBackend, Scrolled, Shot, ShotOptions, SnapshotTree, TabRequest};
use untra_net::DocumentScope;
use untra_net::cookies::{CookiePartitionKey, CookieSubscription};
use untra_page::{Destination, LoadError, LoadResult, Response, Url, WebSocketCommand, WebSocketEvent};
use untra_web::{MemoryBackend, StorageBackend};

use crate::engine::{PAGE_PANICKED, PAGE_STOPPED};
use crate::frame::{self, Dec, Enc, Frame, NetFact, kind, read_frame};
use crate::link::{CallError, ENGINE_STOPPED, Gauge, Link, Ticket};
use crate::netloader::{NameSlot, NetLoader, RemoteReply, Stop, WebSocketOut};
use crate::fullpage::INTERNAL_WORLD;
use crate::pageop::{self as op, Wire, capture::AGENT_WORLD};
use crate::scriptcookies;

/// Срок команд самого движка (`INIT`, `OPEN`). Команды страницы срока у брокера не имеют —
/// как вызов страницы на потоке: срок держит вызывающий (`untra-mcp` бросает страницу по
/// своему сроку), гибель движка обрывает ожидание закрытием связи.
const COMMAND_WAIT: Duration = Duration::from_secs(60);
/// Срок выхода движка после `CLOSE`; дольше — завершение сигналом.
const EXIT_WAIT: Duration = Duration::from_secs(5);
/// Запросов движка (`FETCH`, `COOKIES_GET`) в полёте не больше этого: как
/// `NetworkContext::kMaxOutstandingRequestsPerProcess` Chromium 157 (2700 загрузчиков на процесс
/// рендерера, сверх — `net::ERR_INSUFFICIENT_RESOURCES`). Сверх — ошибка запроса.
pub const MAX_IN_FLIGHT: usize = 2700;
/// Соединений WebSocket движка у брокера не больше этого (сверх — сбой соединения): предел
/// ресурсов против порченого движка. Предел Chrome (`kMaxWebSocketsPerRenderProcess`, 255) держит
/// объект DOM; запас — на соединения, о сбросе которых брокер ещё не узнал.
const MAX_WEBSOCKETS: usize = 2 * 255;
/// Подписок движка на изменения cookies у брокера не больше этого (сверх — подписки нет): предел ресурсов против
/// порченого движка, у Chrome его нет. Подписка — одна на документ с обработчиком `cookieStore`.
const MAX_COOKIE_WATCHES: usize = 2700;

/// Виды кадров хранилища `localStorage` (ADR 070 п. 3, отклонение T7c п. 3): ключ и значение — байты
/// формата Blink (п. 4). `GET_ALL` — запрос с ответом, остальные — без ответа (порядок держит сокет).
pub mod storage_kind {
    /// `{ctx u32, origin str}` → `{n u32, (key bytes, value bytes) × n}`.
    pub const GET_ALL: u16 = 104;
    /// `{ctx u32, origin str, key bytes, value bytes}`.
    pub const PUT: u16 = 105;
    /// `{ctx u32, origin str, key bytes}`.
    pub const DELETE: u16 = 106;
    /// `{ctx u32, origin str}`.
    pub const DELETE_ALL: u16 = 107;
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Сторона брокера, общая у потока чтения и задач сети.
struct Side {
    link: Arc<Link>,
    /// Загрузчики контекстов браузера по номеру (0 — умолчательный): у каждого свои cookies.
    loaders: Mutex<HashMap<u32, Arc<NetLoader>>>,
    /// Отмены запросов движка в полёте, по номеру запроса движка.
    cancels: Mutex<HashMap<u32, Stop>>,
    /// `localStorage` контекстов по номеру: умолчательный (0) — переданный брокеру (диск сессии),
    /// остальные — в памяти, как инкогнито Chrome; создаются по первому запросу.
    storage: Mutex<HashMap<u32, Arc<dyn StorageBackend>>>,
    /// Запросы движка в полёте: `FETCH` — до конца задачи сети, `COOKIES_GET` — до записи ответа.
    in_flight: Gauge,
    /// Команды соединений WebSocket движка по номеру `WS_OPEN`: до последнего события или до
    /// сброса движком.
    sockets: Mutex<HashMap<u32, SocketIn>>,
    socket_count: Gauge,
    /// Наблюдаемые страницы ([`EngineProc::open_page`]): кадр `ACTIVITY` будит их рассылку.
    wakes: Mutex<HashMap<u32, SyncSender<()>>>,
    /// Отказ имени в сертификате навигации каждой открытой страницы.
    names: Mutex<HashMap<u32, Arc<NameSlot>>>,
    /// Документы, отданные движку, по контексту: только их cookies доступны его страницам.
    documents: Mutex<HashMap<u32, Documents>>,
    /// Подписки движка на изменения cookies по номеру `COOKIE_WATCH`.
    watches: Mutex<HashMap<u32, Watch>>,
    watch_count: Gauge,
    /// Журнал сессии у страниц движка включил сам брокер: просьба движка о звеньях запроса (в них `Cookie` и `Set-Cookie`,
    /// в том числе `HttpOnly`) без этого ничего не даёт.
    journal: bool,
}

/// Что известно брокеру об отданных контексту документах.
#[derive(Default)]
struct Documents {
    /// Сайты документов верхнего уровня: их раздел cookies доступен кадрам.
    tops: HashSet<String>,
    /// Происхождения всех документов http(s), в том числе кадров.
    origins: HashSet<String>,
}

/// Подписка движка на изменения cookies; отброшена — снята.
struct Watch {
    context: u32,
    _subscription: CookieSubscription,
    _ticket: Ticket,
}

/// Документ запроса cookies ([`Side::document`]): загрузчик контекста, адрес и место или отказ.
type Place = (Arc<NetLoader>, Url, Result<DocumentScope, String>);

/// Есть ли cookies у документов с адресом `url`.
fn has_cookies(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Сайт верхнего уровня раздела cookies; у непрозрачного происхождения нет.
fn top_site(url: &str) -> Option<String> {
    CookiePartitionKey::top_level(&untra_url::Url::parse(url)).map(|k| k.top_level_site)
}

impl Side {
    fn new(link: Arc<Link>, loader: Arc<NetLoader>, storage: Arc<dyn StorageBackend>, max_in_flight: usize, journal: bool) -> Arc<Side> {
        Arc::new(Side {
            link,
            journal,
            storage: Mutex::new(HashMap::from([(0, storage)])),
            loaders: Mutex::new(HashMap::from([(0, loader)])),
            cancels: Mutex::new(HashMap::new()),
            in_flight: Gauge::new(max_in_flight),
            sockets: Mutex::new(HashMap::new()),
            socket_count: Gauge::new(MAX_WEBSOCKETS),
            wakes: Mutex::new(HashMap::new()),
            names: Mutex::new(HashMap::new()),
            documents: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashMap::new()),
            watch_count: Gauge::new(MAX_COOKIE_WATCHES),
        })
    }

    /// Можно ли отдать движку заголовки рукопожатия WebSocket: журнал сессии или `Network.enable` у одной из его страниц. Чья это
    /// страница, движок мог бы и солгать, поэтому решение — на весь процесс.
    fn shows_handshakes(&self) -> bool {
        self.journal || lock(&self.names).values().any(|n| n.2.shows_sockets())
    }

    /// Поток чтения кадров движка; конец связи — закрытие, отмена запросов сети и `waitpid`. Отменяются и keepalive:
    /// Chrome при завершении начатых не дожидается (`KeepAliveURLLoaderService::Shutdown`,
    /// keep_alive_url_loader_service.cc:650).
    fn serve(self: &Arc<Self>, mut r: UnixStream, child: ChildSlot) -> std::io::Result<std::thread::JoinHandle<()>> {
        let side = self.clone();
        std::thread::Builder::new().name("untra-broker-engine".into()).spawn(move || {
            loop {
                match read_frame(&mut r) {
                    Ok(Some(f)) => side.handle(f),
                    Ok(None) => break,
                    Err(e) => {
                        // Порченый или слишком большой кадр: движок считается скомпрометированным.
                        eprintln!("untra: engine link: {e}");
                        break;
                    }
                }
            }
            side.link.close();
            // Рассылка страниц узнаёт о гибели движка: их ждущим командам нужен ответ.
            for (_, w) in lock(&side.wakes).drain() {
                let _ = w.try_send(());
            }
            for (_, s) in lock(&side.cancels).drain() {
                s.stop();
            }
            lock(&side.sockets).clear();
            lock(&side.watches).clear();
            // Связь кончилась (выход, гибель, порча, зависание записи): движок дожидается.
            reap(&child);
        })
    }
}

/// Дочерний процесс движка; дожидается (`waitpid`) тот, кто первым его заберёт.
type ChildSlot = Arc<Mutex<Option<Child>>>;

/// Конец движка: сигнал (живой, но связь потеряна — дальше бесполезен) и ожидание, чтобы
/// не оставить зомби.
fn reap(child: &ChildSlot) {
    if let Some(mut c) = lock(child).take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Процесс движка сессии.
pub struct EngineProc {
    link: Arc<Link>,
    side: Arc<Side>,
    child: ChildSlot,
    pages: AtomicU32,
}

impl EngineProc {
    /// Запуск `untra engine` (тот же исполняемый файл) с профилем сессии.
    pub fn spawn(profile_text: &str, script_timeout: Option<Duration>, loader: Arc<NetLoader>, storage: Arc<dyn StorageBackend>) -> Result<Arc<EngineProc>, String> {
        let exe = std::env::current_exe().map_err(|e| format!("engine: {e}"))?;
        let (ours, theirs) = UnixStream::pair().map_err(|e| format!("engine: socketpair: {e}"))?;
        let mut cmd = Command::new(exe);
        if let Some(dir) = untra_page::fonts_dir() {
            cmd.env("UNTRA_FONTS_DIR", dir);
        }
        let child = cmd
            .arg("engine")
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("engine: {e}"))?;
        let child: ChildSlot = Arc::new(Mutex::new(Some(child)));
        let parts = ours.try_clone().map_err(|e| format!("engine: {e}")).and_then(|r| Ok((r, Link::new(ours)?)));
        let (r, link) = match parts {
            Ok(p) => p,
            Err(e) => {
                reap(&child);
                return Err(e);
            }
        };
        let side = Side::new(link.clone(), loader, storage, MAX_IN_FLIGHT, false);
        if let Err(e) = side.serve(r, child.clone()) {
            link.close();
            reap(&child);
            return Err(format!("engine: {e}"));
        }
        let engine = Arc::new(EngineProc { link, side, child, pages: AtomicU32::new(1) });
        let init = Enc::new().str(profile_text).opt_u64(script_timeout.map(|d| d.as_millis() as u64)).done();
        engine.link.call(kind::INIT, &init, Some(COMMAND_WAIT))?;
        Ok(engine)
    }

    /// Страница движка без обёртки `PageBackend` (`untra cdp --engine process`): поток открыт сразу.
    /// `context` — номер контекста браузера ([`EngineProc::add_context`]; 0 — умолчательный). `wake` будится, когда
    /// в журналах страницы новое (кадр `ACTIVITY`); отправитель живёт до [`EngineProc::drop_page`];
    /// `names` — отказ имени её навигации.
    pub(crate) fn open_page(&self, context: u32, wake: SyncSender<()>, names: Arc<NameSlot>) -> Result<u32, String> {
        let id = self.pages.fetch_add(1, Ordering::Relaxed);
        names.2.remote();
        lock(&self.side.wakes).insert(id, wake);
        lock(&self.side.names).insert(id, names);
        if let Err(e) = self.link.call(kind::OPEN, &Enc::new().u32(id).u32(context).bool(true).done(), Some(COMMAND_WAIT)) {
            lock(&self.side.wakes).remove(&id);
            lock(&self.side.names).remove(&id);
            return Err(e.into());
        }
        Ok(id)
    }

    /// Контекст браузера: запросы и `document.cookie` его страниц — через `loader`; `localStorage`
    /// контекста движок заводит при открытии первой страницы.
    pub fn add_context(&self, context: u32, loader: Arc<NetLoader>) {
        lock(&self.side.loaders).insert(context, loader);
    }

    /// Удаление контекста (страницы уже закрыты): загрузчик здесь и `localStorage` в движке.
    pub fn remove_context(&self, context: u32) {
        self.side.remove_context(context);
        let _ = self.link.send(0, kind::DROP_CONTEXT, &Enc::new().u32(context).done());
    }

    /// Команда странице (тело начинается номером страницы) со сроком вызывающего: как ожидание
    /// потока страницы в `untra cdp`; гибель движка обрывает ожидание раньше.
    pub fn page_call(&self, k: u16, body: &[u8], wait: Duration) -> Result<Vec<u8>, CallError> {
        self.link.call(k, body, Some(wait))
    }

    /// Команда странице без ожидания и ответа: место в очереди её команд — как у [`Self::page_call`].
    pub fn page_post(&self, k: u16, body: &[u8]) {
        let _ = self.link.send(0, k, body);
    }

    /// Закрытие страницы движка (выгрузка документа на её потоке) без ожидания.
    pub fn drop_page(&self, page: u32) {
        lock(&self.side.wakes).remove(&page);
        lock(&self.side.names).remove(&page);
        let _ = self.link.send(0, kind::DROP_PAGE, &Enc::new().u32(page).done());
    }

    /// Новая страница процесса (поток движка открывается первой командой).
    pub fn page(self: &Arc<Self>) -> EnginePage {
        EnginePage { engine: self.clone(), id: self.pages.fetch_add(1, Ordering::Relaxed), state: PageState::New }
    }
}

/// Ждёт выхода движка до `end`; вышедший забирается из слота (уже дождан `try_wait`).
/// Замок слота держится только на время `try_wait`: поток чтения может забрать ребёнка сам.
fn wait_exit(child: &ChildSlot, end: Instant) {
    while Instant::now() < end {
        let status = lock(child).as_mut().map(Child::try_wait);
        match status {
            // Дождался поток чтения.
            None => return,
            Some(Ok(Some(_))) => {
                lock(child).take();
                return;
            }
            Some(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

impl EngineProc {
    /// Штатное завершение движка (ADR 070 п. 7): `CLOSE`, ожидание конца сокета — все
    /// `PUT`/`DELETE` движка применены к хранилищу брокера, затем сброс на диск. Повторный вызов безвреден.
    pub fn shutdown(&self) {
        // Не ответил за срок — страница занята и сама не выйдет: второй срок ничего не даст.
        if !matches!(self.link.call(kind::CLOSE, &[], Some(EXIT_WAIT)), Err(CallError::Timeout)) {
            wait_exit(&self.child, Instant::now() + EXIT_WAIT);
        }
        self.link.close();
        reap(&self.child);
        for b in lock(&self.side.storage).values() {
            let _ = b.flush();
        }
    }
}

impl Drop for EngineProc {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Side {
    fn handle(self: &Arc<Self>, f: Frame) {
        let mut d = Dec::new(&f.body);
        match f.kind {
            kind::REPLY => self.link.deliver(f),
            kind::FETCH => {
                let r = self.loader(&mut d).and_then(|l| Ok((l, d.u32()?, frame::dec_request(&mut d)?)));
                // Заголовки сессии отладчика: хвост кадра; кадр без хвоста — без них.
                let session = d.pairs().unwrap_or_default();
                let journaled = d.bool().unwrap_or(false) && self.journal;
                let r = r.and_then(|p| match crate::cdpws::refused(&session, &p.2) {
                    Some(e) => Err(e.to_string()),
                    None => Ok(p),
                });
                let r = r.and_then(|p| Ok((p, self.in_flight.take().ok_or_else(|| "net::ERR_INSUFFICIENT_RESOURCES".to_string())?)));
                match r {
                    Ok(((loader, page, req), ticket)) => {
                        let stop = Stop::default();
                        lock(&self.cancels).insert(f.id, stop.clone());
                        let document = match req.destination {
                            Destination::Document => Some(true),
                            Destination::Iframe | Destination::Frame => Some(false),
                            _ => None,
                        };
                        let document = document.and_then(|top| Some((Dec::new(&f.body).u32().ok()?, top)));
                        let awaited = crate::netloader::facts::awaited(&req);
                        let facts = journaled.then(|| Arc::new(Facts { side: self.clone(), id: f.id, preflight: false }) as _);
                        loader.start_remote(req, session, Out { side: self.clone(), id: f.id, document, _ticket: ticket }, stop, self.names(page).as_ref(), facts);
                        // Событие запроса ждало этого кадра (`NetFacts::in_flight`).
                        if awaited && let Some(w) = lock(&self.wakes).get(&page) {
                            let _ = w.try_send(());
                        }
                    }
                    Err(e) => self.send(f.id, kind::FETCH_RESULT, frame::enc_result(Enc::new(), &Err(LoadError(e))).done()),
                }
            }
            kind::ACTIVITY => {
                if let Some(w) = d.u32().ok().and_then(|p| lock(&self.wakes).get(&p).cloned()) {
                    let _ = w.try_send(());
                }
            }
            kind::FETCH_CANCEL => {
                if let Some(s) = d.u32().ok().and_then(|id| lock(&self.cancels).remove(&id)) {
                    s.stop();
                }
            }
            kind::WS_OPEN => {
                let r = self.loader(&mut d).and_then(|l| Ok((l, frame::dec_ws_request(&mut d)?)));
                // Заголовки сессии отладчика: хвост кадра; кадр без хвоста — без них.
                let extra = d.pairs().unwrap_or_default();
                let shake = d.u8().map(|x| x != 0).unwrap_or(false) && self.shows_handshakes();
                let r = r.and_then(|p| Ok((p, self.socket_count.take().ok_or_else(|| "net::ERR_INSUFFICIENT_RESOURCES".to_string())?)));
                match r {
                    Ok(((loader, req), ticket)) => {
                        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                        lock(&self.sockets).insert(f.id, SocketIn { commands: tx, parts: frame::WsParts::default() });
                        loader.websocket_remote(req, extra, rx, SocketOut { side: self.clone(), id: f.id, shake, _ticket: ticket });
                    }
                    Err(e) => {
                        let ev = WebSocketEvent::Fail(format!("Error in connection establishment: {e}"));
                        self.send(f.id, kind::WS_EVENT, frame::enc_ws_event(&ev));
                    }
                }
            }
            kind::WS_SEND => {
                let Ok(id) = d.u32() else { return };
                match frame::dec_ws_command(&mut d) {
                    Ok(Some(c)) => {
                        let sent = lock(&self.sockets).get_mut(&id).map(|s| s.parts.command(c).map(|c| drop(s.commands.send(c))));
                        if let Some(Err(e)) = sent {
                            self.socket_broken(id, e);
                        }
                    }
                    // Сброс команд или порченый кадр: разрыв.
                    Ok(None) | Err(_) => {
                        lock(&self.sockets).remove(&id);
                    }
                }
            }
            kind::WS_SEND_PART => {
                let Ok(id) = d.u32() else { return };
                let added = lock(&self.sockets).get_mut(&id).map(|s| s.parts.add(&mut d));
                if let Some(Err(e)) = added {
                    self.socket_broken(id, e);
                }
            }
            kind::COOKIES_GET => {
                let Some(ticket) = self.in_flight.take() else {
                    return self.link.reply(f.id, Err("too many engine requests in flight".into()));
                };
                let r = self.document(&mut d).and_then(|(l, url, scope)| {
                    Ok(Enc::new().str(&l.client().document_cookies_in(&url, &scope?)).done())
                });
                self.link.reply_held(f.id, r, Some(ticket));
            }
            kind::NAME_REDIRECT => {
                let Some(ticket) = self.in_flight.take() else {
                    return self.link.reply(f.id, Err("too many engine requests in flight".into()));
                };
                let r = self.loader(&mut d).and_then(|l| {
                    let names = self.names(d.u32()?);
                    let url = Url::parse(&d.str()?).map_err(|e| e.to_string())?;
                    let failed = d.str()?;
                    Ok((l, names.and_then(|n| n.take(&url, &failed))))
                });
                match r {
                    Ok((_, None)) => self.link.reply(f.id, Ok(Enc::new().opt_str(None).done())),
                    Ok((l, Some(m))) => {
                        let (side, id) = (self.clone(), f.id);
                        l.name_redirect_then(m, Stop::default(), move |hop| side.link.reply_held(id, Ok(Enc::new().opt_str(hop.as_ref().map(|h| h.to.as_str())).done()), Some(ticket)));
                    }
                    Err(e) => self.link.reply(f.id, Err(e)),
                }
            }
            kind::COOKIES_SET => {
                let context = Dec::new(&f.body).u32().unwrap_or_default();
                let r = self.loader(&mut d).and_then(|l| {
                    let (url, cookie) = (d.url()?, d.str()?);
                    let scope = self.cookie_scope(context, &l, &url, &d.strs()?)?;
                    l.client().set_document_cookie_in(&url, &scope, &cookie).map_err(|e| e.to_string())
                });
                if let Err(e) = r {
                    eprintln!("untra: {e}");
                }
            }
            kind::COOKIE_LIST => {
                let Some(ticket) = self.in_flight.take() else {
                    return self.link.reply(f.id, Err("too many engine requests in flight".into()));
                };
                let r = self.document(&mut d).and_then(|p| Ok((p, d.opt_str()?)));
                match r {
                    Ok(((_, _, Err(e)), _)) => {
                        eprintln!("untra: {e}");
                        self.link.reply_held(f.id, Ok(frame::enc_script_cookies(&[])), Some(ticket));
                    }
                    Ok(((l, url, Ok(scope)), name)) => {
                        let (link, id) = (self.link.clone(), f.id);
                        scriptcookies::list(l.client(), &url, &scope, name.as_deref(), move |found| {
                            link.reply_held(id, Ok(frame::enc_script_cookies(&found)), Some(ticket));
                        });
                    }
                    Err(e) => self.link.reply(f.id, Err(e)),
                }
            }
            kind::COOKIE_STORE => {
                let Some(ticket) = self.in_flight.take() else {
                    return self.link.reply(f.id, Err("too many engine requests in flight".into()));
                };
                let r = self.document(&mut d).and_then(|p| Ok((p, frame::dec_script_write(&mut d)?)));
                match r {
                    Ok(((_, _, Err(e)), _)) => {
                        eprintln!("untra: {e}");
                        self.link.reply_held(f.id, Ok(Enc::new().bool(false).done()), Some(ticket));
                    }
                    Ok(((l, url, Ok(scope)), cookie)) => {
                        let (link, id) = (self.link.clone(), f.id);
                        scriptcookies::set(l.client(), l.handle(), &url, &scope, cookie, move |stored| {
                            link.reply_held(id, Ok(Enc::new().bool(stored).done()), Some(ticket));
                        });
                    }
                    Err(e) => self.link.reply(f.id, Err(e)),
                }
            }
            kind::COOKIE_WATCH => {
                let context = Dec::new(&f.body).u32().unwrap_or_default();
                let r = self.document(&mut d).and_then(|(l, url, scope)| {
                    Ok((l, url, scope?, self.watch_count.take().ok_or("too many cookie subscriptions")?))
                });
                match r {
                    Ok((l, url, scope, ticket)) => {
                        let (link, id) = (self.link.clone(), f.id);
                        let subscription = scriptcookies::watch(l.client(), &url, &scope, move |change| {
                            // Разрыв замечает поток чтения.
                            let _ = link.send(id, kind::COOKIE_CHANGE, &frame::enc_cookie_change(&change));
                        });
                        let old = lock(&self.watches).insert(f.id, Watch { context, _subscription: subscription, _ticket: ticket });
                        drop(old);
                        // Контекст могли удалить, пока подписка заводилась.
                        if self.loader_of(context).is_err() {
                            lock(&self.watches).retain(|_, w| w.context != context);
                        }
                    }
                    Err(e) => eprintln!("untra: {e}"),
                }
            }
            kind::COOKIE_UNWATCH => {
                let old = d.u32().ok().and_then(|id| lock(&self.watches).remove(&id));
                drop(old);
            }
            storage_kind::GET_ALL => {
                let r = self.storage(&mut d).and_then(|(b, origin)| {
                    let all = b.get_all(&origin);
                    let mut e = Enc::new().u32(u32::try_from(all.len()).map_err(|_| "too many keys".to_string())?);
                    for (k, v) in &all {
                        e = e.bytes(k).bytes(v);
                    }
                    Ok(e.done())
                });
                self.link.reply(f.id, r);
            }
            storage_kind::PUT => {
                if let Ok((b, origin)) = self.storage(&mut d)
                    && let (Ok(key), Ok(value)) = (d.bytes(), d.bytes())
                {
                    b.put(&origin, key, value);
                }
            }
            storage_kind::DELETE => {
                if let Ok((b, origin)) = self.storage(&mut d)
                    && let Ok(key) = d.bytes()
                {
                    b.delete(&origin, &key);
                }
            }
            storage_kind::DELETE_ALL => {
                if let Ok((b, origin)) = self.storage(&mut d) {
                    b.delete_all(&origin);
                }
            }
            k => self.link.reply(f.id, Err(format!("unknown frame kind {k}"))),
        }
    }

    /// Хранилище контекста и источник из тела кадра; контекст без бэкенда получает память.
    fn storage(&self, d: &mut Dec) -> Result<(Arc<dyn StorageBackend>, String), String> {
        let ctx = d.u32()?;
        let b = lock(&self.storage).entry(ctx).or_insert_with(|| Arc::new(MemoryBackend::new())).clone();
        Ok((b, d.str()?))
    }

    /// Отказ имени открытой страницы `page`.
    fn names(&self, page: u32) -> Option<Arc<NameSlot>> {
        lock(&self.names).get(&page).cloned()
    }

    fn remove_context(&self, context: u32) {
        lock(&self.loaders).remove(&context);
        lock(&self.storage).remove(&context);
        lock(&self.documents).remove(&context);
        lock(&self.watches).retain(|_, w| w.context != context);
    }

    /// Документ кадров `cookieStore` и `COOKIES_GET`: `{ctx u32, url str, предки strs}` — загрузчик контекста, адрес и место.
    /// Внутренняя ошибка — отказ этому документу: `cookieStore` отвечает на него пустым списком и `false`, как
    /// `RestrictedCookieManager` при неудаче `ValidateAccessToCookiesAt`; внешняя — запрос не исполнить, ответа по нему нет.
    fn document(&self, d: &mut Dec) -> Result<Place, String> {
        let context = d.u32()?;
        let loader = self.loader_of(context)?;
        let url = d.url()?;
        let scope = self.cookie_scope(context, &loader, &url, &d.strs()?);
        Ok((loader, url, scope))
    }

    /// Место документа `url` с предками `ancestors` для его cookies. Адрес и предков движок называет сам, поэтому
    /// происхождение адреса — только из отданных этому контексту документов: у `about:blank` и `srcdoc` адрес cookies —
    /// создателя, `pushState` происхождения не меняет. Предки сужают `SameSite`, но открывают раздел верхнего уровня: его
    /// сайт — тоже только из отданных. Непрозрачный (`null`) — свой раздел, без cookies сайтов.
    fn cookie_scope(&self, context: u32, loader: &NetLoader, url: &Url, ancestors: &[String]) -> Result<DocumentScope, String> {
        {
            let documents = lock(&self.documents);
            let documents = documents.get(&context);
            let origin = url.origin().ascii_serialization();
            if has_cookies(url) && !documents.is_some_and(|d| d.origins.contains(&origin)) {
                return Err(format!("cookies: {origin} is not an origin of a document of this context"));
            }
            if let Some(top) = ancestors.last().filter(|t| *t != "null")
                && !top_site(top).is_some_and(|s| documents.is_some_and(|d| d.tops.contains(&s)))
            {
                return Err(format!("cookies: {top} is not a top-level document of this context"));
            }
        }
        loader.cookie_scope(url, ancestors).map_err(|e| e.to_string())
    }

    /// Документ `url` уходит движку: его cookies теперь доступны страницам контекста; `top` — на верхнем уровне.
    fn served(&self, context: u32, url: &Url, top: bool) {
        if !has_cookies(url) {
            return;
        }
        let mut documents = lock(&self.documents);
        let documents = documents.entry(context).or_default();
        documents.origins.insert(url.origin().ascii_serialization());
        if top {
            documents.tops.extend(top_site(url.as_str()));
        }
    }

    /// Загрузчик контекста по номеру в начале тела; удалённый контекст — ошибка запроса.
    fn loader(&self, d: &mut Dec) -> Result<Arc<NetLoader>, String> {
        self.loader_of(d.u32()?)
    }

    fn loader_of(&self, context: u32) -> Result<Arc<NetLoader>, String> {
        lock(&self.loaders).get(&context).cloned().ok_or_else(|| "browser context is gone".to_string())
    }

    /// Сообщение страницы не собрать: разрыв, странице — сбой.
    fn socket_broken(&self, id: u32, why: String) {
        lock(&self.sockets).remove(&id);
        self.send(id, kind::WS_EVENT, frame::enc_ws_event(&WebSocketEvent::Fail(why)));
    }

    fn send(&self, id: u32, k: u16, body: Vec<u8>) {
        // Разрыв замечает поток чтения.
        let _ = self.link.send(id, k, &body);
    }
}

/// Исход запроса движка — кадрами `FETCH_*` с его номером; место в полёте — до конца задачи сети.
struct Out {
    side: Arc<Side>,
    id: u32,
    /// Запрос документа: контекст и верхний ли это уровень ([`Side::documents`]).
    document: Option<(u32, bool)>,
    _ticket: Ticket,
}

impl Out {
    fn finished(&self) {
        lock(&self.side.cancels).remove(&self.id);
    }

    /// До отправки ответа: движок спросит cookies документа сразу, как его получит.
    fn serve(&self, r: &Response) {
        if let Some((context, top)) = self.document {
            self.side.served(context, &r.url, top);
        }
    }
}

impl RemoteReply for Out {
    /// Тело целиком и заголовки — с противодавлением, как куски потока: брокер не копит их в
    /// очереди быстрее, чем движок читает.
    async fn result(&self, r: LoadResult) {
        self.finished();
        if let Ok(r) = &r {
            self.serve(r);
        }
        let _ = self.side.link.send_flow(self.id, kind::FETCH_RESULT, &frame::enc_result(Enc::new(), &r).done()).await;
    }

    async fn head(&self, head: Response) {
        self.serve(&head);
        let _ = self.side.link.send_flow(self.id, kind::FETCH_HEAD, &frame::enc_response(Enc::new(), &head).done()).await;
    }

    async fn chunk(&self, bytes: Vec<u8>, encoded: Option<u64>) {
        // Очередь записи полна — ждёт места (задача сети, поток рантайма свободен).
        let _ = self.side.link.send_flow(self.id, kind::FETCH_CHUNK, &Enc::new().bytes(&bytes).opt_u64(encoded).done()).await;
    }

    fn end(&self, r: Result<(), LoadError>, encoded_body_size: Option<u64>, receive_body_end: f64) {
        self.finished();
        self.side.send(self.id, kind::FETCH_END, frame::enc_body_end(Enc::new(), &r, encoded_body_size, receive_body_end).done());
    }
}

/// Звенья запроса движка — кадрами `FETCH_FACT` для его журнала сессии.
struct Facts {
    side: Arc<Side>,
    id: u32,
    preflight: bool,
}

impl Facts {
    fn send(&self, f: &NetFact) {
        self.side.send(self.id, kind::FETCH_FACT, frame::enc_net_fact(self.preflight, f));
    }
}

impl untra_net::Observer for Facts {
    fn hop(&self, method: &str, url: &str, has_body: bool) {
        self.send(&NetFact::Hop { method: method.into(), url: url.into(), has_body });
    }

    fn sent(&self, mut headers: Vec<(String, String)>, own_auth: bool) {
        if own_auth {
            untra_net::hide_authorization(&mut headers);
        }
        self.send(&NetFact::Sent(headers));
    }

    fn received(&self, r: untra_net::Received<'_>) {
        self.send(&NetFact::Received(Box::new(crate::netloader::net_hop(r))));
    }

    fn preflight(&self, url: &str) -> Option<Arc<dyn untra_net::Observer>> {
        self.send(&NetFact::Preflight(url.into()));
        Some(Arc::new(Facts { side: self.side.clone(), id: self.id, preflight: true }))
    }

    fn end(&self, error: Option<&str>) {
        self.send(&NetFact::End(error.map(Into::into)));
    }
}

impl Drop for Facts {
    fn drop(&mut self) {
        if self.preflight {
            self.send(&NetFact::Gone);
        }
    }
}

/// Соединение WebSocket движка: команды — задаче сети.
struct SocketIn {
    commands: tokio::sync::mpsc::UnboundedSender<WebSocketCommand>,
    /// Пришедшие части большого сообщения страницы.
    parts: frame::WsParts,
}

/// События соединения WebSocket движка — кадрами `WS_EVENT` с номером `WS_OPEN`; место — до
/// конца задачи сети.
struct SocketOut {
    side: Arc<Side>,
    id: u32,
    /// Рукопожатие уходит движку, только если отладчик его показывает (`Cookie` и `Set-Cookie` — не без `Network.enable`).
    shake: bool,
    _ticket: Ticket,
}

impl SocketOut {
    /// Большое сообщение: все части, кроме последней, — кадрами `WS_PART`; событие с последней — вернуть.
    async fn parts(&self, e: WebSocketEvent) -> WebSocketEvent {
        let (bytes, text) = match &e {
            WebSocketEvent::Text(t) => (t.as_bytes(), true),
            WebSocketEvent::Binary(b) => (&b[..], false),
            _ => return e,
        };
        let mut at = 0;
        for part in frame::ws_parts(bytes, text) {
            // Связь закрыта: событие тоже не уйдёт.
            if self.side.link.send_flow(self.id, kind::WS_PART, &frame::enc_ws_part(Enc::new(), bytes.len(), part)).await.is_err() {
                break;
            }
            at += part.len();
        }
        match e {
            _ if at == 0 => e,
            WebSocketEvent::Text(t) => WebSocketEvent::Text(t[at..].to_string()),
            WebSocketEvent::Binary(b) => WebSocketEvent::Binary(b[at..].to_vec()),
            e => e,
        }
    }
}

impl WebSocketOut for SocketOut {
    /// С противодавлением: брокер не копит сообщения в очереди быстрее, чем движок читает.
    async fn event(&self, e: WebSocketEvent) {
        if matches!(e, WebSocketEvent::Fail(_) | WebSocketEvent::Drop { .. }) {
            lock(&self.side.sockets).remove(&self.id);
        }
        let e = self.parts(e).await;
        let _ = self.side.link.send_flow(self.id, kind::WS_EVENT, &frame::enc_ws_event(&e)).await;
    }

    async fn handshake(&self, h: crate::netloader::WsShake) {
        if !self.shake {
            return;
        }
        let _ = self.side.link.send_flow(self.id, kind::WS_HANDSHAKE, &frame::enc_ws_shake(&h)).await;
    }

    /// Хвост кадра — ответ не принят.
    async fn refused(&self, h: crate::netloader::WsShake) {
        if !self.shake {
            return;
        }
        let mut b = frame::enc_ws_shake(&h);
        b.extend(Enc::new().bool(true).done());
        let _ = self.side.link.send_flow(self.id, kind::WS_HANDSHAKE, &b).await;
    }
}

/// Поток страницы в движке: ещё не открыт или открыт (до `Drop`; `close` закрывает документ).
enum PageState {
    New,
    Open,
}

/// Страница в процессе движка: команды — кадрами, ответ — по номеру запроса.
pub struct EnginePage {
    engine: Arc<EngineProc>,
    id: u32,
    state: PageState,
}

impl EnginePage {
    /// Команда странице: ответ без срока у брокера (см. [`COMMAND_WAIT`]).
    fn call(&mut self, k: u16, body: Enc) -> Result<Vec<u8>, String> {
        let link = &self.engine.link;
        match self.state {
            PageState::New => {
                link.call(kind::OPEN, &Enc::new().u32(self.id).u32(0).bool(false).done(), Some(COMMAND_WAIT))?;
                lock(&self.engine.side.names).insert(self.id, Arc::default());
                self.state = PageState::Open;
            }
            PageState::Open => {}
        }
        let mut b = Enc::new().u32(self.id).done();
        b.extend_from_slice(&body.done());
        Ok(link.call(k, &b, None)?)
    }

    /// Команда `pageop` странице: исполнение на её потоке в движке, ответ — результат команды.
    fn op<C: op::Call>(&mut self, c: C) -> Result<C::Out, String> {
        let b = self.call(C::KIND, c.put(Enc::new()))?;
        let mut d = Dec::new(&b);
        let out = <C::Out as Wire>::get(&mut d)?;
        d.end()?;
        Ok(out)
    }
}

impl EnginePage {
    /// Выражение в мире `world` главного кадра; пустое имя — мир страницы.
    fn evaluate_in(&mut self, world: &str, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        let b = self.call(kind::EVALUATE, Enc::new().str(world).str(expression).bool(await_promise))?;
        frame::dec_evaluated(&mut Dec::new(&b))
    }
}

impl CapturePage for EnginePage {
    fn evaluate_isolated(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        self.evaluate_in(AGENT_WORLD, expression, await_promise)
    }

    fn read_page(&mut self, expression: &str) -> Result<Evaluated, String> {
        self.evaluate_in(INTERNAL_WORLD, expression, false)
    }

    fn add_init_script(&mut self, source: &str, isolated: bool) -> Result<u64, String> {
        self.op(op::AddScript { source: source.to_string(), world: isolated.then(|| AGENT_WORLD.to_string()), immediately: false })?
    }

    fn remove_init_script(&mut self, id: u64) -> Result<bool, String> {
        match self.op(op::RemoveScript { id }) {
            // Страницы в движке больше нет — скрипт кончился вместе с ней.
            Err(e) if [PAGE_PANICKED, PAGE_STOPPED, ENGINE_STOPPED].contains(&e.as_str()) => Ok(true),
            r => Ok(r?.is_ok()),
        }
    }
}

impl PageBackend for EnginePage {
    /// Только печать (`pdf`): окна просмотра у процесса движка нет.
    fn remote_command(&mut self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        if method != crate::handoff::PRINT_TO_PDF {
            return Err("remote input is not supported by this page backend".to_string());
        }
        let out = self.op(op::PrintPdf { params: crate::handoff::print_params(params) })?;
        crate::handoff::print_reply(out.map(|b| b.0))
    }

    fn navigate(&mut self, url: &Url, wait: Duration) -> Result<Navigated, String> {
        let b = self.call(kind::NAVIGATE, Enc::new().str(url.as_str()).u64(wait.as_millis() as u64))?;
        frame::dec_navigated(&mut Dec::new(&b))
    }

    fn snapshot(&mut self) -> Result<SnapshotTree, String> {
        let b = self.call(kind::SNAPSHOT, Enc::new().bool(false))?;
        frame::dec_snapshot(&mut Dec::new(&b))
    }

    fn snapshot_refs(&mut self) -> Result<SnapshotTree, String> {
        let b = self.call(kind::SNAPSHOT, Enc::new().bool(true))?;
        frame::dec_snapshot(&mut Dec::new(&b))
    }

    fn network(&mut self) -> Result<Vec<NetRecord>, String> {
        let b = self.call(kind::NETWORK, Enc::new())?;
        frame::dec_network(&mut Dec::new(&b))
    }

    fn pending_requests(&mut self) -> Option<usize> {
        let b = self.call(kind::PENDING, Enc::new()).ok()?;
        Dec::new(&b).opt_u64().ok().flatten().map(|n| n as usize)
    }

    fn evaluate(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        self.evaluate_in("", expression, await_promise)
    }

    fn console(&mut self) -> Result<ConsoleLog, String> {
        let b = self.call(kind::CONSOLE, Enc::new())?;
        frame::dec_console(&mut Dec::new(&b))
    }

    fn console_entries(&mut self) -> Result<Option<Vec<ConsoleEntry>>, String> {
        self.op(op::ConsoleEntries {})?
    }

    fn dom_version(&mut self) -> Option<u64> {
        self.op(op::DomVersion {}).ok().flatten()
    }

    fn query_selector(&mut self, selector: &str) -> Result<ElementState, String> {
        self.op(op::QuerySelector { selector: selector.to_string() })?
    }

    fn take_tab_requests(&mut self) -> Vec<TabRequest> {
        self.op(op::TakeTabRequests {}).unwrap_or_default().into_iter().map(crate::fullpage::tab_request).collect()
    }

    fn open_tab_request(&mut self, request: Box<dyn std::any::Any + Send>, wait: Duration) -> Result<Navigated, String> {
        let nav = request.downcast().map_err(|_| "the request came from another page backend")?;
        self.op(op::OpenTabRequest { nav: *nav, wait })?
    }

    fn click(&mut self, ref_id: u32) -> Result<Clicked, String> {
        self.op(op::Click { ref_id })?
    }

    fn fill(&mut self, ref_id: u32, text: &str, mode: InputMode) -> Result<Clicked, String> {
        self.op(op::Fill { ref_id, text: text.to_string(), mode })?
    }

    fn type_text(&mut self, ref_id: Option<u32>, text: &str, submit: bool, mode: InputMode) -> Result<Clicked, String> {
        self.op(op::TypeText { ref_id, text: text.to_string(), submit, mode })?
    }

    fn press_key(&mut self, key: &str, mode: InputMode) -> Result<Clicked, String> {
        self.op(op::PressKey { key: key.to_string(), mode })?
    }

    fn select_option(&mut self, ref_id: u32, values: &[String], mode: InputMode) -> Result<Clicked, String> {
        self.op(op::SelectOption { ref_id, values: values.to_vec(), mode })?
    }

    fn hover(&mut self, ref_id: u32, mode: InputMode) -> Result<Clicked, String> {
        self.op(op::Hover { ref_id, mode })?
    }

    fn upload(&mut self, ref_id: u32, paths: &[String], mode: InputMode) -> Result<Clicked, String> {
        self.op(op::Upload { ref_id, paths: paths.to_vec(), mode })?
    }

    fn scroll(&mut self, ref_id: Option<u32>, dx: f64, dy: f64, mode: InputMode) -> Result<Scrolled, String> {
        self.op(op::Scroll { ref_id, dx, dy, mode })?
    }

    fn screenshot(&mut self, opts: ShotOptions) -> Result<Shot, String> {
        self.op(op::Shot { opts })?.map(|(b, unloaded)| Shot { bytes: b.0, unloaded })
    }

    fn pump(&mut self, wait: Duration) {
        let _ = self.call(kind::PUMP, Enc::new().u64(wait.as_millis() as u64));
    }

    fn close(&mut self) -> bool {
        if matches!(self.state, PageState::New) {
            return false;
        }
        let r = self.call(kind::CLOSE_PAGE, Enc::new());
        r.ok().and_then(|b| Dec::new(&b).bool().ok()).unwrap_or(false)
    }
}

impl Drop for EnginePage {
    fn drop(&mut self) {
        if matches!(self.state, PageState::Open) {
            lock(&self.engine.side.names).remove(&self.id);
            let _ = self.engine.link.send(0, kind::DROP_PAGE, &Enc::new().u32(self.id).done());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::link::QUEUE_MAX_FRAMES;
    use std::io::{Read, Write};
    use untra_page::{CookieChangeCause, ScriptSameSite, ScriptSetCookie};

    /// Брокер с подставным концом движка: `Side` и поток чтения как у `EngineProc::spawn`.
    fn broker(max_in_flight: usize) -> (Arc<Side>, UnixStream) {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        broker_on(untra_net::Client::builder(profile).allow_private(true), max_in_flight, false)
    }

    /// Брокер с сетью `client` и журналом сессии; возвращается конец движка.
    pub(crate) fn engine_end_on(client: untra_net::ClientBuilder) -> UnixStream {
        broker_on(client, 64, true).1
    }

    /// То же с готовым загрузчиком.
    pub(crate) fn engine_end_of(loader: Arc<NetLoader>) -> UnixStream {
        side_on(loader, 64, true).1
    }

    fn broker_on(client: untra_net::ClientBuilder, max_in_flight: usize, journal: bool) -> (Arc<Side>, UnixStream) {
        side_on(Arc::new(NetLoader::start(client).unwrap()), max_in_flight, journal)
    }

    fn side_on(loader: Arc<NetLoader>, max_in_flight: usize, journal: bool) -> (Arc<Side>, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let r = ours.try_clone().unwrap();
        let side = Side::new(Link::new(ours).unwrap(), loader, Arc::new(MemoryBackend::new()), max_in_flight, journal);
        side.serve(r, Arc::new(Mutex::new(None))).unwrap();
        (side, theirs)
    }

    /// Конец движка у такого брокера — для тестов движка.
    pub(crate) fn engine_end() -> UnixStream {
        broker(MAX_IN_FLIGHT).1
    }

    /// Страница процесса движка упала — снятие постоянного скрипта успешно; прочий отказ доходит до агента.
    #[test]
    fn a_dead_engine_page_holds_no_script() {
        for (said, gone) in [(PAGE_PANICKED, true), (PAGE_STOPPED, true), (ENGINE_STOPPED, true), ("boom", false)] {
            let (side, theirs) = broker(MAX_IN_FLIGHT);
            let mut frames = theirs.try_clone().unwrap();
            let answers = Link::new(theirs).unwrap();
            std::thread::spawn(move || {
                while let Ok(Some(f)) = read_frame(&mut frames) {
                    let reply = match f.kind {
                        <op::AddScript as op::Call>::KIND => Ok(Ok::<u64, String>(7).put(Enc::new()).done()),
                        <op::RemoveScript as op::Call>::KIND => Err(said.to_string()),
                        _ => Ok(Vec::new()),
                    };
                    if f.id != 0 {
                        answers.reply(f.id, reply);
                    }
                }
            });
            let engine = Arc::new(EngineProc { link: side.link.clone(), side, child: Arc::default(), pages: AtomicU32::new(1) });
            let mut t = crate::tabs::wrap(Box::new(move || Box::new(engine.page())), Default::default())();
            assert_eq!(t.add_init_script("1", false), Ok(1));
            // Первый вызов заводит вкладке поток и страницу движка, та получает скрипт.
            let _ = t.evaluate("1", false);
            let removed = t.remove_init_script(1);
            match gone {
                true => assert_eq!(removed, Ok(true), "{said}"),
                false => assert!(removed.as_ref().is_err_and(|e| e.contains("did not drop it") && e.ends_with(said)), "{removed:?}"),
            }
        }
    }

    /// Соединение WebSocket движка у брокера: события — кадрами `WS_EVENT` с номером `WS_OPEN`,
    /// команды — `WS_SEND`; после закрытия брокер забывает соединение.
    #[test]
    fn engine_websocket_through_broker() {
        websocket_through_broker(true, true);
    }

    /// Без признака отладчика в хвосте `WS_OPEN` рукопожатие (с `Cookie` и `Set-Cookie`) движку не уходит; с ним, но без
    /// `Network.enable` у брокера, — тоже: движку здесь веры нет.
    #[test]
    fn engine_websocket_handshake_withheld_without_network() {
        websocket_through_broker(false, true);
        websocket_through_broker(true, false);
    }

    /// Признак журнала от движка без журнала у брокера звеньев запроса не даёт.
    #[test]
    fn engine_journal_flag_is_not_trusted() {
        use std::io::Read;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/", server.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for s in server.incoming() {
                let mut s = s.unwrap();
                let _ = s.read(&mut [0u8; 4096]);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: a=b; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        for journal in [true, false] {
            let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
            let (_side, mut eng) = broker_on(untra_net::Client::builder(profile).allow_private(true), MAX_IN_FLIGHT, journal);
            let mut body = Enc::new().u32(0).u32(0).done();
            body.extend_from_slice(&frame::enc_request(&untra_page::Request::navigation(Url::parse(&url).unwrap())));
            body.extend_from_slice(&Enc::new().pairs(&[]).bool(true).done());
            eng.write_all(&frame::encode(1, kind::FETCH, &body).unwrap()).unwrap();
            let mut facts = 0;
            loop {
                match read_frame(&mut eng).unwrap().unwrap().kind {
                    kind::FETCH_FACT => facts += 1,
                    kind::FETCH_END | kind::FETCH_RESULT => break,
                    _ => {}
                }
            }
            assert_eq!(facts > 0, journal, "звеньев {facts}");
        }
    }

    /// `asked` — признак в кадре движка, `enabled` — `Network.enable` у брокера.
    fn websocket_through_broker(asked: bool, enabled: bool) {
        let shake_on = asked && enabled;
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        let names = Arc::<NameSlot>::default();
        names.2.show_sockets(enabled);
        lock(&side.names).insert(1, names);
        let (port, _heads) = crate::netloader::tests::ws_echo_server();
        let req = untra_page::WebSocketRequest {
            url: format!("ws://127.0.0.1:{port}/"),
            origin: "http://127.0.0.1:1".into(),
            top_frame: None,
            protocols: vec!["chat".into()],
            agent: None,
        };
        let mut body = Enc::new().u32(0).done();
        body.extend_from_slice(&frame::enc_ws_request(&req));
        body.extend_from_slice(&Enc::new().pairs(&[]).u8(u8::from(asked)).done());
        eng.write_all(&frame::encode(7, kind::WS_OPEN, &body).unwrap()).unwrap();
        if shake_on {
            // Принятое рукопожатие идёт кадром `WS_HANDSHAKE` до `Open`.
            let shake = read_frame(&mut eng).unwrap().unwrap();
            assert_eq!((shake.id, shake.kind), (7, kind::WS_HANDSHAKE));
            assert_eq!(frame::dec_ws_shake(&mut Dec::new(&shake.body)).unwrap().status, 101);
        }
        let mut event = || {
            let f = read_frame(&mut eng).unwrap().unwrap();
            assert_eq!((f.id, f.kind), (7, kind::WS_EVENT));
            frame::dec_ws_event(&mut Dec::new(&f.body)).unwrap()
        };
        assert_eq!(event(), WebSocketEvent::Open { protocol: "chat".into(), extensions: String::new() });
        let send = |c: WebSocketCommand| frame::encode(0, kind::WS_SEND, &frame::enc_ws_command(Enc::new().u32(7), Some(&c)).done()).unwrap();
        let (text, close) = (send(WebSocketCommand::Text("hi".into())), send(WebSocketCommand::Close { code: Some(1000), reason: String::new() }));
        let mut eng2 = eng.try_clone().unwrap();
        eng2.write_all(&text).unwrap();
        // Без `Sent`: его порядок с ответом сервера не задан.
        let mut event = || loop {
            let f = read_frame(&mut eng2).unwrap().unwrap();
            match frame::dec_ws_event(&mut Dec::new(&f.body)).unwrap() {
                WebSocketEvent::Sent(_) => continue,
                e => return e,
            }
        };
        assert_eq!(event(), WebSocketEvent::Text("hi".into()));
        eng.write_all(&close).unwrap();
        assert_eq!(event(), WebSocketEvent::Drop { was_clean: true, code: 1000, reason: String::new() });
        assert!(lock(&side.sockets).is_empty());
        let end = Instant::now() + Duration::from_secs(5);
        while side.socket_count.count() > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(side.socket_count.count(), 0);
    }

    fn cookies_get(id: u32) -> Vec<u8> {
        frame::encode(id, kind::COOKIES_GET, &Enc::new().u32(0).str("http://a.test/").strs(&[]).done()).unwrap()
    }

    /// Предки в `COOKIES_GET` и `COOKIES_SET` — место документа: кадр чужого сайта видит и ставит только
    /// `SameSite=None`. Раздел сайта, который движку на верхнем уровне не отдавали, по одному его слову не открывается.
    #[test]
    fn engine_frame_cookies_by_ancestors() {
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let (mut data, mut b) = (Vec::new(), [0u8; 1024]);
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx");
            }
        });
        let top = ["http://a.localhost".to_string()];
        let b = Url::parse(&format!("http://b.localhost:{port}/")).unwrap();
        let loader = lock(&side.loaders)[&0].clone();
        let scope = loader.cookie_scope(&b, &top).unwrap();
        loader.client().set_document_cookie(&b, "s=1; SameSite=Strict").unwrap();
        loader.client().set_document_cookie_in(&b, &scope, "p=1; SameSite=None; Secure; Partitioned").unwrap();

        let body = || Enc::new().u32(0).str(b.as_str());
        let set = |eng: &mut UnixStream, c: &str| {
            eng.write_all(&frame::encode(0, kind::COOKIES_SET, &body().str(c).strs(&top).done()).unwrap()).unwrap();
        };
        let get = |eng: &mut UnixStream, ancestors: &[String]| {
            eng.write_all(&frame::encode(9, kind::COOKIES_GET, &body().strs(ancestors).done()).unwrap()).unwrap();
            let f = read_frame(eng).unwrap().unwrap();
            assert_eq!((f.id, f.kind), (9, kind::REPLY));
            let mut d = Dec::new(&f.body);
            (d.u8().unwrap() == 0).then(|| d.str().unwrap())
        };
        let open = |eng: &mut UnixStream, host: &str, destination| {
            let mut req = untra_page::Request::navigation(Url::parse(&format!("http://{host}:{port}/")).unwrap());
            if destination == untra_page::Destination::Iframe {
                req.ancestors = vec!["http://c.localhost".into()];
            }
            req.destination = destination;
            let mut body = Enc::new().u32(0).u32(0).done();
            body.extend_from_slice(&frame::enc_request(&req));
            eng.write_all(&frame::encode(7, kind::FETCH, &body).unwrap()).unwrap();
            loop {
                match read_frame(eng).unwrap().unwrap().kind {
                    kind::FETCH_END => return,
                    kind::FETCH_RESULT => panic!("документа нет"),
                    _ => {}
                }
            }
        };

        assert_eq!(get(&mut eng, &top), None);
        set(&mut eng, "x=1; SameSite=None; Secure");
        // Документа `b` движку не отдавали: его cookies закрыты в любом месте.
        assert_eq!(get(&mut eng, &[]), None);
        assert_eq!(get(&mut eng, &["null".to_string()]), None);
        open(&mut eng, "b.localhost", untra_page::Destination::Iframe);
        // Документ кадра верхним уровнем не делает.
        open(&mut eng, "a.localhost", untra_page::Destination::Iframe);
        assert_eq!(get(&mut eng, &top), None);
        assert_eq!(get(&mut eng, &["null".to_string()]).as_deref(), Some(""));
        open(&mut eng, "a.localhost", untra_page::Destination::Document);
        set(&mut eng, "l=1; SameSite=Lax");
        set(&mut eng, "n=1; SameSite=None; Secure");
        assert_eq!(get(&mut eng, &top).as_deref(), Some("p=1; n=1"));
        assert_eq!(get(&mut eng, &[]).as_deref(), Some("s=1; n=1"));
    }

    /// Тело кадров `cookieStore`: контекст 0, документ `url` на верхнем уровне.
    fn place(url: &str) -> Enc {
        Enc::new().u32(0).str(url).strs(&[])
    }

    fn write(name: &str, value: &str) -> ScriptSetCookie {
        ScriptSetCookie {
            name: name.into(),
            value: value.into(),
            domain: String::new(),
            path: "/".into(),
            expires: None,
            same_site: ScriptSameSite::Strict,
            partitioned: false,
        }
    }

    fn ask(eng: &mut UnixStream, id: u32, k: u16, body: Enc) {
        eng.write_all(&frame::encode(id, k, &body.done()).unwrap()).unwrap();
    }

    /// Ответ брокера на запрос `id`: тело или отказ.
    fn answer(eng: &mut UnixStream, id: u32) -> Option<Vec<u8>> {
        let f = read_frame(eng).unwrap().unwrap();
        assert_eq!((f.id, f.kind), (id, kind::REPLY));
        (f.body[0] == 0).then(|| f.body[1..].to_vec())
    }

    fn listed(eng: &mut UnixStream, url: &str) -> Option<Vec<String>> {
        ask(eng, 90, kind::COOKIE_LIST, place(url).opt_str(None));
        let body = answer(eng, 90)?;
        Some(frame::dec_script_cookies(&mut Dec::new(&body)).unwrap().into_iter().map(|c| format!("{}={}", c.name, c.value)).collect())
    }

    /// Адресу от движка брокер не верит: происхождение, документа которого контексту не отдавали, не читается, не пишется
    /// и не слушается ни одним из путей. Адрес с другим путём (документ до `pushState`, создатель `about:blank`) отказа не
    /// получает.
    #[test]
    fn engine_cookies_only_of_served_origins() {
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        let (own, foreign) = ("https://a.test/dir/page", "https://b.test/");
        side.served(0, &Url::parse("https://a.test/start").unwrap(), true);
        side.served(1, &Url::parse(foreign).unwrap(), true);
        let client = lock(&side.loaders)[&0].clone();
        let client = client.client();
        for url in [own, foreign] {
            client.set_document_cookie(&Url::parse(url).unwrap(), "k=1; Path=/").unwrap();
        }

        for other in [foreign, "http://a.test/", "https://a.test:8443/", "https://sub.a.test/"] {
            ask(&mut eng, 1, kind::COOKIES_GET, place(other));
            assert_eq!(answer(&mut eng, 1), None, "{other}");
            assert_eq!(listed(&mut eng, other), Some(Vec::new()), "{other}");
            ask(&mut eng, 2, kind::COOKIE_STORE, frame::enc_script_write(place(other), &write("x", "1")));
            assert_eq!(answer(&mut eng, 2), Some(vec![0]), "{other}");
            ask(&mut eng, 0, kind::COOKIES_SET, Enc::new().u32(0).str(other).str("y=1").strs(&[]));
            ask(&mut eng, 3, kind::COOKIE_WATCH, place(other));
        }
        assert_eq!(listed(&mut eng, own), Some(vec!["k=1".into()]));
        assert_eq!(client.document_cookies(&Url::parse(foreign).unwrap()), "k=1");
        assert!(lock(&side.watches).is_empty());

        ask(&mut eng, 0, kind::COOKIES_SET, Enc::new().u32(0).str(own).str("d=1").strs(&[]));
        ask(&mut eng, 4, kind::COOKIE_STORE, frame::enc_script_write(place(own), &write("s", "1")));
        assert_eq!(answer(&mut eng, 4), Some(vec![1]));
        assert_eq!(listed(&mut eng, own), Some(vec!["d=1".into(), "k=1".into(), "s=1".into()]));
        assert_eq!(listed(&mut eng, "https://a.test/"), Some(vec!["k=1".into(), "s=1".into()]));
        // Адрес без cookies — пусто, как у сети.
        assert_eq!(listed(&mut eng, "about:blank"), Some(Vec::new()));
    }

    /// Подписка движка: ответ на запись раньше уведомления о ней, изменения со стороны видны, `HttpOnly` — нет; снятая и
    /// подписка удалённого контекста молчат, связь закрыта — подписок не остаётся.
    #[test]
    fn engine_cookie_watch_through_broker() {
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        let url = "https://a.test/";
        let page = Url::parse(url).unwrap();
        side.served(0, &page, true);
        let loader = lock(&side.loaders)[&0].clone();
        let changed = |eng: &mut UnixStream, id: u32| {
            let f = read_frame(eng).unwrap().unwrap();
            assert_eq!((f.id, f.kind), (id, kind::COOKIE_CHANGE));
            let c = frame::dec_cookie_change(&mut Dec::new(&f.body)).unwrap();
            (c.cookie.name, c.cookie.value, c.cause)
        };
        ask(&mut eng, 7, kind::COOKIE_WATCH, place(url));
        ask(&mut eng, 8, kind::COOKIE_STORE, frame::enc_script_write(place(url), &write("a", "1")));
        assert_eq!(answer(&mut eng, 8), Some(vec![1]));
        assert_eq!(changed(&mut eng, 7), ("a".into(), "1".into(), CookieChangeCause::Inserted));

        let hidden = untra_net::cookies::CookieInfo {
            name: "h".into(),
            value: "1".into(),
            domain: "a.test".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: String::new(),
            expires: None,
        };
        loader.client().cookies().import_cookies(vec![hidden]);
        loader.client().set_document_cookie(&page, "b=1").unwrap();
        assert_eq!(changed(&mut eng, 7), ("b".into(), "1".into(), CookieChangeCause::Inserted));

        ask(&mut eng, 0, kind::COOKIE_UNWATCH, Enc::new().u32(7));
        ask(&mut eng, 9, kind::COOKIE_WATCH, place(url));
        assert_eq!(listed(&mut eng, url).map(|l| l.len()), Some(2));
        assert_eq!((lock(&side.watches).len(), side.watch_count.count()), (1, 1));
        loader.client().set_document_cookie(&page, "c=1").unwrap();
        assert_eq!(changed(&mut eng, 9), ("c".into(), "1".into(), CookieChangeCause::Inserted));

        side.remove_context(0);
        assert_eq!((lock(&side.watches).len(), side.watch_count.count()), (0, 0));
        loader.client().set_document_cookie(&page, "d=1").unwrap();
        assert_eq!(listed(&mut eng, url), None);

        lock(&side.loaders).insert(0, loader);
        side.served(0, &page, true);
        ask(&mut eng, 10, kind::COOKIE_WATCH, place(url));
        assert!(listed(&mut eng, url).is_some());
        assert_eq!(side.watch_count.count(), 1);
        drop(eng);
        let end = Instant::now() + Duration::from_secs(5);
        while side.watch_count.count() > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(side.watch_count.count(), 0);
    }

    /// Кадр запроса, чьё событие ждёт сведений (сетевой или с телом), будит рассылку своей страницы, `data:` без тела — нет.
    #[test]
    fn fetch_whose_event_waits_wakes_the_page() {
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let http = format!("http://127.0.0.1:{}/", silent.local_addr().unwrap().port());
        // У каждого запроса своя страница: видно, чей кадр её разбудил.
        let asked = [("GET", "data:,a", None), ("GET", http.as_str(), None), ("POST", "data:,a", Some(b"x".to_vec()))];
        let mut wakes = Vec::new();
        for (page, (method, url, body)) in (1..).zip(asked) {
            let (tx, rx) = std::sync::mpsc::sync_channel(2);
            lock(&side.wakes).insert(page, tx);
            lock(&side.names).insert(page, Arc::default());
            wakes.push(rx);
            let mut req = untra_page::Request::navigation(Url::parse(url).unwrap());
            req.method = method.into();
            req.body = body;
            let mut f = Enc::new().u32(0).u32(page).done();
            f.extend_from_slice(&frame::enc_request(&req));
            eng.write_all(&frame::encode(page, kind::FETCH, &f).unwrap()).unwrap();
        }
        wakes[1].recv_timeout(Duration::from_secs(10)).expect("GET http");
        wakes[2].recv_timeout(Duration::from_secs(10)).expect("тело");
        // Кадры разбираются по порядку: первый уже позади, и его побудка была бы в канале.
        assert!(wakes[0].try_recv().is_err());
    }

    /// Движок шлёт запросов больше предела в полёте: лишние — ошибка запроса
    /// (`net::ERR_INSUFFICIENT_RESOURCES`, как у сети Chrome), отмена освобождает место.
    #[test]
    fn engine_requests_over_in_flight_limit_fail() {
        let (side, mut eng) = broker(2);
        side.served(0, &Url::parse("http://a.test/").unwrap(), true);
        // Сервер принимает соединения в очередь и не отвечает: запросы висят.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/", silent.local_addr().unwrap().port());
        let req = frame::enc_request(&untra_page::Request::navigation(Url::parse(&url).unwrap()));
        for id in 1..=3 {
            let mut body = Enc::new().u32(0).u32(0).done();
            body.extend_from_slice(&req);
            eng.write_all(&frame::encode(id, kind::FETCH, &body).unwrap()).unwrap();
        }
        let f = read_frame(&mut eng).unwrap().unwrap();
        assert_eq!((f.id, f.kind), (3, kind::FETCH_RESULT));
        let r = frame::dec_result(&mut Dec::new(&f.body)).unwrap();
        assert_eq!(r.err().map(|e| e.0), Some("net::ERR_INSUFFICIENT_RESOURCES".to_string()));
        eng.write_all(&cookies_get(4)).unwrap();
        let f = read_frame(&mut eng).unwrap().unwrap();
        assert_eq!((f.id, f.body.first()), (4, Some(&1)), "cookies over the limit must fail");
        assert_eq!(side.in_flight.count(), 2);
        // Отмена запроса 1: задача сети кончается, место свободно.
        eng.write_all(&frame::encode(0, kind::FETCH_CANCEL, &Enc::new().u32(1).done()).unwrap()).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while side.in_flight.count() > 1 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(side.in_flight.count(), 1);
        eng.write_all(&cookies_get(5)).unwrap();
        let f = read_frame(&mut eng).unwrap().unwrap();
        assert_eq!((f.id, f.body.first()), (5, Some(&0)));
    }

    /// Движок, обошедший свою проверку, не проведёт через брокер запрещённый заголовок сессии: запрос не начинается.
    #[test]
    fn engine_session_headers_are_checked_by_broker() {
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!("http://127.0.0.1:{}/", server.local_addr().unwrap().port());
        let req = frame::enc_request(&untra_page::Request::navigation(Url::parse(&url).unwrap()));
        for (id, name) in (1..).zip(["Host", "Transfer-Encoding", "Proxy-Foo"]) {
            let mut body = Enc::new().u32(0).u32(0).done();
            body.extend_from_slice(&req);
            body.extend_from_slice(&Enc::new().pairs(&[("X-Ok".into(), "1".into()), (name.into(), "v".into())]).done());
            eng.write_all(&frame::encode(id, kind::FETCH, &body).unwrap()).unwrap();
            let f = read_frame(&mut eng).unwrap().unwrap();
            assert_eq!((f.id, f.kind), (id, kind::FETCH_RESULT), "{name}");
            let r = frame::dec_result(&mut Dec::new(&f.body)).unwrap();
            assert_eq!(r.err().map(|e| e.0), Some("net::ERR_INVALID_ARGUMENT".to_string()), "{name}");
        }
        assert_eq!(side.in_flight.count(), 0);
        assert!(server.accept().is_err());
    }

    /// Номер страницы в `FETCH` недоверенный: отказ имени по неизвестному или чужому номеру странице 1 не достаётся и её
    /// отказа не стирает; неизвестной странице переход не выдаётся.
    #[test]
    fn name_refusal_stays_with_the_page_of_the_request() {
        use crate::netloader::www;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let s = rt.block_on(www::serve(&[www::HOSTS[1]], www::Leaf::Good, 200, &[], Duration::ZERO));
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut client = untra_net::Client::builder(profile).allow_private(true).ca_pem(s.ca_pem.clone().into_bytes());
        for h in www::HOSTS {
            client = client.resolve(format!("{h}:{}:127.0.0.1", s.port).parse().unwrap());
        }
        let (side, mut eng) = broker_on(client, MAX_IN_FLIGHT, false);
        for page in [1, 2] {
            lock(&side.names).insert(page, Arc::default());
        }
        let url = format!("https://{}:{}/a", www::HOSTS[0], s.port);
        let req = frame::enc_request(&untra_page::Request::navigation(Url::parse(&url).unwrap()));
        let mut id = 0;
        let mut fetch = |page: u32| {
            id += 1;
            let mut body = Enc::new().u32(0).u32(page).done();
            body.extend_from_slice(&req);
            eng.write_all(&frame::encode(id, kind::FETCH, &body).unwrap()).unwrap();
            let f = read_frame(&mut eng).unwrap().unwrap();
            assert_eq!((f.id, f.kind), (id, kind::FETCH_RESULT), "{page}");
            frame::dec_result(&mut Dec::new(&f.body)).unwrap().err().unwrap().0
        };
        let failed = fetch(9);
        assert!(failed.contains("net::ERR_CERT_COMMON_NAME_INVALID"), "{failed}");
        let first = lock(&side.names)[&1].clone();
        assert!(first.take(&Url::parse(&url).unwrap(), &failed).is_none());
        for page in [1, 2, 9] {
            fetch(page);
        }
        let to = format!("https://{}:{}/a", www::HOSTS[1], s.port);
        for (id, page, hop) in [(20, 9, None), (21, 1, Some(to.clone())), (22, 1, None), (23, 2, Some(to))] {
            let body = Enc::new().u32(0).u32(page).str(&url).str(&failed).done();
            eng.write_all(&frame::encode(id, kind::NAME_REDIRECT, &body).unwrap()).unwrap();
            let f = read_frame(&mut eng).unwrap().unwrap();
            assert_eq!((f.id, f.kind, f.body.first()), (id, kind::REPLY, Some(&0)));
            assert_eq!(Dec::new(&f.body[1..]).opt_str().unwrap(), hop, "{page}");
        }
    }

    /// Движок-зловред засыпает брокер запросами и не читает ответы: очередь записи брокера не
    /// растёт сверх предела — связь закрывается, ожидания и место в полёте освобождаются.
    #[test]
    fn engine_that_does_not_read_cannot_bloat_broker() {
        let (side, mut eng) = broker(MAX_IN_FLIGHT);
        side.served(0, &Url::parse("http://a.test/").unwrap(), true);
        let watch = side.clone();
        let flood = std::thread::spawn(move || {
            // Закрытие связи брокером на Linux рвёт запись движка (EPIPE); на macOS запись в
            // сокет с закрытым чтением успевает или виснет без ошибки: закрытие смотрим сами,
            // а блокированную запись прерывает срок.
            eng.set_write_timeout(Some(Duration::from_millis(200))).unwrap();
            let mut sent = 0u64;
            while !watch.link.is_closed() {
                match eng.write_all(&cookies_get(1)) {
                    Ok(()) => sent += 1,
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(_) => break,
                }
                assert!(watch.link.queued().1 <= QUEUE_MAX_FRAMES);
            }
            sent
        });
        let sent = flood.join().unwrap();
        assert!(sent >= QUEUE_MAX_FRAMES as u64, "{sent}");
        assert_eq!(side.link.queued(), (0, 0));
        assert!(side.link.send(0, kind::CLOSE, &[]).is_err());
        let end = Instant::now() + Duration::from_secs(5);
        while side.in_flight.count() > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(side.in_flight.count(), 0);
    }

    /// Навигация движка через брокер: замеры сети ответа и перенаправления доходят до движка
    /// в кадре ответа (`Response::nav`), как у загрузчика в том же процессе.
    #[test]
    fn navigation_timing_reaches_engine() {
        use std::io::Read;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in server.incoming() {
                let Ok(mut s) = conn else { continue };
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let r = if data.starts_with(b"GET /a ") {
                    "HTTP/1.1 302 Found\r\nLocation: /b\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = s.write_all(r.as_bytes());
            }
        });
        let (_side, mut eng) = broker(MAX_IN_FLIGHT);
        let url = Url::parse(&format!("http://127.0.0.1:{port}/a")).unwrap();
        let mut body = Enc::new().u32(0).u32(0).done();
        body.extend_from_slice(&frame::enc_request(&untra_page::Request::navigation(url)));
        eng.write_all(&frame::encode(1, kind::FETCH, &body).unwrap()).unwrap();
        let f = read_frame(&mut eng).unwrap().unwrap();
        let r = match f.kind {
            kind::FETCH_RESULT => frame::dec_result(&mut Dec::new(&f.body)).unwrap().unwrap(),
            kind::FETCH_HEAD => frame::dec_response(&mut Dec::new(&f.body)).unwrap(),
            k => panic!("frame kind {k}"),
        };
        assert_eq!((r.status, r.redirects.len()), (200, 1));
        let nav = r.nav.expect("замеры сети через брокер");
        assert_eq!((nav.version.as_str(), nav.redirects.len(), nav.redirects[0].status), ("HTTP/1.1", 1, 302));
        let first = nav.redirects[0].step.times.expect("времена перенаправления");
        let last = nav.response.times.expect("времена ответа");
        assert!(last.request_time >= first.request_time + first.receive_headers_end / 1000.0, "{first:?} {last:?}");
        assert!(last.send_start >= last.connect_end && last.receive_headers_end >= last.send_start, "{last:?}");
    }

    /// Ребёнок вышел раньше, чем его забрал поток чтения: ожидание забирает его и не
    /// блокируется на замке слота.
    #[test]
    fn wait_exit_takes_exited_child_without_self_deadlock() {
        let child = Command::new("true").spawn().unwrap();
        let slot: ChildSlot = Arc::new(Mutex::new(Some(child)));
        let (tx, rx) = std::sync::mpsc::channel();
        let s = slot.clone();
        std::thread::spawn(move || {
            wait_exit(&s, Instant::now() + Duration::from_secs(5));
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(10)).expect("wait_exit deadlocked");
        assert!(lock(&slot).is_none());
        // Слот уже пуст (забрал поток чтения) — сразу выход.
        wait_exit(&slot, Instant::now() + Duration::from_secs(5));
    }
}
