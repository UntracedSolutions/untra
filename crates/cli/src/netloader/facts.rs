//! Сетевые сведения запросов вкладки, которых нет в журнале страницы (`NetEntry`): тело запроса, шаги редиректов,
//! соединение, протокол, тайминги, объёмы, тело потокового ответа. Пишут загрузчик и брокер, читает `cdpnet.rs`.
//! Только при включённом `Network`; выключено — ничего не копируется.
//!
//! Общего номера у запроса журнала и запроса сети нет. С журналом запись сводится по адресу, методу и порядку начала
//! ([`NetFacts::bind`]), с сетью — по самому запросу ([`Mark`]): пауза `Fetch` отпускает одинаковые запросы в любом порядке.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use untra_net::{Observer, Received, Redirect, Transfer};
use untra_page::{Destination, NetEntry, Request, RequestMode};
use untra_profile::agent::AgentOverride;

/// Записей не больше, чем в журнале страницы (`NET_LOG_ENTRIES`).
const MAX_FACTS: usize = 1000;
/// Пределы Chrome на буферы агента (`inspector_network_agent.cc:132-136`): всего и на один ресурс.
const MAX_TOTAL_BYTES: usize = 200 * 1000 * 1000;
const MAX_RESOURCE_BYTES: usize = 20 * 1000 * 1000;
/// Начало тела, по которому решает ORB ([`Facts::blocked`]).
const SNIFFED_BYTES: usize = 1024;
/// Больше этого место под идущее тело вперёд не берётся.
const PIECE_BYTES: usize = 64 * 1024;

/// Тело запроса.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum PostData {
    /// Тела нет; у навигации — и пустое (съёмка 157).
    #[default]
    None,
    /// Тело было, но не хранится: больше предела или вытеснено.
    Dropped,
    Bytes(Arc<Vec<u8>>),
}

/// Ответ сети.
#[derive(Clone, Debug)]
pub(crate) struct Answer {
    pub version: String,
    pub from_cache: bool,
    pub redirects: Vec<Redirect>,
    pub transfer: Transfer,
    /// Размер головы ответа ([`head_size`]); `None` — сеть его не знает (HTTP/2).
    pub head_bytes: Option<u64>,
}

/// Размер головы ответа HTTP/1.x (`HttpStreamParser`: прочитанное без начала тела): строка статуса и поля в записи `имя: значение`.
/// Сеть считает прочитанное из сокета (`read`) — вместе с началом тела, если оно пришло с головой.
pub(crate) fn head_size(version: &str, status_text: &str, headers: &[(String, String)], read: Option<u64>) -> Option<u64> {
    let line = version.len() + " 200 ".len() + status_text.len() + 2;
    let fields: usize = headers.iter().map(|(n, v)| n.len() + v.len() + 4).sum();
    read.filter(|_| version.starts_with("HTTP/1.")).map(|r| r.min((line + fields + 2) as u64))
}

/// Звено запроса на проводе ([`untra_net::Observer`]): источник `Network.*ExtraInfo`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Wire {
    pub url: String,
    /// Заголовки, ушедшие в соединение; пусто — звено до сети не дошло (кэш, отказ).
    pub sent: Vec<(String, String)>,
    pub reply: Option<WireReply>,
}

#[derive(Clone, Debug)]
pub(crate) struct WireReply {
    pub status: u16,
    pub status_text: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub from_cache: bool,
    pub transfer: Transfer,
}

/// Сведения об одном запросе журнала.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    pub post: PostData,
    pub answer: Option<Arc<Answer>>,
    /// Байты, прочитанные к концу тела; `None` — не кончилось или сеть их не знает.
    pub received: Option<u64>,
    /// Главный скрипт выделенного воркера (его запрашивает браузер, режим `same-origin`): Chrome считает у него только голову
    /// ответа. Зависимости графа модулей — то же назначение, но обычные запросы Blink.
    pub worker_script: bool,
    /// Политика запроса не разрешает `sec-ch-ua*` (воркер): на проводе их нет, нет и в событии.
    pub no_hints: bool,
    /// `initialPriority` события; пусто — не известен: у картинки Chrome ставит `Medium` или `Low` по очереди и вёрстке.
    pub priority: &'static str,
    /// Документ окна или кадра.
    pub document: bool,
    /// `Origin`, поставленный до сети ([`shown_origin`]).
    pub origin: Option<String>,
    /// Ответ непрозрачный (`no-cors` чужого источника).
    pub opaque: bool,
    /// Тело потокового ответа целиком, после распаковки.
    pub body: Option<Arc<Vec<u8>>>,
    /// Начало тела непрозрачного ответа.
    pub(crate) start: Vec<u8>,
    /// Тела записи вытеснены пределом: больше они не копятся (`ResourceData::IsContentEvicted`).
    pub evicted: bool,
    pub arrived: Arrived,
    pub wire: Arc<Vec<Wire>>,
    /// Команда `setUserAgentOverride`, с которой запрос ушёл.
    pub agent: Option<Arc<AgentOverride>>,
}

/// Тело ответа, пришедшее к этому моменту, — для `Network.dataReceived`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Arrived {
    /// Распакованные байты.
    pub decoded: u64,
    /// Байты сети.
    pub encoded: u64,
    pub at: Option<Instant>,
}

/// Приметы запроса, пока он жив: место в памяти строк метода и адреса. `Request` от страницы до сети только перемещают, строки
/// при этом остаются на месте; `Fetch.continueRequest` может заменить одну из них или обе.
#[derive(Clone, Copy)]
struct Mark {
    method: usize,
    url: usize,
}

impl Mark {
    fn of(r: &Request) -> Mark {
        Mark { method: r.method.as_ptr() as usize, url: r.url.as_str().as_ptr() as usize }
    }
}

/// Метод после редиректа `status`, если он сменился: вместе с ним запрос теряет тело (`ComputeMethodForRedirect`,
/// `net/url_request/redirect_info.cc`; `RedirectUtil::UpdateHttpRequest`, `redirect_util.cc:44`).
pub(crate) fn redirect_method(method: &str, status: u16) -> Option<&'static str> {
    let get = match status {
        303 => !matches!(method, "GET" | "HEAD"),
        301 | 302 => method == "POST",
        _ => false,
    };
    get.then_some("GET")
}

/// `Origin`, который Chrome показывает в самом `requestWillBeSent`: его ставят blink у ресурсов документа в режиме CORS и браузер
/// у навигации с телом. У `fetch()`, XHR, манифеста и медиа его ставит сеть, и он виден только в `ExtraInfo` (съёмка 157).
fn shown_origin(r: &Request) -> Option<String> {
    use Destination::{Audio, Empty, Manifest, Video};
    match r.mode {
        // Без `Referer` по политике происхождение скрыто (Fetch, «append a request `Origin` header»).
        RequestMode::Navigate if !matches!(r.method.as_str(), "GET" | "HEAD") => {
            r.initiator.as_ref().map(|o| if r.referrer.is_some() { o.clone() } else { "null".into() })
        }
        RequestMode::Cors if !matches!(r.destination, Empty | Manifest | Audio | Video) => r.initiator.clone(),
        _ => None,
    }
}

/// Событие запроса может ждать сведений о нём ([`NetFacts::in_flight`]).
pub(crate) fn awaited(r: &Request) -> bool {
    told(&r.method, r.url.as_str())
}

/// Сведения о запросе нужны его событию: тело; у сетевого — `initialPriority`, `Origin`, скрипт воркера и команда
/// `setUserAgentOverride`, с которой он ушёл.
fn told(method: &str, url: &str) -> bool {
    !matches!(method, "GET" | "HEAD") || url.starts_with("http")
}

struct Record {
    id: u64,
    mark: Mark,
    url: String,
    method: String,
    at: Instant,
    /// Запрос дошёл до сети.
    begun: bool,
    /// `loaderId` и номер записи журнала.
    bound: Option<(String, u64)>,
    facts: Facts,
    /// Идущее тело ответа — кусками: рост одного буфера держал бы вдвое больше учтённого.
    coming: Vec<Vec<u8>>,
}

/// Что сессия застала при `Network.enable`: `loaderId` и число записей журнала. `None` — команда ещё идёт.
pub(crate) type Before = Option<(String, u64)>;

#[derive(Default)]
struct Log {
    next: u64,
    /// Байты тел запросов и ответов, вместе с идущими.
    held: usize,
    records: VecDeque<Record>,
    /// Записи с телами в порядке первого байта — порядок вытеснения (`request_ids_deque_`, `network_resources_data.cc`).
    order: VecDeque<u64>,
}

#[derive(Default)]
pub(crate) struct NetFacts {
    on: AtomicBool,
    /// Отладчик видит сокеты страницы процесса движка ([`crate::cdpws::Effective::sockets`]).
    sockets: AtomicBool,
    /// Записи делает загрузчик страницы ([`NetFacts::asked`]) сразу за журналом: запрос с телом без записи ещё в пути.
    asks: AtomicBool,
    /// `maxPostDataSize` команды `Network.enable`; 0 — без предела.
    max_post: AtomicUsize,
    /// Будильник рассылки сети: пришла часть тела.
    bell: OnceLock<SyncSender<()>>,
    log: Mutex<Log>,
    /// Последняя команда `setUserAgentOverride` цели. Страница могла её ещё не получить.
    agent: Mutex<Option<Arc<AgentOverride>>>,
    /// Сессии цели, у которых `Network` включён.
    holders: Mutex<BTreeMap<String, Before>>,
}

impl Facts {
    /// Ответ `e` заперт ORB: тело до страницы не дошло, и Chrome показывает его пустым (съёмка 157).
    pub(crate) fn blocked(&self, e: &NetEntry) -> bool {
        self.opaque && e.response.as_ref().is_some_and(|r| !untra_web::orb::allows(r.status, &r.headers, &self.start))
    }

    /// Пришедшее тело, как его считает Chrome (съёмка 157): из кэша, у документа и скрипта воркера байтов сети нет. `None` — загрузчик
    /// ответа не видел.
    pub(crate) fn arrived(&self) -> Option<Arrived> {
        let a = self.answer.as_ref()?;
        Some(if a.from_cache || self.worker_script || self.document { Arrived { encoded: 0, ..self.arrived } } else { self.arrived })
    }
}

fn len(p: &PostData) -> usize {
    if let PostData::Bytes(b) = p { b.len() } else { 0 }
}

impl Record {
    /// Байты тел, которые держит запись (`ResourceData::ContentSize`).
    fn held(&self) -> usize {
        len(&self.facts.post) + self.facts.body.as_ref().map_or(0, |b| b.len()) + self.coming.iter().map(Vec::len).sum::<usize>()
    }

    /// Тела уходят, новых не будет (`ResourceData::EvictContent`); сколько байт освобождено.
    fn evict(&mut self) -> usize {
        let held = self.held();
        if self.facts.post != PostData::None {
            self.facts.post = PostData::Dropped;
        }
        self.facts.body = None;
        self.facts.evicted = true;
        self.coming = Vec::new();
        held
    }
}

impl Log {
    fn push(&mut self, r: &Request, begun: bool) -> u64 {
        let post = r.body.as_deref().filter(|b| !b.is_empty() || r.mode != RequestMode::Navigate);
        self.next += 1;
        let id = self.next;
        let url = untra_url::without_userinfo(r.url.as_str()).into_owned();
        self.records.push_back(Record { id, mark: Mark::of(r), url, method: r.method.clone(), at: Instant::now(), begun, bound: None, coming: Vec::new(), facts: Facts { priority: if r.destination == Destination::Image { "" } else { crate::cdpfetch::priority(r) }, worker_script: r.destination == Destination::Worker && r.mode == RequestMode::SameOrigin, no_hints: r.client_hints.as_ref().is_some_and(|h| !h.allow.iter().any(|a| a.name == "sec-ch-ua")), document: matches!(r.destination, Destination::Document | Destination::Iframe | Destination::Frame), origin: shown_origin(r), agent: r.agent.clone(), ..Facts::default() } });
        if self.records.len() > MAX_FACTS
            && let Some(old) = self.records.pop_front()
        {
            self.held -= old.held();
            self.order.retain(|&x| x != old.id);
        }
        if let Some(b) = post {
            let fits = self.admit(id, b.len());
            if let Some(f) = self.facts(id) {
                f.post = if fits { PostData::Bytes(Arc::new(b.to_vec())) } else { PostData::Dropped };
            }
        }
        id
    }

    /// Место под `size` байт тела записи `id` — до того, как они скопированы (`PrepareToAddResourceData`): сверх предела на
    /// ресурс уходит она сама, сверх общего — записи, чьи тела начались раньше.
    fn admit(&mut self, id: u64, size: usize) -> bool {
        let Some(r) = self.records.iter_mut().rev().find(|r| r.id == id) else { return false };
        if r.facts.evicted {
            return false;
        }
        let held = r.held();
        if held + size > MAX_RESOURCE_BYTES {
            self.held -= r.evict();
            return false;
        }
        while self.held + size > MAX_TOTAL_BYTES {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(r) = self.records.iter_mut().find(|r| r.id == old) {
                self.held -= r.evict();
            }
            if old == id {
                return false;
            }
        }
        if held == 0 && size > 0 && !self.order.contains(&id) {
            self.order.push_back(id);
        }
        self.held += size;
        true
    }

    /// Кусок идущего тела ответа.
    fn add(&mut self, id: u64, bytes: &[u8]) {
        if !self.admit(id, bytes.len()) {
            return;
        }
        let Some(r) = self.records.iter_mut().rev().find(|r| r.id == id) else { return };
        match r.coming.last_mut().filter(|p| p.capacity() - p.len() >= bytes.len()) {
            Some(p) => p.extend_from_slice(bytes),
            None => {
                let total: usize = r.coming.iter().map(Vec::len).sum();
                let mut p = Vec::with_capacity(bytes.len().max(total.min(PIECE_BYTES)));
                p.extend_from_slice(bytes);
                r.coming.push(p);
            }
        }
    }

    /// Тело кончилось: `whole` — целиком, иначе отказом или отменой, и пришедшая часть не нужна.
    fn close(&mut self, id: u64, whole: bool) {
        let Some(r) = self.records.iter_mut().rev().find(|r| r.id == id) else { return };
        let coming = std::mem::take(&mut r.coming);
        if whole {
            r.facts.body = (!r.facts.evicted).then(|| Arc::new(coming.concat()));
        } else {
            self.held -= coming.iter().map(Vec::len).sum::<usize>();
        }
    }

    fn facts(&mut self, id: u64) -> Option<&mut Facts> {
        self.records.iter_mut().rev().find(|r| r.id == id).map(|r| &mut r.facts)
    }
}

impl NetFacts {
    fn log(&self) -> MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Правка сведений записи `id`; тела меняет только [`Log`].
    fn set(&self, id: u64, f: impl FnOnce(&mut Facts)) {
        if let Some(x) = self.log().facts(id) {
            f(x);
        }
    }

    /// [`NetFacts::set`] для тестов других модулей.
    #[cfg(test)]
    pub(crate) fn amend(&self, id: u64, f: impl FnOnce(&mut Facts)) {
        self.set(id, f);
    }

    /// Сессии с включённым `Network`. Пока замок взят, включённость цели не меняется.
    pub(crate) fn holders(&self) -> MutexGuard<'_, BTreeMap<String, Before>> {
        self.holders.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Номер последней записи — для [`NetFacts::committed`].
    pub(crate) fn last(&self) -> u64 {
        self.log().next
    }

    /// Документ `loader` заменил прежний: тела запросов других документов, начатых до навигации (`last`), больше не нужны
    /// (`InspectorNetworkAgent::DidCommitLoad` → `NetworkResourcesData::Clear`).
    pub(crate) fn committed(&self, loader: &str, last: u64) {
        let mut log = self.log();
        let mut freed = 0;
        for r in log.records.iter_mut().filter(|r| r.bound.as_ref().map_or(r.id <= last, |(l, _)| l != loader)) {
            freed += r.evict();
        }
        log.held -= freed;
    }

    /// Страница на потоке цели: сведения пишет её загрузчик ([`NetFacts::asked`]), каждая часть тела будит `bell`.
    pub(crate) fn ring(&self, bell: SyncSender<()>) {
        self.asks.store(true, SeqCst);
        let _ = self.bell.set(bell);
    }

    /// Пришедшая часть тела идущего запроса `seq` загрузки `loader`. Непрозрачный ответ — после конца: его ещё может задержать ORB.
    pub(crate) fn arrived(&self, loader: &str, seq: u64) -> Option<Arrived> {
        let log = self.log();
        let r = log.records.iter().find(|r| r.bound.as_ref().is_some_and(|(l, s)| *s == seq && l == loader))?;
        r.facts.arrived().filter(|_| !r.facts.opaque)
    }

    /// `Network.enable`.
    pub(crate) fn enable(&self, max_post: usize) {
        self.max_post.store(max_post, SeqCst);
        self.on.store(true, SeqCst);
    }

    /// `Network.disable`: сведения забываются. Номера не повторяются: запрос, начатый до него, ещё пишет по своему ([`Track`]).
    pub(crate) fn disable(&self) {
        self.on.store(false, SeqCst);
        let mut log = self.log();
        *log = Log { next: log.next, ..Log::default() };
    }

    /// Страница в процессе движка: её запрос доходит сюда кадром `FETCH`. Кадр потока воркера может отстать от журнала,
    /// прочитанного на потоке страницы ([`NetFacts::in_flight`]).
    #[cfg(unix)]
    pub(crate) fn remote(&self) {
        self.asks.store(true, SeqCst);
    }

    /// Сокеты страницы процесса движка отладчику видны или нет: по этому брокер отдаёт движку заголовки рукопожатий.
    #[cfg(unix)]
    pub(crate) fn show_sockets(&self, on: bool) {
        self.sockets.store(on, SeqCst);
    }

    #[cfg(unix)]
    pub(crate) fn shows_sockets(&self) -> bool {
        self.sockets.load(SeqCst)
    }

    /// Команда отдаётся странице: зовётся до неё.
    pub(crate) fn set_agent(&self, agent: Option<Arc<AgentOverride>>) {
        *self.agent.lock().unwrap_or_else(|e| e.into_inner()) = agent;
    }

    pub(crate) fn agent(&self) -> Option<Arc<AgentOverride>> {
        self.agent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Страница начала запрос; до сети он ещё не дошёл (перехват `Fetch`, кэш).
    pub(crate) fn asked(&self, r: &Request) {
        self.asks.store(true, SeqCst);
        if self.on.load(SeqCst) {
            self.log().push(r, false);
        }
    }

    /// Запрос дошёл до сети; номер — для [`Track`].
    fn begin(&self, r: &Request) -> Option<u64> {
        if !self.on.load(SeqCst) {
            return None;
        }
        let mut log = self.log();
        // Последняя с той же приметой: у прежней запроса уже нет, раз его память занял этот.
        let mark = Mark::of(r);
        let by = |f: fn(&Mark) -> usize| log.records.iter().rposition(|x| !x.begun && f(&x.mark) == f(&mark));
        let method = by(|m| m.method).filter(|&i| log.records[i].method == r.method);
        let found = method.or_else(|| by(|m| m.url));
        if let Some(r) = found.and_then(|i| log.records.get_mut(i)) {
            r.begun = true;
            return Some(r.id);
        }
        Some(log.push(r, true))
    }

    /// Сведения о записи журнала загрузки `loader`. Первый вызов сводит их: самая ранняя свободная запись с тем же
    /// адресом и методом, начатая не раньше записи журнала.
    pub(crate) fn bind(&self, loader: &str, e: &NetEntry) -> Option<Facts> {
        let mut log = self.log();
        let mine = |r: &Record| r.bound.as_ref().is_some_and(|(l, s)| *s == e.seq && l == loader);
        if let Some(r) = log.records.iter().find(|r| mine(r)) {
            return Some(r.facts.clone());
        }
        let r = log.records.iter_mut().find(|r| r.bound.is_none() && r.at >= e.started && r.url == e.url && r.method == e.method)?;
        r.bound = Some((loader.to_string(), e.seq));
        Some(r.facts.clone())
    }

    /// Сведения о запросе `id` (`requestId` событий, [`crate::cdpnet::id_of`]), уже сведённые [`NetFacts::bind`].
    pub(crate) fn of(&self, id: &str) -> Option<Facts> {
        let log = self.log();
        let r = log.records.iter().find(|r| r.bound.as_ref().is_some_and(|(l, s)| crate::cdpnet::seq_of(id, l, true) == Some(*s)))?;
        Some(r.facts.clone())
    }

    /// Тело ответа `seq` загрузки `loader`, снятое загрузчиком; идущее не отдаётся.
    pub(crate) fn body(&self, loader: &str, seq: u64) -> Option<Arc<Vec<u8>>> {
        let log = self.log();
        let r = log.records.iter().find(|r| r.bound.as_ref().is_some_and(|(l, s)| *s == seq && l == loader))?;
        r.facts.body.clone()
    }

    /// Тела запроса `seq` загрузки `loader` вытеснены пределом.
    pub(crate) fn evicted(&self, loader: &str, seq: u64) -> bool {
        self.log().records.iter().any(|r| r.facts.evicted && r.bound.as_ref().is_some_and(|(l, s)| *s == seq && l == loader))
    }

    /// Запрос `e`, чьё событие зависит от сведений ([`told`]), журнал уже записал, а
    /// [`NetFacts::asked`] или [`NetFacts::begin`] ещё нет: событие разошлёт его поток либо проход, который разбудит брокер.
    pub(crate) fn in_flight(&self, e: &NetEntry) -> bool {
        self.asks.load(SeqCst) && told(&e.method, &e.url) && e.response.is_none() && e.duration_ms.is_none()
    }

    /// Тело запроса `seq` загрузки `loader`; `None` — о запросе ничего не известно. Редирект заводит запись Chrome заново, со
    /// сменой метода — без тела (`inspector_network_agent.cc:1386-1396`, `network_resources_data.cc:220-233`).
    pub(crate) fn post(&self, loader: &str, seq: u64) -> Option<PostData> {
        let log = self.log();
        let r = log.records.iter().find(|r| r.bound.as_ref().is_some_and(|(l, s)| *s == seq && l == loader))?;
        let lost = r.facts.answer.as_ref().is_some_and(|a| a.redirects.iter().any(|s| redirect_method(&r.method, s.status).is_some()));
        Some(if lost { PostData::None } else { r.facts.post.clone() })
    }

    /// [`Facts::blocked`] записи `e` загрузки `loader`.
    pub(crate) fn blocked(&self, loader: &str, e: &NetEntry) -> bool {
        self.log().records.iter().find(|r| r.bound.as_ref().is_some_and(|(l, s)| *s == e.seq && l == loader)).is_some_and(|r| r.facts.blocked(e))
    }

    /// Показывать ли тело такой длины в событии (`maxPostDataSize`).
    pub(crate) fn shows(&self, len: usize) -> bool {
        let max = self.max_post.load(SeqCst);
        max == 0 || len <= max
    }
}

/// Запрос на пути через сеть. Записывать раньше, чем исход получит страница: событие ответа читает сведения сразу.
pub(super) struct Track {
    names: Arc<super::NameSlot>,
    id: u64,
}

impl Track {
    pub(super) fn new(names: Option<&Arc<super::NameSlot>>, r: &Request) -> Option<Track> {
        let names = names?;
        names.2.begin(r).map(|id| Track { names: names.clone(), id })
    }

    fn set(&self, f: impl FnOnce(&mut Facts)) {
        self.names.2.set(self.id, f);
    }

    /// Наблюдатель запроса: звенья — в сведения и дальше, в `next` (журнал сессии).
    pub(super) fn observer(track: Option<&Track>, next: Option<Arc<dyn Observer>>) -> Option<Arc<dyn Observer>> {
        let Some(t) = track else { return next };
        Some(Arc::new(Tee { names: t.names.clone(), id: t.id, next }))
    }

    /// Заголовки потокового ответа.
    pub(super) fn head(&self, s: &untra_net::FetchStream) {
        let a = Answer {
            version: s.version.clone(),
            from_cache: s.from_cache,
            redirects: s.redirects.clone(),
            transfer: s.transfer.clone(),
            head_bytes: head_size(&s.version, &s.status_text, &s.headers, s.transfer.received_bytes),
        };
        self.set(|f| {
            f.answer = Some(Arc::new(a));
            f.opaque = s.tainting == untra_net::ResponseTainting::Opaque;
        });
    }

    /// Кусок тела потокового ответа — до того, как его получит страница.
    pub(super) fn chunk(&self, bytes: &[u8], encoded: Option<u64>) {
        {
            let mut log = self.names.2.log();
            let Some(f) = log.facts(self.id) else { return };
            f.arrived = Arrived { decoded: f.arrived.decoded + bytes.len() as u64, encoded: encoded.unwrap_or(0), at: Some(Instant::now()) };
            if f.opaque {
                let room = SNIFFED_BYTES - f.start.len();
                f.start.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
            log.add(self.id, bytes);
        }
        if let Some(b) = self.names.2.bell.get() {
            let _ = b.try_send(());
        }
    }

    /// Ответ, прочитанный целиком (его тело — в журнале страницы).
    pub(super) fn whole(&self, r: &untra_net::FetchResponse) {
        let head_bytes = head_size(&r.version, &r.status_text, &r.headers, r.transfer.received_bytes);
        let a = Answer { version: r.version.clone(), from_cache: r.from_cache, redirects: r.redirects.clone(), transfer: r.transfer.clone(), head_bytes };
        self.set(|f| {
            f.answer = Some(Arc::new(a));
            f.received = r.transfer.received_bytes;
            f.arrived = Arrived { decoded: r.body.len() as u64, encoded: r.transfer.encoded_body_size.unwrap_or(0), at: Some(Instant::now()) };
        });
    }

    /// Конец тела.
    pub(super) fn end(&self, body: &untra_net::BodyStream) {
        let received = body.received_bytes();
        self.set(|f| {
            f.received = received;
            f.arrived.encoded = body.encoded_body_size().unwrap_or(f.arrived.encoded);
        });
        self.names.2.log().close(self.id, true);
    }
}

struct Tee {
    names: Arc<super::NameSlot>,
    id: u64,
    next: Option<Arc<dyn Observer>>,
}

impl Tee {
    fn wire(&self, f: impl FnOnce(&mut Vec<Wire>)) {
        self.names.2.set(self.id, |x| f(Arc::make_mut(&mut x.wire)));
    }
}

impl Observer for Tee {
    fn hop(&self, method: &str, url: &str, has_body: bool) {
        self.wire(|w| w.push(Wire { url: untra_url::without_userinfo(url).into_owned(), ..Wire::default() }));
        if let Some(n) = &self.next {
            n.hop(method, url, has_body);
        }
    }

    fn sent(&self, headers: Vec<(String, String)>, own_auth: bool) {
        self.wire(|w| {
            if let Some(w) = w.last_mut() {
                w.sent = headers.clone();
            }
        });
        if let Some(n) = &self.next {
            n.sent(headers, own_auth);
        }
    }

    fn received(&self, r: Received<'_>) {
        self.wire(|w| {
            if let Some(w) = w.last_mut() {
                w.reply = Some(WireReply {
                    status: r.status,
                    status_text: r.status_text.into(),
                    version: r.version.into(),
                    headers: r.headers.to_vec(),
                    from_cache: r.from_cache,
                    transfer: r.transfer.clone(),
                });
            }
        });
        if let Some(n) = &self.next {
            n.received(r);
        }
    }

    fn preflight(&self, url: &str) -> Option<Arc<dyn Observer>> {
        self.next.as_ref()?.preflight(url)
    }

    fn end(&self, error: Option<&str>) {
        if let Some(n) = &self.next {
            n.end(error);
        }
    }
}

/// Запрос кончился отменой или отказом: `getResponseBody` пришедшей части не отдаёт. После [`Track::end`] отпускать нечего.
impl Drop for Track {
    fn drop(&mut self) {
        self.names.2.log().close(self.id, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(url: &str, method: &str, body: Option<&[u8]>) -> Request {
        let mut r = Request::navigation(untra_page::Url::parse(url).unwrap());
        r.method = method.into();
        r.body = body.map(<[u8]>::to_vec);
        r
    }

    fn entry(seq: u64, url: &str, method: &str, started: Instant) -> NetEntry {
        NetEntry {
            seq,
            request_headers: vec![],
            referrer: None,
            started,
            wall_time_us: 0,
            responded: None,
            response: None,
            method: method.into(),
            url: url.into(),
            status: None,
            resource_type: "fetch",
            import_scripts: false,
            failed: None,
            bytes: 0,
            start_ms: 0,
            duration_ms: None,
            events: vec![],
        }
    }

    /// Одинаковые запросы сводятся по порядку; запись, начатая раньше записи журнала (прошлая загрузка), не подходит.
    #[test]
    fn same_requests_bind_in_order() {
        let f = NetFacts::default();
        f.enable(0);
        f.asked(&request("http://h/a", "POST", Some(b"old")));
        let started = Instant::now();
        f.asked(&request("http://u:p@h/a", "POST", Some(b"1")));
        f.asked(&request("http://h/a", "POST", Some(b"2")));
        let bytes = |s: &str| PostData::Bytes(Arc::new(s.into()));
        assert_eq!(f.bind("L", &entry(4, "http://h/a", "POST", started)).unwrap().post, bytes("1"));
        assert_eq!(f.bind("L", &entry(5, "http://h/a", "POST", started)).unwrap().post, bytes("2"));
        assert_eq!(f.bind("L", &entry(4, "http://h/a", "POST", started)).unwrap().post, bytes("1"));
        assert!(f.bind("L", &entry(6, "http://h/a", "POST", started)).is_none());
        assert_eq!(f.post("L", 5), Some(bytes("2")));
        assert_eq!(f.post("M", 5), None);
        f.disable();
        assert_eq!(f.post("L", 5), None);
        f.asked(&request("http://h/a", "GET", None));
        assert!(f.log().records.is_empty());
    }

    /// Съёмка Chrome 157: заголовки сессии слабее команды `setUserAgentOverride` у запросов браузера — документа и главного
    /// скрипта воркера; команда — та, с которой запрос ушёл, а скрипт воркера узнаётся не по `Accept`.
    #[test]
    fn extra_headers_yield_to_the_agent_of_the_request() {
        let f = NetFacts::default();
        f.enable(0);
        let extra = [("accept", "x"), ("accept-language", "x"), ("user-agent", "x")].map(|(n, v)| (n.to_string(), v.to_string()));
        let shown = |seq: u64, id: &str, destination: Destination, agent: Option<(&str, &str)>| {
            let mut r = request("http://h/a", "GET", None);
            r.destination = destination;
            if destination == Destination::Worker {
                r.mode = RequestMode::SameOrigin;
            }
            r.agent = agent.map(|(ua, l)| Arc::new(AgentOverride { user_agent: ua.into(), accept_language: l.into(), ..Default::default() }));
            let e = entry(seq, "http://h/a", "GET", Instant::now());
            f.asked(&r);
            f.bind("L", &e).unwrap();
            let headers = serde_json::json!({"User-Agent": "own", "Accept-Language": "own"});
            let mut events = [("Network.requestWillBeSent".to_string(), serde_json::json!({"requestId": id, "request": {"headers": headers}}))];
            // Повторная рассылка ничего не меняет.
            for _ in 0..2 {
                crate::cdpws::show_extra(&mut events, &extra, &f);
            }
            let h = events[0].1["request"]["headers"].take();
            assert_eq!(h["accept"], "x");
            ["User-Agent", "Accept-Language"].map(|n| h[n] == "own")
        };
        assert_eq!(shown(0, "L", Destination::Document, Some(("U", "de"))), [true, true]);
        assert_eq!(shown(1, "L.1", Destination::Worker, Some(("U", ""))), [true, false]);
        assert_eq!(shown(2, "L.2", Destination::Iframe, Some(("", ","))), [false, true]);
        assert_eq!(shown(3, "L.3", Destination::Script, Some(("U", "de"))), [false, false]);
        assert_eq!(shown(4, "L.4", Destination::Worker, None), [false, false]);
        assert!(f.of("L.5").is_none() && f.of("M.1").is_none());
    }

    /// Запрос доходит до сети той же записью, а не второй.
    #[test]
    fn network_continues_the_asked_record() {
        let f = NetFacts::default();
        f.enable(0);
        let r = request("http://h/a", "GET", None);
        f.asked(&r);
        assert_eq!(f.begin(&r), Some(1));
        assert_eq!(f.begin(&request("http://h/a", "GET", None)), Some(2));
        assert_eq!(f.log().records.len(), 2);
    }

    /// Страница в процессе движка: запрос с телом, чей кадр ещё не пришёл, ждёт его.
    #[cfg(unix)]
    #[test]
    fn remote_request_with_a_body_waits_for_its_frame() {
        let f = NetFacts::default();
        f.enable(0);
        let e = entry(1, "http://h/a", "POST", Instant::now());
        assert!(!f.in_flight(&e));
        f.remote();
        assert!(f.in_flight(&e) && f.bind("L", &e).is_none());
        let of = |ty: &'static str, url: &str| f.in_flight(&NetEntry { resource_type: ty, ..entry(2, url, "GET", Instant::now()) });
        assert!(of("script", "http://h/a") && !of("script", "data:,a") && of("fetch", "http://h/a") && of("other", "http://h/a") && !of("fetch", "data:,a") && of("document", "http://h/a"));
        // Кого событие ждёт, о том брокер и будит рассылку: иначе оно вышло бы только с ответом.
        for (method, url) in [("GET", "http://h/a"), ("GET", "https://h/a"), ("GET", "data:,a"), ("HEAD", "http://h/a"), ("POST", "http://h/a"), ("POST", "data:,a")] {
            let waits = f.in_flight(&entry(3, url, method, Instant::now()));
            assert_eq!(awaited(&request(url, method, None)), waits, "{method} {url}");
        }
        f.begin(&request("http://h/a", "POST", Some(b"x")));
        assert_eq!(f.bind("L", &e).unwrap().post, PostData::Bytes(Arc::new(b"x".to_vec())));
    }

    /// Пустое тело — тело; у навигации его нет. `Origin` до сети ставят blink (CORS, кроме `fetch()`) и браузер (навигация с телом).
    #[test]
    fn empty_bodies_and_shown_origins() {
        let f = NetFacts::default();
        f.enable(0);
        let mut nav = request("http://h/a", "POST", Some(b""));
        nav.initiator = Some("http://o".into());
        let mut img = Request { mode: RequestMode::Cors, destination: Destination::Image, ..nav.clone() };
        let get = Request { method: "GET".into(), body: None, ..nav.clone() };
        let of = |r: &Request| {
            let id = f.begin(r).unwrap();
            let r = f.log().facts(id).unwrap().clone();
            (r.post, r.origin)
        };
        assert_eq!(of(&nav), (PostData::None, Some("null".into())));
        nav.referrer = Some("http://o/".into());
        assert_eq!(of(&nav).1.as_deref(), Some("http://o"));
        assert_eq!(of(&get).1, None);
        assert_eq!(of(&img), (PostData::Bytes(Arc::default()), Some("http://o".into())));
        img.destination = Destination::Empty;
        assert_eq!(of(&img).1, None);
    }

    /// Одинаковые запросы на паузе `Fetch` отпускают в любом порядке, с подменой адреса или метода.
    #[test]
    fn paused_requests_keep_their_records() {
        let f = NetFacts::default();
        f.enable(0);
        let mut r: Vec<Request> = (0..4).map(|_| request("http://h/a", "POST", Some(b"x"))).collect();
        r.iter().for_each(|r| f.asked(r));
        assert_eq!(f.begin(&r[1]), Some(2));
        r[2].url = untra_page::Url::parse("http://h/other").unwrap();
        assert_eq!(f.begin(&r[2]), Some(3));
        r[3].method = "PUT".into();
        assert_eq!(f.begin(&r[3]), Some(4));
        assert_eq!(f.begin(&r.remove(0)), Some(1));
        assert_eq!(f.log().records.len(), 4);
    }

    /// Запрос, начатый до `Network.disable`, не пишет в запись, сделанную после нового `Network.enable`.
    #[test]
    fn numbers_outlive_disable() {
        let f = NetFacts::default();
        f.enable(0);
        let old = f.begin(&request("http://h/a", "GET", None)).unwrap();
        f.disable();
        f.enable(0);
        let new = f.begin(&request("http://h/b", "GET", None)).unwrap();
        assert_ne!(old, new);
        assert!(f.log().facts(old).is_none());
    }

    #[test]
    fn body_is_lost_with_the_method() {
        let started = Instant::now();
        let post = |method: &str, status: &[u16]| {
            let f = NetFacts::default();
            f.enable(0);
            f.asked(&request("http://h/a", method, Some(b"x")));
            f.bind("L", &entry(1, "http://h/a", method, started)).unwrap();
            let hop = |&status: &u16| Redirect {
                url: "http://h/a".into(),
                status,
                location: "http://h/b".into(),
                status_text: String::new(),
                version: "HTTP/1.1".into(),
                headers: vec![],
                transfer: Transfer::default(),
            };
            let a = Answer { version: "HTTP/1.1".into(), from_cache: false, redirects: status.iter().map(hop).collect(), transfer: Transfer::default(), head_bytes: None };
            f.log().facts(1).unwrap().answer = Some(Arc::new(a));
            f.post("L", 1).unwrap()
        };
        let kept = PostData::Bytes(Arc::new(b"x".to_vec()));
        assert_eq!([post("POST", &[301]), post("POST", &[307, 302]), post("PUT", &[303])], [PostData::None, PostData::None, PostData::None]);
        assert_eq!([post("POST", &[]), post("POST", &[307, 308]), post("PUT", &[301, 302])], [kept.clone(), kept.clone(), kept]);
    }

    #[test]
    fn bodies_are_bounded() {
        let f = NetFacts::default();
        f.enable(3);
        assert!(f.shows(3) && !f.shows(4));
        let started = Instant::now();
        f.asked(&request("http://h/big", "POST", Some(&vec![0; MAX_RESOURCE_BYTES + 1])));
        assert_eq!(f.bind("L", &entry(0, "http://h/big", "POST", started)).unwrap().post, PostData::Dropped);
        let part = vec![0; MAX_RESOURCE_BYTES];
        for _ in 0..=MAX_TOTAL_BYTES / MAX_RESOURCE_BYTES {
            f.asked(&request("http://h/a", "POST", Some(&part)));
        }
        assert_eq!(f.log().held, MAX_TOTAL_BYTES);
        assert_eq!(f.bind("L", &entry(1, "http://h/a", "POST", started)).unwrap().post, PostData::Dropped);
        assert_eq!(len(&f.bind("L", &entry(2, "http://h/a", "POST", started)).unwrap().post), MAX_RESOURCE_BYTES);
        for _ in 0..MAX_FACTS + 5 {
            f.asked(&request("http://h/b", "GET", None));
        }
        let log = f.log();
        assert_eq!((log.records.len(), log.held), (MAX_FACTS, 0));
    }

    /// Идущие тела — в том же общем пределе: уходят начатые раньше, сразу, а счёт байтов события от этого не меняется.
    /// Конец тела, отказ и уход со страницы возвращают счёт к нулю.
    #[test]
    fn coming_bodies_are_bounded() {
        let names = Arc::new(super::super::NameSlot::default());
        let f = &names.2;
        f.enable(0);
        let count = MAX_TOTAL_BYTES / MAX_RESOURCE_BYTES + 2;
        let tracks: Vec<Track> = (0..count).map(|_| Track::new(Some(&names), &request("http://h/a", "GET", None)).unwrap()).collect();
        // Байты держит именно память записей, а не только счётчик.
        let real = || f.log().records.iter().map(Record::held).sum::<usize>();
        let half = vec![7; MAX_RESOURCE_BYTES / 2];
        for _ in 0..2 {
            for t in &tracks {
                t.chunk(&half, Some(1));
                assert!(real() <= MAX_TOTAL_BYTES);
                assert_eq!(real(), f.log().held);
            }
        }
        let lost: Vec<bool> = tracks.iter().map(|t| f.log().facts(t.id).unwrap().evicted).collect();
        assert_eq!(lost, (0..count).map(|i| i < 2).collect::<Vec<_>>());
        for t in &tracks {
            let a = f.log().facts(t.id).unwrap().arrived;
            assert_eq!((a.decoded, a.encoded), (MAX_RESOURCE_BYTES as u64, 1));
        }
        // Одно тело дошло, прочие оборваны.
        let kept = tracks[count - 1].id;
        f.log().close(kept, true);
        drop(tracks);
        assert_eq!((real(), f.log().held), (MAX_RESOURCE_BYTES, MAX_RESOURCE_BYTES));
        assert_eq!(f.log().facts(kept).unwrap().body.as_ref().map(|b| b.len()), Some(MAX_RESOURCE_BYTES));
        f.committed("next", f.last());
        assert_eq!((real(), f.log().held), (0, 0));
    }

    /// Тело больше предела на ресурс уходит, не дожидаясь конца, и остаток уже не копится.
    #[test]
    fn oversized_coming_body_is_dropped_at_once() {
        let names = Arc::new(super::super::NameSlot::default());
        let f = &names.2;
        f.enable(0);
        let t = Track::new(Some(&names), &request("http://h/a", "GET", None)).unwrap();
        t.chunk(&vec![0; MAX_RESOURCE_BYTES], None);
        assert_eq!(f.log().held, MAX_RESOURCE_BYTES);
        t.chunk(b"x", None);
        assert_eq!(f.log().held, 0);
        t.chunk(b"y", None);
        f.log().close(t.id, true);
        let r = f.log().facts(t.id).unwrap().clone();
        assert_eq!((f.log().held, r.body, r.evicted, r.arrived.decoded), (0, None, true, MAX_RESOURCE_BYTES as u64 + 2));
    }
}
