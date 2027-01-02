//! Рассылка событий между соединениями одного сервера.

use crate::types::{CdpError, TARGET_INFO_CHANGED, TargetInfo};
use serde_json::Value;
use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, error::TryRecvError, unbounded_channel};

/// Очередь событий на соединение; при переполнении новое событие отбрасывается, подписчик остаётся (Chrome соединение
/// не рвёт). Запас большой: бэкенд публикует
/// события синхронно из потока команды, а вычитывает их задача tokio — под нагрузкой она отстаёт на тысячи событий.
/// Предел — для событий: ответы на команды ([`never_dropped`]) уходят в очередь и сверх него, их не больше, чем команд.
pub const QUEUE: usize = 1 << 16;

/// Предел неотправленного соединению в байтах — `kSendBufferSizeForDevTools` (`content/browser/devtools/devtools_http_handler.cc:100`).
/// Сообщение, с которым сумма его превысит, Chrome отбрасывает, соединение остаётся (`QueuedWriteIOBuffer::Append`,
/// `net/server/http_connection.cc:114-133`). Здесь в сумме всё — очередь шины, отложенное, недописанное, — а теряются
/// только события: ответы на команды и события, без которых клиент рассогласуется ([`Backlog::admits`]), идут сверх предела.
pub const QUEUE_BYTES: usize = 256 << 20;

/// Неотправленное одному соединению, байт.
#[derive(Clone, Default)]
pub(crate) struct Backlog(Arc<AtomicUsize>);

impl Backlog {
    /// Можно ли добавить `bytes` события `ev`. Критические события байтами не ограничены: они малы, их число держит [`QUEUE`],
    /// а потеря рвёт соединение.
    pub(crate) fn admits(&self, ev: &TargetEvent, bytes: usize) -> bool {
        never_dropped(ev) || is_critical(ev) || self.0.load(Ordering::Relaxed).saturating_add(bytes) <= QUEUE_BYTES
    }

    pub(crate) fn hold(&self, bytes: usize) -> Charge {
        self.0.fetch_add(bytes, Ordering::Relaxed);
        Charge { backlog: self.clone(), bytes }
    }
}

/// Доля сообщения в [`Backlog`], пока оно живо.
pub(crate) struct Charge {
    backlog: Backlog,
    bytes: usize,
}

impl Charge {
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn grow(&mut self, by: usize) {
        self.bytes += by;
        self.backlog.0.fetch_add(by, Ordering::Relaxed);
    }

    pub(crate) fn shrink(&mut self, by: usize) {
        self.bytes -= by;
        self.backlog.0.fetch_sub(by, Ordering::Relaxed);
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.backlog.0.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// Событие в очереди соединения.
pub(crate) struct Queued {
    pub(crate) ev: Arc<TargetEvent>,
    pub(crate) charge: Charge,
    /// Отпускается (`Drop`), когда событие обработано или потеряно ([`Hub::announce`]).
    pub(crate) told: Option<Arc<dyn Any + Send + Sync>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TargetEvent {
    Created(TargetInfo),
    Destroyed(String),
    /// `Target.targetInfoChanged`: цель и есть ли у неё сессии (на любом соединении).
    Changed(TargetInfo, bool),
    /// Событие страничного домена цели (`Page.lifecycleEvent`, …): уходит сессиям этой цели.
    Page { target: String, method: String, params: Value },
    /// Событие уровня браузера (`Browser.downloadWillBegin`, …): корневой сессии и сессиям `attachToBrowserTarget`.
    Browser { method: String, params: Value },
    /// Отложенный ответ ([`crate::PageReply::later`]) на команду с номером `token`: уходит только приславшей её сессии, на
    /// своём месте среди событий цели.
    Reply { target: String, token: u64, result: Result<Value, CdpError> },
    /// Команда `token` включила события своей сессии (`Runtime.enable`, `Log.enable`, `Page.enable`, `Page.setLifecycleEventsEnabled`):
    /// накопленное `events` — только ей, на этом месте среди событий цели; они уже включают всё, что опубликовано раньше,
    /// а опубликованное дальше идёт сессии как обычно ([`crate::Backend::marks_enable`]).
    Enabled { target: String, token: u64, method: String, events: Vec<(String, Value)> },
    /// Страница цели погибла: отложенные ответы её команд — ошибка `Target crashed`.
    Crashed(String),
}

/// Потери событий одного подписчика.
#[derive(Default)]
struct Loss {
    count: AtomicU64,
    /// Потеряно событие, без которого клиент рассогласуется (`Target.*`, `Runtime.executionContextCreated`).
    critical: AtomicBool,
}

/// Может ли событие быть нужно подписчику.
type Wants = Box<dyn Fn(&TargetEvent) -> bool + Send>;

/// Ставит ли подписчик новые цели на паузу.
type Pauses = Box<dyn Fn() -> bool + Send>;

struct Sub {
    id: u64,
    tx: UnboundedSender<Queued>,
    /// События в очереди (без ответов на команды).
    queued: Arc<AtomicUsize>,
    backlog: Backlog,
    /// `None` — подписчик получает всё.
    wants: Option<Wants>,
    /// `None` — не ставит.
    pauses: Option<Pauses>,
    loss: Arc<Loss>,
}

/// Очередь подписчика.
pub struct Events {
    rx: UnboundedReceiver<Queued>,
    queued: Arc<AtomicUsize>,
    backlog: Backlog,
}

impl Events {
    fn took(&self, q: Queued) -> Queued {
        if !never_dropped(&q.ev) {
            self.queued.fetch_sub(1, Ordering::Relaxed);
        }
        q
    }

    /// `None` — подписка снята. Отмена ожидания событий не теряет.
    pub async fn recv(&mut self) -> Option<Arc<TargetEvent>> {
        self.next().await.map(|q| q.ev)
    }

    pub fn blocking_recv(&mut self) -> Option<Arc<TargetEvent>> {
        let q = self.rx.blocking_recv()?;
        Some(self.took(q).ev)
    }

    pub fn try_recv(&mut self) -> Result<Arc<TargetEvent>, TryRecvError> {
        self.try_next().map(|q| q.ev)
    }

    /// [`Self::recv`] вместе с местом события в неотправленном.
    pub(crate) async fn next(&mut self) -> Option<Queued> {
        let q = self.rx.recv().await?;
        Some(self.took(q))
    }

    pub(crate) fn try_next(&mut self) -> Result<Queued, TryRecvError> {
        let q = self.rx.try_recv()?;
        Ok(self.took(q))
    }

    pub(crate) fn len(&self) -> usize {
        self.rx.len()
    }

    pub(crate) fn backlog(&self) -> &Backlog {
        &self.backlog
    }
}

/// Ответ на команду (или гибель страницы, отвечающая на все её команды): без него клиент ждёт вечно. Отметка включения —
/// часть ответа: их тоже не больше, чем команд.
pub(crate) fn never_dropped(ev: &TargetEvent) -> bool {
    matches!(ev, TargetEvent::Reply { .. } | TargetEvent::Enabled { .. } | TargetEvent::Crashed(_))
}

/// Событие, потеря которого оставляет клиента с неверной картиной мира.
fn is_critical(ev: &TargetEvent) -> bool {
    match ev {
        TargetEvent::Created(_) | TargetEvent::Destroyed(_) | TargetEvent::Changed(..) => true,
        TargetEvent::Browser { .. } | TargetEvent::Reply { .. } | TargetEvent::Enabled { .. } | TargetEvent::Crashed(_) => false,
        TargetEvent::Page { method, .. } => method.starts_with("Target.") || method == "Runtime.executionContextCreated",
    }
}

/// Длина JSON без учёта экранирования: обход узлов, не байтов, — публикация считает её под замком подписок. Столько и
/// занимают строки события, пока оно ждёт; готовый текст меряется точно, при записи.
fn json_len(v: &Value) -> usize {
    match v {
        Value::Null | Value::Bool(_) => 4,
        Value::Number(_) => 8,
        Value::String(s) => s.len() + 2,
        Value::Array(a) => a.iter().map(|v| json_len(v) + 1).sum::<usize>() + 2,
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + 4 + json_len(v)).sum::<usize>() + 2,
    }
}

/// Длина сообщения события, примерно.
fn size(ev: &TargetEvent) -> usize {
    match ev {
        TargetEvent::Created(t) | TargetEvent::Changed(t, _) => t.title.len() + t.url.len(),
        TargetEvent::Destroyed(id) | TargetEvent::Crashed(id) => id.len(),
        TargetEvent::Page { method, params, .. } | TargetEvent::Browser { method, params } => method.len() + json_len(params),
        TargetEvent::Reply { result, .. } => result.as_ref().map_or_else(|e| e.message.len(), json_len),
        TargetEvent::Enabled { events, .. } => events.iter().map(|(m, p)| m.len() + json_len(p)).sum(),
    }
}

#[derive(Default)]
pub struct Hub {
    subs: Mutex<Vec<Sub>>,
    next: AtomicU64,
    /// Число сессий цели на всех соединениях (`DevToolsAgentHostImpl::sessions_`). Меняется и публикуется под одним замком:
    /// `attached` событий идёт в порядке самих присоединений. Замок берётся раньше `subs`.
    sessions: Mutex<HashMap<String, usize>>,
    /// Соединение закончилось по `Browser.close`.
    quit: tokio::sync::Notify,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub::default())
    }

    /// Клиент закрыл браузер; ответ ему уже ушёл.
    pub(crate) fn quit(&self) {
        self.quit.notify_one();
    }

    pub(crate) async fn quitting(&self) {
        self.quit.notified().await;
    }

    pub fn subscribe(&self) -> (u64, Events) {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = unbounded_channel();
        let (queued, backlog) = (Arc::new(AtomicUsize::new(0)), Backlog::default());
        self.subs.lock().unwrap().push(Sub { id, tx, queued: queued.clone(), backlog: backlog.clone(), wants: None, pauses: None, loss: Arc::new(Loss::default()) });
        (id, Events { rx, queued, backlog })
    }

    /// Подписчику — только адресованное ему: чужое ни очереди клиента, который не читает, не растит, ни его событий из
    /// предела не вытесняет. `wants` зовётся под замком подписок.
    pub(crate) fn only(&self, id: u64, wants: impl Fn(&TargetEvent) -> bool + Send + 'static) {
        if let Some(s) = self.subs.lock().unwrap().iter_mut().find(|s| s.id == id) {
            s.wants = Some(Box::new(wants));
        }
    }

    /// Подписчик присоединяется к новым целям с паузой, пока `pauses`: [`Self::announce`] ждёт его. Зовётся под замком
    /// подписок.
    pub(crate) fn pausing(&self, id: u64, pauses: impl Fn() -> bool + Send + 'static) {
        if let Some(s) = self.subs.lock().unwrap().iter_mut().find(|s| s.id == id) {
            s.pauses = Some(Box::new(pauses));
        }
    }

    pub fn unsubscribe(&self, id: u64) {
        self.subs.lock().unwrap().retain(|s| s.id != id);
    }

    /// Всем подписчикам, кроме `from` (тот уже знает о своём действии).
    pub fn publish(&self, from: Option<u64>, ev: TargetEvent) {
        if let TargetEvent::Destroyed(id) = &ev {
            self.sessions.lock().unwrap().remove(id);
        }
        self.send(from, ev, None);
    }

    /// Новая цель, первый документ которой ещё не грузится. `told` отпускается (`Drop`), когда о ней узнали все соединения
    /// с `waitForDebuggerOnStart`: их сессии к этому времени присоединены и [`crate::Backend::session_paused`] уже вызван.
    /// Соединение закрыто или событие потеряно — его больше не ждут; остальных не ждут вовсе.
    pub fn announce(&self, info: TargetInfo, told: Arc<dyn Any + Send + Sync>) {
        // Своя ссылка живёт до конца рассылки: под замком подписок `Drop` не случится.
        self.send(None, TargetEvent::Created(info), Some(&told));
    }

    /// Событие страницы цели; [`TargetInfo::changed`] — всем, кто следит за целями.
    pub fn page(&self, target: &str, method: String, params: Value) {
        if method != TARGET_INFO_CHANGED {
            return self.publish(None, TargetEvent::Page { target: target.into(), method, params });
        }
        if let Ok(info) = serde_json::from_value::<TargetInfo>(params) {
            let sessions = self.sessions.lock().unwrap();
            let attached = sessions.contains_key(&info.id);
            self.send(None, TargetEvent::Changed(info, attached), None);
        }
    }

    /// Есть ли у цели сессии.
    pub(crate) fn is_attached(&self, id: &str) -> bool {
        self.sessions.lock().unwrap().contains_key(id)
    }

    /// Новая сессия цели на соединении `from`; `true` — первая: прочим ушло `Changed` (`NotifyAttached`,
    /// `content/browser/devtools/devtools_agent_host_impl.cc`).
    pub(crate) fn attached(&self, from: u64, info: &TargetInfo) -> bool {
        let mut sessions = self.sessions.lock().unwrap();
        let n = sessions.entry(info.id.clone()).or_default();
        *n += 1;
        let first = *n == 1;
        if first {
            self.send(Some(from), TargetEvent::Changed(info.clone(), true), None);
        }
        first
    }

    /// Сессия цели закрыта; `true` — последняя: прочим ушло `Changed`. `info` — `None` у исчезнувшей цели (события нет).
    pub(crate) fn detached(&self, from: u64, id: &str, info: Option<&TargetInfo>) -> bool {
        let mut sessions = self.sessions.lock().unwrap();
        let Some(n) = sessions.get_mut(id) else { return false };
        *n -= 1;
        if *n > 0 {
            return false;
        }
        sessions.remove(id);
        if let Some(t) = info {
            self.send(Some(from), TargetEvent::Changed(t.clone(), false), None);
        }
        info.is_some()
    }

    /// Цель закрыта: сессии отсоединяются раньше её уничтожения.
    pub fn close_target(&self, info: TargetInfo) {
        let mut sessions = self.sessions.lock().unwrap();
        let id = info.id.clone();
        if sessions.remove(&id).is_some() {
            self.send(None, TargetEvent::Changed(info, false), None);
        }
        self.send(None, TargetEvent::Destroyed(id), None);
    }

    fn send(&self, from: Option<u64>, ev: TargetEvent, told: Option<&Arc<dyn Any + Send + Sync>>) {
        // Закрытая очередь — подписчик снимается; переполненная — событие теряется (учёт в `Loss`), подписчик жив.
        let ev = Arc::new(ev);
        let mut bytes = None;
        self.subs.lock().unwrap().retain(|s| {
            if Some(s.id) == from || s.wants.as_ref().is_some_and(|wants| !wants(&ev)) {
                return true;
            }
            let bytes = *bytes.get_or_insert_with(|| size(&ev));
            if !never_dropped(&ev) {
                // Публикуют только под замком подписок: между проверкой и ростом очередь может лишь убыть.
                if s.queued.load(Ordering::Relaxed) >= QUEUE || !s.backlog.admits(&ev, bytes) {
                    note_loss(s.id, &s.loss, &ev);
                    return !s.tx.is_closed();
                }
                s.queued.fetch_add(1, Ordering::Relaxed);
            }
            let told = told.filter(|_| s.pauses.as_ref().is_some_and(|pauses| pauses())).cloned();
            s.tx.send(Queued { ev: ev.clone(), charge: s.backlog.hold(bytes), told }).is_ok()
        });
    }

    /// Учесть потерю события подписчиком вне очереди hub (переполнение накопленного за время команды).
    pub fn record_loss(&self, id: u64, ev: &TargetEvent) {
        if let Some(s) = self.subs.lock().unwrap().iter().find(|s| s.id == id) {
            note_loss(id, &s.loss, ev);
        }
    }

    /// (число потерянных событий, потеряно ли критическое) подписчика.
    pub fn losses(&self, id: u64) -> (u64, bool) {
        let subs = self.subs.lock().unwrap();
        subs.iter().find(|s| s.id == id).map_or((0, false), |s| (s.loss.count.load(Ordering::Relaxed), s.loss.critical.load(Ordering::Relaxed)))
    }
}

/// Событие для журнала: метод и размер — содержимое может нести адреса с паролями.
fn describe(ev: &TargetEvent) -> String {
    match ev {
        TargetEvent::Page { method, params, .. } | TargetEvent::Browser { method, params } => format!("{method}, {} bytes", params.to_string().len()),
        TargetEvent::Created(_) => "Target.targetCreated".into(),
        TargetEvent::Destroyed(_) => "Target.targetDestroyed".into(),
        TargetEvent::Changed(..) => TARGET_INFO_CHANGED.into(),
        TargetEvent::Reply { .. } => "command reply".into(),
        TargetEvent::Enabled { method, .. } => format!("{method} replay"),
        TargetEvent::Crashed(_) => "target crash".into(),
    }
}

fn note_loss(id: u64, loss: &Loss, ev: &TargetEvent) {
    if loss.count.fetch_add(1, Ordering::Relaxed) == 0 {
        eprintln!("untra-cdp: event queue of connection {id} is full, events are being dropped (first dropped: {})", describe(ev));
    }
    if is_critical(ev) {
        loss.critical.store(true, Ordering::Relaxed);
    }
}
