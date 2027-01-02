//! Журнал запросов сессии ([`NetJournal`]): все запросы страниц, кадров и воркеров с заголовками, как
//! они ушли и пришли, телами, замерами и кадрами WebSocket/EventSource. Владелец — сессия: номера
//! записей растут с 1 и навигацией не сбрасываются. Пишет обёртка загрузчика ([`crate::netlog`]) вне
//! мира страницы; странице журнал не виден. Без журнала ([`crate::LoadOptions::net_journal`] —
//! `None`) не собирается ничего.

use crate::loader::{BodyTotals, Destination, PhaseTimes, Request, Response, StepTiming};
use crate::netlog::{Notify, resource_type};
use crate::netlog_body::{Collector, Stored};
use crate::netlog_origin::NetOrigin;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

/// Сколько записей держит журнал сессии. Сверх — уходит завершившаяся раньше всех, а если все идут — старейшая;
/// вытесненные считаются в [`Dropped::records`].
pub const NET_JOURNAL_RECORDS: usize = 10_000;

/// Сколько байт адресов и заголовков держат записи журнала вместе; сверх — записи вытесняются в том же
/// порядке, что и по [`NET_JOURNAL_RECORDS`]. Предел тел — отдельно ([`BodyLimits::max_session`]).
pub const NET_JOURNAL_HEADS: u64 = 64 * 1024 * 1024;

/// Сколько байт адреса `data:` держит запись; дальше — `…` и полная длина ([`NetRecord::url`]).
const DATA_URL: usize = 1024;

/// Адрес для записи: без имени и пароля, `data:` — только начало (содержимое — в теле ответа). Адреса,
/// уходящие на сервер, — целиком.
fn shown_url(url: &str) -> String {
    let url = untra_url::without_userinfo(url);
    if url.len() <= DATA_URL || !url.starts_with("data:") {
        return url.into_owned();
    }
    [&url[..url.floor_char_boundary(DATA_URL)], "…", &url.len().to_string()].concat()
}

/// Сбор тел (ответов, запросов и кадров WebSocket/EventSource).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BodyCapture {
    /// Тела не копируются; в записи — [`Body::Off`] или [`Body::None`].
    #[default]
    Off,
    On(BodyLimits),
}

/// Пределы сбора тел.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyLimits {
    /// Больше — в файл каталога `spill_dir`, без каталога — [`Body::Truncated`].
    pub max_body: u64,
    /// Все хранимые тела сессии (память и файлы); сверх — тела старейших записей вытесняются
    /// ([`Unread::Evicted`], [`Dropped::bodies`]).
    pub max_session: u64,
    /// Каталог сессии для больших тел.
    pub spill_dir: Option<PathBuf>,
}

impl Default for BodyLimits {
    fn default() -> Self {
        BodyLimits { max_body: 8 * 1024 * 1024, max_session: 256 * 1024 * 1024, spill_dir: None }
    }
}

/// Тело в записи. У записи с исходом [`NetState::Failed`] или [`NetState::Cancelled`] — сколько пришло.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Body {
    /// Тела не было.
    #[default]
    None,
    /// Тело было, сбор тел выключен ([`BodyCapture::Off`]).
    Off,
    Mem(Arc<Vec<u8>>),
    /// Сброшено в файл целиком.
    File { path: PathBuf, len: u64 },
    /// Сверх предела без каталога: начало тела и полная длина.
    Truncated { kept: Arc<Vec<u8>>, total: u64 },
    Unread(Unread),
}

/// Почему тела нет, хотя сбор включён.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// Ещё идёт.
    Pending,
    /// Вытеснено пределом сессии ([`BodyLimits::max_session`]).
    Evicted,
    /// Файл тела не записан.
    Spill(String),
    /// Тело перенаправления: браузер его не читает (`DoneReadingRedirectResponse`).
    Redirect,
}

/// Чей запрос.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetSource {
    /// Документ верхнего уровня и его подресурсы.
    #[default]
    Page,
    /// Вложенный кадр: номер — [`crate::FrameId`].
    Frame(u64),
    /// Воркер: номер — как [`crate::ConsoleMessage::worker`].
    Worker(u64),
}

/// Что начало запрос (CDP `Network.Initiator`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Initiator {
    /// `parser`, `script`, `preflight`, `other`.
    pub kind: &'static str,
    /// Документ или скрипт.
    pub url: Option<String>,
    /// Место в скрипте или разметке, с 1; `None` — неизвестно.
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl Initiator {
    fn shown(self) -> Initiator {
        Initiator { url: self.url.map(|u| shown_url(&u)), ..self }
    }
}

impl Default for Initiator {
    fn default() -> Self {
        Initiator { kind: "other", url: None, line: None, column: None }
    }
}

/// Этапы запроса, мс (HAR `timings`); `None` — этапа не было или он не замерен.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetTimings {
    /// Ожидание до первого этапа сети.
    pub blocked: Option<f64>,
    pub dns: Option<f64>,
    /// Соединение вместе с TLS.
    pub connect: Option<f64>,
    pub ssl: Option<f64>,
    /// У HTTP/2 не замерен: запись в сокет общая для потоков соединения.
    pub send: Option<f64>,
    /// От конца отправки (не замерен — от её начала) до первого байта ответа.
    pub wait: Option<f64>,
    /// Заголовки и тело ответа.
    pub receive: Option<f64>,
}

/// Состояние запроса.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NetState {
    #[default]
    Pending,
    Finished,
    /// Отменён страницей или уходом с неё.
    Cancelled,
    /// Ошибка сети или отказ загрузчика (текст).
    Failed(String),
}

/// Ответ: статус и заголовки в порядке и регистре провода, повторы отдельно.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetReply {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
}

/// Направление кадра.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Send,
    Receive,
}

/// Кадр WebSocket или событие EventSource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsFrame {
    pub direction: Direction,
    pub time: SystemTime,
    /// RFC 6455: 1 — текст, 2 — двоичные, 8 — закрытие; у EventSource — 1.
    pub opcode: u8,
    /// Имя события EventSource (поле `event`; без имени — `message`); у WebSocket — `None`.
    pub event: Option<String>,
    pub data: Body,
}

/// Запись журнала сессии: один запрос или одно звено перенаправления.
#[derive(Clone, Debug, PartialEq)]
pub struct NetRecord {
    /// Номер с 1, растёт в пределах сессии.
    pub id: u64,
    /// Номер первого звена цепочки перенаправлений (у запроса без них — `id`).
    pub chain: u64,
    /// Предыдущее звено.
    pub redirect_from: Option<u64>,
    /// Документ, при котором начат запрос, — [`crate::Page::document_id`] его страницы; у запроса самого
    /// документа — он же.
    pub document: u64,
    pub source: NetSource,
    pub initiator: Initiator,
    pub method: String,
    /// Без имени и пароля. Адрес `data:` длиннее 1024 байт обрезан: начало, `…` и полная длина в байтах;
    /// в целом адресе знака `…` не бывает (URL Standard его кодирует). Так же — [`Initiator::url`].
    pub url: String,
    /// Как [`crate::NetEntry::resource_type`], но `importScripts` — `script`; ещё `websocket`, `eventsource`, `preflight`.
    pub resource_type: &'static str,
    /// Заголовки, как ушли; до отправки и у загрузчика, который их не отдаёт, — заголовки автора
    /// (`headers_sent` — `false`).
    pub request_headers: Vec<(String, String)>,
    pub headers_sent: bool,
    pub request_body: Body,
    pub response: Option<NetReply>,
    pub response_body: Body,
    pub started: SystemTime,
    /// От начала до исхода, мс; `None` — идёт.
    pub time_ms: Option<f64>,
    pub timings: NetTimings,
    pub from_cache: bool,
    /// `HTTP/1.1`, `HTTP/2.0`.
    pub protocol: Option<String>,
    /// Адрес сервера `ip:порт`.
    pub remote: Option<String>,
    /// Тело ответа на проводе (сжатое); `None` — неизвестно.
    pub encoded_size: Option<u64>,
    /// Тело ответа после распаковки.
    pub decoded_size: u64,
    pub state: NetState,
    /// Сколько кадров WebSocket/EventSource записано ([`NetJournal::frames`]).
    pub frames: u64,
}

/// Вытесненное журналом.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// Записи сверх [`NET_JOURNAL_RECORDS`].
    pub records: u64,
    /// Тела сверх [`BodyLimits::max_session`].
    pub bodies: u64,
    /// Кадры WebSocket/EventSource сверх того же предела.
    pub frames: u64,
}

/// Память служебных полей кадра WebSocket/EventSource в счёте [`BodyLimits::max_session`].
pub(crate) const FRAME_COST: u64 = 128;

struct Slot {
    record: Arc<NetRecord>,
    /// Ревизия последнего изменения.
    changed: u64,
    begun: Instant,
    frames: VecDeque<(u64, WsFrame)>,
    /// Сколько байт тел этой записи в [`State::stored`].
    charged: u64,
    /// Сколько частей записи ждут в [`State::kept`].
    parts: usize,
    /// Сколько байт адресов и заголовков записи в [`State::heads`].
    head: u64,
    /// Запрос переживает страницу.
    keepalive: bool,
}

/// Хранимое тело в порядке записи — очередь вытеснения.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    Request,
    Response,
    Frame(u64),
}

struct State {
    capture: BodyCapture,
    slots: VecDeque<Slot>,
    /// Номера завершённых записей в порядке завершения — очередь вытеснения записей.
    done: VecDeque<u64>,
    /// Номер следующей записи.
    next: u64,
    revision: u64,
    dropped: Dropped,
    notify: Option<Notify>,
    /// Байты хранимых тел (память и файлы).
    stored: u64,
    /// Очередь вытеснения; части ушедших записей снимаются из неё пачкой ([`State::drop_oldest`]).
    kept: VecDeque<(u64, Part, u64)>,
    /// Файлы тел, отданные читателю ([`NetJournal::keep_file`]).
    given: HashSet<PathBuf>,
    /// Сколько частей в `kept` принадлежат живым записям.
    parts: usize,
    /// Байты адресов и заголовков записей; предел — [`NET_JOURNAL_HEADS`].
    heads: u64,
}

impl State {
    fn slot(&mut self, id: u64) -> Option<&mut Slot> {
        let i = self.slots.binary_search_by_key(&id, |s| s.record.id).ok()?;
        self.slots.get_mut(i)
    }

    /// Правка записи `id`; вытесненной нет — правка пропадает.
    fn edit(&mut self, id: u64, f: impl FnOnce(&mut NetRecord, Instant)) {
        self.revision += 1;
        let revision = self.revision;
        if let Some(s) = self.slot(id) {
            s.changed = revision;
            let running = s.record.state == NetState::Pending;
            f(Arc::make_mut(&mut s.record), s.begun);
            let closed = running && s.record.state != NetState::Pending;
            let head = s.record.head_bytes();
            let before = std::mem::replace(&mut s.head, head);
            if closed {
                self.done.push_back(id);
            }
            self.heads = self.heads - before + head;
            self.trim_heads();
        }
    }

    fn trim_heads(&mut self) {
        while self.heads > NET_JOURNAL_HEADS && !self.slots.is_empty() {
            self.drop_oldest();
        }
    }

    /// Запись, завершившаяся раньше всех, а если все идут — старейшая, уходит со своими телами, кадрами и файлами.
    /// Порядок — по концу, а не по началу: иначе исход долгого соединения уходил бы раньше, чем его прочтут.
    fn drop_oldest(&mut self) {
        let done = self.done.pop_front().and_then(|id| self.slots.binary_search_by_key(&id, |s| s.record.id).ok());
        let Some(old) = self.slots.remove(done.unwrap_or(0)) else { return };
        self.dropped.records += 1;
        self.stored -= old.charged;
        self.heads -= old.head;
        self.parts -= old.parts;
        // Тело запроса держат и звенья 307, 308: счёт переходит к следующему из них.
        let body = &old.record.request_body;
        let heir = self.slots.iter().find(|s| s.record.chain == old.record.chain && s.record.request_body == *body).map(|s| s.record.id);
        match heir {
            Some(id) => self.count(id, Part::Request, body.held()),
            None => self.discard(body),
        }
        self.discard(&old.record.response_body);
        old.frames.iter().for_each(|(_, f)| self.discard(&f.data));
        if self.kept.len() > 2 * self.parts + 1024 {
            let slots = &self.slots;
            self.kept.retain(|k| slots.binary_search_by_key(&k.0, |s| s.record.id).is_ok());
        }
    }

    /// Вытесненное тело: файл удаляется, если его не забрал читатель.
    fn discard(&self, body: &Body) {
        if !matches!(body, Body::File { path, .. } if self.given.contains(path)) {
            body.remove_file();
        }
    }

    /// Вытеснение — после вставки: тело запроса, которое новое звено делит с уходящим, остаётся за ним.
    fn push(&mut self, make: impl FnOnce(u64) -> NetRecord) -> u64 {
        // Начало по настенным часам и отсчёт длительности — подряд: иначе `started` + `time_ms` кончается раньше самого запроса.
        let (started, begun) = (SystemTime::now(), Instant::now());
        let id = self.next;
        self.next += 1;
        self.revision += 1;
        let record = NetRecord { started, ..make(id) };
        let head = record.head_bytes();
        self.heads += head;
        self.slots.push_back(Slot {
            record: Arc::new(record),
            changed: self.revision,
            begun,
            frames: VecDeque::new(),
            charged: 0,
            parts: 0,
            head,
            keepalive: false,
        });
        if self.slots.len() > NET_JOURNAL_RECORDS {
            self.drop_oldest();
        }
        self.trim_heads();
        id
    }

    fn count(&mut self, id: u64, part: Part, bytes: u64) {
        let Some(s) = self.slot(id).filter(|_| bytes > 0) else { return };
        s.charged += bytes;
        s.parts += 1;
        self.parts += 1;
        self.stored += bytes;
        self.kept.push_back((id, part, bytes));
    }

    fn charge(&mut self, id: u64, part: Part, bytes: u64) {
        self.count(id, part, bytes);
        let limit = match &self.capture {
            BodyCapture::On(l) => l.max_session,
            BodyCapture::Off => BodyLimits::default().max_session,
        };
        while self.stored > limit {
            let Some((id, part, bytes)) = self.kept.pop_front() else { return };
            self.evict(id, part, bytes);
        }
    }

    fn push_frame(&mut self, id: u64, direction: Direction, opcode: u8, event: Option<String>, stored: Stored) {
        let mut n = 0;
        self.edit(id, |r, _| {
            n = r.frames;
            r.frames += 1;
        });
        let Some(s) = self.slot(id) else { return stored.body.remove_file() };
        let name = event.as_ref().map_or(0, |e| e.len() as u64);
        s.frames.push_back((n, WsFrame { direction, time: SystemTime::now(), opcode, event, data: stored.body }));
        self.charge(id, Part::Frame(n), stored.bytes + FRAME_COST + name);
    }

    fn evict(&mut self, id: u64, part: Part, bytes: u64) {
        let revision = self.revision;
        let Some(s) = self.slot(id) else { return };
        s.charged -= bytes;
        s.parts -= 1;
        s.changed = revision;
        let gone = || Body::Unread(Unread::Evicted);
        match part {
            Part::Frame(n) => {
                if let Some(i) = s.frames.iter().position(|f| f.0 == n)
                    && let Some((_, f)) = s.frames.remove(i)
                {
                    self.discard(&f.data);
                }
                self.dropped.frames += 1;
            }
            Part::Response => {
                let body = std::mem::replace(&mut Arc::make_mut(&mut s.record).response_body, gone());
                self.discard(&body);
                self.dropped.bodies += 1;
            }
            Part::Request => {
                // Тело повторено звеньями 307 и 308 той же цепочки: хранится один раз.
                let (chain, body) = (s.record.chain, s.record.request_body.clone());
                for s in self.slots.iter_mut().filter(|s| s.record.chain == chain && s.record.request_body == body) {
                    s.changed = revision;
                    Arc::make_mut(&mut s.record).request_body = gone();
                }
                self.discard(&body);
                self.dropped.bodies += 1;
            }
        }
        self.stored -= bytes;
        self.parts -= 1;
    }
}

/// Журнал запросов сессии: клон — тот же журнал; читать и писать можно с любого потока.
#[derive(Clone)]
pub struct NetJournal {
    state: Arc<Mutex<State>>,
    console: bool,
}

impl NetJournal {
    pub fn new(capture: BodyCapture) -> NetJournal {
        let state = State {
            capture,
            slots: VecDeque::new(),
            done: VecDeque::new(),
            next: 1,
            revision: 0,
            dropped: Dropped::default(),
            notify: None,
            stored: 0,
            kept: VecDeque::new(),
            given: HashSet::new(),
            parts: 0,
            heads: 0,
        };
        NetJournal { state: Arc::new(Mutex::new(state)), console: false }
    }

    /// Встраивающий читает консоль: страницы, созданные с этим журналом или его клонами, хранят у записей `console.*`
    /// до `JOURNAL_STACK` кадров и берут кадры создания у необработанных ошибок. Без этого — как у страницы без журнала.
    #[must_use]
    pub fn with_console(self) -> NetJournal {
        NetJournal { console: true, ..self }
    }

    /// Задан ли [`NetJournal::with_console`].
    pub fn console(&self) -> bool {
        self.console
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Запись под замком, затем уведомление без него.
    fn write<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let (r, notify) = {
            let mut s = self.state();
            let r = f(&mut s);
            (r, s.notify.clone())
        };
        if let Some(notify) = notify {
            notify();
        }
        r
    }

    /// Сбор тел с этого момента; уже собранное остаётся.
    pub fn set_bodies(&self, capture: BodyCapture) {
        self.state().capture = capture;
    }

    pub fn bodies(&self) -> BodyCapture {
        self.state().capture.clone()
    }

    /// Байты в счёте предела сессии, длина очереди вытеснения и байты адресов и заголовков.
    #[cfg(test)]
    pub(crate) fn held(&self) -> (u64, usize, u64) {
        let s = self.state();
        (s.stored, s.kept.len(), s.heads)
    }

    /// Число изменений журнала.
    pub fn revision(&self) -> u64 {
        self.state().revision
    }

    /// Записи по порядку номеров, изменённые после `revision`, и курсор следующего вызова — одним снимком.
    pub fn changes_since(&self, revision: u64) -> (u64, Vec<Arc<NetRecord>>) {
        let s = self.state();
        (s.revision, s.slots.iter().filter(|x| x.changed > revision).map(|x| x.record.clone()).collect())
    }

    /// Запись по номеру; `None` — не было или вытеснена.
    pub fn entry(&self, id: u64) -> Option<Arc<NetRecord>> {
        self.state().slot(id).map(|x| x.record.clone())
    }

    /// Звенья цепочки перенаправлений `chain` по порядку.
    pub fn chain(&self, chain: u64) -> Vec<Arc<NetRecord>> {
        self.state().slots.iter().filter(|x| x.record.chain == chain).map(|x| x.record.clone()).collect()
    }

    /// Кадры WebSocket/EventSource записи `id` с номера `from` (с 0): номер и кадр. Вытесненных нет,
    /// их число — [`Dropped::frames`].
    pub fn frames(&self, id: u64, from: u64) -> Vec<(u64, WsFrame)> {
        self.state().slot(id).map_or_else(Vec::new, |s| s.frames.iter().filter(|f| f.0 >= from).cloned().collect())
    }

    /// Отдаёт файл тела читателю: вытеснение тела из журнала его уже не удалит, место на диске — дело читателя.
    /// `false` — файла нет: тело вытеснено раньше.
    #[must_use]
    pub fn keep_file(&self, path: &Path) -> bool {
        // Под замком: файлы удаляет только он.
        let mut s = self.state();
        let there = path.exists();
        if there {
            s.given.insert(path.to_path_buf());
        }
        there
    }

    pub fn dropped(&self) -> Dropped {
        self.state().dropped
    }

    /// Уведомление о каждом изменении: на писавшем потоке, после снятия замка; `None` — снять.
    pub fn set_notify(&self, notify: Option<Notify>) {
        self.state().notify = notify;
    }

    /// Страница закрыта: идущие запросы её цепочек `chains` отменены, кроме переживающих страницу. Что
    /// загрузчик ещё сообщит, дополнит запись, но не исход.
    pub(crate) fn leave(&self, chains: &std::collections::HashSet<u64>) {
        self.write(|s| {
            let left = |x: &Slot| x.record.state == NetState::Pending && !x.keepalive && chains.contains(&x.record.chain);
            let ids: Vec<_> = s.slots.iter().filter(|x| left(x)).map(|x| x.record.id).collect();
            for id in ids {
                s.edit(id, |r, begun| r.close(begun, NetState::Cancelled));
            }
        });
    }

    /// Соединение WebSocket страницы: запись и её ручка.
    pub(crate) fn socket(&self, r: &untra_dom::WebSocketRequest, document: u64, source: NetSource, initiator: Initiator) -> NetSocket {
        let url = shown_url(&r.url);
        let initiator = initiator.shown();
        let id = self.write(|s| {
            s.push(|id| NetRecord { document, source, initiator, response_body: Body::None, ..NetRecord::new(id, "GET", url, "websocket") })
        });
        NetSocket(Arc::new(Socket { journal: self.clone(), id }))
    }

    /// Начало запроса страницы: запись и её ручка для загрузчика.
    pub(crate) fn begin(&self, r: &Request, document: u64, origin: NetOrigin, keepalive: bool) -> Track {
        let NetOrigin { source, initiator, event_source } = origin;
        let initiator = initiator.shown();
        // Журнал читает агент (MCP, HAR, сохранение страницы): `importScripts` для него скрипт, `Other` — только в событиях CDP.
        let resource_type = match r.destination {
            _ if event_source => "eventsource",
            Destination::Script => "script",
            _ => resource_type(r),
        };
        let capture = self.bodies();
        let (id, stored) = self.write(|s| {
            let stored = r.body.as_deref().map_or(Stored::NONE, |b| Collector::whole(&capture, s.next, Part::Request, b));
            let mut headers = r.headers.clone();
            headers.extend(r.exempt_headers.iter().cloned());
            let id = s.push(|id| NetRecord {
                request_headers: headers,
                request_body: stored.body.clone(),
                document,
                source,
                initiator,
                ..NetRecord::new(id, &r.method, shown_url(r.url.as_str()), resource_type)
            });
            s.charge(id, Part::Request, stored.bytes);
            if let Some(x) = s.slot(id) {
                x.keepalive = keepalive;
            }
            (id, stored)
        });
        let probe = NetProbe(Arc::new(Probe {
            journal: self.clone(),
            current: AtomicU64::new(id),
            answered: AtomicBool::new(false),
            request_body: stored.body,
            preflight: false,
        }));
        Track { body: Collector::new(capture, Part::Response), probe, events: event_source.then(|| EventStream::new(self.clone())), head: None, totals: BodyTotals::default(), done: false }
    }
}

impl std::fmt::Debug for NetJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetJournal").field("revision", &self.revision()).finish()
    }
}

impl NetRecord {
    fn new(id: u64, method: &str, url: String, resource_type: &'static str) -> NetRecord {
        NetRecord {
            id,
            chain: id,
            redirect_from: None,
            document: 0,
            source: NetSource::Page,
            initiator: Initiator::default(),
            method: method.into(),
            url,
            resource_type,
            request_headers: Vec::new(),
            headers_sent: false,
            request_body: Body::None,
            response: None,
            response_body: Body::Unread(Unread::Pending),
            // Ставит `State::push` вместе с началом отсчёта.
            started: SystemTime::UNIX_EPOCH,
            time_ms: None,
            timings: NetTimings::default(),
            from_cache: false,
            protocol: None,
            remote: None,
            encoded_size: None,
            decoded_size: 0,
            state: NetState::Pending,
            frames: 0,
        }
    }

    /// Байты адресов, заголовков и прочих строк записи: длину каждой задаёт сайт.
    fn head_bytes(&self) -> u64 {
        const PAIR: usize = 2 * size_of::<String>();
        let pairs = |h: &[(String, String)]| h.iter().map(|(n, v)| n.len() + v.len() + PAIR).sum::<usize>();
        let reply = self.response.as_ref().map_or(0, |r| r.status_text.len() + pairs(&r.headers));
        let error = if let NetState::Failed(e) = &self.state { e.len() } else { 0 };
        (self.method.len() + self.url.len() + self.initiator.url.as_ref().map_or(0, String::len) + pairs(&self.request_headers) + reply + error) as u64
    }

    fn close(&mut self, begun: Instant, state: NetState) {
        self.time_ms = Some(begun.elapsed().as_secs_f64() * 1000.0);
        let bodiless = self.ended_by_head();
        // Тела у ответа нет — ноль известен и без замера: его нет у звена перенаправления и у рукопожатия WebSocket.
        if bodiless || self.response.as_ref().is_some_and(|r| r.status == 101) {
            self.encoded_size.get_or_insert(0);
        }
        // Отмена после ответа без тела ничего не оборвала: `fetch()` бросает поток тела 204, не дожидаясь конца.
        self.state = if state == NetState::Cancelled && bodiless { NetState::Finished } else { state };
    }

    /// Кончается ли ответ заголовками (RFC 9112, 6.3).
    fn ended_by_head(&self) -> bool {
        self.response.as_ref().is_some_and(|r| {
            self.method == "HEAD" || matches!(r.status, 204 | 304) || r.headers.iter().any(|(n, v)| n.eq_ignore_ascii_case("content-length") && v.trim() == "0")
        })
    }

    fn measured(&mut self, step: &StepTiming) {
        self.encoded_size = step.encoded_body_size.or(self.encoded_size);
        if let Some(t) = &step.times {
            self.timings = NetTimings::of(t);
        }
    }
}

impl NetTimings {
    fn of(t: &PhaseTimes) -> NetTimings {
        let span = |from: f64, to: f64| (from >= 0.0 && to >= from).then_some(to - from);
        let headers = if t.receive_headers_start >= 0.0 { t.receive_headers_start } else { t.receive_headers_end };
        let sent = if t.send_end >= 0.0 { t.send_end } else { t.send_start };
        NetTimings {
            blocked: [t.dns_start, t.connect_start, t.send_start].into_iter().find(|v| *v >= 0.0),
            dns: span(t.dns_start, t.dns_end),
            connect: span(t.connect_start, t.connect_end),
            ssl: span(t.ssl_start, t.ssl_end),
            send: span(t.send_start, t.send_end),
            wait: span(sent, headers),
            receive: span(headers, t.receive_body_end),
        }
    }
}

/// Ответ одного звена, как его получила сеть ([`NetProbe::received`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetHop {
    pub reply: NetReply,
    /// `HTTP/1.1`, `HTTP/2.0`.
    pub protocol: String,
    pub remote: Option<String>,
    pub from_cache: bool,
    pub step: StepTiming,
}

struct Probe {
    journal: NetJournal,
    /// Запись идущего звена.
    current: AtomicU64,
    /// Загрузчик сообщает звенья сам: ответ страницы их не повторяет.
    answered: AtomicBool,
    request_body: Body,
    /// Предварительный запрос CORS: исход его записи — здесь, а не у [`Track`].
    preflight: bool,
}

impl Drop for Probe {
    fn drop(&mut self) {
        if self.preflight {
            self.end(NetState::Cancelled);
        }
    }
}

impl Probe {
    fn end(&self, state: NetState) {
        self.journal.write(|s| {
            let id = self.current.load(Ordering::Acquire);
            if s.slot(id).is_some_and(|x| x.record.state == NetState::Pending) {
                s.edit(id, |r, begun| {
                    r.response_body = Body::None;
                    r.close(begun, state);
                });
            }
        });
    }
}

/// Ручка загрузчика ([`crate::Reply::probe`]): что ушло в сеть и что пришло, по мере событий. Вызовы
/// необязательны — без них запись строится по ответу, отданному странице. Странице не видна.
#[derive(Clone)]
pub struct NetProbe(Arc<Probe>);

impl NetProbe {
    fn id(&self) -> u64 {
        self.0.current.load(Ordering::Acquire)
    }

    /// Начинается звено: первое, повтор запроса без ответа (та же запись) или следующее после
    /// перенаправления и перезапуска цепочки (`Critical-CH`) — новая запись, прежняя закрыта.
    pub fn hop(&self, method: &str, url: &str, has_body: bool) {
        let id = self.id();
        let next = self.0.journal.write(|s| {
            let slot = s.slot(id)?;
            let (from, keepalive) = (slot.record.clone(), slot.keepalive);
            let url = shown_url(url);
            if from.state != NetState::Pending {
                return None;
            }
            if from.response.is_none() {
                if (from.method.as_str(), from.url.as_str()) != (method, url.as_str()) {
                    s.edit(id, |r, _| (r.method, r.url) = (method.into(), url));
                }
                return None;
            }
            // Перезапуск с начала (`Critical-CH`) шлёт тело первого звена и после звена, где его уже не было.
            let request_body = match &from.request_body {
                _ if !has_body => Body::None,
                Body::None => s.slot(from.chain).map_or(Body::Unread(Unread::Evicted), |x| x.record.request_body.clone()),
                body => body.clone(),
            };
            s.edit(id, |r, begun| {
                r.response_body = Body::Unread(Unread::Redirect);
                r.close(begun, NetState::Finished);
            });
            let next = s.push(|id| NetRecord {
                chain: from.chain,
                redirect_from: Some(from.id),
                document: from.document,
                source: from.source,
                initiator: from.initiator.clone(),
                request_body,
                ..NetRecord::new(id, method, url, from.resource_type)
            });
            s.slot(next)?.keepalive = keepalive;
            Some(next)
        });
        if let Some(next) = next {
            self.0.current.store(next, Ordering::Release);
        }
    }

    /// Перед звеном уходит CORS-preflight: отдельная запись `preflight` того же источника. Тела ответа
    /// нет: браузер его не читает. `None` — запись звена вытеснена.
    pub fn preflight(&self, url: &str) -> Option<NetProbe> {
        let id = self.id();
        let id = self.0.journal.write(|s| {
            let slot = s.slot(id)?;
            let (from, keepalive) = (slot.record.clone(), slot.keepalive);
            let url = shown_url(url);
            let initiator = Initiator { kind: "preflight", ..from.initiator.clone() };
            let next = s.push(|id| NetRecord { document: from.document, source: from.source, initiator, ..NetRecord::new(id, "OPTIONS", url, "preflight") });
            s.slot(next)?.keepalive = keepalive;
            Some(next)
        })?;
        Some(NetProbe(Arc::new(Probe {
            journal: self.0.journal.clone(),
            current: AtomicU64::new(id),
            answered: AtomicBool::new(true),
            request_body: Body::None,
            preflight: true,
        })))
    }

    /// Исход записи [`NetProbe::preflight`]; `error` — ответа нет.
    pub fn end(&self, error: Option<&str>) {
        if self.0.preflight {
            self.0.end(error.map_or(NetState::Finished, |e| NetState::Failed(e.into())));
        }
    }

    /// Заголовки запроса записаны в соединение: порядок и регистр провода.
    pub fn sent(&self, headers: Vec<(String, String)>) {
        self.0.journal.write(|s| {
            s.edit(self.id(), |r, _| {
                r.request_headers = headers;
                r.headers_sent = true;
            });
        });
    }

    /// Заголовки ответа звена.
    pub fn received(&self, hop: NetHop) {
        self.0.answered.store(true, Ordering::Release);
        let id = self.id();
        self.0.journal.write(|s| {
            s.edit(id, |r, _| r.received(hop));
        });
    }
}

impl NetRecord {
    fn received(&mut self, hop: NetHop) {
        self.measured(&hop.step);
        self.response = Some(hop.reply);
        self.protocol = Some(hop.protocol).filter(|p| !p.is_empty());
        self.remote = hop.remote;
        self.from_cache = hop.from_cache;
    }
}

/// Предел имени события EventSource в журнале, байт UTF-8: длиннее — обрезано.
const EVENT_NAME: usize = 64 * 1024;
/// Сколько его байт потока копится: с запасом на знак, разрезанный пределом, — его хвост раскодируется уже за ним.
const EVENT_NAME_RAW: usize = EVENT_NAME + 3;
/// Сколько байт имени поля нужно, чтобы узнать `data` и `event`, в первой строке — с меткой BOM.
const EVENT_FIELD: usize = 16;

/// Имя события из байтов потока: не длиннее [`EVENT_NAME`], без запаса памяти сверх счёта.
pub(crate) fn event_name(raw: &[u8]) -> String {
    let mut name = String::from_utf8_lossy(raw).into_owned();
    name.truncate(name.floor_char_boundary(EVENT_NAME));
    name.shrink_to_fit();
    name
}

/// Поле идущей строки потока событий.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    /// Имя ещё идёт: двоеточия не было.
    Unknown,
    Data,
    Event,
    Other,
}

/// События потока `text/event-stream` для журнала (HTML «interpreting an event stream»): строки `data`
/// события через `\n` и имя из `event`; событие без данных не отправляется. Строка не копится: её значение
/// сразу уходит в накопитель тела, у прочих полей — отбрасывается.
struct EventStream {
    journal: NetJournal,
    /// Начало имени поля идущей строки.
    field: Vec<u8>,
    at: Field,
    /// Значение ещё не началось: первый пробел снимается.
    space: bool,
    /// Данные события; `None` — строк `data` не было.
    data: Option<Collector>,
    /// Имя события; пустое — `message`.
    name: Vec<u8>,
    /// Сколько событий отправлено — номер следующего кадра записи.
    sent: u64,
    /// Прошлый байт — `\r`: следующий `\n` — конец той же строки.
    cr: bool,
    /// Разобрана ли первая строка (в ней снимается метка BOM).
    started: bool,
}

impl EventStream {
    fn new(journal: NetJournal) -> EventStream {
        EventStream { journal, field: Vec::new(), at: Field::Unknown, space: false, data: None, name: Vec::new(), sent: 0, cr: false, started: false }
    }

    fn feed(&mut self, id: u64, mut bytes: &[u8]) {
        while let Some(&first) = bytes.first() {
            if std::mem::take(&mut self.cr) && first == b'\n' {
                bytes = &bytes[1..];
                continue;
            }
            let Some(end) = bytes.iter().position(|b| matches!(b, b'\r' | b'\n')) else { return self.text(id, bytes) };
            self.text(id, &bytes[..end]);
            self.end_line(id);
            self.cr = bytes[end] == b'\r';
            bytes = &bytes[end + 1..];
        }
    }

    /// Кусок строки без её конца.
    fn text(&mut self, id: u64, mut bytes: &[u8]) {
        if self.at == Field::Unknown {
            let colon = bytes.iter().position(|b| *b == b':');
            let name = &bytes[..colon.unwrap_or(bytes.len())];
            self.field.extend_from_slice(&name[..name.len().min(EVENT_FIELD - self.field.len())]);
            let Some(colon) = colon else { return };
            self.start_value(id);
            bytes = &bytes[colon + 1..];
        }
        if bytes.is_empty() {
            return;
        }
        if std::mem::take(&mut self.space) {
            bytes = bytes.strip_prefix(b" ").unwrap_or(bytes);
        }
        match self.at {
            Field::Data => {
                if let Some(data) = &mut self.data {
                    data.push(id, bytes);
                }
            }
            Field::Event => self.name.extend_from_slice(&bytes[..bytes.len().min(EVENT_NAME_RAW - self.name.len())]),
            Field::Unknown | Field::Other => {}
        }
    }

    /// Имя поля идущей строки без метки BOM.
    fn field(&self) -> &[u8] {
        self.field.strip_prefix(b"\xEF\xBB\xBF".as_slice()).filter(|_| !self.started).unwrap_or(&self.field)
    }

    /// Имя поля кончилось — двоеточием или концом строки.
    fn start_value(&mut self, id: u64) {
        self.space = true;
        self.at = match self.field() {
            b"data" => Field::Data,
            b"event" => Field::Event,
            _ => Field::Other,
        };
        match (self.at, &mut self.data) {
            (Field::Data, Some(data)) => data.push(id, b"\n"),
            (Field::Data, data) => *data = Some(Collector::new(self.journal.bodies(), Part::Frame(self.sent))),
            (Field::Event, _) => self.name.clear(),
            _ => {}
        }
    }

    fn end_line(&mut self, id: u64) {
        if self.at == Field::Unknown {
            if self.field().is_empty() {
                let name = std::mem::take(&mut self.name);
                if let Some(data) = self.data.take() {
                    let name = if name.is_empty() { "message".into() } else { event_name(&name) };
                    self.sent += 1;
                    let stored = data.finish();
                    self.journal.write(|s| s.push_frame(id, Direction::Receive, 1, Some(name), stored));
                }
            } else {
                self.start_value(id);
            }
        }
        self.at = Field::Unknown;
        self.field.clear();
        self.started = true;
    }
}

struct Socket {
    journal: NetJournal,
    id: u64,
}

/// Ручка соединения WebSocket в журнале сессии: рукопожатие, сообщения и исход. Загрузчик берёт её
/// у [`NetSocket::current`]; сброс последней без исхода — соединение брошено страницей.
#[derive(Clone)]
pub struct NetSocket(Arc<Socket>);

thread_local! {
    static SOCKET: std::cell::RefCell<Option<NetSocket>> = const { std::cell::RefCell::new(None) };
}

impl NetSocket {
    /// Соединение, которое страница начинает сейчас: действует внутри [`crate::ResourceLoader::websocket`]
    /// на её потоке. `None` — журнала нет.
    pub fn current() -> Option<NetSocket> {
        SOCKET.with(|s| s.borrow().clone())
    }

    /// `f` — вызов загрузчика, начинающий это соединение.
    pub(crate) fn during<R>(&self, f: impl FnOnce() -> R) -> R {
        let before = SOCKET.with(|s| s.replace(Some(self.clone())));
        let r = f();
        SOCKET.with(|s| *s.borrow_mut() = before);
        r
    }

    /// Заголовки рукопожатия, как ушли и пришли; `status` 0 — ответа не было.
    pub fn handshake(&self, request: &[(String, String)], status: u16, status_text: &str, response: &[(String, String)]) {
        self.0.journal.write(|s| {
            s.edit(self.0.id, |r, _| {
                r.request_headers = request.to_vec();
                r.headers_sent = true;
                if status != 0 {
                    r.protocol = Some("HTTP/1.1".into());
                    r.response = Some(NetReply { status, status_text: status_text.into(), headers: response.to_vec() });
                }
            });
        });
    }

    /// Команда страницы соединению.
    pub(crate) fn sent(&self, c: &untra_dom::WebSocketCommand) {
        use untra_dom::WebSocketCommand as C;
        match c {
            C::Text(t) => self.frame(Direction::Send, 1, t.as_bytes()),
            C::Binary(b) => self.frame(Direction::Send, 2, b),
            C::Close { code, reason } => self.frame(Direction::Send, 8, &close_body(*code, reason)),
            C::Consumed(_) => {}
        }
    }

    /// Событие соединения.
    pub fn received(&self, e: &untra_dom::WebSocketEvent) {
        use untra_dom::WebSocketEvent as E;
        match e {
            E::Text(t) => self.frame(Direction::Receive, 1, t.as_bytes()),
            E::Binary(b) => self.frame(Direction::Receive, 2, b),
            E::Fail(m) => self.close(NetState::Failed(m.clone())),
            E::Drop { was_clean, code, reason } => {
                // 1005 и 1006 на проводе не бывают (RFC 6455, 7.4.1): Close без кода и обрыв.
                if *code != 1006 {
                    self.frame(Direction::Receive, 8, &close_body(Some(*code).filter(|c| *c != 1005), reason));
                }
                self.close(if *was_clean { NetState::Finished } else { NetState::Failed(format!("closed without a closing handshake: {code}")) });
            }
            E::Open { .. } | E::Sent(_) | E::ClosingHandshake => {}
        }
    }

    fn frame(&self, direction: Direction, opcode: u8, data: &[u8]) {
        self.0.journal.write(|s| {
            if let Some(frames) = s.slot(self.0.id).filter(|x| x.record.state == NetState::Pending).map(|x| x.record.frames) {
                let stored = Collector::whole(&s.capture, self.0.id, Part::Frame(frames), data);
                s.push_frame(self.0.id, direction, opcode, None, stored);
            }
        });
    }

    fn close(&self, state: NetState) {
        self.0.close(state);
    }
}

impl Socket {
    fn close(&self, state: NetState) {
        self.journal.write(|s| {
            if s.slot(self.id).is_some_and(|x| x.record.state == NetState::Pending) {
                s.edit(self.id, |r, begun| r.close(begun, state));
            }
        });
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.close(NetState::Cancelled);
    }
}

/// Тело кадра Close: код и причина.
fn close_body(code: Option<u16>, reason: &str) -> Vec<u8> {
    code.map_or_else(Vec::new, |c| [&c.to_be_bytes(), reason.as_bytes()].concat())
}

/// Запись одного запроса страницы: ответ, тело и исход. Брошенная без [`Track::end`] закрывается отменой
/// или ошибкой ([`Track::abandon`]).
pub(crate) struct Track {
    probe: NetProbe,
    body: Collector,
    /// Разбор событий `EventSource`; у прочих запросов — `None`.
    events: Option<EventStream>,
    /// Заголовки ответа уже в записи; замеры итогового звена — до конца тела.
    head: Option<StepTiming>,
    /// Замеры тела на случай, если до конца оно не дойдёт.
    totals: BodyTotals,
    done: bool,
}

impl Track {
    pub(crate) fn probe(&self) -> &NetProbe {
        &self.probe
    }

    pub(crate) fn id(&self) -> u64 {
        self.probe.id()
    }

    /// Сколько байт держит разбор неоконченного события `EventSource`.
    #[cfg(test)]
    pub(crate) fn unfinished(&self) -> usize {
        self.events.as_ref().map_or(0, |e| e.field.len() + e.name.len() + e.data.as_ref().map_or(0, Collector::in_memory))
    }

    /// Ответ целиком: заголовки и тело, если они не пришли раньше кусками.
    pub(crate) fn whole(&mut self, r: &Response) {
        if self.head.is_none() {
            self.head(r);
            self.data(&r.body);
        }
    }

    /// Заголовки ответа, отданные странице; звенья — отсюда, если загрузчик не сообщил их сам.
    pub(crate) fn head(&mut self, r: &Response) {
        self.head = Some(r.nav.as_deref().map_or_else(StepTiming::default, |n| n.response.clone()));
        if self.probe.0.answered.load(Ordering::Acquire) {
            return;
        }
        let nav = r.nav.as_deref();
        let mut method = self.probe.0.journal.entry(self.probe.id()).map_or_else(String::new, |e| e.method.clone());
        let mut has_body = self.probe.0.request_body != Body::None;
        for (i, _) in r.redirects.iter().enumerate() {
            let hop = nav.and_then(|n| n.redirects.get(i));
            let status = hop.map_or(0, |h| h.status);
            self.probe.received(NetHop {
                reply: NetReply { status, status_text: String::new(), headers: hop.map_or_else(Vec::new, |h| h.headers.clone()) },
                protocol: nav.map_or_else(String::new, |n| n.version.clone()),
                step: hop.map_or_else(StepTiming::default, |h| h.step.clone()),
                ..NetHop::default()
            });
            // Fetch «HTTP-redirect fetch», шаг 12.
            if (matches!(status, 301 | 302) && method == "POST") || (status == 303 && method != "HEAD") {
                (method, has_body) = ("GET".into(), false);
            }
            let to = r.redirects.get(i + 1).unwrap_or(&r.url);
            self.probe.hop(&method, to.as_str(), has_body);
        }
        self.probe.received(NetHop {
            reply: NetReply { status: r.status, status_text: r.status_text.clone(), headers: r.headers.clone() },
            protocol: nav.map_or_else(String::new, |n| n.version.clone()),
            remote: None,
            from_cache: nav.is_some_and(|n| n.from_cache),
            step: nav.map_or_else(StepTiming::default, |n| n.response.clone()),
        });
    }

    /// Кусок тела ответа (после распаковки).
    pub(crate) fn data(&mut self, bytes: &[u8]) {
        let id = self.probe.id();
        self.body.push(id, bytes);
        if let Some(events) = &mut self.events {
            events.feed(id, bytes);
        }
    }

    /// Замеры тела к этому мгновению.
    pub(crate) fn measured(&mut self, totals: BodyTotals) {
        self.totals = totals;
    }

    /// Исход.
    pub(crate) fn end(mut self, error: Option<&str>, cancelled: bool) {
        // Дошедшее до конца отмена уже не обрывает.
        self.close(match error {
            None => NetState::Finished,
            Some(_) if cancelled => NetState::Cancelled,
            Some(e) => NetState::Failed(e.into()),
        });
    }

    /// Загрузчик бросил ручку без исхода.
    pub(crate) fn abandon(mut self, cancelled: bool) {
        self.close(if cancelled { NetState::Cancelled } else { NetState::Failed("loader dropped the request".into()) });
    }

    fn close(&mut self, state: NetState) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let id = self.probe.id();
        let step = self.head.take().map(|mut s| {
            self.totals.complete_step(&mut s);
            s
        });
        let stored = std::mem::replace(&mut self.body, Collector::new(BodyCapture::Off, Part::Response)).finish();
        self.probe.0.journal.write(|s| {
            if s.slot(id).is_none() {
                return stored.body.remove_file();
            }
            s.edit(id, |r, begun| {
                if let Some(step) = &step {
                    r.measured(step);
                }
                r.decoded_size = stored.total;
                r.response_body = stored.body;
                // Уход со страницы закрыл запись раньше: исход и время — его.
                if r.state == NetState::Pending {
                    r.close(begun, state);
                }
            });
            s.charge(id, Part::Response, stored.bytes);
        });
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        self.close(NetState::Failed("loader dropped the request".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Начало записи по настенным часам и отсчёт её длительности — один миг: сколько бы ни собиралась запись,
    /// `started` + `time_ms` — это её конец.
    #[test]
    fn start_and_duration_share_one_moment() {
        let journal = NetJournal::new(BodyCapture::default());
        let before = SystemTime::now();
        let id = journal.write(|s| {
            s.push(|id| {
                let record = NetRecord::new(id, "GET", "http://a.test/".into(), "fetch");
                std::thread::sleep(Duration::from_millis(50));
                record
            })
        });
        let closing = SystemTime::now();
        journal.write(|s| s.edit(id, |r, begun| r.close(begun, NetState::Finished)));
        let after = SystemTime::now();
        let record = journal.state().slot(id).unwrap().record.clone();
        let end = record.started + Duration::from_secs_f64(record.time_ms.unwrap() / 1000.0);
        let slack = Duration::from_millis(2);
        assert!(record.started >= before, "начата раньше вызова");
        assert!(end + slack >= closing, "конец по записи раньше настоящего на {:?}", closing.duration_since(end));
        assert!(end <= after + slack, "конец по записи позже настоящего на {:?}", end.duration_since(after));
    }
}
