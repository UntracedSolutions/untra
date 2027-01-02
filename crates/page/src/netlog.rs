//! Журнал сетевых запросов страницы (инструмент MCP `network_requests`): каждый запрос через
//! загрузчик страницы — навигация, подресурсы, `fetch()`, `XMLHttpRequest`, кадры. Пишет
//! обёртка загрузчика вне мира страницы; странице журнал не виден. Она же копит сетевые
//! сообщения консоли кадров ([`crate::net_console`]) до переноса в журнал консоли страницы.

use crate::console::{CONSOLE_LOG_ENTRIES, ConsoleMessage};
use crate::idleness::Idleness;
use crate::loader::{BodyTotals, Cancel, Destination, LoadResult, Reply, Request, RequestSource, Response, ResourceLoader};
use crate::netlog_journal::{Initiator, NetJournal, Track};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Сколько последних запросов держит журнал.
pub const NET_LOG_ENTRIES: usize = 1000;

/// Сколько байт тел ответов и событий `EventSource` держит журнал (`Network.getResponseBody`); сверх — они
/// отбрасываются у старейших записей (запись остаётся).
pub const NET_BODY_BUDGET: usize = 32 * 1024 * 1024;

/// Ответ, как его отдал загрузчик (заголовки — до тела).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetResponse {
    /// Итоговый URL после редиректов (без имени и пароля).
    pub url: String,
    pub status: u16,
    /// Статусная строка (HTTP/2 — пусто).
    pub status_text: String,
    /// Заголовки в порядке ответа.
    pub headers: Vec<(String, String)>,
    /// Тело (распакованное); `None` — потоковый ответ или тело вытеснено ([`NET_BODY_BUDGET`]).
    pub body: Option<Arc<Vec<u8>>>,
}

/// Запись о потоке `EventSource`: кусок тела отдан странице или его событие ушло обработчикам.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetEvent {
    /// [`NetWatch::revision`] его записи: у каждого события своя, по возрастанию.
    pub revision: u64,
    pub at: Instant,
    /// Тип события (`message`, если в потоке его нет); `None` — отдан кусок тела, события — следующими записями.
    pub event: Option<String>,
    /// `lastEventId`.
    pub id: String,
    pub data: String,
    /// Тело (распакованное), отданное странице к этой записи.
    pub received: u64,
}

impl NetEvent {
    fn size(&self) -> usize {
        crate::netlog_journal::FRAME_COST as usize + self.event.as_ref().map_or(0, String::len) + self.id.len() + self.data.len()
    }
}

/// Запрос в журнале.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetEntry {
    /// Номер запроса с 0 по порядку начала (у навигации — 0).
    pub seq: u64,
    /// Заголовки автора запроса (`fetch()`, `XMLHttpRequest`); прочие ставит загрузчик и журналу
    /// не сообщает.
    pub request_headers: Vec<(String, String)>,
    /// Значение `Referer` по политике реферера; `None` — не посылался.
    pub referrer: Option<String>,
    /// Начало запроса: монотонные часы и микросекунды от эпохи Unix.
    pub started: Instant,
    pub wall_time_us: u64,
    /// Момент прихода заголовков ответа (монотонные часы); `None` — ответа нет.
    pub responded: Option<Instant>,
    /// Ответ; у запроса без ответа и у ошибки — `None`.
    pub response: Option<NetResponse>,
    pub method: String,
    /// URL запроса (до редиректов) без имени и пароля.
    pub url: String,
    /// Статус ответа; `None` — ответа ещё нет или ошибка.
    pub status: Option<u16>,
    /// Тип ресурса, как у DevTools: `document`, `stylesheet`, `image`, `script`, `font`, `media`,
    /// `texttrack`, `manifest`, `fetch`, `xhr`, `eventsource`, `ping`, `other`.
    pub resource_type: &'static str,
    /// Запрос `importScripts`: тип у него `other`, как и у предзагрузки, а содержимое — текст.
    pub import_scripts: bool,
    /// Ошибка сети или отказ загрузчика.
    pub failed: Option<String>,
    /// Размер тела ответа (распакованного).
    pub bytes: u64,
    /// Начало запроса — мс от начала журнала (навигации).
    pub start_ms: u64,
    /// Длительность до ответа или ошибки, мс; `None` — запрос идёт.
    pub duration_ms: Option<u64>,
    /// События ответа `EventSource`, все раньше исхода; пишутся, только пока хранятся тела, в том же пределе
    /// ([`NET_BODY_BUDGET`]). В изменениях ([`NetWatch::changes_since`]) — только новые.
    pub events: Vec<Arc<NetEvent>>,
}

/// Журнал запросов страницы: последние [`NET_LOG_ENTRIES`] записей и число идущих.
pub(crate) struct NetLog {
    /// Документ, чьи запросы здесь, — [`crate::Page::document_id`].
    pub(crate) document: u64,
    origin: Instant,
    /// Номер первой записи в `entries` (записи нумеруются с 0 по порядку начала).
    first: u64,
    entries: VecDeque<NetEntry>,
    total: u64,
    pending: usize,
    body_bytes: usize,
    /// Хранить тела ответов ([`NET_BODY_BUDGET`]); выключено — тела не копируются.
    keep_bodies: bool,
    /// Журнал сессии ([`crate::LoadOptions::net_journal`]).
    journal: Option<NetJournal>,
    /// Сетевые сообщения консоли, ещё не перенесённые в журнал консоли (сверх
    /// [`CONSOLE_LOG_ENTRIES`] старейшие уходят).
    console: VecDeque<ConsoleMessage>,
    /// Адрес документа кадра (для сообщений о смешанном содержимом); до создания документа нет.
    page_url: Option<String>,
    /// Загрузчик под обёрткой [`wrap`] — для [`quiet`].
    inner: Option<Arc<dyn ResourceLoader>>,
    /// Число изменений записей (начало, заголовки ответа, исход): [`crate::Page::activity`].
    revision: u64,
    /// `revision` начала, заголовков и исхода каждой записи `entries` (тот же порядок; 0 — не было).
    stamps: VecDeque<[u64; 3]>,
    /// Номер каждой записи `entries` в журнале сессии (тот же порядок).
    records: VecDeque<Option<u64>>,
    /// События ответов `EventSource` по номеру записи; у самих записей `entries` поле пусто, его заполняет снимок.
    events: BTreeMap<u64, VecDeque<Arc<NetEvent>>>,
    /// Границы отрезков страницы по порядку: ожидание и `revision` его исхода ([`NetWatch::changes_fenced`]).
    fences: Vec<(u64, u64)>,
    /// Уведомление о записи журнала ([`NetWatch::set_notify`]).
    notify: Option<Notify>,
    /// Тишина сети главного кадра по запросам загрузчика кадров ([`crate::idleness`]).
    pub(crate) idle: Idleness,
}

pub(crate) type SharedLog = Arc<Mutex<NetLog>>;

impl NetLog {
    pub(crate) fn new(keep_bodies: bool, journal: Option<NetJournal>) -> SharedLog {
        static NEXT_DOCUMENT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Mutex::new(NetLog {
            document: NEXT_DOCUMENT.fetch_add(1, Ordering::Relaxed),
            origin: Instant::now(),
            first: 0,
            entries: VecDeque::new(),
            total: 0,
            pending: 0,
            body_bytes: 0,
            keep_bodies,
            journal,
            console: VecDeque::new(),
            page_url: None,
            inner: None,
            revision: 0,
            stamps: VecDeque::new(),
            records: VecDeque::new(),
            events: BTreeMap::new(),
            fences: Vec::new(),
            notify: None,
            idle: Idleness::default(),
        }))
    }

    /// Начало запроса; `record` — его номер в журнале сессии, `events` — запрос `EventSource`.
    fn start(&mut self, r: &Request, counted: bool, record: Option<u64>, events: bool) -> u64 {
        if counted {
            self.idle.will_send();
        }
        if self.entries.len() >= NET_LOG_ENTRIES {
            if let Some(old) = self.entries.pop_front() {
                let events = self.events.remove(&old.seq).unwrap_or_default();
                self.body_bytes -= body_len(&old) + events.iter().map(|m| m.size()).sum::<usize>();
            }
            self.stamps.pop_front();
            self.records.pop_front();
            self.first += 1;
        }
        let seq = self.total;
        self.entries.push_back(NetEntry {
            seq,
            request_headers: r.headers.clone(),
            referrer: r.referrer.clone(),
            started: Instant::now(),
            wall_time_us: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64),
            responded: None,
            response: None,
            method: r.method.clone(),
            url: without_userinfo(&r.url),
            status: None,
            resource_type: if events { "eventsource" } else { resource_type(r) },
            import_scripts: r.destination == Destination::Script && r.synchronous,
            failed: None,
            bytes: 0,
            start_ms: self.origin.elapsed().as_millis() as u64,
            duration_ms: None,
            events: Vec::new(),
        });
        self.pending += 1;
        self.total += 1;
        self.revision += 1;
        self.stamps.push_back([self.revision, 0, 0]);
        self.records.push_back(record);
        seq
    }

    /// Запись `seq` (если ещё в журнале) с отметкой изменения `stage` ([`HEAD`], [`END`]) — текущей `revision`.
    fn entry(&mut self, seq: u64, stage: usize) -> Option<&mut NetEntry> {
        let i = seq.checked_sub(self.first)? as usize;
        self.stamps.get_mut(i)?[stage] = self.revision;
        self.entries.get_mut(i)
    }

    /// Записи (в порядке начала), изменённые после `from` и до `until` включительно, какими были на `until`; первое —
    /// курсор следующего вызова.
    fn changes(&self, from: u64, until: u64) -> (u64, Vec<NetEntry>) {
        let until = until.min(self.revision);
        let changed = self.entries.iter().zip(&self.stamps).filter_map(|(e, s)| {
            let events = self.events_of(e.seq, from, until);
            let fresh = !events.is_empty() || s.iter().any(|&r| r > from && r <= until);
            fresh.then(|| NetEntry { events, ..as_of(e, s, until) })
        });
        (until.max(from.min(self.revision)), changed.collect())
    }

    /// События записи `seq` после отметки `from` и до `until` включительно.
    fn events_of(&self, seq: u64, from: u64, until: u64) -> Vec<Arc<NetEvent>> {
        let Some(all) = self.events.get(&seq) else { return Vec::new() };
        let upto = |r: u64| all.partition_point(|m| m.revision <= r);
        all.range(upto(from)..upto(until).max(upto(from))).cloned().collect()
    }

    /// Граница перед исходом ожидания `token`.
    pub(crate) fn fence(&mut self, token: u64) {
        self.fences.push((token, self.revision));
    }

    pub(crate) fn release(&mut self, token: u64) {
        self.fences.retain(|f| f.0 != token);
    }

    /// Заголовки ответа пришли (тело — потом).
    fn head(&mut self, seq: u64, r: &Response, body: Option<&[u8]>) {
        let body = body.filter(|_| self.keep_bodies).map(|b| Arc::new(b.to_vec()));
        let added = body.as_ref().map_or(0, |b| b.len());
        self.revision += 1;
        let Some(e) = self.entry(seq, HEAD) else { return };
        e.responded = Some(Instant::now());
        e.response = Some(NetResponse {
            url: without_userinfo(&r.url),
            status: r.status,
            status_text: r.status_text.clone(),
            headers: r.headers.clone(),
            body,
        });
        self.body_bytes += added;
        self.trim();
    }

    /// Бюджет тел: вытесняются тела и события старейших записей.
    fn trim(&mut self) {
        let mut over = self.body_bytes.saturating_sub(NET_BODY_BUDGET);
        for e in self.entries.iter_mut() {
            if over == 0 {
                break;
            }
            let mut freed = e.response.as_mut().and_then(|r| r.body.take()).map_or(0, |b| b.len());
            if let Some(events) = self.events.get_mut(&e.seq) {
                while freed < over && let Some(m) = events.pop_front() {
                    freed += m.size();
                }
            }
            over = over.saturating_sub(freed);
            self.body_bytes -= freed;
        }
    }

    /// Запись о потоке `EventSource` запроса `seq`. У завершённой записи (загрузчик бросил тело) его не бывает: исход уже сообщён.
    fn event(&mut self, seq: u64, m: NetEvent) {
        let entry = seq.checked_sub(self.first).and_then(|i| self.entries.get(i as usize));
        if entry.is_none_or(|e| e.duration_ms.is_some()) {
            return;
        }
        self.revision += 1;
        self.body_bytes += m.size();
        self.events.entry(seq).or_default().push_back(Arc::new(NetEvent { revision: self.revision, ..m }));
        self.trim();
    }

    pub(crate) fn set_keep_bodies(&mut self, on: bool) {
        self.keep_bodies = on;
        if !on {
            for e in self.entries.iter_mut() {
                if let Some(r) = e.response.as_mut() {
                    r.body = None;
                }
            }
            self.events.clear();
            self.body_bytes = 0;
        }
    }

    /// Конец запроса `seq`; ответ — мс конца сети. Без `status` и `failed` исход ждёт ([`Tap::finish`]):
    /// счёт и тишина — уже сейчас, у записи — статус ответа и размер, но не `duration_ms`. `ended` —
    /// ответ такого вызова, когда исход известен.
    fn finish(&mut self, seq: u64, status: Option<u16>, bytes: u64, failed: Option<String>, counted: bool, ended: Option<u64>) -> u64 {
        if ended.is_none() {
            self.pending = self.pending.saturating_sub(1);
            if counted {
                self.idle.finished();
            }
        }
        self.revision += 1;
        let end = ended.unwrap_or_else(|| self.origin.elapsed().as_millis() as u64);
        let waits = status.is_none() && failed.is_none();
        let Some(e) = self.entry(seq, END) else {
            return end;
        };
        e.status = status.or_else(|| e.response.as_ref().filter(|_| waits).map(|r| r.status));
        e.bytes = bytes;
        e.failed = failed;
        e.duration_ms = (!waits).then(|| end.saturating_sub(e.start_ms));
        end
    }

    pub(crate) fn entries(&self) -> Vec<NetEntry> {
        self.changes(0, u64::MAX).1
    }

    pub(crate) fn pending(&self) -> usize {
        self.pending
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Адрес документа кадра: у Chrome `MainResourceUrlForFrame` (без имени и пароля).
    pub(crate) fn set_page_url(&mut self, url: &url::Url) {
        self.page_url = Some(without_userinfo(url));
    }

    fn push_console(&mut self, msg: Option<ConsoleMessage>) {
        let Some(msg) = msg else { return };
        if self.console.len() >= CONSOLE_LOG_ENTRIES {
            self.console.pop_front();
        }
        self.console.push_back(msg);
    }

    /// Сетевые сообщения консоли с прошлого вызова.
    pub(crate) fn take_console(&mut self) -> Vec<ConsoleMessage> {
        self.console.drain(..).collect()
    }
}

/// Места отметок заголовков и исхода в [`NetLog::stamps`].
const HEAD: usize = 1;
const END: usize = 2;

/// Запись `e`, какой она была на отметке `until`; без событий.
fn as_of(e: &NetEntry, stamps: &[u64; 3], until: u64) -> NetEntry {
    let mut e = e.clone();
    if stamps[HEAD] > until {
        (e.responded, e.response) = (None, None);
    }
    if stamps[END] > until {
        (e.status, e.failed, e.bytes, e.duration_ms) = (None, None, 0, None);
    }
    e
}

/// Байты тела записи.
fn body_len(e: &NetEntry) -> usize {
    e.response.as_ref().and_then(|r| r.body.as_ref()).map_or(0, |b| b.len())
}

pub(crate) fn lock(log: &SharedLog) -> std::sync::MutexGuard<'_, NetLog> {
    log.lock().unwrap_or_else(|e| e.into_inner())
}

/// Уведомление о записи журнала: зовётся на потоке, который писал, после снятия замка журнала.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Запись в журнал под замком, затем уведомление ([`NetWatch::set_notify`]) без замка.
fn write<R>(log: &SharedLog, f: impl FnOnce(&mut NetLog) -> R) -> R {
    let (r, notify) = {
        let mut log = lock(log);
        let r = f(&mut log);
        (r, log.notify.clone())
    };
    if let Some(notify) = notify {
        notify();
    }
    r
}

/// Запись о потоке `EventSource` запроса `seq` ([`NetEvent`]); тела не хранятся — читать её некому.
pub(crate) fn event(log: &SharedLog, seq: u64, event: Option<&str>, id: &str, data: &str, received: u64) {
    if lock(log).keep_bodies {
        let m = NetEvent { revision: 0, at: Instant::now(), event: event.map(Into::into), id: id.into(), data: data.into(), received };
        write(log, |log| log.event(seq, m));
    }
}

/// Журнал запросов страницы с любого потока (`Send + Sync`, клон — тот же журнал): записи пишет
/// поток загрузчика по ответу, поэтому они видны, пока поток страницы занят. Курсор —
/// [`NetWatch::revision`]: число изменений записей (начало, заголовки ответа, исход), как у
/// [`crate::Page::activity`].
#[derive(Clone)]
pub struct NetWatch(SharedLog);

impl NetWatch {
    pub(crate) fn of(log: &SharedLog) -> NetWatch {
        NetWatch(log.clone())
    }

    /// Число изменений записей журнала с его создания.
    pub fn revision(&self) -> u64 {
        lock(&self.0).revision
    }

    /// Документ журнала — [`crate::Page::document_id`].
    pub fn document(&self) -> u64 {
        lock(&self.0).document
    }

    /// Записи (в порядке начала), изменённые после `revision`: новые и те, чьи ответ или исход
    /// пришли позже, в том числе у запросов, начатых раньше. Вытесненные ([`NET_LOG_ENTRIES`]) — нет.
    pub fn entries_since(&self, revision: u64) -> Vec<NetEntry> {
        self.changes_since(revision).1
    }

    /// [`NetWatch::entries_since`] и текущая [`NetWatch::revision`] одним снимком — курсор
    /// следующего вызова: изменение между ними не теряется и не повторяется.
    pub fn changes_since(&self, revision: u64) -> (u64, Vec<NetEntry>) {
        self.changes_until(revision, u64::MAX)
    }

    /// [`NetWatch::changes_since`] до отметки `until` включительно: записи — какими были на ней.
    pub fn changes_until(&self, revision: u64, until: u64) -> (u64, Vec<NetEntry>) {
        lock(&self.0).changes(revision, until)
    }

    /// [`NetWatch::changes_until`] до первой границы отрезка ([`crate::Page::take_turn`]), чей ответ не отправлен.
    pub fn changes_fenced(&self, revision: u64) -> (u64, Vec<NetEntry>) {
        let log = lock(&self.0);
        log.changes(revision, log.fences.first().map_or(u64::MAX, |f| f.1))
    }

    /// Номер записи `seq` в журнале сессии ([`crate::NetJournal`]) — первого звена её цепочки; `None` —
    /// журнала сессии нет или запись вытеснена.
    pub fn record_id(&self, seq: u64) -> Option<u64> {
        let log = lock(&self.0);
        log.records.get(usize::try_from(seq.checked_sub(log.first)?).ok()?).copied().flatten()
    }

    /// Уведомление о каждой записи журнала (начало, заголовки ответа, исход или отказ): зовётся
    /// на писавшем потоке (страницы или загрузчика) после снятия замка журнала; `None` — снять.
    /// Одно на журнал: новое заменяет прежнее.
    pub fn set_notify(&self, notify: Option<Notify>) {
        lock(&self.0).notify = notify;
    }
}

impl std::fmt::Debug for NetWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetWatch").field("revision", &self.revision()).finish()
    }
}

/// Загрузчик, отдающий получателю журнал каждой страницы, созданный поверх него
/// ([`crate::LoadOptions::with_net_watch`]); запросы передаёт дальше как есть.
pub(crate) struct Watched {
    inner: Arc<dyn ResourceLoader>,
    on_create: Arc<dyn Fn(NetWatch) + Send + Sync>,
}

pub(crate) fn watched(inner: Arc<dyn ResourceLoader>, on_create: Arc<dyn Fn(NetWatch) + Send + Sync>) -> Arc<dyn ResourceLoader> {
    Arc::new(Watched { inner, on_create })
}

impl ResourceLoader for Watched {
    fn start(&self, request: Request, reply: Reply) {
        self.inner.start(request, reply);
    }

    fn websocket(
        &self,
        request: untra_dom::WebSocketRequest,
        events: untra_dom::WebSocketEvents,
    ) -> untra_dom::WebSocketCommands {
        self.inner.websocket(request, events)
    }

    fn net_watch(&self, watch: &NetWatch) {
        self.inner.net_watch(watch);
        (self.on_create)(watch.clone());
    }

    fn gave_up(&self) -> bool {
        self.inner.gave_up()
    }
}

/// URL без имени и пароля (журнал читает агент; учётные данные в него не попадают).
pub(crate) fn without_userinfo(url: &url::Url) -> String {
    untra_url::without_userinfo(url.as_str()).into_owned()
}

pub(crate) fn resource_type(r: &Request) -> &'static str {
    match r.destination {
        Destination::Document | Destination::Iframe | Destination::Frame => "document",
        // Скрипт воркера — тип ресурса `Script` (Blink `WorkerClassicScriptLoader`); сверка эталоном CDP — долг.
        // `importScripts` — `kRaw` с контекстом `script`, а не `kScript`: прочее (съёмка Chrome 157).
        Destination::Script if r.synchronous => "other",
        Destination::Script | Destination::Worker => "script",
        Destination::Style => "stylesheet",
        Destination::Image => "image",
        // Blink `InspectorPageAgent::ToResourceType`: `kLinkPrefetch` — прочее.
        Destination::Font => "font",
        Destination::Track => "texttrack",
        Destination::Audio | Destination::Video => "media",
        // Иконка — ресурс `kRaw` (`MultiResolutionImageResourceFetcher`) — тоже прочее;
        // манифест — `kManifest` → `Manifest` (`inspector_page_agent.cc:476-477`).
        Destination::Prefetch | Destination::Favicon => "other",
        Destination::Manifest => "manifest",
        Destination::Empty => match r.source {
            RequestSource::Fetch => "fetch",
            RequestSource::Xhr => "xhr",
            RequestSource::Beacon => "ping",
        },
    }
}

/// Загрузчик, который пишет журнал и передаёт запрос дальше.
pub(crate) struct Logged {
    inner: Arc<dyn ResourceLoader>,
    log: SharedLog,
    /// Сетевые сообщения консоли кадра ([`crate::net_console`]) по исходу запросов.
    console: bool,
}

/// Загрузчик кадров страницы поверх `inner`: журнал и сетевые сообщения консоли.
pub(crate) fn wrap(inner: Arc<dyn ResourceLoader>, log: &SharedLog) -> Arc<dyn ResourceLoader> {
    lock(log).inner = Some(inner.clone());
    // Журнал виден до первого запроса через обёртку (у навигации — до запроса документа).
    inner.net_watch(&NetWatch::of(log));
    Arc::new(Logged { inner, log: log.clone(), console: true })
}

/// Загрузчик того же журнала без сообщений консоли — для запросов, которые у Chrome идут не
/// через `ResourceFetcher` кадра: воркеры (`ResourceLoadObserverForWorker` консоли не пишет,
/// главный скрипт выделенного воркера берёт браузер — PlzDedicatedWorker) и запросы самого
/// браузера (`TemplateURLFetcher` описания поиска). `None` — у журнала нет загрузчика.
pub(crate) fn quiet(log: &SharedLog) -> Option<Arc<dyn ResourceLoader>> {
    let inner = lock(log).inner.clone()?;
    Some(Arc::new(Logged { inner, log: log.clone(), console: false }))
}

/// Страница закрыта: её идущие запросы в журнале сессии отменены.
pub(crate) fn leave(log: &SharedLog) {
    let log = lock(log);
    let Some(journal) = log.journal.clone() else { return };
    let chains = log.records.iter().flatten().copied().collect();
    drop(log);
    journal.leave(&chains);
}

/// Ведётся ли журнал сессии.
pub(crate) fn journaled(log: &SharedLog) -> bool {
    lock(log).journal.is_some()
}

/// Ведётся ли журнал сессии, чей владелец читает консоль ([`NetJournal::with_console`]).
pub(crate) fn console_journaled(log: &SharedLog) -> bool {
    lock(log).journal.as_ref().is_some_and(NetJournal::console)
}

impl Logged {
    fn journal(&self) -> (Option<NetJournal>, u64) {
        let log = lock(&self.log);
        (log.journal.clone(), log.document)
    }
}

impl ResourceLoader for Logged {
    fn start(&self, request: Request, reply: Reply) {
        // Счёт тишины сети — запросы `ResourceFetcher` кадра: не воркеры и не браузер (`quiet`), не навигации
        // (их ведёт браузер, `NavigationURLLoader`).
        let counted = self.console && !matches!(request.destination, Destination::Document | Destination::Iframe | Destination::Frame);
        let (journal, document) = self.journal();
        let track = journal.map(|j| Box::new(j.begin(&request, document, reply.origin(), reply.is_keepalive())));
        let id = track.as_ref().map(|t| t.id());
        let seq = write(&self.log, |log| log.start(&request, counted, id, reply.has_events()));
        let tap = Tap {
            log: self.log.clone(),
            seq,
            done: false,
            track,
            cancel: None,
            counted,
            ended: None,
            console: self.console.then(|| (without_userinfo(&request.url), crate::net_console::context_name(&request))),
        };
        self.inner.start(request, reply.with_tap(tap));
    }

    fn gave_up(&self) -> bool {
        self.inner.gave_up()
    }

    fn websocket(
        &self,
        request: untra_dom::WebSocketRequest,
        events: untra_dom::WebSocketEvents,
    ) -> untra_dom::WebSocketCommands {
        let (Some(journal), document) = self.journal() else { return self.inner.websocket(request, events) };
        let socket = journal.socket(&request, document, crate::netlog_origin::of_thread(), Initiator { kind: "script", ..Initiator::default() });
        let commands = socket.during(|| self.inner.websocket(request, events));
        Box::new(move |c| {
            socket.sent(&c);
            commands(c);
        })
    }
}

/// Исход одного запроса для журнала: ответ — [`Tap::record`], отброшенный загрузчиком
/// `Reply` — ошибка при сбросе.
pub(crate) struct Tap {
    log: SharedLog,
    seq: u64,
    done: bool,
    /// Запись журнала сессии; `None` — журнала нет.
    track: Option<Box<Track>>,
    /// Отмена запроса страницей: различает отмену и отказ загрузчика.
    cancel: Option<Cancel>,
    /// Запрос в счёте тишины сети ([`NetLog::idle`]).
    counted: bool,
    /// Сеть кончилась, исход ждёт чтения тела: мс её конца ([`Tap::finish`]).
    ended: Option<u64>,
    /// URL запроса (без имени и пароля) и слово типа ресурса для сообщения о смешанном
    /// содержимом, если запрос пишет сетевые сообщения консоли.
    console: Option<(String, &'static str)>,
}

impl Tap {
    pub(crate) fn record(mut self, result: &LoadResult) {
        match result {
            Ok(r) => {
                self.received(r);
                self.finish(Some(r.status), r.body.len() as u64, None)
            }
            Err(e) => {
                self.end_track(Some(&e.0));
                self.finish(None, 0, Some(e.0.clone()))
            }
        }
    }

    /// Ответ целиком, без исхода.
    pub(crate) fn received(&mut self, r: &Response) {
        self.begin_body(r);
        self.end_track(None);
        self.response(r, Some(&r.body));
    }

    /// Журнал и номер записи.
    pub(crate) fn entry(&self) -> (SharedLog, u64) {
        (self.log.clone(), self.seq)
    }

    /// Исход тела: статус ответа или ошибка.
    pub(crate) fn outcome(&mut self, outcome: Result<u16, String>, size: u64) {
        match outcome {
            Ok(status) => self.finish(Some(status), size, None),
            Err(e) => self.finish(None, size, Some(e)),
        }
    }

    /// Заголовки потокового ответа (тело — кусками, в журнал не попадает).
    pub(crate) fn head(&mut self, r: &Response) {
        self.begin_body(r);
        self.response(r, None);
    }

    /// Заголовки и первые байты ответа — в журнал сессии: он видит их раньше страницы, ждущей ответ целиком.
    pub(crate) fn begin_body(&mut self, r: &Response) {
        if let Some(t) = &mut self.track {
            t.whole(r);
        }
    }

    pub(crate) fn data(&mut self, bytes: &[u8]) {
        if let Some(t) = &mut self.track {
            t.data(bytes);
        }
    }

    pub(crate) fn measured(&mut self, totals: BodyTotals) {
        if let Some(t) = &mut self.track {
            t.measured(totals);
        }
    }

    pub(crate) fn end_track(&mut self, error: Option<&str>) {
        let cancelled = self.cancel.as_ref().is_some_and(Cancel::is_cancelled);
        if let Some(t) = self.track.take() {
            t.end(error, cancelled);
        }
    }

    pub(crate) fn probe(&self) -> Option<crate::NetProbe> {
        self.track.as_ref().map(|t| t.probe().clone())
    }

    pub(crate) fn set_cancel(&mut self, cancel: Option<Cancel>) {
        self.cancel = cancel;
    }

    /// Заголовки ответа: журнал, затем консоль (Blink: инспектор получает ответ раньше консоли).
    fn response(&self, r: &Response, body: Option<&[u8]>) {
        write(&self.log, |log| {
            log.head(self.seq, r, body);
            if self.console.is_some() {
                let msg = crate::net_console::response_received(r.status, &r.status_text, without_userinfo(&r.url), self.seq);
                log.push_console(msg);
            }
        })
    }

    /// Исход потокового ответа: статус, размер тела, ошибка. Ни статуса, ни ошибки — сеть кончилась, а
    /// исход ждёт чтения тела: его даёт следующий вызов, со временем конца сети и без счёта.
    pub(crate) fn finish(&mut self, status: Option<u16>, size: u64, error: Option<String>) {
        self.done = status.is_some() || error.is_some();
        let console = self.console.take_if(|_| self.done);
        write(&self.log, |log| {
            let msg = match (&error, console) {
                (Some(e), Some((url, context))) => log
                    .page_url
                    .as_deref()
                    .and_then(|page| crate::net_console::mixed_content_blocked(e, page, context))
                    .or_else(|| crate::net_console::did_fail_loading(e, url, self.seq)),
                _ => None,
            };
            self.ended = Some(log.finish(self.seq, status, size, error, self.counted, self.ended));
            log.push_console(msg);
        })
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        if let Some(t) = self.track.take() {
            t.abandon(self.cancel.as_ref().is_some_and(Cancel::is_cancelled));
        }
        if !self.done && self.ended.is_none() {
            write(&self.log, |log| log.finish(self.seq, None, 0, Some("loader dropped the request".into()), self.counted, None));
        }
    }
}
