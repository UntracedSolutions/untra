//! `untra engine`: процесс движка сессии (ADR 008 п. 2, ADR 070). Страницы — потоки этого
//! процесса; сети и диска у него нет: запросы страниц и `document.cookie` идут к брокеру по
//! сокету, который брокер передаёт стандартным вводом (конец `socketpair`).

use std::collections::{HashMap, VecDeque};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use untra_mcp::{CapturePage, PageBackend};
use untra_page::{
    BodySink, CookieChange, CookieStore, LoadError, Reply, Request, ResourceLoader, ScriptCookie, ScriptCookies, ScriptSetCookie,
    StorageNamespace, Url, WebSocketCommand, WebSocketCommands, WebSocketEvent, WebSocketEvents, WebSocketRequest,
};
use untra_web::StorageBackend;
use untra_profile::Profile;

use crate::broker::storage_kind;
use crate::frame::{self, Dec, Enc, Frame, NetFact, kind, read_frame};
use crate::fullpage::{FullPage, INTERNAL_WORLD};
use crate::jobs::{JobReceiver, JobSender, jobs};
use crate::link::Link;
use crate::netloader::{NameRedirect, Stop, unless};
use crate::pageop::capture::AGENT_WORLD;

/// Срок ответа брокера на `document.cookie`.
const COOKIE_WAIT: Duration = Duration::from_secs(10);
/// Предел ожидания пробы соседнего имени у брокера: её собственный срок (`net`, 3 с) с запасом на занятую машину.
const NAME_WAIT: Duration = Duration::from_secs(15);
/// Срок записи последнего ответа перед выходом.
const CLOSE_FLUSH: Duration = Duration::from_secs(5);

/// Запрос страницы, ждущий брокера: ответ целиком или поток тела.
enum Slot {
    Wait(Reply, Stop),
    Stream(BodySink, Stop),
}

/// Идущие запросы страниц по номеру. `closing` — сессии конец: под одним замком с картой, иначе запрос встал бы в неё
/// между обрывом и проверкой.
#[derive(Default)]
struct Fetches {
    slots: HashMap<u32, Slot>,
    /// Идущие предварительные запросы для журнала сессии: по номеру запроса.
    preflights: HashMap<u32, untra_page::NetProbe>,
    closing: bool,
}

/// Очередь команд потока страницы и сам поток.
type PageThread = (JobSender<Frame>, JoinHandle<()>);

/// Подписки документов на изменения cookies по номеру `COOKIE_WATCH`.
type CookieWatches = Mutex<HashMap<u32, Arc<dyn Fn(CookieChange) + Send + Sync>>>;

struct Session {
    profile: Arc<Profile>,
    script_timeout: Option<Duration>,
    /// `localStorage` контекстов браузера по номеру (0 — умолчательный): общее у страниц
    /// контекста (на диск у брокера — T7a/T7d).
    local_storage: Mutex<HashMap<u32, StorageNamespace>>,
    /// История иконок контекста (профиль Chrome): общая для его страниц.
    favicons: Mutex<HashMap<u32, untra_page::FaviconHistory>>,
}

struct Engine {
    link: Arc<Link>,
    net: tokio::runtime::Handle,
    fetches: Mutex<Fetches>,
    /// Соединения WebSocket страниц у брокера по номеру `WS_OPEN`: до последнего события или
    /// до сброса команд страницей.
    sockets: Mutex<HashMap<u32, Socket>>,
    /// Соединения, которые видит `Network.webSocket*` (`cdpws.rs`): номер `WS_OPEN` → журнал страницы и номер в нём.
    taps: Mutex<HashMap<u32, (Arc<crate::cdpws::Tap>, u64)>>,
    cookie_watches: Arc<CookieWatches>,
    session: OnceLock<Session>,
    pages: Mutex<HashMap<u32, PageThread>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn main(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        eprintln!("untra engine: no arguments; the process is started by the broker (untra mcp --engine process)");
        return ExitCode::from(2);
    }
    let sock = std::io::stdin().as_fd().try_clone_to_owned().map(UnixStream::from);
    let sock = match sock {
        Ok(s) if s.local_addr().is_ok() => s,
        _ => {
            eprintln!("untra engine: standard input is not the broker socket");
            return ExitCode::from(2);
        }
    };
    match run(sock) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("untra engine: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Рантайм отмен: задача на запрос ждёт отмены страницей или конца ответа.
fn net_runtime() -> Result<tokio::runtime::Handle, String> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("untra-engine-net".into())
        .spawn(move || match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => {
                let _ = tx.send(Ok(rt.handle().clone()));
                rt.block_on(async {
                    // Ctrl-C в терминале получает и движок: завершением управляет брокер (`CLOSE`,
                    // ADR 070 п. 7), поэтому SIGINT движок игнорирует (обработчик есть, действия нет).
                    let _int = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
                    std::future::pending::<()>().await
                });
            }
            Err(e) => {
                let _ = tx.send(Err(e.to_string()));
            }
        })
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|_| "net runtime stopped".to_string())?
}

fn is_network(k: u16) -> bool {
    matches!(
        k,
        kind::FETCH_RESULT
            | kind::FETCH_HEAD
            | kind::FETCH_CHUNK
            | kind::FETCH_END
            | kind::FETCH_FACT
            | kind::WS_EVENT
            | kind::WS_HANDSHAKE
            | kind::WS_PART
    )
}

fn run(sock: UnixStream) -> Result<(), String> {
    let mut r = sock.try_clone().map_err(|e| e.to_string())?;
    let e = Arc::new(Engine {
        link: Link::new(sock)?,
        net: net_runtime()?,
        fetches: Mutex::default(),
        sockets: Mutex::new(HashMap::new()),
        taps: Mutex::new(HashMap::new()),
        cookie_watches: Arc::default(),
        session: OnceLock::new(),
        pages: Mutex::new(HashMap::new()),
    });
    loop {
        let f = match read_frame(&mut r) {
            Ok(Some(f)) => f,
            // Брокер закрыл сокет или прислал порченый кадр: сессии больше нет.
            Ok(None) => return Ok(()),
            Err(err) => return Err(format!("broker link: {err}")),
        };
        match f.kind {
            kind::REPLY => e.link.deliver(f),
            kind::INIT => {
                let r = e.init(&f.body);
                e.link.reply(f.id, r.map(|()| Vec::new()));
            }
            kind::OPEN => {
                let mut d = Dec::new(&f.body);
                let r = d.u32().and_then(|page| e.open(page, d.u32()?, d.bool()?));
                e.link.reply(f.id, r.map(|()| Vec::new()));
            }
            kind::CLOSE => {
                // Страницы закрываются на своих потоках (выгрузка документа), затем выход.
                let pages: Vec<_> = lock(&e.pages).drain().collect();
                for (page, (tx, _)) in &pages {
                    let _ = tx.send(Frame { id: 0, kind: kind::DROP_PAGE, body: Enc::new().u32(*page).done() });
                }
                // Сессии конец: идущие загрузки обрываются, иначе страница ждала бы их до своего срока.
                e.abort_fetches();
                // Журнал сокетов закрытых страниц не живёт: их записи не остаются.
                lock(&e.taps).clear();
                // Ждёт другой поток: страница посреди навигации ждёт кадров сети от этого.
                let (link, id) = (e.link.clone(), f.id);
                let _ = std::thread::Builder::new().name("untra-engine-close".into()).spawn(move || {
                    for (_, (_, t)) in pages {
                        let _ = t.join();
                    }
                    // Записи страниц, ждущие в очереди, брокер получает и применяет до конца сессии; читать уже некому.
                    link.drop_paced(|_, k| k != kind::COOKIE_STORE);
                    link.finish_paced(CLOSE_FLUSH);
                    link.reply(id, Ok(Vec::new()));
                    // Ответ уходит до выхода: очередь записи — у потока, который выход оборвёт.
                    link.flush(CLOSE_FLUSH);
                    std::process::exit(0);
                });
            }
            kind::DROP_CONTEXT => {
                if let (Some(s), Ok(ctx)) = (e.session.get(), Dec::new(&f.body).u32()) {
                    lock(&s.local_storage).remove(&ctx);
                    lock(&s.favicons).remove(&ctx);
                    e.link.drop_paced(|context, _| context == ctx);
                }
            }
            k if is_network(k) => e.network(f),
            kind::COOKIE_CHANGE => e.cookie_change(&f),
            k if is_page_command(k) => {
                let page = Dec::new(&f.body).u32().ok();
                let tx = page.and_then(|p| lock(&e.pages).get(&p).map(|(tx, _)| tx.clone()));
                let id = f.id;
                match tx {
                    Some(tx) => {
                        if f.kind == kind::DROP_PAGE {
                            // Поток страницы выходит сам после ответа.
                            if let Some(p) = page {
                                lock(&e.pages).remove(&p);
                            }
                        }
                        if tx.send(f).is_err() {
                            e.link.reply(id, Err(PAGE_STOPPED.into()));
                        }
                    }
                    None => e.link.reply(id, Err("no such page".into())),
                }
            }
            k => e.link.reply(f.id, Err(format!("unknown frame kind {k}"))),
        }
    }
}

fn is_page_command(k: u16) -> bool {
    matches!(
        k,
        kind::NAVIGATE | kind::EVALUATE | kind::SNAPSHOT | kind::CONSOLE | kind::NETWORK | kind::PENDING | kind::PUMP | kind::CLOSE_PAGE | kind::DROP_PAGE
    ) || crate::pageop::KINDS.contains(&k)
}

impl Engine {
    fn init(&self, body: &[u8]) -> Result<(), String> {
        let mut d = Dec::new(body);
        let (text, timeout) = (d.str()?, d.opt_u64()?);
        let profile = crate::profile_load::load_for_process(&text, "engine profile")?;
        untra_page::check_profile(&profile)?;
        let s = Session {
            profile: Arc::new(profile),
            script_timeout: timeout.map(Duration::from_millis),
            local_storage: Mutex::new(HashMap::new()),
            favicons: Mutex::new(HashMap::new()),
        };
        self.session.set(s).map_err(|_| "engine already initialised".to_string())
    }

    /// Поток страницы `page`; `watch` — сообщать брокеру о новом в её журналах (`kind::ACTIVITY`).
    fn open(self: &Arc<Self>, page: u32, context: u32, watch: bool) -> Result<(), String> {
        let s = self.session.get().ok_or("engine is not initialised")?;
        if lock(&self.pages).contains_key(&page) {
            return Err(format!("page {page} is already open"));
        }
        let (tx, rx) = jobs::<Frame>();
        let loader = Arc::new(BrokerLoader(self.clone(), context, page));
        let cookies: Arc<dyn CookieStore> = Arc::new(BrokerCookies {
            link: self.link.clone(),
            watches: self.cookie_watches.clone(),
            context,
            ancestors: Vec::new(),
        });
        let ls = lock(&s.local_storage).entry(context).or_insert_with(|| StorageNamespace::with_backend(Arc::new(BrokerStorage(self.link.clone(), context)))).clone();
        let favicons = lock(&s.favicons).entry(context).or_default().clone();
        let (profile, st) = (s.profile.clone(), s.script_timeout);
        let link = self.link.clone();
        let t = std::thread::Builder::new()
            .name(format!("untra-engine-page-{page}"))
            .stack_size(64 << 20)
            .spawn(move || {
                // Паника потока: приёмник команд уже закрыт (снимается раньше), брокер узнаёт о гибели страницы.
                let _crash = watch.then(|| CrashBell(link.clone(), page));
                let rx = rx;
                let mut fp = FullPage::with_parts(loader.clone(), cookies, ls, favicons, profile, st);
                // Наблюдаемая страница — вкладка `untra cdp`: вторую навигацию ведёт брокер.
                if !watch {
                    fp.set_name_redirect(loader);
                }
                fp.set_bell(rx.bell());
                let mut seen = fp.activity();
                while let Some(f) = next_job(&mut fp, &rx, watch.then_some((&link, page, &mut seen))) {
                    // Паника посреди команды: брокер ждёт ответа без срока — ответ ошибкой.
                    let answer = Answer(link.clone(), f.id);
                    if f.kind == kind::DROP_PAGE {
                        fp.close();
                        answer.send(Ok(Vec::new()));
                        return;
                    }
                    let mut d = Dec::new(&f.body);
                    answer.send(d.u32().and_then(|_| command(&mut fp, f.kind, &mut d)));
                }
            })
            .map_err(|e| e.to_string())?;
        lock(&self.pages).insert(page, (tx, t));
        Ok(())
    }
}

/// Поток наблюдаемой страницы завершается паникой — кадр `ACTIVITY`: рассылка цели обнаружит, что страницы нет.
struct CrashBell(Arc<Link>, u32);

impl Drop for CrashBell {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self.0.send(0, kind::ACTIVITY, &Enc::new().u32(self.1).done());
        }
    }
}

/// Как `untra_mcp::next_job` (отрезки цикла событий, пока ждём задание); с наблюдением — после каждого отрезка и перед
/// заданием: в журналах страницы новое — кадр `ACTIVITY` брокеру (события уходят по готовности, как у `untra cdp`).
fn next_job(fp: &mut FullPage, rx: &JobReceiver<Frame>, mut watch: Option<(&Arc<Link>, u32, &mut u64)>) -> Option<Frame> {
    use std::sync::mpsc::RecvTimeoutError;
    let asleep = ASLEEP.with(Arc::clone);
    loop {
        if watch.is_none() {
            // Переходы наблюдаемой страницы ведёт брокер.
            fp.follow_page();
        }
        let due = fp.next_work();
        // Отметка раньше проверки журналов: запись, которой проверка не застала, увидит отметку и сообщит о себе сама.
        asleep.store(watch.is_some() && due.is_none_or(|d| d > PUMP_SLICE), SeqCst);
        if let Some((link, page, seen)) = watch.as_mut() {
            let now = fp.activity();
            if now != **seen {
                **seen = now;
                let _ = link.send(0, kind::ACTIVITY, &Enc::new().u32(*page).done());
            }
        }
        let job = match due {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(due) => rx.recv_timeout(due),
        };
        asleep.store(false, SeqCst);
        match job {
            Ok(f) => return Some(f),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => fp.pump_between(PUMP_SLICE),
        }
    }
}

thread_local! {
    /// Поток наблюдаемой страницы ждёт задания и журналов сам не проверит: о записи сообщает тот, кто её сделал
    /// ([`BrokerLoader::net_watch`]). Без этого исход отменённого запроса — его пишет поток сети — ждал бы
    /// следующей команды клиента.
    static ASLEEP: Arc<AtomicBool> = Arc::default();
}

/// Отрезок цикла событий между проверками заданий (как у `untra_mcp::next_job`).
const PUMP_SLICE: Duration = Duration::from_millis(10);

impl Engine {
    /// Изменение cookies от брокера — обработчику подписки, если она ещё не снята.
    fn cookie_change(&self, f: &Frame) {
        let Some(on_change) = lock(&self.cookie_watches).get(&f.id).cloned() else { return };
        match frame::dec_cookie_change(&mut Dec::new(&f.body)) {
            Ok(change) => on_change(change),
            Err(e) => eprintln!("untra engine: broker link: {e}"),
        }
    }

    /// Событие соединения WebSocket от брокера; порченое — сбой соединения.
    fn ws_frame(&self, f: Frame) {
        let Some(s) = lock(&self.sockets).get(&f.id).cloned() else { return };
        let ev = frame::dec_ws_event(&mut Dec::new(&f.body)).and_then(|ev| lock(&s.parts).event(ev));
        match ev {
            Ok(ev) => self.ws_event(f.id, ev),
            Err(e) => self.ws_broken(f.id, format!("engine link: {e}")),
        }
    }

    /// Сбой по вине движка: странице — `Fail`, брокеру — разрыв.
    fn ws_broken(&self, id: u32, why: String) {
        if lock(&self.sockets).contains_key(&id) {
            ws_send(&self.link, id, None);
        }
        self.ws_event(id, WebSocketEvent::Fail(why));
    }

    /// Часть большого сообщения ([`frame::WS_PART_SIZE`]).
    fn ws_part(&self, f: Frame) {
        let Some(s) = lock(&self.sockets).get(&f.id).cloned() else { return };
        let added = lock(&s.parts).add(&mut Dec::new(&f.body));
        if let Err(e) = added {
            self.ws_broken(f.id, e);
        }
    }

    fn ws_event(&self, id: u32, ev: WebSocketEvent) {
        let last = matches!(ev, WebSocketEvent::Fail(_) | WebSocketEvent::Drop { .. });
        {
            let mut taps = lock(&self.taps);
            let tap = if last { taps.remove(&id) } else { taps.get(&id).cloned() };
            if let Some((tap, n)) = tap {
                tap.received(n, &ev);
            }
        }
        let mut sockets = lock(&self.sockets);
        let events = if last { sockets.remove(&id) } else { sockets.get(&id).cloned() };
        drop(sockets);
        let Some(Socket { events, unread, journal, .. }) = events else { return };
        if let Some(j) = &journal {
            j.received(&ev);
        }
        let size = match &ev {
            WebSocketEvent::Text(t) => t.len(),
            WebSocketEvent::Binary(b) => b.len(),
            _ => return events.send(ev),
        };
        lock(&unread).waiting += 1;
        let link = self.link.clone();
        events.send_with(ev, move || {
            if let Some(n) = lock(&unread).consumed(size) {
                ws_send(&link, id, Some(&WebSocketCommand::Consumed(n)));
            }
        });
    }

    /// Заголовки рукопожатия: в журнал сессии и страницы (`Network.webSocket*`); непринятый ответ — только в первый.
    fn ws_handshake(&self, f: Frame) {
        let mut d = Dec::new(&f.body);
        let Ok(h) = frame::dec_ws_shake(&mut d) else { return };
        let refused = d.bool().unwrap_or(false);
        let tap = lock(&self.taps).get(&f.id).cloned();
        let journal = lock(&self.sockets).get(&f.id).and_then(|s| s.journal.clone());
        if let Some(j) = journal {
            j.handshake(&h.request, h.status, &h.status_text, &h.response);
        }
        if let Some((tap, id)) = tap {
            tap.handshake(id, &if refused { h.unanswered() } else { h });
        }
    }

    /// Обрыв идущих загрузок, как при закрытии вкладки: страница видит `net::ERR_ABORTED`,
    /// брокер бросает запрос. Keepalive без ответа не отменяется и новый принимается, но живёт он только до конца связи
    /// с движком: выход его не ждёт и брокер обрывает соединение (`Side::serve`), как Chrome при завершении
    /// (`KeepAliveURLLoaderService::Shutdown` идущих загрузок не продлевает). Прочие новые запросы и WebSocket —
    /// сразу та же ошибка.
    fn abort_fetches(&self) {
        let slots: Vec<_> = {
            let mut f = lock(&self.fetches);
            f.closing = true;
            f.slots.drain().collect()
        };
        for (id, slot) in slots {
            if !matches!(&slot, Slot::Wait(r, _) if r.is_keepalive()) {
                let _ = self.link.send(0, kind::FETCH_CANCEL, &Enc::new().u32(id).done());
            }
            let aborted = LoadError("net::ERR_ABORTED".into());
            match slot {
                Slot::Wait(reply, done) => {
                    reply.send(Err(aborted));
                    done.stop();
                }
                Slot::Stream(sink, done) => {
                    sink.finish(Err(aborted));
                    done.stop();
                }
            }
        }
    }

    /// Кадр сети брокера ([`is_network`]).
    fn network(&self, f: Frame) {
        match f.kind {
            kind::FETCH_FACT => self.fetch_fact(f),
            kind::WS_EVENT => self.ws_frame(f),
            kind::WS_HANDSHAKE => self.ws_handshake(f),
            kind::WS_PART => self.ws_part(f),
            _ => self.fetch_frame(f),
        }
    }

    /// Звено запроса страницы — в журнал сессии.
    fn fetch_fact(&self, f: Frame) {
        let Ok((preflight, fact)) = frame::dec_net_fact(&mut Dec::new(&f.body)) else { return };
        let mut fetches = lock(&self.fetches);
        if preflight && matches!(fact, NetFact::Gone) {
            let gone = fetches.preflights.remove(&f.id);
            drop(fetches);
            return drop(gone);
        }
        let probe = match fetches.slots.get(&f.id) {
            _ if preflight => fetches.preflights.get(&f.id).cloned(),
            Some(Slot::Wait(reply, _)) => reply.probe(),
            _ => None,
        };
        drop(fetches);
        let Some(probe) = probe else { return };
        match fact {
            NetFact::Hop { method, url, has_body } => probe.hop(&method, &url, has_body),
            NetFact::Sent(headers) => probe.sent(headers),
            NetFact::Received(hop) => probe.received(*hop),
            NetFact::Preflight(url) => {
                if let Some(p) = probe.preflight(&url) {
                    lock(&self.fetches).preflights.insert(f.id, p);
                }
            }
            NetFact::End(error) => probe.end(error.as_deref()),
            NetFact::Gone => {}
        }
    }

    /// Ответ брокера на запрос страницы.
    fn fetch_frame(&self, f: Frame) {
        let mut d = Dec::new(&f.body);
        let mut fetches = lock(&self.fetches);
        let Some(slot) = fetches.slots.remove(&f.id) else { return };
        let bad = |e: String| LoadError(format!("engine link: {e}"));
        match (f.kind, slot) {
            (kind::FETCH_RESULT, Slot::Wait(reply, done)) => {
                drop(fetches);
                reply.send(frame::dec_result(&mut d).unwrap_or_else(|e| Err(bad(e))));
                done.stop();
            }
            (kind::FETCH_HEAD, Slot::Wait(reply, done)) => match frame::dec_response(&mut d) {
                Ok(head) => {
                    fetches.slots.insert(f.id, Slot::Stream(reply.stream(head), done));
                }
                Err(e) => {
                    drop(fetches);
                    reply.send(Err(bad(e)));
                    done.stop();
                }
            },
            (kind::FETCH_CHUNK, Slot::Stream(mut sink, done)) => match d.bytes().and_then(|b| Ok((b, d.opt_u64()?))) {
                Ok((b, encoded)) => {
                    // Раньше куска: получив его, страница может отменить загрузку, а отмена брокера не ждёт.
                    sink.measured(encoded, -1.0);
                    sink.push(b);
                    fetches.slots.insert(f.id, Slot::Stream(sink, done));
                }
                Err(e) => {
                    drop(fetches);
                    sink.finish(Err(bad(e)));
                    done.stop();
                }
            },
            (kind::FETCH_END, Slot::Stream(mut sink, done)) => {
                drop(fetches);
                let result = match frame::dec_body_end(&mut d) {
                    Ok((r, encoded_body_size, receive_body_end)) => {
                        sink.measured(encoded_body_size, receive_body_end);
                        r
                    }
                    Err(e) => Err(bad(e)),
                };
                sink.finish(result);
                done.stop();
            }
            (_, Slot::Wait(reply, done)) => {
                drop(fetches);
                reply.send(Err(bad("unexpected fetch frame".into())));
                done.stop();
            }
            (_, Slot::Stream(sink, done)) => {
                drop(fetches);
                sink.finish(Err(LoadError("engine link: unexpected fetch frame".into())));
                done.stop();
            }
        }
    }
}

/// Отказы команде страницы, чей поток в движке кончился: страницы с этим номером больше нет.
pub(crate) const PAGE_PANICKED: &str = "page thread panicked";
pub(crate) const PAGE_STOPPED: &str = "page thread stopped";

/// Ответ на команду страницы; брошенный без ответа (паника потока) — ошибка брокеру.
struct Answer(Arc<Link>, u32);

impl Answer {
    fn send(mut self, r: Result<Vec<u8>, String>) {
        self.0.reply(std::mem::take(&mut self.1), r);
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.0.reply(self.1, Err(PAGE_PANICKED.into()));
    }
}

/// Команда брокера странице на её потоке.
fn command(fp: &mut FullPage, k: u16, d: &mut Dec) -> Result<Vec<u8>, String> {
    Ok(match k {
        kind::NAVIGATE => {
            let url = Url::parse(&d.str()?).map_err(|e| e.to_string())?;
            let wait = Duration::from_millis(d.u64()?);
            frame::enc_navigated(&fp.navigate(&url, wait)?)
        }
        kind::EVALUATE => {
            let (world, source, await_promise) = (d.str()?, d.str()?, d.bool()?);
            frame::enc_evaluated(&match world.as_str() {
                "" => fp.evaluate(&source, await_promise)?,
                AGENT_WORLD => fp.evaluate_isolated(&source, await_promise)?,
                INTERNAL_WORLD => fp.read_page(&source)?,
                _ => return Err(format!("world {world:?} is not served by the engine")),
            })
        }
        kind::SNAPSHOT => {
            let tree = if d.bool()? { fp.snapshot_refs()? } else { fp.snapshot()? };
            frame::enc_snapshot(&tree)
        }
        kind::CONSOLE => frame::enc_console(&fp.console()?),
        kind::NETWORK => frame::enc_network(&fp.network()?),
        kind::PENDING => Enc::new().opt_u64(fp.pending_requests().map(|n| n as u64)).done(),
        kind::PUMP => {
            fp.pump(Duration::from_millis(d.u64()?));
            Vec::new()
        }
        kind::CLOSE_PAGE => Enc::new().bool(fp.close()).done(),
        k => return crate::pageop::serve(k, fp, d).unwrap_or_else(|| Err(format!("unknown page command {k}"))),
    })
}

/// Загрузчик страницы движка: запрос — кадр `FETCH` брокеру (номера контекста браузера и страницы, запрос),
/// ответ — кадрами `FETCH_*`.
struct BrokerLoader(Arc<Engine>, u32, u32);

impl ResourceLoader for BrokerLoader {
    fn start(&self, request: Request, reply: Reply) {
        let session = crate::cdpws::take_session(&request);
        let e = &self.0;
        let id = e.link.id();
        let (cancelled, done) = (reply.cancelled(), Stop::default());
        let mut body = Enc::new().u32(self.1).u32(self.2).done();
        body.extend_from_slice(&frame::enc_request(&request));
        // Хвост кадра: какие из заголовков — сессии отладчика и нужны ли звенья журналу сессии.
        body.extend_from_slice(&Enc::new().pairs(&session).bool(reply.probe().is_some()).done());
        // Кадр встаёт в очередь под замком карты: обрыв, нашедший запрос в ней, шлёт `FETCH_CANCEL` уже после `FETCH`.
        let refused = {
            let mut f = lock(&e.fetches);
            let sent = if f.closing && !reply.is_keepalive() {
                Err("net::ERR_ABORTED".into())
            } else {
                e.link.send(id, kind::FETCH, &body)
            };
            match sent {
                Ok(()) => {
                    f.slots.insert(id, Slot::Wait(reply, done.clone()));
                    None
                }
                Err(err) => Some((reply, err)),
            }
        };
        if let Some((reply, err)) = refused {
            return reply.send(Err(LoadError(err)));
        }
        let e = e.clone();
        e.net.clone().spawn(async move {
            // Отмена страницей раньше конца ответа: брокер бросает запрос.
            if unless(cancelled, done).await.is_some() && lock(&e.fetches).slots.remove(&id).is_some() {
                let _ = e.link.send(0, kind::FETCH_CANCEL, &Enc::new().u32(id).done());
            }
        });
    }

    fn net_watch(&self, watch: &untra_page::NetWatch) {
        let (link, page) = (self.0.link.clone(), self.2);
        let (thread, asleep) = (std::thread::current(), ASLEEP.with(Arc::clone));
        watch.set_notify(Some(Arc::new(move || {
            // В запросе документа поток страницы ждёт исхода по журналу (`gate.rs`).
            thread.unpark();
            if asleep.load(SeqCst) {
                let _ = link.send(0, kind::ACTIVITY, &Enc::new().u32(page).done());
            }
        })));
    }

    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        let events = Arc::new(events);
        let tap = crate::cdpws::Tap::current().map(|t| {
            let id = t.created(&request.url);
            (t, id)
        });
        let extra = tap.as_ref().map_or_else(crate::cdpws::Tap::worker_headers, |(t, _)| t.headers());
        let journal = untra_page::NetSocket::current();
        match self.ws_open(&request, events.clone(), tap.clone(), extra) {
            Ok(id) => {
                let socket = BrokerSocket { engine: self.0.clone(), id, out: Arc::default() };
                Box::new(move |c| {
                    if let Some((t, n)) = &tap {
                        t.sent(*n, &c);
                    }
                    socket.send(Some(c))
                })
            }
            Err(err) => {
                let ev = WebSocketEvent::Fail(format!("Error in connection establishment: {err}"));
                if let Some((t, n)) = &tap {
                    t.received(*n, &ev);
                }
                if let Some(j) = &journal {
                    j.received(&ev);
                }
                events.send(ev);
                Box::new(|_| {})
            }
        }
    }
}

impl NameRedirect for BrokerLoader {
    fn name_redirect(&self, url: &Url, failed: &str) -> Option<Url> {
        let body = Enc::new().u32(self.1).u32(self.2).str(url.as_str()).str(failed).done();
        let b = self.0.link.call(kind::NAME_REDIRECT, &body, Some(NAME_WAIT)).ok()?;
        Url::parse(&Dec::new(&b).opt_str().ok()??).ok()
    }
}

impl BrokerLoader {
    /// Соединение WebSocket у брокера: кадр `WS_OPEN`, события — кадрами `WS_EVENT`.
    fn ws_open(&self, request: &WebSocketRequest, events: Arc<WebSocketEvents>, tap: Option<(Arc<crate::cdpws::Tap>, u64)>, extra: Vec<(String, String)>) -> Result<u32, String> {
        let e = &self.0;
        let id = e.link.id();
        let mut body = Enc::new().u32(self.1).done();
        body.extend_from_slice(&frame::enc_ws_request(request));
        // Хвост кадра: заголовки сессии и признак «рукопожатие показывает отладчик или пишет журнал сессии» (иначе заголовки с `Cookie` и
        // `Set-Cookie` в процесс движка не передаются).
        let journal = untra_page::NetSocket::current();
        let shake = journal.is_some() || tap.as_ref().is_some_and(|(t, _)| t.on());
        body.extend_from_slice(&Enc::new().pairs(&extra).u8(u8::from(shake)).done());
        // Сессии конец — соединение не открывается и записей не остаётся; замок — до отправки, как у `FETCH`.
        let f = lock(&e.fetches);
        if f.closing {
            return Err("net::ERR_ABORTED".into());
        }
        lock(&e.sockets).insert(id, Socket { events, unread: Arc::default(), parts: Arc::default(), journal });
        if let Some(t) = tap {
            lock(&e.taps).insert(id, t);
        }
        e.link.send(id, kind::WS_OPEN, &body).map(|()| id).inspect_err(|_| {
            lock(&e.sockets).remove(&id);
            lock(&e.taps).remove(&id);
        })
    }
}

/// Соединение WebSocket страницы у движка.
#[derive(Clone)]
struct Socket {
    events: Arc<WebSocketEvents>,
    unread: Arc<Mutex<Unread>>,
    /// Пришедшие части большого сообщения.
    parts: Arc<Mutex<frame::WsParts>>,
    /// Запись в журнале сессии.
    journal: Option<untra_page::NetSocket>,
}

/// Сообщения соединения, отданные странице: подтверждения брокеру склеиваются, чтобы поток мелких сообщений не вёл за собой
/// столько же кадров.
#[derive(Default)]
struct Unread {
    /// Ждут разбора страницей.
    waiting: u32,
    /// Разобраны, брокер ещё не знает: сообщений и байт.
    done: u32,
    bytes: usize,
}

/// Подтверждение не ждёт больше половины ёмкости канала данных (`kReceiveDataPipeCapacity`): брокер продолжает чтение, не
/// дожидаясь опустошения. Решение, у Chrome канал общий и подтверждений нет.
const CONSUMED_STEP: usize = 131_000 / 2;

impl Unread {
    /// Страница разобрала сообщение в `size` байт; `Some` — столько сообщений подтвердить сейчас.
    fn consumed(&mut self, size: usize) -> Option<u32> {
        self.waiting -= 1;
        self.done += 1;
        self.bytes += size.max(1);
        if self.waiting > 0 && self.bytes < CONSUMED_STEP {
            return None;
        }
        self.bytes = 0;
        Some(std::mem::take(&mut self.done))
    }
}

/// Кадр `WS_SEND`; `None` — разрыв. Обрыв связи замечает поток чтения: движок выходит.
fn ws_send(link: &Link, id: u32, c: Option<&WebSocketCommand>) {
    let _ = link.send(0, kind::WS_SEND, &frame::enc_ws_command(Enc::new().u32(id), c).done());
}

/// Команды соединения WebSocket у брокера; сброс — разрыв (`WS_SEND` без команды).
struct BrokerSocket {
    engine: Arc<Engine>,
    id: u32,
    out: Arc<Mutex<Outbox>>,
}

/// Команды, которые ждут места в очереди связи, по порядку; `None` — разрыв, он последний.
#[derive(Default)]
struct Outbox {
    wait: VecDeque<Option<WebSocketCommand>>,
    /// Задача [`ws_flush`] отправляет.
    busy: bool,
    /// Страница бросила соединение.
    gone: bool,
}

impl BrokerSocket {
    /// Команда уходит сразу, если она мала и в очереди связи есть место; иначе её и все следующие отправляет задача:
    /// поток страницы не ждёт, а большое сообщение или поток мелких не переполняет связь.
    fn send(&self, c: Option<WebSocketCommand>) {
        let link = &self.engine.link;
        let mut o = lock(&self.out);
        let now = c.as_ref().is_none_or(|c| ws_data(c).is_none_or(|(b, _)| b.len() <= frame::WS_PART_SIZE) && link.has_space());
        if now && !o.busy {
            return ws_send(link, self.id, c.as_ref());
        }
        o.wait.push_back(c);
        if !o.busy {
            o.busy = true;
            self.engine.net.spawn(ws_flush(link.clone(), self.id, self.out.clone()));
        }
    }
}

/// Данные сообщения и признак текста.
fn ws_data(c: &WebSocketCommand) -> Option<(&[u8], bool)> {
    match c {
        WebSocketCommand::Text(t) => Some((t.as_bytes(), true)),
        WebSocketCommand::Binary(b) => Some((b, false)),
        _ => None,
    }
}

/// Отправка ждущих команд с противодавлением. Недоотправленное большое сообщение брошенного соединения обрывается, как у
/// Chrome остаток, не попавший в канал данных; мелкие до него уходят.
async fn ws_flush(link: Arc<Link>, id: u32, out: Arc<Mutex<Outbox>>) {
    'next: loop {
        let next = {
            let mut o = lock(&out);
            let next = o.wait.pop_front();
            o.busy = next.is_some();
            next
        };
        let Some(c) = next else { return };
        let mut last = Enc::new().u32(id);
        if let Some((data, text)) = c.as_ref().and_then(ws_data) {
            let mut at = 0;
            for part in frame::ws_parts(data, text) {
                {
                    let mut o = lock(&out);
                    if o.gone {
                        o.wait.retain(|c| c.is_none());
                        continue 'next;
                    }
                }
                let body = frame::enc_ws_part(Enc::new().u32(id), data.len(), part);
                if link.send_flow(0, kind::WS_SEND_PART, &body).await.is_err() {
                    return;
                }
                at += part.len();
            }
            last = frame::enc_ws_data(last, &data[at..], text);
        } else {
            last = frame::enc_ws_command(last, c.as_ref());
        }
        if link.send_flow(0, kind::WS_SEND, &last.done()).await.is_err() {
            return;
        }
    }
}

impl Drop for BrokerSocket {
    fn drop(&mut self) {
        lock(&self.out).gone = true;
        if lock(&self.engine.sockets).remove(&self.id).is_some() {
            if let Some((t, n)) = lock(&self.engine.taps).remove(&self.id) {
                t.dropped(n);
            }
            self.send(None);
        }
    }
}

/// `localStorage` у брокера (ADR 070 п. 3): чтение источника — запрос с ответом, изменения — без
/// ответа (порядок сохраняет сокет). Брокер недоступен — пусто, как повреждённое хранилище.
struct BrokerStorage(Arc<Link>, u32);

impl StorageBackend for BrokerStorage {
    fn get_all(&self, origin: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
        let body = Enc::new().u32(self.1).str(origin).done();
        let Ok(b) = self.0.call(storage_kind::GET_ALL, &body, Some(COOKIE_WAIT)) else { return Vec::new() };
        let mut d = Dec::new(&b);
        let mut out = Vec::new();
        for _ in 0..d.u32().unwrap_or(0) {
            match (d.bytes(), d.bytes()) {
                (Ok(k), Ok(v)) => out.push((k, v)),
                _ => break,
            }
        }
        out
    }

    fn put(&self, origin: &str, key: Vec<u8>, value: Vec<u8>) -> bool {
        self.0.send(0, storage_kind::PUT, &Enc::new().u32(self.1).str(origin).bytes(&key).bytes(&value).done()).is_ok()
    }

    fn delete(&self, origin: &str, key: &[u8]) {
        let _ = self.0.send(0, storage_kind::DELETE, &Enc::new().u32(self.1).str(origin).bytes(key).done());
    }

    fn delete_all(&self, origin: &str) {
        let _ = self.0.send(0, storage_kind::DELETE_ALL, &Enc::new().u32(self.1).str(origin).done());
    }
}

/// Cookies документа у брокера. `document.cookie`: чтение — запрос с ответом, запись — без ответа (порядок
/// сохраняет сокет); `cookieStore`: ответов поток страницы не ждёт. Регистрируемый домен — реестр суффиксов, без сети.
struct BrokerCookies {
    link: Arc<Link>,
    watches: Arc<CookieWatches>,
    context: u32,
    /// Предки документа (у верхнего уровня пусто).
    ancestors: Vec<String>,
}

impl BrokerCookies {
    /// Начало тела кадров `cookieStore`: контекст и место документа.
    fn place(&self, url: &Url) -> Enc {
        Enc::new().u32(self.context).str(url.as_str()).strs(&self.ancestors)
    }
}

impl CookieStore for BrokerCookies {
    fn cookies_for_document(&self, url: &Url) -> String {
        self.link.call(kind::COOKIES_GET, &self.place(url).done(), Some(COOKIE_WAIT)).map_err(String::from).and_then(|b| Dec::new(&b).str()).unwrap_or_default()
    }

    fn set_from_document(&self, url: &Url, cookie: &str) {
        let body = Enc::new().u32(self.context).str(url.as_str()).str(cookie).strs(&self.ancestors).done();
        let _ = self.link.send(0, kind::COOKIES_SET, &body);
    }

    fn in_frame(&self, ancestors: Vec<String>) -> Option<Arc<dyn CookieStore>> {
        Some(Arc::new(BrokerCookies { link: self.link.clone(), watches: self.watches.clone(), context: self.context, ancestors }))
    }

    fn registrable_domain(&self, host: &str) -> Option<String> {
        untra_net::registrable_domain(host)
    }

    fn script_cookies(&self) -> Option<&dyn ScriptCookies> {
        Some(self)
    }
}

/// Отказ по происхождению брокер отвечает пустым списком и `false` сам (`Side`). Обрыв связи и ошибка запроса — не ответ:
/// `done` отбрасывается без вызова и промис страницы остаётся в ожидании (Blink `CookieStore::DoRead`, `DoWrite`:
/// колбэки Mojo без обработки обрыва). Ответы и изменения идут одной очередью кадров, поэтому `done` записи раньше
/// уведомления о ней. Запросы сверх окна ждут в очереди движка ([`Link::call_paced`]); подписка идёт той же очередью:
/// записи, сделанные до неё, изменений ей не дают.
impl ScriptCookies for BrokerCookies {
    fn list(&self, url: &Url, name: Option<String>, done: Box<dyn FnOnce(Vec<ScriptCookie>) + Send>) {
        self.link.call_paced(self.context, kind::COOKIE_LIST, self.place(url).opt_str(name.as_deref()).done(), move |r| {
            if let Ok(cookies) = r.and_then(|b| frame::dec_script_cookies(&mut Dec::new(&b))) {
                done(cookies);
            }
        });
    }

    fn set(&self, url: &Url, cookie: ScriptSetCookie, done: Box<dyn FnOnce(bool) + Send>) {
        self.link.call_paced(self.context, kind::COOKIE_STORE, frame::enc_script_write(self.place(url), &cookie).done(), move |r| {
            if let Ok(stored) = r.and_then(|b| Dec::new(&b).bool()) {
                done(stored);
            }
        });
    }

    fn subscribe(&self, url: &Url, on_change: Box<dyn Fn(CookieChange) + Send + Sync>) -> Box<dyn Send> {
        let id = self.link.id();
        lock(&self.watches).insert(id, Arc::from(on_change));
        self.link.send_paced(self.context, id, kind::COOKIE_WATCH, self.place(url).done());
        Box::new(CookieWatch { link: self.link.clone(), watches: self.watches.clone(), context: self.context, id })
    }
}

/// Подписка документа: отброшена — снята и здесь, и у брокера.
struct CookieWatch {
    link: Arc<Link>,
    watches: Arc<CookieWatches>,
    context: u32,
    id: u32,
}

impl Drop for CookieWatch {
    fn drop(&mut self) {
        let old = lock(&self.watches).remove(&self.id);
        drop(old);
        // Подписка ещё в очереди — брокер о ней не узнает; иначе снятие идёт следом за ней.
        if !self.link.cancel_paced(self.id) {
            self.link.send_paced(self.context, 0, kind::COOKIE_UNWATCH, Enc::new().u32(self.id).done());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use untra_page::{CredentialsMode, Destination, RequestMode};

    /// Код файла одной строкой, без строчных комментариев.
    fn code(file: &str) -> String {
        let bare = file.lines().map(|l| l.split("//").next().unwrap_or(l));
        bare.flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ")
    }

    fn kind_number(n: &str, whole: &str) -> u16 {
        let n = n.trim();
        n.strip_prefix("0x").map_or_else(|| n.parse(), |h| u16::from_str_radix(h, 16)).unwrap_or_else(|_| panic!("вид кадра записан незнакомо: {whole}"))
    }

    /// Виды кадров модуля `module`: в нём только `pub const ИМЯ: u16 = число;`.
    fn module_kinds(file: &str, module: &str) -> Vec<(u16, String)> {
        let code = code(file);
        let (_, from) = code.split_once(&format!("pub mod {module} {{")).unwrap();
        let (body, _) = from.split_once('}').unwrap();
        let one = |s: &str| {
            let parts = s.trim().strip_prefix("pub const ").and_then(|s| s.split_once(": u16 = "));
            let (name, n) = parts.unwrap_or_else(|| panic!("вид кадра записан незнакомо: {s}"));
            (kind_number(n, s), name.to_string())
        };
        body.split(';').filter(|s| !s.trim().is_empty()).map(one).collect()
    }

    /// Виды кадров, названные самими командами: каждое объявление `KIND` в исходниках крейта, кроме объявления в `Call`
    /// (без значения) и в макросе `ops!` (его номера — в `pageop::KINDS`).
    fn call_kinds(dir: &std::path::Path) -> Vec<(u16, String)> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                out.extend(call_kinds(&path));
            } else if path.extension().is_some_and(|x| x == "rs") {
                let code = code(&std::fs::read_to_string(&path).unwrap());
                for (i, found) in code.match_indices(concat!("const", " KIND")) {
                    let rest = &code[i + found.len()..];
                    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let whole = format!("{}: KIND{}", path.display(), rest.split(';').next().unwrap());
                    let value = rest.split_once(';').and_then(|(d, _)| d.strip_prefix(": u16"));
                    match value.unwrap_or_else(|| panic!("вид кадра записан незнакомо: {whole}")) {
                        "" | " = $kind" if path.ends_with("pageop.rs") => {}
                        n => out.push((kind_number(n.strip_prefix(" = ").unwrap_or(n), &whole), whole)),
                    }
                }
            }
        }
        out
    }

    /// Номер вида кадра не занят дважды, где бы он ни был назван, а изменение cookies уходит подписке, не сети.
    #[test]
    fn frame_kinds_do_not_repeat() {
        let mut all = module_kinds(include_str!("frame.rs"), "kind");
        all.extend(module_kinds(include_str!("broker.rs"), "storage_kind"));
        let network: Vec<_> = all.iter().filter(|k| is_network(k.0)).map(|k| k.1.as_str()).collect();
        assert_eq!(network, ["FETCH_RESULT", "FETCH_HEAD", "FETCH_CHUNK", "FETCH_END", "WS_EVENT", "WS_HANDSHAKE", "WS_PART", "FETCH_FACT"]);
        assert!(all.contains(&(kind::COOKIE_CHANGE, "COOKIE_CHANGE".into())) && !is_network(kind::COOKIE_CHANGE));
        all.extend(crate::pageop::KINDS.iter().map(|k| (*k, "pageop".into())));
        all.extend(call_kinds(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))));
        all.sort_unstable();
        let twice: Vec<_> = all.windows(2).filter(|w| w[0].0 == w[1].0).collect();
        assert!(twice.is_empty(), "{twice:?}");
    }

    /// Незнакомая запись вида роняет проверку, а не выпадает из неё.
    #[test]
    fn unfamiliar_frame_kinds_are_not_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let read = |line: &str| {
            std::fs::write(dir.path().join("a.rs"), line.replace('@', "KIND")).unwrap();
            std::panic::catch_unwind(|| call_kinds(dir.path()).into_iter().map(|k| k.0).collect::<Vec<_>>()).ok()
        };
        assert_eq!(read("impl Call for A { const @: u16 = 164; }\nconst\n  @: u16 = 0xA5;"), Some(vec![164, 165]));
        assert_eq!(read("// const @: u16 = 1;\nconst @S: &[u16] = &[];"), Some(vec![]));
        for l in ["const @: u16 = 100 + 64;", "const @: u16 = OTHER;", "const @ : u16 = 164;", "const @: Kind = 164;", "const @: u16 = $kind;", "const @: u16;"] {
            assert_eq!(read(l), None, "{l}");
        }
        let module = |line: &str| std::panic::catch_unwind(|| module_kinds(&format!("pub mod kind {{\n{line}\n}}"), "kind")).is_ok();
        assert!(module("pub const A: u16 = 1;") && !module("pub const A: u16 = B;") && !module("const A: u16 = 1;"));
    }

    fn cookies(e: &Engine) -> BrokerCookies {
        BrokerCookies { link: e.link.clone(), watches: e.cookie_watches.clone(), context: 3, ancestors: vec!["https://t.test".into()] }
    }

    /// Подписка документа: изменения доходят по номеру подписки, отброшенная ручка снимает её здесь и у брокера.
    #[test]
    fn cookie_watch_lives_as_long_as_its_handle() {
        let (e, mut broker) = engine();
        let store = cookies(&e);
        let url = Url::parse("https://a.test/dir/").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = store.subscribe(&url, Box::new(move |c| tx.send(c).unwrap()));
        let watch = frame::read_frame(&mut broker).unwrap().unwrap();
        assert_eq!(watch.kind, kind::COOKIE_WATCH);
        let mut d = Dec::new(&watch.body);
        assert_eq!((d.u32().unwrap(), d.str().unwrap(), d.strs().unwrap()), (3, url.to_string(), vec!["https://t.test".to_string()]));
        let cookie = ScriptCookie {
            name: "n".into(),
            value: "v".into(),
            domain: String::new(),
            path: "/".into(),
            expires: Some(-1),
            secure: true,
            same_site: None,
            effective_same_site: Some(untra_page::ScriptSameSite::Lax),
            partitioned: false,
        };
        let change = CookieChange { cookie, cause: untra_page::CookieChangeCause::Inserted };
        let sent = |id| Frame { id, kind: kind::COOKIE_CHANGE, body: frame::enc_cookie_change(&change) };
        e.cookie_change(&sent(watch.id + 1));
        assert!(rx.try_recv().is_err());
        e.cookie_change(&sent(watch.id));
        assert_eq!(rx.try_recv().unwrap(), change);
        drop(handle);
        let end = frame::read_frame(&mut broker).unwrap().unwrap();
        assert_eq!((end.kind, Dec::new(&end.body).u32().unwrap()), (kind::COOKIE_UNWATCH, watch.id));
        e.cookie_change(&sent(watch.id));
        assert!(rx.try_recv().is_err());
    }

    /// Отказ брокера (пустой список, `false`) до страницы доходит; ошибка запроса и обрыв связи, в том числе прежний, —
    /// нет: обработчики отброшены без вызова (`cookie_store.cc:530,621`, Chromium 157).
    #[test]
    fn cookie_requests_are_dropped_when_broker_goes_away() {
        let (e, mut broker) = engine();
        let store = cookies(&e);
        let url = Url::parse("https://a.test/").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ask = || {
            let (list, set) = (tx.clone(), tx.clone());
            store.list(&url, None, Box::new(move |c| list.send(c.is_empty()).unwrap()));
            let cookie = ScriptSetCookie {
                name: "n".into(),
                value: "v".into(),
                domain: String::new(),
                path: "/".into(),
                expires: None,
                same_site: untra_page::ScriptSameSite::Strict,
                partitioned: false,
            };
            store.set(&url, cookie, Box::new(move |ok| set.send(!ok).unwrap()));
        };
        ask();
        assert!(rx.try_recv().is_err());
        let mut reply = |k: u16, body: Vec<u8>| {
            let f = frame::read_frame(&mut broker).unwrap().unwrap();
            assert_eq!(f.kind, k);
            e.link.deliver(Frame { id: f.id, kind: kind::REPLY, body });
        };
        reply(kind::COOKIE_LIST, [vec![0], frame::enc_script_cookies(&[])].concat());
        assert_eq!(rx.try_recv(), Ok(true));
        reply(kind::COOKIE_STORE, vec![0, 0]);
        assert_eq!(rx.try_recv(), Ok(true));
        ask();
        for k in [kind::COOKIE_LIST, kind::COOKIE_STORE] {
            reply(k, Enc::new().u8(1).str("unknown context").done());
        }
        ask();
        e.link.close();
        ask();
        // Не осталось ни ответа, ни обработчика, который мог бы его прислать.
        drop(tx);
        assert_eq!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
    }

    /// 3000 запросов страницы разом при брокере с его пределом в полёте: каждый получает свой ответ один раз, до
    /// брокера они доходят в порядке вызова, подписка — на своём месте среди них.
    #[test]
    fn cookie_requests_over_broker_limit_wait_in_order() {
        const ASKED: usize = 3000;
        let (e, mut broker) = engine();
        let store = cookies(&e);
        let url = Url::parse("https://a.test/").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watch = None;
        for i in 0..ASKED {
            let (tx, name) = (tx.clone(), i.to_string());
            if i == ASKED / 2 {
                watch = Some(store.subscribe(&url, Box::new(|_| {})));
            }
            if i % 3 == 0 {
                let cookie = ScriptSetCookie {
                    name,
                    value: "v".into(),
                    domain: String::new(),
                    path: "/".into(),
                    expires: None,
                    same_site: untra_page::ScriptSameSite::Strict,
                    partitioned: false,
                };
                store.set(&url, cookie, Box::new(move |ok| tx.send((i, ok)).unwrap()));
            } else {
                store.list(&url, Some(name), Box::new(move |c| tx.send((i, c.is_empty())).unwrap()));
            }
        }
        drop(tx);
        assert!(rx.try_recv().is_err());
        let (mut seen, mut watched_at) = (Vec::new(), None);
        loop {
            // Всё, что движок отправил до этого места, — в полёте разом.
            e.link.send(0, kind::PUMP, &[]).unwrap();
            let mut in_flight = Vec::new();
            loop {
                let f = frame::read_frame(&mut broker).unwrap().unwrap();
                let mut d = Dec::new(&f.body);
                let _ = (d.u32(), d.str(), d.strs());
                let (name, body) = match f.kind {
                    kind::COOKIE_LIST => (d.opt_str().unwrap().unwrap(), frame::enc_script_cookies(&[])),
                    kind::COOKIE_STORE => (frame::dec_script_write(&mut d).unwrap().name, Enc::new().bool(true).done()),
                    kind::COOKIE_WATCH => {
                        watched_at = Some(seen.len());
                        continue;
                    }
                    _ => break,
                };
                seen.push(name.parse::<usize>().unwrap());
                let over = in_flight.len() >= crate::broker::MAX_IN_FLIGHT;
                let body = if over { Enc::new().u8(1).str("too many engine requests in flight").done() } else { [vec![0], body].concat() };
                in_flight.push(Frame { id: f.id, kind: kind::REPLY, body });
            }
            if in_flight.is_empty() {
                break;
            }
            in_flight.into_iter().for_each(|f| e.link.deliver(f));
        }
        assert!(seen.iter().copied().eq(0..ASKED));
        assert_eq!(watched_at, Some(ASKED / 2));
        // Обработчиков не осталось: канал закрыт, ответов ровно столько, сколько запросов.
        assert!(rx.iter().eq((0..ASKED).map(|i| (i, true))));
        drop(watch);
    }

    /// Подписка, снятая до отправки, до брокера не доходит; удаление контекста отбрасывает ждущие запросы.
    #[test]
    fn queued_cookie_watch_and_context_requests_are_dropped() {
        let (e, mut broker) = engine();
        let store = cookies(&e);
        let url = Url::parse("https://a.test/").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let ask = || {
            let tx = tx.clone();
            store.list(&url, None, Box::new(move |_| tx.send(()).unwrap()));
        };
        (0..=crate::link::PACED_WINDOW).for_each(|_| ask());
        // Подписка другого контекста: его кадры удаление первого не трогает.
        let other = BrokerCookies { context: store.context + 1, ..cookies(&e) };
        drop(other.subscribe(&url, Box::new(|_| {})));
        assert!(lock(&e.cookie_watches).is_empty());
        e.link.drop_paced(|context, _| context == store.context);
        drop(tx);
        for _ in 0..crate::link::PACED_WINDOW {
            let f = frame::read_frame(&mut broker).unwrap().unwrap();
            assert_eq!(f.kind, kind::COOKIE_LIST);
            e.link.deliver(Frame { id: f.id, kind: kind::REPLY, body: [vec![0], frame::enc_script_cookies(&[])].concat() });
        }
        e.link.send(0, kind::PUMP, &[]).unwrap();
        assert_eq!(frame::read_frame(&mut broker).unwrap().unwrap().kind, kind::PUMP);
        assert_eq!(rx.iter().count(), crate::link::PACED_WINDOW);
    }

    /// Движок без потоков страниц и конец связи брокера.
    fn engine() -> (Arc<Engine>, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        theirs.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        (engine_at(ours), theirs)
    }

    fn engine_at(broker: UnixStream) -> Arc<Engine> {
        Arc::new(Engine {
            link: Link::new(broker).unwrap(),
            net: net_runtime().unwrap(),
            fetches: Mutex::default(),
            sockets: Mutex::default(),
            taps: Mutex::default(),
            cookie_watches: Arc::default(),
            session: OnceLock::new(),
            pages: Mutex::default(),
        })
    }

    /// Загрузчик страницы движка, чей брокер — на другом конце `sock`.
    pub(crate) fn loader_on(sock: UnixStream) -> Arc<dyn ResourceLoader> {
        let mut r = sock.try_clone().unwrap();
        let e = engine_at(sock);
        let network = e.clone();
        std::thread::spawn(move || {
            while let Ok(Some(f)) = read_frame(&mut r) {
                match f.kind {
                    kind::REPLY => network.link.deliver(f),
                    k => {
                        assert!(is_network(k), "{k}");
                        network.network(f);
                    }
                }
            }
        });
        Arc::new(BrokerLoader(e, 0, 0))
    }

    pub(crate) fn page(loader: impl ResourceLoader + 'static) -> FullPage {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        struct NoCookies;
        impl CookieStore for NoCookies {
            fn cookies_for_document(&self, _: &Url) -> String {
                String::new()
            }
            fn set_from_document(&self, _: &Url, _: &str) {}
            fn registrable_domain(&self, _: &str) -> Option<String> {
                None
            }
        }
        let storage = StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        FullPage::with_parts(Arc::new(loader), Arc::new(NoCookies), storage, Default::default(), Arc::new(profile), None)
    }

    /// Документ — сразу, ответ на `/late` остаётся у «сети» — у теста.
    struct Held(BrokerLoader, std::sync::mpsc::Sender<Reply>);

    impl ResourceLoader for Held {
        fn start(&self, request: Request, reply: Reply) {
            if request.url.path() == "/late" {
                return self.1.send(reply).unwrap();
            }
            reply.send(Ok(answer(request.url, "text/html")));
        }
        fn net_watch(&self, watch: &untra_page::NetWatch) {
            self.0.net_watch(watch);
        }
    }

    fn answer(url: Url, kind: &str) -> untra_page::Response {
        let headers = vec![("Content-Type".into(), kind.into())];
        untra_page::Response { nav: None, status: 200, status_text: String::new(), headers, body: Vec::new(), url, redirects: Vec::new(), tainting: Default::default() }
    }

    const WATCHED: u32 = 7;

    /// Наблюдаемая страница исполнила `script` и ждёт заданий (`quiet` — когда своих дел, в том числе окна тишины сети, не
    /// осталось): отметка сна, ответ на `/late`, конец заданий и поток.
    fn watched(e: &Arc<Engine>, script: &'static str, quiet: bool) -> (Arc<AtomicBool>, Reply, JobSender<Frame>, JoinHandle<()>) {
        let (tx, rx) = jobs::<Frame>();
        let (late, held) = channel();
        let (ready, asleep) = channel();
        let engine = e.clone();
        let t = std::thread::spawn(move || {
            let mut fp = page(Held(BrokerLoader(engine.clone(), 0, WATCHED), late));
            fp.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
            fp.set_keep_bodies(true);
            fp.evaluate(script, false).unwrap();
            while quiet && fp.next_work().is_some() {
                fp.pump_between(PUMP_SLICE);
            }
            let mut seen = fp.activity();
            ready.send(ASLEEP.with(Arc::clone)).unwrap();
            assert!(next_job(&mut fp, &rx, Some((&engine.link, WATCHED, &mut seen))).is_none());
        });
        (asleep.recv().unwrap(), held.recv().unwrap(), tx, t)
    }

    /// Исход отменённого запроса записан потоком сети, когда страница уже спит и делать ей нечего: брокер узнаёт о нём
    /// сразу, а не после следующей команды.
    #[test]
    fn outcome_written_while_the_page_sleeps_is_announced() {
        let (e, mut broker) = engine();
        let (asleep, late, jobs, t) = watched(&e, "const c = new AbortController(); fetch('/late', { signal: c.signal }).catch(() => {}); c.abort(); 0", true);
        while !asleep.load(SeqCst) {
            std::thread::yield_now();
        }
        drop(late);
        let f = frame::read_frame(&mut broker).unwrap().unwrap();
        assert_eq!((f.kind, Dec::new(&f.body).u32().unwrap()), (kind::ACTIVITY, WATCHED));
        drop(jobs);
        t.join().unwrap();
    }

    /// Пока тело идёт, страница проверяет журналы сама, раз в отрезок цикла; пишущий сообщений не добавляет, сколько бы
    /// кусков ни пришло.
    #[test]
    fn stream_of_small_chunks_adds_no_messages() {
        const CHUNKS: usize = 1000;
        let begun = std::time::Instant::now();
        let (e, mut broker) = engine();
        let (asleep, late, jobs, t) = watched(&e, "globalThis.es = new EventSource('/late'); 0", false);
        let mut body = late.stream(answer(Url::parse("http://a.test/late").unwrap(), "text/event-stream"));
        let mut slept = 0;
        for _ in 0..CHUNKS {
            body.push(b"data: a\n\n".to_vec());
            std::thread::sleep(Duration::from_micros(200));
            slept += usize::from(asleep.load(SeqCst));
        }
        drop(jobs);
        t.join().unwrap();
        drop(body);
        e.link.send(0, kind::PUMP, &[]).unwrap();
        let sent = std::iter::from_fn(|| frame::read_frame(&mut broker).unwrap().filter(|f| f.kind == kind::ACTIVITY)).count();
        let slices = (begun.elapsed().as_millis() / PUMP_SLICE.as_millis()) as usize;
        println!("кадров ACTIVITY на {CHUNKS} кусков: {sent}, отрезков {slices}");
        assert_eq!(slept, 0);
        // Запас — на отрезки, кончившиеся раньше срока; сообщение на каждый кусок дало бы сверх отрезков все `CHUNKS`.
        assert!(sent > 0 && sent <= slices + CHUNKS / 10, "{sent} на {slices} отрезков");
    }

    /// Запрос с телом в десятки мегабайт: его кадр готовится заметное время.
    struct Heavy(BrokerLoader);

    impl ResourceLoader for Heavy {
        fn start(&self, mut request: Request, reply: Reply) {
            request.body = Some(vec![b'a'; 48 << 20]);
            self.0.start(request, reply);
        }
    }

    /// Обрыв застал запрос между картой и очередью записи: `FETCH_CANCEL` не обгоняет `FETCH`, иначе брокер отмену
    /// не узнал бы и вёл запрос дальше.
    #[test]
    fn cancel_never_precedes_fetch() {
        let (e, mut broker) = engine();
        let loader = Heavy(BrokerLoader(e.clone(), 0, 0));
        let nav = std::thread::spawn(move || {
            let _ = page(loader).navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20));
        });
        while lock(&e.fetches).slots.is_empty() {
            assert!(!nav.is_finished(), "запроса не было");
            std::hint::spin_loop();
        }
        e.abort_fetches();
        let kinds = [(); 2].map(|()| read_frame(&mut broker).unwrap().unwrap().kind);
        assert_eq!(kinds, [kind::FETCH, kind::FETCH_CANCEL]);
        nav.join().unwrap();
    }

    /// Вместо документа страницы — запрос потока воркера (отвода страницы на нём нет) через загрузчик с заголовками сессии;
    /// прочим запросам страницы (значок) — ошибка сети.
    struct FromWorker(crate::cdpws::TapLoader, Request);

    impl ResourceLoader for FromWorker {
        fn start(&self, asked: Request, reply: Reply) {
            if asked.destination != Destination::Document {
                return;
            }
            std::thread::scope(|s| s.spawn(|| self.0.start(self.1.clone(), reply)).join().unwrap());
        }
    }

    /// Происхождение сервера и головы дошедших до него запросов.
    fn heads() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for mut s in server.incoming().flatten() {
                let (mut head, mut b) = (Vec::new(), [0u8; 1024]);
                while !head.ends_with(b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(n) if n > 0 => head.extend_from_slice(&b[..n]),
                        _ => break,
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&head).into_owned());
                let _ = s.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
            }
        });
        (origin, rx)
    }

    type Net = fn() -> Arc<dyn ResourceLoader>;

    /// Режим `thread`: сеть в том же процессе.
    fn in_process() -> Arc<dyn ResourceLoader> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        Arc::new(crate::netloader::NetLoader::start(untra_net::Client::builder(profile).allow_private(true)).unwrap())
    }

    /// Режим `process`: движок и брокер по сокету.
    fn through_broker() -> Arc<dyn ResourceLoader> {
        let broker = crate::broker::tests::engine_end();
        let mut frames = broker.try_clone().unwrap();
        let e = engine_at(broker);
        let reader = e.clone();
        std::thread::spawn(move || {
            while let Ok(Some(f)) = read_frame(&mut frames) {
                reader.fetch_frame(f);
            }
        });
        Arc::new(BrokerLoader(e, 0, 0))
    }

    /// Голова запроса с назначением `worker` от страницы `site` при заголовках сессии `session`; `None` — запроса не было.
    fn worker_request(net: Net, (site, to, seen): (&str, &str, &std::sync::mpsc::Receiver<String>), mode: RequestMode, session: &[(&str, &str)]) -> Option<String> {
        let tap = Arc::new(crate::cdpws::Tap::default());
        let headers = session.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        tap.set(crate::cdpws::Effective { headers, sockets: true });
        let mut request = Request::navigation(Url::parse(&format!("{to}/w.js")).unwrap());
        request.destination = Destination::Worker;
        request.mode = mode;
        request.credentials = CredentialsMode::SameOrigin;
        request.initiator = Some(site.into());
        request.referrer = Some(format!("{site}/"));
        let loader = FromWorker(crate::cdpws::TapLoader::new(net(), tap), request);
        assert!(seen.try_recv().is_err(), "запрос прошлого прохода");
        let _ = page(loader).navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20));
        let head = seen.try_recv().ok();
        assert!(seen.try_recv().is_err(), "запрос ушёл дважды");
        head
    }

    /// Воркер (съёмка Chrome 157): заголовки сессии страницы получает главный скрипт, зависимости графа модулей — нет, ни у
    /// своего сервера, ни у чужого; запрещённый заголовок сессии их не останавливает.
    fn only_worker_main_script_gets_session_headers(net: Net) {
        let ((site, at_site), (other, at_other)) = (heads(), heads());
        let has = |head: &str, line: &str| head.lines().any(|l| l.eq_ignore_ascii_case(line));
        let ok = &[("X-Ok", "1")];
        let main = worker_request(net, (&site, &site, &at_site), RequestMode::SameOrigin, ok).expect("главный скрипт");
        assert!(has(&main, "X-Ok: 1") && has(&main, "Sec-Fetch-Mode: same-origin") && has(&main, "Sec-Fetch-Dest: worker"), "{main}");
        for (to, seen) in [(&site, &at_site), (&other, &at_other)] {
            for session in [&ok[..], &[("Sec-Foo", "1")]] {
                let head = worker_request(net, (&site, to, seen), RequestMode::Cors, session).expect("зависимость");
                assert!(head.starts_with("GET /w.js ") && has(&head, "Sec-Fetch-Mode: cors") && has(&head, "Sec-Fetch-Dest: worker"), "{head}");
                let lower = head.to_ascii_lowercase();
                assert!(!lower.contains("x-ok") && !lower.contains("sec-foo"), "{head}");
            }
        }
        assert_eq!(worker_request(net, (&site, &site, &at_site), RequestMode::SameOrigin, &[("Sec-Foo", "1")]), None);
    }

    #[test]
    fn only_worker_main_script_gets_session_headers_thread() {
        only_worker_main_script_gets_session_headers(in_process);
    }

    #[test]
    fn only_worker_main_script_gets_session_headers_process() {
        only_worker_main_script_gets_session_headers(through_broker);
    }

    /// Документ — пустой и без брокера, WebSocket — у брокера.
    struct Blank(BrokerLoader);

    impl ResourceLoader for Blank {
        fn start(&self, request: Request, reply: Reply) {
            reply.send(Ok(untra_page::Response {
                status: 200,
                status_text: String::new(),
                headers: vec![("content-type".into(), "text/html".into())],
                body: b"<!DOCTYPE html>".to_vec(),
                url: request.url,
                redirects: Vec::new(),
                tainting: untra_page::Tainting::Basic,
                nav: None,
            }));
        }

        fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
            self.0.websocket(request, events)
        }
    }

    /// Отрезок с исходом, не дошедший до получателя (рассылка не дождалась страницы), отдаётся снова, в том числе
    /// после ухода со страницы, — пока получатель его не подтвердит.
    #[test]
    fn turns_are_kept_until_acknowledged() {
        let (e, _broker) = engine();
        let mut p = page(Blank(BrokerLoader(e, 0, 0)));
        let url = Url::parse("http://a.test/").unwrap();
        p.navigate(&url, Duration::from_secs(20)).unwrap();
        let (acked, _) = p.take_turns(0, true);
        let to = crate::pageop::LaterTo { token: 7, session: "s".into(), preview: false };
        let opts = untra_page::RemoteOptions { await_promise: true, ..Default::default() };
        let (now, _) = p.evaluate_later(None, "new Promise(r => setTimeout(() => r(1)))", &opts, &to);
        assert!(now.is_none(), "{now:?}");
        p.evaluate("new Promise(r => setTimeout(r, 20))", true).unwrap();
        let answers = |turns: &[crate::pageop::Turn]| turns.iter().filter_map(|t| t.settled.as_ref().map(|s| (s.token, t.retired))).collect::<Vec<_>>();
        assert_eq!(answers(&p.take_turns(acked, true).1), [(7, false)]);
        assert_eq!(answers(&p.take_turns(acked, true).1), [(7, false)], "первый вызов не подтверждён");
        p.navigate(&url, Duration::from_secs(20)).unwrap();
        let (last, turns) = p.take_turns(acked, false);
        assert_eq!(answers(&turns), [(7, true)]);
        assert!(p.take_turns(last, false).1.is_empty(), "подтверждено");
    }

    /// Подтверждения склеиваются, но последнее неразобранное сообщение их не задерживает.
    #[test]
    fn consumed_messages_are_batched() {
        let mut u = Unread { waiting: 5, ..Default::default() };
        assert_eq!(u.consumed(10), None);
        assert_eq!(u.consumed(CONSUMED_STEP), Some(2));
        assert_eq!(u.consumed(0), None);
        assert_eq!(u.consumed(0), None);
        assert_eq!(u.consumed(0), Some(3));
    }

    /// Брокер узнаёт о каждом сообщении один раз: разобранном страницей и брошенном при уходе с неё.
    #[test]
    fn websocket_messages_are_confirmed_once() {
        let (e, mut broker) = engine();
        let mut p = page(Blank(BrokerLoader(e.clone(), 0, 0)));
        let url = Url::parse("http://a.test/").unwrap();
        p.navigate(&url, Duration::from_secs(20)).unwrap();
        p.evaluate("globalThis.got = []; globalThis.ws = new WebSocket('ws://127.0.0.1:9/'); ws.onmessage = e => got.push(e.data); 0", false).unwrap();
        let id = loop {
            let f = read_frame(&mut broker).unwrap().unwrap();
            if f.kind == kind::WS_OPEN {
                break f.id;
            }
        };
        let event = |ev: WebSocketEvent| e.ws_frame(Frame { id, kind: kind::WS_EVENT, body: frame::enc_ws_event(&ev) });
        // Кадры движка до метки: сколько сообщений подтверждено и был ли разрыв.
        let mut confirmed = || {
            e.link.send(0, kind::ACTIVITY, &[]).unwrap();
            let (mut n, mut gone) = (0, false);
            loop {
                let f = read_frame(&mut broker).unwrap().unwrap();
                match f.kind {
                    kind::ACTIVITY => return (n, gone),
                    kind::WS_SEND => {
                        let mut d = Dec::new(&f.body);
                        assert_eq!(d.u32().unwrap(), id);
                        match frame::dec_ws_command(&mut d).unwrap() {
                            Some(WebSocketCommand::Consumed(k)) => n += k,
                            None => gone = true,
                            c => panic!("{c:?}"),
                        }
                    }
                    _ => {}
                }
            }
        };
        event(WebSocketEvent::Open { protocol: String::new(), extensions: String::new() });
        for t in ["a", "", "b"] {
            event(WebSocketEvent::Text(t.into()));
        }
        assert_eq!(confirmed(), (0, false), "страница ещё не разбирала");
        let got = p.evaluate("new Promise(r => setTimeout(() => r(got.join()), 50))", true);
        assert!(format!("{:?}", got.unwrap()).contains("a,,b"));
        assert_eq!(confirmed(), (3, false));
        event(WebSocketEvent::Text("c".into()));
        event(WebSocketEvent::Binary(vec![1, 2]));
        p.navigate(&url, Duration::from_secs(20)).unwrap();
        drop(p);
        assert_eq!(confirmed(), (2, true));
    }

    /// Страница шлёт большое сообщение и бросает соединение: мелкие до него уходят, остаток большого — нет, разрыв —
    /// последний. Не бросает — большое уходит частями, порядок команд сохраняется.
    #[test]
    fn websocket_big_send_goes_in_parts() {
        const BIG: usize = 80 << 20;
        let (e, mut broker) = engine();
        let mut p = page(Blank(BrokerLoader(e.clone(), 0, 0)));
        p.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
        p.evaluate("globalThis.ws = new WebSocket('ws://127.0.0.1:9/'); 0", false).unwrap();
        let id = loop {
            let f = read_frame(&mut broker).unwrap().unwrap();
            if f.kind == kind::WS_OPEN {
                break f.id;
            }
        };
        let socket = || BrokerSocket { engine: e.clone(), id, out: Arc::default() };
        let mut parts = frame::WsParts::default();
        let mut next = || {
            loop {
                let f = read_frame(&mut broker).unwrap().unwrap();
                let mut d = Dec::new(&f.body);
                match f.kind {
                    kind::WS_SEND_PART => {
                        assert_eq!(d.u32().unwrap(), id);
                        parts.add(&mut d).unwrap();
                    }
                    kind::WS_SEND => {
                        assert_eq!(d.u32().unwrap(), id);
                        return frame::dec_ws_command(&mut d).unwrap().map(|c| parts.command(c));
                    }
                    _ => {}
                }
            }
        };
        let text = |s: &str| WebSocketCommand::Text(s.into());
        let s = socket();
        let big = WebSocketCommand::Text(format!("a{}", "я".repeat(BIG / 2)));
        for c in [text("1"), big.clone(), text("2"), WebSocketCommand::Binary(vec![5; BIG]), WebSocketCommand::Close { code: None, reason: String::new() }] {
            s.send(Some(c));
        }
        assert_eq!(next(), Some(Ok(text("1"))));
        assert!(next() == Some(Ok(big)));
        assert_eq!(next(), Some(Ok(text("2"))));
        assert!(next() == Some(Ok(WebSocketCommand::Binary(vec![5; BIG]))));
        assert_eq!(next(), Some(Ok(WebSocketCommand::Close { code: None, reason: String::new() })));
        for _ in 0..crate::link::QUEUE_MAX_FRAMES + 1 {
            s.send(Some(text("x")));
        }
        for _ in 0..crate::link::QUEUE_MAX_FRAMES + 1 {
            assert_eq!(next(), Some(Ok(text("x"))));
        }
        let s = socket();
        s.send(Some(text("3")));
        s.send(Some(WebSocketCommand::Binary(vec![5; BIG])));
        s.send(Some(text("4")));
        drop(s);
        assert_eq!(next(), Some(Ok(text("3"))));
        assert_eq!(next(), None);
    }

    /// Части большого сообщения собираются в одно; не хватило памяти — сбой и разрыв, остальные части не нужны.
    #[test]
    fn websocket_parts_are_joined() {
        let (e, mut broker) = engine();
        let mut p = page(Blank(BrokerLoader(e.clone(), 0, 0)));
        p.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
        let script = "globalThis.got = []; globalThis.ws = new WebSocket('ws://127.0.0.1:9/'); ws.binaryType = 'arraybuffer';
            ws.onmessage = e => got.push(typeof e.data == 'string' ? e.data : new Uint8Array(e.data).join('-')); ws.onclose = e => got.push(e.code); 0";
        p.evaluate(script, false).unwrap();
        let id = loop {
            let f = read_frame(&mut broker).unwrap().unwrap();
            if f.kind == kind::WS_OPEN {
                break f.id;
            }
        };
        let event = |ev: WebSocketEvent| e.ws_frame(Frame { id, kind: kind::WS_EVENT, body: frame::enc_ws_event(&ev) });
        let part = |total: u64, b: &[u8]| e.ws_part(Frame { id, kind: kind::WS_PART, body: Enc::new().u64(total).bytes(b).done() });
        event(WebSocketEvent::Open { protocol: String::new(), extensions: String::new() });
        part(5, "аб".as_bytes());
        event(WebSocketEvent::Text("c".into()));
        event(WebSocketEvent::Text("d".into()));
        part(3, &[1]);
        part(3, &[2]);
        event(WebSocketEvent::Binary(vec![3]));
        part(u64::MAX, &[1]);
        assert!(lock(&e.sockets).is_empty());
        part(3, &[1]);
        event(WebSocketEvent::Binary(vec![3]));
        let got = p.evaluate("new Promise(r => setTimeout(() => r(got.join()), 50))", true);
        assert!(format!("{:?}", got.unwrap()).contains("абc,d,1-2-3,1006"));
        loop {
            let f = read_frame(&mut broker).unwrap().unwrap();
            if f.kind == kind::WS_SEND {
                let mut d = Dec::new(&f.body);
                assert_eq!(d.u32().unwrap(), id);
                if frame::dec_ws_command(&mut d).unwrap().is_none() {
                    break;
                }
            }
        }
    }

    /// Порченое событие рвёт соединение и у брокера: он не держит сокет, которого у страницы уже нет.
    #[test]
    fn malformed_websocket_event_drops_the_connection() {
        let (e, mut broker) = engine();
        let mut p = page(Blank(BrokerLoader(e.clone(), 0, 0)));
        p.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
        p.evaluate("globalThis.ws = new WebSocket('ws://127.0.0.1:9/'); 0", false).unwrap();
        let id = loop {
            let f = read_frame(&mut broker).unwrap().unwrap();
            if f.kind == kind::WS_OPEN {
                break f.id;
            }
        };
        let broken = || e.ws_frame(Frame { id, kind: kind::WS_EVENT, body: vec![0xff] });
        broken();
        assert!(lock(&e.sockets).is_empty());
        // Сокета уже нет — второго разрыва тоже.
        broken();
        e.link.send(0, kind::ACTIVITY, &[]).unwrap();
        let mut gone = 0;
        loop {
            let f = read_frame(&mut broker).unwrap().unwrap();
            match f.kind {
                kind::ACTIVITY => break,
                kind::WS_SEND => {
                    let mut d = Dec::new(&f.body);
                    assert_eq!(d.u32().unwrap(), id);
                    gone += u32::from(frame::dec_ws_command(&mut d).unwrap().is_none());
                }
                _ => {}
            }
        }
        assert_eq!(gone, 1);
    }

    /// После обрыва загрузок новое соединение WebSocket не открывается: брокеру уходит только последующий кадр.
    #[test]
    fn websocket_after_close_is_refused() {
        let (e, mut broker) = engine();
        let mut p = page(Blank(BrokerLoader(e.clone(), 0, 0)));
        p.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
        e.abort_fetches();
        let script = "new Promise(r => { new WebSocket('ws://127.0.0.1:9/').onclose = e => r(String(e.code)) })";
        let r = p.evaluate(script, true);
        e.link.send(0, kind::ACTIVITY, &[]).unwrap();
        assert_eq!(read_frame(&mut broker).unwrap().unwrap().kind, kind::ACTIVITY);
        assert!(format!("{:?}", r.unwrap()).contains("1006"));
        assert!(lock(&e.sockets).is_empty());
    }

    /// `WS_OPEN` после начала закрытия не оставляет записей ни в `sockets`, ни в `taps` (отвод страницы установлен).
    #[test]
    fn websocket_open_after_close_leaves_no_entries() {
        let (e, _broker) = engine();
        let mut p = page(Blank(BrokerLoader(e.clone(), 0, 0)));
        p.navigate(&Url::parse("http://a.test/").unwrap(), Duration::from_secs(20)).unwrap();
        let tap = Arc::new(crate::cdpws::Tap::default());
        tap.install();
        e.abort_fetches();
        let script = "new Promise(r => { new WebSocket('ws://127.0.0.1:9/').onclose = e => r(String(e.code)) })";
        let r = p.evaluate(script, true);
        assert!(format!("{:?}", r.unwrap()).contains("1006"));
        assert!(lock(&e.sockets).is_empty());
        assert!(lock(&e.taps).is_empty());
    }
}
