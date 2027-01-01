//! Межпотоковые примитивы воркеров (ADR 043 п. 2): группа активности окна и
//! воркеров, сигнал остановки цикла воркера, межпотоковое прерывание и концы
//! сцеплённых портов. Между потоками — только `Send`-данные: ни изолята, ни
//! кучи здесь нет (ADR 001, раздел 7 п. 1: между изолятами только данные).
//! Цикл воркера и канал в цикл — в [`crate::event_loop`].

use crate::event_loop::{Sender, Shared, state};
use crate::RuntimeScope;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------- группа активности ----------

/// Состояние группы: члены и сообщения в пути.
#[derive(Default)]
struct GroupState {
    next: u64,
    members: HashMap<u64, MemberState>,
    /// Доставки в ящики циклов группы, ещё не разобранные циклом.
    in_flight: usize,
}

struct MemberState {
    idle: bool,
    /// Ящик цикла члена (пусто — член ещё не вошёл цикл): будится простоем других.
    shared: Weak<Shared>,
}

/// Общая часть [`ActivityGroup`].
#[derive(Default)]
pub(crate) struct GroupInner {
    state: Mutex<GroupState>,
}

impl GroupInner {
    /// Доставка легла в ящик цикла группы.
    pub(crate) fn sent(&self) {
        lock(&self.state).in_flight += 1;
    }

    /// Цикл группы разобрал `n` доставок (уже отмечен занятым).
    pub(crate) fn received(&self, n: usize) {
        let mut g = lock(&self.state);
        g.in_flight = g.in_flight.saturating_sub(n);
    }

    /// Член занят или простаивает; простой будит ожидания остальных.
    fn set_idle(&self, id: u64, idle: bool) {
        let wake = {
            let mut g = lock(&self.state);
            let Some(m) = g.members.get_mut(&id) else {
                return;
            };
            m.idle = idle;
            if !idle {
                return;
            }
            others(&g, id)
        };
        poke_all(wake);
    }

    /// Остальные члены простаивают, сообщений в пути нет.
    fn quiet_except(&self, id: u64) -> bool {
        let g = lock(&self.state);
        g.in_flight == 0 && g.members.iter().all(|(&k, m)| k == id || m.idle)
    }

    fn remove(&self, id: u64) {
        let wake = {
            let mut g = lock(&self.state);
            if g.members.remove(&id).is_none() {
                return;
            }
            others(&g, id)
        };
        poke_all(wake);
    }

    fn add(&self) -> u64 {
        let mut g = lock(&self.state);
        g.next += 1;
        let id = g.next;
        g.members.insert(id, MemberState { idle: false, shared: Weak::new() });
        id
    }

    fn bind(&self, id: u64, shared: &Arc<Shared>) {
        if let Some(m) = lock(&self.state).members.get_mut(&id) {
            m.shared = Arc::downgrade(shared);
        }
    }
}

/// Ящики остальных членов (будятся вне замка группы: порядок замков — ящик, затем группа).
fn others(g: &GroupState, id: u64) -> Vec<Arc<Shared>> {
    g.members
        .iter()
        .filter(|&(&k, _)| k != id)
        .filter_map(|(_, m)| m.shared.upgrade())
        .collect()
}

fn poke_all(list: Vec<Arc<Shared>>) {
    for s in list {
        s.poke();
    }
}

/// Группа активности (ADR 043 п. 2б): общая у страницы и всех её воркеров.
/// `run_until_idle` члена группы — `Idle`, только если простаивают все её
/// циклы и нет сообщений в пути (доставок [`Sender`], [`crate::event_loop::Remote`]
/// в ящики её циклов, ещё не разобранных); иначе цикл ждёт. `Send + Sync + Clone`.
#[derive(Clone, Default)]
pub struct ActivityGroup(Arc<GroupInner>);

impl ActivityGroup {
    pub fn new() -> Self {
        Self::default()
    }

    /// Новый член группы, пока без цикла: занят, пока не войдёт цикл
    /// ([`join_group`]) и тот не простоит, или пока ручку не отбросят (воркер
    /// не запустился). Создаётся на потоке создателя до запуска потока
    /// воркера, поэтому стартующий воркер группу держит.
    pub fn activity(&self) -> Activity {
        Activity {
            group: self.0.clone(),
            id: self.0.add(),
        }
    }
}

/// Член группы активности без цикла ([`ActivityGroup::activity`]): `Send`.
/// Отброшен, не войдя в цикл, — выходит из группы.
pub struct Activity {
    group: Arc<GroupInner>,
    id: u64,
}

impl Drop for Activity {
    fn drop(&mut self) {
        if self.id != 0 {
            self.group.remove(self.id);
        }
    }
}

/// Членство цикла в группе (поле цикла событий).
pub(crate) struct Membership {
    inner: Arc<GroupInner>,
    id: u64,
    idle: bool,
}

impl Membership {
    /// Переход «занят» ↔ «простаивает»; простой будит остальных.
    pub(crate) fn set_idle(&mut self, idle: bool) {
        if self.idle != idle {
            self.idle = idle;
            self.inner.set_idle(self.id, idle);
        }
    }

    pub(crate) fn quiet(&self) -> bool {
        self.inner.quiet_except(self.id)
    }

    pub(crate) fn leave(self) {
        self.inner.remove(self.id);
    }
}

/// Цикл потока входит в группу членом `activity` (прежняя группа цикла —
/// покидается). Цикл занят, пока сам не простоит; доставки в его ящик с этого
/// момента числятся в группе «в пути».
pub fn join_group(rs: &mut RuntimeScope<'_, '_>, mut activity: Activity) {
    let st = state(rs.pin());
    let id = std::mem::take(&mut activity.id);
    let inner = activity.group.clone();
    drop(activity);
    if let Some(old) = st.group.take() {
        old.leave();
    }
    let shared = st.shared().clone();
    inner.bind(id, &shared);
    shared.set_group(Some(inner.clone()));
    st.group = Some(Membership { inner, id, idle: false });
}

// ---------- остановка и прерывание ----------

#[derive(Default)]
struct StopInner {
    stopped: AtomicBool,
    /// Ящик цикла, который ждёт в [`crate::event_loop::run_worker`].
    wake: Mutex<Weak<Shared>>,
}

/// Сигнал остановки цикла воркера (ADR 043 п. 2в): `Send + Sync + Clone`,
/// создаётся владельцем до запуска потока. [`Stop::stop`] будит
/// [`crate::event_loop::run_worker`], тот возвращается после текущей задачи;
/// поданный до запуска цикла — цикл не начнётся.
#[derive(Clone, Default)]
pub struct Stop(Arc<StopInner>);

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        let w = lock(&self.0.wake).upgrade();
        if let Some(s) = w {
            s.poke();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    pub(crate) fn bind(&self, shared: &Arc<Shared>) {
        *lock(&self.0.wake) = Arc::downgrade(shared);
    }
}

/// Задержка принудительного прерывания после [`TerminateHandle::terminate`]
/// (Blink `kForcibleTerminationDelay`, `worker_thread.cc`).
pub const FORCIBLE_TERMINATION_DELAY: Duration = Duration::from_secs(2);

/// Межпотоковое прерывание цикла и изолята воркера (ADR 043 п. 2г): `Send +
/// Sync + Clone`, без данных кучи. Создаётся на потоке воркера
/// ([`terminate_handle`]) и уходит владельцу.
#[derive(Clone)]
pub struct TerminateHandle {
    shared: Arc<Shared>,
    isolate: v8::IsolateHandle,
}

/// Ручка прерывания цикла и изолята текущего потока.
pub fn terminate_handle(rs: &mut RuntimeScope<'_, '_>) -> TerminateHandle {
    let s = rs.pin();
    let isolate = s.thread_safe_handle();
    TerminateHandle {
        shared: state(s).shared().clone(),
        isolate,
    }
}

impl TerminateHandle {
    /// HTML «closing flag» (`close()` воркера, начало `terminate()`): текущая
    /// задача доигрывает, ждущие и новые задачи, таймеры, доставки отбрасываются,
    /// [`crate::event_loop::run_worker`] возвращается. JS не прерывает.
    pub fn close(&self) {
        self.shared.closing.store(true, Ordering::Release);
        self.shared.poke();
    }

    /// Флаг поднят.
    pub fn is_closing(&self) -> bool {
        self.shared.closing.load(Ordering::Acquire)
    }

    /// `Worker.terminate()` (Blink `WorkerThread::Terminate`): [`close`](Self::close)
    /// и, если поток за [`FORCIBLE_TERMINATION_DELAY`] не отдал JS (цикл
    /// воркера не вернулся и не уничтожен), — `TerminateExecution` изолята
    /// (`EnsureScriptExecutionTerminates`), с повтором, пока поток не отдан.
    /// Повторный вызов срок не продлевает.
    pub fn terminate(&self) {
        self.close();
        if self.shared.forcing.swap(true, Ordering::SeqCst) {
            return;
        }
        crate::watchdog::terminate_after(
            self.isolate.clone(),
            self.shared.yielded.clone(),
            self.shared.terminated.clone(),
            FORCIBLE_TERMINATION_DELAY,
        );
    }
}

// ---------- сцеплённые порты ----------

/// Что достаётся из очереди конца ([`PortEnd::recv`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Received<T> {
    Message(T),
    /// Сцепление разорвано (HTML «disentangle», Blink `OnConnectionError`):
    /// после уже посланных сообщений.
    Disconnected,
}

struct EndState<T: Send + 'static> {
    queue: VecDeque<Received<T>>,
    /// Цикл владельца конца: уведомление на каждое сообщение в очереди.
    waker: Option<Sender<()>>,
    /// Отметка разрыва уже в очереди.
    disconnected: bool,
}

impl<T: Send + 'static> EndState<T> {
    fn push(&mut self, item: Received<T>) {
        if self.disconnected {
            return;
        }
        self.disconnected = matches!(item, Received::Disconnected);
        self.queue.push_back(item);
        if let Some(w) = &self.waker {
            w.send(());
        }
    }
}

/// Сцепление двух концов: очереди и уведомители обоих (ADR 043 п. 5).
struct Pipe<T: Send + 'static> {
    ends: Mutex<[EndState<T>; 2]>,
}

/// Конец сцеплённой пары (HTML «entangled port», ADR 043 п. 5): общая структура
/// на `Arc` — очередь входящих конца и уведомитель цикла его владельца. `Send`
/// (если `T: Send`), поэтому конец переносится в сообщении в другой поток
/// вместе с ещё не прочитанной очередью; на приёме его берёт новый порт.
/// Отброшен — сцепление разрывается ([`PortEnd::disentangle`]).
pub struct PortEnd<T: Send + 'static> {
    pipe: Arc<Pipe<T>>,
    side: usize,
}

impl<T: Send + 'static> PortEnd<T> {
    /// Два сцеплённых конца.
    pub fn pair() -> (Self, Self) {
        let end = || EndState {
            queue: VecDeque::new(),
            waker: None,
            disconnected: false,
        };
        let pipe = Arc::new(Pipe { ends: Mutex::new([end(), end()]) });
        (PortEnd { pipe: pipe.clone(), side: 0 }, PortEnd { pipe, side: 1 })
    }

    /// В очередь сцеплённого конца (уведомление его владельцу). Сцепление
    /// разорвано — сообщение отбрасывается, `false`.
    pub fn post(&self, msg: T) -> bool {
        let mut ends = lock(&self.pipe.ends);
        if ends[self.side].disconnected || ends[1 - self.side].disconnected {
            drop(ends);
            drop(msg);
            return false;
        }
        ends[1 - self.side].push(Received::Message(msg));
        true
    }

    /// Первое из очереди этого конца.
    pub fn recv(&self) -> Option<Received<T>> {
        lock(&self.pipe.ends)[self.side].queue.pop_front()
    }

    /// Уведомитель цикла владельца (HTML «port message queue» включена, Blink
    /// `MessagePort::start`): по уведомлению на каждое сообщение, уже лежащее в
    /// очереди, и затем на каждое пришедшее. `None` — очередь выключена
    /// (конец переносится или порт закрыт); уже посланные уведомления остаются
    /// у прежнего владельца — он не найдёт у себя конца.
    pub fn set_waker(&self, waker: Option<Sender<()>>) {
        let old = {
            let mut ends = lock(&self.pipe.ends);
            let end = &mut ends[self.side];
            if let Some(w) = &waker {
                for _ in 0..end.queue.len() {
                    w.send(());
                }
            }
            std::mem::replace(&mut end.waker, waker)
        };
        drop(old);
    }

    /// Сколько лежит в очереди этого конца.
    pub fn pending(&self) -> usize {
        lock(&self.pipe.ends)[self.side].queue.len()
    }

    /// Сцепление цело.
    pub fn is_entangled(&self) -> bool {
        let ends = lock(&self.pipe.ends);
        !ends[0].disconnected && !ends[1].disconnected
    }

    /// Разрыв сцепления (`MessagePort.close()`, сборка порта): обоим концам —
    /// отметка разрыва после уже посланных им сообщений; дальше `post`
    /// отбрасывает.
    pub fn disentangle(&self) {
        let mut ends = lock(&self.pipe.ends);
        ends[1 - self.side].push(Received::Disconnected);
        ends[self.side].push(Received::Disconnected);
    }
}

impl<T: Send + 'static> Drop for PortEnd<T> {
    fn drop(&mut self) {
        let (queue, waker) = {
            let mut ends = lock(&self.pipe.ends);
            ends[1 - self.side].push(Received::Disconnected);
            let me = &mut ends[self.side];
            me.disconnected = true;
            (std::mem::take(&mut me.queue), me.waker.take())
        };
        // Сообщения (с концами внутри) и уведомитель — вне замка.
        if !queue.is_empty() {
            drop_flat(Box::new(queue));
        }
        drop(waker);
    }
}

thread_local! {
    /// Очереди брошенных концов, ждущие уничтожения; `None` — уничтожение не идёт.
    static DROPPING: RefCell<Option<Vec<Box<dyn Any>>>> = const { RefCell::new(None) };
}

/// Уничтожает очередь без рекурсии: конец внутри сообщения бросает свою очередь, та — концы в
/// своих сообщениях, и цепочка, построенная страницей, исчерпала бы стек. Вложенные очереди
/// откладываются и разбираются циклом самого внешнего вызова.
fn drop_flat(queue: Box<dyn Any>) {
    let mut queue = Some(queue);
    // Поток завершается (хранилище уже снято) — уничтожение на месте, как без отсрочки.
    let outer = DROPPING.try_with(|d| match &mut *d.borrow_mut() {
        Some(list) => {
            list.extend(queue.take());
            false
        }
        idle => {
            *idle = Some(Vec::new());
            true
        }
    });
    if outer != Ok(true) {
        return;
    }
    while let Some(q) = queue {
        drop(q);
        queue = DROPPING.with(|d| {
            let mut d = d.borrow_mut();
            let next = d.as_mut().and_then(Vec::pop);
            if next.is_none() {
                *d = None;
            }
            next
        });
    }
}

#[allow(dead_code)]
fn _assert_send() {
    fn send<T: Send + Sync>() {}
    send::<ActivityGroup>();
    send::<Stop>();
    send::<TerminateHandle>();
    send::<Sender<u8>>();
    fn send_only<T: Send>() {}
    send_only::<Activity>();
    send_only::<PortEnd<Vec<PortEnd<u8>>>>();
}
