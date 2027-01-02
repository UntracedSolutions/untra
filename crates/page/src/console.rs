//! Журнал консоли страницы — хранилище сообщений группы контекстов (V8 inspector
//! `V8ConsoleMessageStorage`): записи `console.*` всех кадров и миров страницы (приёмник
//! изолята `glue::set_console_sink`), её воркеров (приёмники их изолятов, записи приходят с
//! потоков воркеров) и сообщения самого браузера. Аргументы записей страницы держатся как у V8
//! (`V8ConsoleMessage::m_arguments`) до вытеснения, `console.clear()` или снятия их контекста;
//! журнал JS страницы не исполняет.

use crate::frames::Frames;
use crate::json;
use crate::netlog::{self, SharedLog};
use crate::remote::{self, Remote};
use crate::worlds::ContextId;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, Local};
pub use untra_dom::ConsoleSource;

/// Сколько последних записей держит каждое хранилище журнала консоли (V8
/// `maxConsoleMessageCount`, Blink `kMaxConsoleMessageCount`).
pub const CONSOLE_LOG_ENTRIES: usize = 1000;
/// Предел суммы оценок размера записей `console.*` хранилища, байт (V8
/// `maxConsoleMessageV8Size`; оценка — `V8ConsoleMessage::estimatedSize`): сверх него
/// старейшие записи хранилища уходят.
pub const CONSOLE_LOG_V8_SIZE: usize = 10 * 1024 * 1024;
/// Предел длины текста записи консоли (символов; длиннее — обрезается).
pub const CONSOLE_TEXT_MAX: usize = 2000;

/// Кадр стека записи (CDP `Runtime.CallFrame`, V8 `StackFrame::buildInspectorObject`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFrame {
    pub function_name: String,
    /// Номер скрипта V8 (десятичный).
    pub script_id: String,
    /// Имя скрипта или `//# sourceURL`; у `data:` — пусто (как у V8).
    pub url: String,
    /// Строка и столбец с 0.
    pub line: u32,
    pub column: u32,
}

/// Запись журнала консоли страницы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleMessage {
    /// Номер записи: с 1, растёт монотонно и не повторяется (вытеснение и `console.clear()`
    /// его не сбрасывают) — курсор клиента.
    pub seq: u64,
    /// Метод `console` (`log`, `warn`, `error`, `info`, `debug`, `table`, `count`…);
    /// предупреждения самого V8 (`Count for 'x' does not exist`, `Timer 'x' …`) — `warn`;
    /// сообщения браузера — их уровень (`error`).
    pub level: &'static str,
    /// Тип записи `console.*` (CDP `Runtime.consoleAPICalled.type`: `log`, `warning`,
    /// `startGroup`, `count`, `timeEnd`…); `None` — сообщение браузера (не `console.*`).
    pub kind: Option<&'static str>,
    /// Текст аргументов (до [`CONSOLE_TEXT_MAX`] символов).
    pub text: String,
    /// `console.dir`, `dirxml`, `table` с объектом: его описание при вызове — то же, что в CDP (`RemoteObject.description`),
    /// где V8 пишет в [`Self::text`] `[object Object]`. `None` — не объект, ошибка (её описание зовёт геттеры) или описания нет.
    pub object: Option<String>,
    /// Время записи (часы ОС).
    pub time: SystemTime,
    /// Контекст вызова (CDP `executionContextId`); `None` — снят (V8: 0) или сообщение
    /// браузера.
    pub context: Option<ContextId>,
    /// Стек от места вызова (CDP `stackTrace.callFrames`; глубина — `glue::ConsoleEntry::stack`).
    pub stack: Vec<CallFrame>,
    /// Консоль `console.context(name)`: `name#номер` (CDP `context`).
    pub console_context: Option<String>,
    /// Воркер записи: номер в порядке запуска воркеров страницы (и вложенных), с 1; `None` —
    /// страница. У записи воркера `context` — `None`, аргументов нет (CDP-таргета воркера нет).
    pub worker: Option<u64>,
    /// Источник сообщения браузера (Blink `ConsoleMessageSource`, CDP `Log.LogEntry.source`:
    /// `network`…); `None` — запись `console.*` или источник не указан.
    pub source: Option<&'static str>,
    /// URL сообщения браузера (CDP `Log.LogEntry.url`): у сетевых — URL ответа или отказа.
    pub url: Option<String>,
    /// Запрос сетевого сообщения: номер записи журнала сети ([`crate::NetEntry::seq`], CDP
    /// `Log.LogEntry.networkRequestId`).
    pub request: Option<u64>,
}

impl ConsoleMessage {
    /// Сообщение браузера (не `console.*`); номер — при вставке в журнал.
    pub(crate) fn browser(level: &'static str, source: Option<&'static str>, text: String, url: Option<String>, request: Option<u64>) -> Self {
        ConsoleMessage {
            seq: 0,
            level,
            kind: None,
            text,
            object: None,
            time: SystemTime::now(),
            context: None,
            stack: Vec::new(),
            console_context: None,
            worker: None,
            source,
            url,
            request,
        }
    }
}

struct Stored {
    msg: ConsoleMessage,
    args: Vec<GlobalRef<v8::Value>>,
    /// Оценка аргументов (V8 `m_v8Size`).
    v8_size: usize,
    /// Байты текста до обрезки в UTF-16 (V8 `m_message.length() * sizeof(UChar)`).
    text_size: usize,
}

impl Stored {
    /// V8 `V8ConsoleMessage::estimatedSize`.
    fn size(&self) -> usize {
        self.v8_size + self.text_size
    }
}

/// Хранилище записи: у Chrome своё у страницы и у каждого воркера (группа контекстов V8 —
/// `V8ConsoleMessageStorage` для `console.*`; Blink `ConsoleMessageStorage` — для сообщений
/// браузера).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Storage {
    worker: Option<u64>,
    v8: bool,
}

impl Storage {
    fn of(msg: &ConsoleMessage) -> Self {
        Storage { worker: msg.worker, v8: msg.kind.is_some() }
    }
}

/// Байты текста в UTF-16.
fn utf16_bytes(text: &str) -> usize {
    text.encode_utf16().count() * 2
}

pub(crate) struct Inner {
    /// Номер последней записи.
    last: u64,
    entries: VecDeque<Stored>,
    /// Номер последнего события вне журнала (вызовы привязок и исключения — общая нумерация).
    side_last: u64,
    /// Незабранные вызовы привязок: (номер, номер записи консоли, имя, строка, контекст).
    calls: Calls,
    /// Исключения: (номер, номер записи консоли, исключение).
    thrown: VecDeque<(u64, u64, Uncaught)>,
    /// Всего исключений, с вытесненными.
    thrown_total: u64,
    /// Хранилище → (число записей, сумма `Stored::size`).
    storages: HashMap<Storage, (usize, usize)>,
    /// Записи воркеров, ещё не перенесённые в журнал.
    workers: WorkerConsole,
    /// Журнал сети страницы: его сетевые сообщения консоли ([`crate::net_console`]) переносятся
    /// в журнал так же, как записи воркеров.
    net: Option<SharedLog>,
}

/// Незабранные вызовы привязок: (номер, номер записи консоли, имя, строка, контекст).
pub(crate) type Calls = Vec<(u64, u64, String, String, ContextId)>;

/// Журнал консоли страницы (общий у страницы, приёмника изолята, хозяина навигации и
/// таблицы контекстов кадров).
#[derive(Clone)]
pub(crate) struct ConsoleLog(Rc<Log>);

/// Сколько исключений держит страница (V8 `V8ConsoleMessageStorage`, `kMaxConsoleMessageCount`).
/// Вызовы привязок не ограничены: V8 шлёт их сразу, здесь их забирают после каждой команды.
const THROWN_ENTRIES: usize = 1000;

/// Событие инспектора вне журнала консоли.
pub(crate) enum Side {
    Binding { name: String, payload: String, context: ContextId },
    Thrown(Uncaught),
}

/// Необработанное исключение или отклонение промиса (`Runtime.exceptionThrown`).
#[derive(Clone)]
pub(crate) struct Uncaught {
    pub text: String,
    /// Место с 0.
    pub line: u32,
    pub column: u32,
    pub url: String,
    pub context: Option<ContextId>,
    pub time: SystemTime,
    pub stack: Vec<CallFrame>,
    /// `None` — приглушённая ошибка (чужой скрипт без CORS).
    pub value: Option<Rc<GlobalRef<v8::Value>>>,
    /// Полный текст сообщения V8 на момент броска ([`crate::Page::exception_log_after`]).
    pub full: String,
    /// Отклонение промиса.
    pub rejection: bool,
    /// Кадры создания ошибки, если консоль читают ([`journaled`]).
    pub created: Vec<CallFrame>,
}

/// Доступ к журналу и кадрам страницы, пока она жива.
type PageSlot = Box<dyn Fn() -> Option<(ConsoleLog, Rc<Frames>)>>;

thread_local! {
    /// Страница потока: куда писать события инспектора из хуков изолята.
    static PAGE: RefCell<Option<PageSlot>> = const { RefCell::new(None) };
}

/// Журнал и кадры страницы потока.
pub(crate) fn page() -> Option<(ConsoleLog, Rc<Frames>)> {
    PAGE.with(|p| p.borrow().as_ref().and_then(|live| live()))
}

/// Кадров стека у записи `console.*` страницы, чью консоль читают ([`crate::NetJournal::with_console`]): вызов тем дольше, чем их больше, и страница это видит. Значение не измерено (`SPEC.md`).
pub(crate) const JOURNAL_STACK: i32 = 10;

/// Читают ли консоль страницы потока ([`crate::NetJournal::with_console`], до её первого скрипта).
pub(crate) fn journaled() -> bool {
    page().is_some_and(|(log, _)| log.console_journaled())
}

/// Пишет событие в журнал страницы потока; `make` получает текущий контекст. Без страницы (воркер) — ничего.
pub(crate) fn record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    make: impl FnOnce(&mut v8::PinScope<'s, '_>, v8::Local<'s, v8::Context>, Option<ContextId>) -> Option<Side>,
) {
    let Some((log, frames)) = page() else { return };
    let current = scope.get_current_context();
    let context = frames.context_id(glue::cx(scope), current);
    if let Some(side) = make(scope, current, context) {
        log.push_side(side);
    }
}

/// Хранилище журнала (за [`ConsoleLog`]); консоль сообщений браузера для `dom` — слабая
/// ссылка на него ([`ConsoleLog::browser_console`]).
pub(crate) struct Log(RefCell<Inner>);

impl std::ops::Deref for Log {
    type Target = RefCell<Inner>;
    fn deref(&self) -> &RefCell<Inner> {
        &self.0
    }
}

impl std::ops::Deref for ConsoleLog {
    type Target = Log;
    fn deref(&self) -> &Log {
        &self.0
    }
}

impl Default for ConsoleLog {
    fn default() -> Self {
        ConsoleLog::new(WorkerConsole::default(), None)
    }
}

impl ConsoleLog {
    /// Ведётся ли журнал сессии ([`crate::NetJournal`]).
    pub(crate) fn net_journaled(&self) -> bool {
        self.borrow().net.as_ref().is_some_and(crate::netlog::journaled)
    }

    /// Читает ли консоль владелец журнала сессии ([`crate::NetJournal::with_console`]).
    pub(crate) fn console_journaled(&self) -> bool {
        self.borrow().net.as_ref().is_some_and(crate::netlog::console_journaled)
    }

    pub(crate) fn new(workers: WorkerConsole, net: Option<SharedLog>) -> Self {
        ConsoleLog(Rc::new(Log(RefCell::new(Inner { last: 0, entries: VecDeque::new(), side_last: 0, calls: Vec::new(), thrown: VecDeque::new(), thrown_total: 0, storages: HashMap::new(), workers, net }))))
    }

    /// Консоль сообщений браузера для `dom` (CSP): тот же журнал, без выделения (`dom` держит
    /// его слабо).
    pub(crate) fn browser_console(&self) -> Rc<dyn untra_dom::BrowserConsole> {
        self.0.clone()
    }
}

impl untra_dom::BrowserConsole for Log {
    fn message(&self, source: ConsoleSource, level: &'static str, text: String) {
        self.push_browser(source, level, text);
    }
}

/// Записи `console.*` воркеров страницы: приёмник изолята каждого воркера кладёт их сюда со
/// своего потока, журнал страницы переносит к себе (номер `seq` — при переносе) перед каждой
/// своей записью и чтением. Сверх [`CONSOLE_LOG_ENTRIES`] непрочитанных старейшие уходят.
#[derive(Clone, Default)]
pub(crate) struct WorkerConsole {
    pending: Arc<Mutex<VecDeque<ConsoleMessage>>>,
    /// Последний номер воркера.
    next: Arc<AtomicU64>,
    /// Число записей воркеров, принятых приёмниками (с вытесненными): [`crate::Page::activity`].
    received: Arc<AtomicU64>,
}

impl WorkerConsole {
    fn lock(&self) -> MutexGuard<'_, VecDeque<ConsoleMessage>> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Номер нового воркера.
    pub(crate) fn next_worker(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Приёмник изолята воркера `worker` ([`Self::next_worker`]). Стек — верхний кадр: домен
    /// `Runtime` таргета воркера не включается (таргетов воркеров в CDP нет).
    pub(crate) fn sink(&self, worker: u64) -> glue::ConsoleSink {
        let this = self.clone();
        Box::new(move |scope: &mut v8::PinScope<'_, '_>, e: glue::ConsoleEntry| {
            let mut msg = message(&e, None);
            msg.object = shown_object(scope, &e);
            msg.worker = Some(worker);
            // Аргументы — значения изолята воркера: на потоке страницы их не прочесть.
            drop(e);
            this.push(msg);
        })
    }

    /// Запись воркера в журнал страницы.
    pub(crate) fn push(&self, msg: ConsoleMessage) {
        let mut p = self.lock();
        if p.len() >= CONSOLE_LOG_ENTRIES {
            p.pop_front();
        }
        p.push_back(msg);
        self.received.fetch_add(1, Ordering::Relaxed);
    }
}

impl ConsoleLog {
    /// Делает журнал получателем событий инспектора потока ([`record`]).
    pub(crate) fn attach(&self, frames: &Rc<Frames>) {
        let (log, frames) = (Rc::downgrade(&self.0), Rc::downgrade(frames));
        PAGE.with(|p| *p.borrow_mut() = Some(Box::new(move || Some((ConsoleLog(log.upgrade()?), frames.upgrade()?)))));
    }

    /// Приёмник изолята: контекст вызова — по таблице контекстов `frames` (приёмник живёт в
    /// реестре изолята; страница снимает его в `Drop`, до освобождения своих полей).
    pub(crate) fn sink(&self, frames: Rc<Frames>) -> glue::ConsoleSink {
        let log = self.clone();
        Box::new(move |scope: &mut v8::PinScope<'_, '_>, e: glue::ConsoleEntry| {
            let ctx = scope.get_current_context();
            let context = frames.context_id(glue::cx(scope), ctx);
            if e.kind == "clear" {
                // `V8ConsoleMessageStorage::clear`: дескрипторы группы `console` снимаются.
                frames.state().remotes.release_group("console");
            }
            let mut msg = message(&e, context);
            msg.object = shown_object(scope, &e);
            // Контекст не найден (окно снятого кадра): снять аргументы будет некому — их не
            // держим, как V8 `addMessage` у записи контекста вне группы (`contextDestroyed`).
            let (args, size) = if context.is_some() {
                (e.args, e.size)
            } else {
                if msg.text.is_empty() {
                    msg.text = COLLECTED.into();
                }
                (Vec::new(), 0)
            };
            log.add(msg, args, size);
        })
    }
}

impl Log {
    /// Сообщение браузера (не `console.*`) источника `source` уровня `level` (Blink
    /// `ConsoleMessage(source, level, message)`: место — пусто, запроса нет).
    pub(crate) fn push_browser(&self, source: ConsoleSource, level: &'static str, text: String) {
        self.add(ConsoleMessage::browser(level, source.log_name(), text, None, None), Vec::new(), 0);
    }

    /// Номер последней записи; журнал занят — `u64::MAX`.
    pub(crate) fn last(&self) -> u64 {
        self.0.try_borrow().map_or(u64::MAX, |l| l.last)
    }

    /// Растёт с каждой записью журнала и каждой записью воркера, ещё не перенесённой (её перенос — тоже запись).
    pub(crate) fn revision(&self) -> u64 {
        let l = self.0.borrow();
        l.last + l.side_last + l.workers.received.load(Ordering::Relaxed)
    }

    pub(crate) fn push_side(&self, side: Side) {
        let evicted = {
            let mut l = self.0.borrow_mut();
            l.side_last += 1;
            let (order, after) = (l.side_last, l.last);
            match side {
                Side::Binding { name, payload, context } => {
                    l.calls.push((order, after, name, payload, context));
                    None
                }
                Side::Thrown(t) => {
                    let evicted = if l.thrown.len() >= THROWN_ENTRIES { l.thrown.pop_front() } else { None };
                    l.thrown.push_back((order, after, t));
                    l.thrown_total += 1;
                    evicted
                }
            }
        };
        // Хендл вытесненного — вне заимствования журнала.
        drop(evicted);
    }

    pub(crate) fn take_calls(&self) -> Calls {
        std::mem::take(&mut self.0.borrow_mut().calls)
    }

    /// Граница отрезка ([`crate::turn`]) перед исходом ожидания `token`: последние номера записи консоли и события вне
    /// журнала, отметка журнала сети, незабранные вызовы привязок. Сеть стоит на границе до [`netlog::NetLog::release`].
    pub(crate) fn cut(&self, token: u64) -> (u64, u64, u64, Calls) {
        let net = self.drain(Some(token));
        let mut l = self.0.borrow_mut();
        let order = l.side_last;
        // Номер занимает сам исход: [`Log::revision`] растёт и без других событий.
        l.side_last += 1;
        (l.last, order, net, std::mem::take(&mut l.calls))
    }

    /// Исключения с номером больше `after`: (номер, номер записи консоли, исключение без значения, значение).
    pub(crate) fn thrown_after(&self, after: u64) -> Vec<(u64, u64, Uncaught)> {
        let l = self.0.borrow();
        l.thrown.iter().filter(|t| t.0 > after).map(|(o, a, t)| (*o, *a, t.clone())).collect()
    }

    pub(crate) fn thrown_total(&self) -> u64 {
        self.0.borrow().thrown_total
    }

    /// Переносит в журнал записи воркеров и сетевые сообщения страницы, пришедшие с чужих
    /// потоков, по времени записи.
    fn drain_pending(&self) {
        self.drain(None);
    }

    /// [`Log::drain_pending`]; `fence` — под тем же замком журнала сети поставить границу. Итог — её отметка.
    fn drain(&self, fence: Option<u64>) -> u64 {
        let mut revision = 0;
        let mut pending: Vec<ConsoleMessage> = {
            let (workers, net) = {
                let l = self.0.borrow();
                (l.workers.clone(), l.net.clone())
            };
            let mut p: Vec<ConsoleMessage> = workers.lock().drain(..).collect();
            if let Some(net) = net {
                let mut net = netlog::lock(&net);
                p.extend(net.take_console());
                revision = net.revision();
                if let Some(token) = fence {
                    net.fence(token);
                }
            }
            p
        };
        pending.sort_by_key(|m| m.time);
        for msg in pending {
            self.insert(msg, Vec::new(), 0);
        }
        revision
    }

    /// Запись после записей с чужих потоков, пришедших раньше.
    fn add(&self, msg: ConsoleMessage, args: Vec<GlobalRef<v8::Value>>, size: usize) {
        self.drain_pending();
        self.insert(msg, args, size);
    }

    /// `V8ConsoleMessageStorage::addMessage` (сообщения браузера — Blink
    /// `ConsoleMessageStorage::AddConsoleMessage`) в хранилище записи: `console.clear()` сначала
    /// очищает оба хранилища страницы или того же воркера (V8 `clear` и Blink `consoleClear`);
    /// сверх [`CONSOLE_LOG_ENTRIES`] записей хранилища или (у `console.*`)
    /// [`CONSOLE_LOG_V8_SIZE`] байт старейшие записи хранилища уходят; текст — до
    /// [`CONSOLE_TEXT_MAX`] символов.
    fn insert(&self, mut msg: ConsoleMessage, args: Vec<GlobalRef<v8::Value>>, v8_size: usize) {
        let gone = {
            let mut l = self.0.borrow_mut();
            let mut gone = Vec::new();
            let st = Storage::of(&msg);
            if msg.kind == Some("clear") {
                let (cleared, keep): (VecDeque<Stored>, VecDeque<Stored>) =
                    std::mem::take(&mut l.entries).into_iter().partition(|s| s.msg.worker == msg.worker);
                l.entries = keep;
                l.storages.retain(|k, _| k.worker != msg.worker);
                gone.extend(cleared);
            }
            let text_size = utf16_bytes(&msg.text);
            if l.storages.get(&st).is_some_and(|&(n, _)| n >= CONSOLE_LOG_ENTRIES) {
                gone.extend(l.pop_oldest(st));
            }
            while st.v8 && l.storages.get(&st).is_some_and(|&(_, size)| size + v8_size + text_size > CONSOLE_LOG_V8_SIZE) {
                match l.pop_oldest(st) {
                    Some(old) => gone.push(old),
                    None => break,
                }
            }
            if let Some((i, _)) = msg.text.char_indices().nth(CONSOLE_TEXT_MAX) {
                msg.text.truncate(i);
            }
            l.last += 1;
            msg.seq = l.last;
            let stored = Stored { msg, args, v8_size, text_size };
            let e = l.storages.entry(st).or_default();
            e.0 += 1;
            e.1 += stored.size();
            l.entries.push_back(stored);
            gone
        };
        // Хендлы вытесненных — вне заимствования журнала.
        drop(gone);
    }

    /// `V8ConsoleMessage::contextDestroyed`: у записей снятых контекстов контекста и
    /// аргументов больше нет, пустой текст — `<message collected>`.
    pub(crate) fn context_destroyed(&self, gone: &[ContextId]) {
        if gone.is_empty() {
            return;
        }
        let dropped: Vec<Vec<GlobalRef<v8::Value>>> = {
            let mut l = self.0.borrow_mut();
            let mut out = Vec::new();
            let mut changed = Vec::new();
            for s in l.entries.iter_mut() {
                if s.msg.context.is_some_and(|c| gone.contains(&c)) {
                    let before = s.size();
                    s.msg.context = None;
                    if s.msg.text.is_empty() {
                        s.msg.text = COLLECTED.into();
                        s.text_size = utf16_bytes(COLLECTED);
                    }
                    out.push(std::mem::take(&mut s.args));
                    s.v8_size = 0;
                    changed.push((Storage::of(&s.msg), before, s.size()));
                }
            }
            for (st, before, after) in changed {
                if let Some(e) = l.storages.get_mut(&st) {
                    e.1 = e.1 - before + after;
                }
            }
            out
        };
        drop(dropped);
    }

    /// Записи с номером больше `after`.
    pub(crate) fn after(&self, after: u64) -> Vec<ConsoleMessage> {
        self.drain_pending();
        let l = self.0.borrow();
        let start = l.entries.partition_point(|s| s.msg.seq <= after);
        l.entries.range(start..).map(|s| s.msg.clone()).collect()
    }

    /// Вид записи `seq` (`m.kind`).
    fn kind(&self, seq: u64) -> Option<&'static str> {
        let l = self.0.borrow();
        let i = l.entries.binary_search_by_key(&seq, |s| s.msg.seq).ok()?;
        l.entries[i].msg.kind
    }

    /// Контекст, текст и аргументы записи `seq` (`None` — вытеснена или не было).
    fn args<'s>(&self, scope: &v8::PinScope<'s, '_>, seq: u64) -> Option<(Option<ContextId>, String, Vec<Local<'s, v8::Value>>)> {
        let l = self.0.borrow();
        let i = l.entries.binary_search_by_key(&seq, |s| s.msg.seq).ok()?;
        let s = &l.entries[i];
        Some((s.msg.context, s.msg.text.clone(), s.args.iter().map(|a| a.get(scope)).collect()))
    }
}

impl Inner {
    /// Снимает старейшую запись хранилища `st`.
    fn pop_oldest(&mut self, st: Storage) -> Option<Stored> {
        let i = self.entries.iter().position(|s| Storage::of(&s.msg) == st)?;
        let old = self.entries.remove(i)?;
        if let Some(e) = self.storages.get_mut(&st) {
            e.0 -= 1;
            e.1 -= old.size();
        }
        Some(old)
    }
}

/// Текст записи, чей контекст снят, без текста (V8 `V8ConsoleMessage::contextDestroyed`).
const COLLECTED: &str = "<message collected>";

/// Запись `console.*` (номер — при вставке).
fn message(e: &glue::ConsoleEntry, context: Option<ContextId>) -> ConsoleMessage {
    ConsoleMessage {
        seq: 0,
        level: if e.kind == "warning" { "warn" } else { e.method },
        kind: Some(e.kind),
        text: e.text.clone(),
        object: None,
        time: e.time,
        context,
        stack: e.stack.iter().cloned().map(call_frame).collect(),
        console_context: Some(e.console_context.clone()).filter(|c| !c.is_empty()),
        worker: None,
        source: None,
        url: None,
        request: None,
    }
}

/// [`ConsoleMessage::object`]: первый аргумент — его одного показывает DevTools. JS страницы не исполняется.
fn shown_object(scope: &mut v8::PinScope<'_, '_>, e: &glue::ConsoleEntry) -> Option<String> {
    if !matches!(e.kind, "dir" | "dirxml" | "table") {
        return None;
    }
    let v = e.args.first()?.get(scope);
    if !v.is_object() || remote::is_error(scope, v) {
        return None;
    }
    Some(remote::describe(scope, v).description?.chars().take(CONSOLE_TEXT_MAX).collect())
}

/// Уровень записи по типу (как в V8 `V8ConsoleMessageStorage::addMessage`): `count` и `timeEnd` — `debug`.
fn reader_level(kind: &str) -> &'static str {
    match kind {
        "error" | "assert" => "error",
        "warning" | "warn" => "warn",
        "info" => "info",
        "debug" | "verbose" | "count" | "timeEnd" => "debug",
        _ => "log",
    }
}

/// CDP `CallFrame` кадра V8 (`StackFrame::buildInspectorObject`: URL `data:` не отдаётся).
fn call_frame(f: glue::StackFrame) -> CallFrame {
    let url = if f.url.starts_with("data:") { String::new() } else { f.url };
    CallFrame { function_name: f.function_name, script_id: f.script_id.to_string(), url, line: f.line, column: f.column }
}

/// Стек места создания брошенного значения (у не-`Error` пуст) и место первого кадра с 0.
pub(crate) fn thrown_stack<'s>(scope: &mut v8::PinScope<'s, '_>, value: v8::Local<'s, v8::Value>) -> Vec<CallFrame> {
    let message = v8::Exception::create_message(scope, value);
    message_stack(scope, message)
}

/// Кадры, которые V8 сохранил в самой ошибке ([`glue::error_frames`]); адреса — как в `error.stack`.
pub(crate) fn error_frames<'s>(scope: &mut v8::PinScope<'s, '_>, error: v8::Local<'s, v8::Value>) -> Vec<CallFrame> {
    glue::error_frames(scope, error)
        .into_iter()
        .map(|f| CallFrame { function_name: f.function_name, script_id: f.script_id.to_string(), url: f.url, line: f.line, column: f.column })
        .collect()
}

/// Стек места создания ошибки, только запомненный при нём (V8 `Exception::GetStackTrace`).
pub(crate) fn created_stack<'s>(scope: &mut v8::PinScope<'s, '_>, error: v8::Local<'s, v8::Value>) -> Vec<CallFrame> {
    stack_of(scope, StackOf::Error(error))
}

/// Стек сообщения V8 (`Message::GetStackTrace`).
pub(crate) fn message_stack<'s>(scope: &mut v8::PinScope<'s, '_>, message: v8::Local<'s, v8::Message>) -> Vec<CallFrame> {
    stack_of(scope, StackOf::Message(message))
}

enum StackOf<'s> {
    Error(v8::Local<'s, v8::Value>),
    Message(v8::Local<'s, v8::Message>),
}

/// Кадры стека V8 для инструмента (`V8StackTraceImpl::buildInspectorObject`).
fn stack_of<'s>(scope: &mut v8::PinScope<'s, '_>, from: StackOf<'s>) -> Vec<CallFrame> {
    let trace = match from {
        StackOf::Error(e) => v8::Exception::get_stack_trace(scope, e),
        StackOf::Message(m) => m.get_stack_trace(scope),
    };
    let Some(trace) = trace else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..trace.get_frame_count() {
        let Some(f) = trace.get_frame(scope, i) else { break };
        let function_name = f.get_function_name(scope).map_or_else(String::new, |n| n.to_rust_string_lossy(scope));
        let url = f.get_script_name_or_source_url(scope).map_or_else(String::new, |n| n.to_rust_string_lossy(scope));
        out.push(call_frame(glue::StackFrame {
            function_name,
            script_id: i32::try_from(f.get_script_id()).unwrap_or(0),
            url,
            line: u32::try_from(f.get_line_number().saturating_sub(1)).unwrap_or(0),
            column: u32::try_from(f.get_column().saturating_sub(1)).unwrap_or(0),
        }));
    }
    out
}

impl crate::Page {
    /// Журнал `console.*` страницы и её кадров с загрузки: последние [`CONSOLE_LOG_ENTRIES`].
    pub fn console_log(&self) -> Vec<ConsoleMessage> {
        self.console_log.after(0)
    }

    /// Консоль глазами читателя: `(уровень, текст)` записей [`Page::console_log`] и ошибок [`Page::errors`] (уровень `error`)
    /// по порядку. Уровни — `log`, `info`, `warn`, `error`, `debug`; вызовы без своего уровня (`table`, `dir`, `trace`) —
    /// `log`. Очистка и конец группы — не сообщения. После текста сообщения браузера — его URL (без имени и пароля).
    pub fn console_lines(&self) -> Vec<(&'static str, String)> {
        let mut errors = crate::ERROR_LOG.with(|l| l.borrow().1.clone()).into_iter().peekable();
        let mut out = Vec::new();
        for m in self.console_log() {
            while let Some((_, text)) = errors.next_if(|e| e.0 < m.seq) {
                out.push(("error", text));
            }
            if !matches!(m.kind, Some("clear" | "endGroup")) {
                let level = reader_level(m.kind.unwrap_or(m.level));
                out.push((level, m.url.map_or(m.text.clone(), |url| format!("{} {}", m.text, untra_url::without_userinfo(&url)))));
            }
        }
        out.extend(errors.map(|(_, text)| ("error", text)));
        out
    }

    /// Записи журнала консоли с номером больше `after` (курсор — `seq` последней прочитанной).
    pub fn console_log_after(&self, after: u64) -> Vec<ConsoleMessage> {
        self.console_log.after(after)
    }

    /// CDP `Runtime.consoleAPICalled.args` записи `seq` (V8 `V8ConsoleMessage::wrapArguments` и
    /// `reportToFrontend`): аргументы в контексте записи — значением или дескриптором группы
    /// `console` ([`Remote`]). Аргументов нет (снят контекст) или обернуть не удалось — одна
    /// строка с текстом записи (у пустого — ничего). `None` — записи `seq` в журнале нет.
    pub fn console_args(&mut self, seq: u64) -> Option<Vec<Remote>> {
        self.console_args_preview(seq, false)
    }

    /// [`Page::console_args`] с превью (`generatePreview`: живые события клиента; повтор журнала
    /// при `Runtime.enable` — без): объекты — с [`crate::RemoteObject::preview`]; у `console.table` с
    /// объектом первым аргументом — один аргумент с превью для таблицы (V8 `wrapTable`, столбцы — из
    /// второго аргумента: массив или строка).
    pub fn console_args_preview(&mut self, seq: u64, preview: bool) -> Option<Vec<Remote>> {
        let log = self.console_log.clone();
        let table = preview && log.kind(seq) == Some("table");
        let frames = self.frames.clone();
        let (ctx, text) = {
            let found = self.with_scope(|scope, _| log.args(scope, seq).map(|(c, t, a)| (c, t, a.len())));
            let (c, t, n) = found?;
            (c.filter(|_| n > 0), t)
        };
        let wrapped = ctx.and_then(|ctx| {
            self.with_scope_in(Some(ctx), |scope| {
                let (_, _, args) = log.args(scope, seq)?;
                if table && args[0].is_object() {
                    let wrapped = crate::remote_preview::wrap_table(scope, &frames, ctx, args[0], args.get(1).copied());
                    return wrapped.ok().map(|r| vec![r]);
                }
                args.into_iter()
                    .map(|v| match preview {
                        true => crate::remote_preview::wrap_preview(scope, &frames, ctx, Some("console"), v),
                        false => crate::remote::wrap_console(scope, &frames, ctx, v),
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .ok()
            })
            .ok()
            .flatten()
        });
        Some(wrapped.unwrap_or_else(|| {
            if text.is_empty() {
                return Vec::new();
            }
            let mut json = String::new();
            json::escape(&text, &mut json);
            vec![Remote::Value { kind: "string", json }]
        }))
    }
}
