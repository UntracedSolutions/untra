//! Цикл событий потока (ADR 022): очереди задач, таймеры, контрольные точки
//! микрозадач, учёт отклонённых промисов без обработчика.
//!
//! Состояние — в слоте изолята (закрытый тип ядра), снимается в
//! `Runtime::drop`, пока изолят жив. Политика микрозадач V8 — явная: V8 сам
//! их не исполняет, контрольную точку ставит только ядро ([`checkpoint`]).
//! Задача — `'static` замыкание без GC-ссылок (ADR 014: `Gc` и хендлы не
//! `'static`) или запись ядра (таймер, уведомление о промисе), которая
//! ссылается на кучу только слабо.

use crate::callback::{Error, conjure, exception_value, guard, panic_error, throw};
use crate::native::{Args, NativeFn};
use v8::MapFnTo;
use crate::gc::{GcBox, erase};
use crate::{Gc, GcCell, JsFunction, JsObject, JsValue, MemberVec, RuntimeScope, Scope, Trace};
use crate::{Caught, TracedRef, Visitor, roots};
pub use crate::workers::{
    Activity, ActivityGroup, FORCIBLE_TERMINATION_DELAY, PortEnd, Received, Stop, TerminateHandle, join_group,
    terminate_handle,
};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use v8::{Context, Local, PinScope, Weak, cppgc};

mod idle;
mod precise;

// ---------- часы ----------

/// Источник времени цикла. Цикл системное время сам не читает: только
/// `now` своих часов. Монотонность цикл обеспечивает сам (время назад —
/// как стоящее).
pub trait Clock {
    /// Время от начала отсчёта часов.
    fn now(&self) -> Duration;
    /// Ждать, пока `now() >= t` (виртуальные часы просто переводятся).
    fn wait_until(&self, t: Duration);
    /// Ждать, пока цикл ждёт доставки из другого потока ([`Remote`]): до
    /// доставки (`wake`), до `now() >= t` или до реального срока `real`
    /// (`None` — без срока). По умолчанию время часов стоит (как
    /// `pauseIfNetworkFetchesPending` виртуального времени Chrome): сроки
    /// таймеров не наступают, пока ждётся сеть; ждёт только `wake`.
    fn wait_until_woken(&self, t: Duration, wake: &Wake<'_>, real: Option<Instant>) {
        let _ = t;
        wake.wait(real);
    }
}

/// Монотонные часы хоста (по умолчанию): ожидание — сон потока.
pub struct HostClock {
    origin: Instant,
}

impl HostClock {
    pub fn new() -> Self {
        HostClock {
            origin: Instant::now(),
        }
    }
}

impl Default for HostClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for HostClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
    fn wait_until(&self, t: Duration) {
        let now = self.now();
        if t > now {
            std::thread::sleep(t - now);
        }
    }
    /// Время идёт: ждёт доставку не дольше срока часов `t` и реального `real`.
    fn wait_until_woken(&self, t: Duration, wake: &Wake<'_>, real: Option<Instant>) {
        let now = self.now();
        let by_clock = Instant::now().checked_add(t.saturating_sub(now));
        let until = match (by_clock, real) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        wake.wait(until);
    }
}

/// Виртуальные часы для тестов и инструментов: время идёт только по
/// `advance` и ожиданию цикла. Копии делят одно время. Странице продукта не
/// ставятся (ADR 015 п. 4: время настоящее).
#[derive(Clone, Default)]
pub struct VirtualClock(Rc<Cell<Duration>>);

impl VirtualClock {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn advance(&self, d: Duration) {
        self.0.set(self.0.get().saturating_add(d));
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Duration {
        self.0.get()
    }
    fn wait_until(&self, t: Duration) {
        if t > self.0.get() {
            self.0.set(t);
        }
    }
}

// ---------- задачи ----------

/// Источник задачи (HTML «task source»). Порядок: общий FIFO по времени
/// постановки для всех, кроме `Idle`; `Idle` — только когда остальные пусты. Задачи
/// `scheduler` страницы ([`post_prioritized_task`]) — в своих очередях приоритетов (ADR 133).
/// Источника кадров (HTML «rendering task source») среди них нет: его задачи
/// ([`request_frame`]) ставит только цикл — в свою очередь [`RENDERING`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSource {
    DomManipulation,
    UserInteraction,
    Networking,
    Timer,
    Idle,
}

/// Очередь задач кадра — после очередей [`TaskSource`], в общем FIFO не-`Idle`; голодающий
/// кадр — раньше них (ADR 125).
const RENDERING: usize = TaskSource::Idle as usize + 1;
/// Созревшие задачи с задержкой всех источников, кроме `Idle` (Chrome `delayed_work_queue`), — в
/// том же общем порядке, но не больше [`MAX_DELAYED_STARVATION_TASKS`] подряд.
const DELAYED: usize = RENDERING + 1;
const SOURCES: usize = DELAYED + 1;

/// Очереди, где стоят таймеры окна: без задержки и созревшие.
const TIMER_QUEUES: [usize; 2] = [TaskSource::Timer as usize, DELAYED];

/// Сколько созревших задач подряд исполняется, пока ждёт задача без задержки (Chrome
/// `kMaxDelayedStarvationTasks`, `task_queue_selector.h:171`): затем — одна без задержки.
const MAX_DELAYED_STARVATION_TASKS: usize = 3;

/// Нативная задача: `'static` замыкание без GC-ссылок (держать объект —
/// только через `Root`). `Err` — исключение, которое уходит в обработчик
/// неперехваченных ошибок.
type NativeTask = Box<dyn for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>>>;

/// Задача простоя ([`post_idle_task`]): получает срок периода простоя по часам цикла.
type IdleTask = Box<dyn for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Duration) -> Result<(), JsValue<'s>>>;

enum Work {
    Native(NativeTask),
    /// Отменяемая задача ([`post_prioritized_task`]; [`post_cancelable_delayed_task`] — без
    /// задержки или с наступившим сроком).
    Cancelable(u64, NativeTask),
    /// Задача простоя ([`post_idle_task`]).
    Idle(IdleTask),
    Timer(TimerKey),
    /// Кадр ([`request_frame`]) с временем своего тика.
    Frame(Duration),
    Rejection {
        kind: RejectionKind,
        promise: v8::Global<v8::Promise>,
        reason: v8::Global<v8::Value>,
    },
}

struct Task {
    seq: u64,
    /// Контекст постановки; собран — задача отбрасывается.
    ctx: Weak<Context>,
    work: Work,
}

/// Приоритет задачи `scheduler` (Prioritized Task Scheduling `TaskPriority`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskPriority {
    UserBlocking,
    UserVisible,
    Background,
}

/// Ранг источников [`TaskSource`] и кадра без голодания (Blink `kNormalPriority`).
const NORMAL_RANK: u8 = 7;

impl TaskPriority {
    /// Ранг очереди: меньше — раньше (Blink `task_priority.h`, `TaskPriority`: от
    /// `kHighPriorityContinuation` до `kLowPriority`; соответствие —
    /// `frame_scheduler_impl.cc:1164-1182`, `non_main_thread_task_queue.cc:114-137`).
    fn rank(self, continuation: bool) -> u8 {
        let task = match self {
            TaskPriority::UserBlocking => 5,
            TaskPriority::UserVisible => NORMAL_RANK,
            TaskPriority::Background => 9,
        };
        task - u8::from(continuation)
    }
}

/// Изменяемый приоритет, общий у владельца (`TaskSignal`) и его очередей: смена переставляет
/// и уже поставленные задачи (Blink `WebSchedulingTaskQueue::SetPriority`). `Send` — хранится в
/// GC-объекте полем `#[no_trace]`.
#[derive(Clone, Debug)]
pub struct SharedPriority(Arc<AtomicU8>);

impl SharedPriority {
    pub fn new(p: TaskPriority) -> Self {
        SharedPriority(Arc::new(AtomicU8::new(p as u8)))
    }
    pub fn get(&self) -> TaskPriority {
        match self.0.load(AtomicOrdering::Relaxed) {
            x if x == TaskPriority::UserBlocking as u8 => TaskPriority::UserBlocking,
            x if x == TaskPriority::Background as u8 => TaskPriority::Background,
            _ => TaskPriority::UserVisible,
        }
    }
    pub fn set(&self, p: TaskPriority) {
        self.0.store(p as u8, AtomicOrdering::Relaxed);
    }
}

/// Откуда приоритет задачи ([`post_prioritized_task`]).
#[derive(Clone, Debug)]
pub enum TaskPrioritySource {
    Fixed(TaskPriority),
    Shared(SharedPriority),
}

impl TaskPrioritySource {
    fn get(&self) -> TaskPriority {
        match self {
            TaskPrioritySource::Fixed(p) => *p,
            TaskPrioritySource::Shared(s) => s.get(),
        }
    }

    /// Одна очередь: тот же фиксированный приоритет или тот же владелец.
    fn same(&self, o: &Self) -> bool {
        match (self, o) {
            (TaskPrioritySource::Fixed(a), TaskPrioritySource::Fixed(b)) => a == b,
            (TaskPrioritySource::Shared(a), TaskPrioritySource::Shared(b)) => Arc::ptr_eq(&a.0, &b.0),
            _ => false,
        }
    }
}

/// Очередь задач одного источника приоритета; продолжения (`yield`) — отдельно от задач.
struct PriorityQueue {
    source: TaskPrioritySource,
    continuation: bool,
    tasks: VecDeque<Task>,
}

/// Непустые очереди приоритетов (Blink `DOMScheduler`: `fixed_priority_task_queues_`,
/// `signal_to_task_queue_map_`). Внутри очереди — по постановке.
#[derive(Default)]
struct PriorityQueues(Vec<PriorityQueue>);

impl PriorityQueues {
    fn push(&mut self, source: TaskPrioritySource, continuation: bool, task: Task) {
        match self.0.iter_mut().find(|q| q.continuation == continuation && q.source.same(&source)) {
            Some(q) => q.tasks.push_back(task),
            None => self.0.push(PriorityQueue { source, continuation, tasks: VecDeque::from([task]) }),
        }
    }

    /// Первая задача: ранг, номер постановки, номер очереди для [`Self::pop`].
    fn best(&self) -> Option<(u8, u64, usize)> {
        let front = |(i, q): (usize, &PriorityQueue)| Some((q.source.get().rank(q.continuation), q.tasks.front()?.seq, i));
        self.0.iter().enumerate().filter_map(front).min()
    }

    fn pop(&mut self, i: usize) -> Option<Task> {
        let task = self.0[i].tasks.pop_front();
        if self.0[i].tasks.is_empty() {
            self.0.swap_remove(i);
        }
        task
    }

    fn retain(&mut self, mut keep: impl FnMut(&Task) -> bool) {
        self.0.retain_mut(|q| {
            q.tasks.retain(&mut keep);
            !q.tasks.is_empty()
        });
    }

    fn len(&self) -> usize {
        self.0.iter().map(|q| q.tasks.len()).sum()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Ссылка цикла на таймер: владелец — слабо (таймер живёт, пока жив его
/// владелец, обычно окно), номер и серийный номер записи.
struct TimerKey {
    owner: cppgc::WeakPersistent<GcBox<Timers>>,
    id: i32,
    serial: u64,
    due: Duration,
}

struct TimerEntry {
    seq: u64,
    ctx: Weak<Context>,
    due: Duration,
    work: Delayed,
    /// Точный срок (Chromium `DelayPolicy::kPrecise`), [`precise`].
    precise: bool,
}

/// Что ждёт срока: таймер окна или нативная задача (`post_delayed_task`;
/// с серийным номером — отменяемая, [`post_cancelable_delayed_task`]).
enum Delayed {
    Timer(TimerKey),
    Native(TaskSource, NativeTask, Option<u64>),
    /// Отложенная задача [`post_prioritized_task`]: приоритет, продолжение, серийный номер.
    Prioritized(TaskPrioritySource, bool, NativeTask, u64),
}

impl Delayed {
    /// Серийный номер отменяемой записи.
    fn serial(&self) -> Option<u64> {
        match self {
            Delayed::Timer(k) => Some(k.serial),
            Delayed::Native(_, _, s) => *s,
            Delayed::Prioritized(.., s) => Some(*s),
        }
    }
}

impl TimerEntry {
    fn order(&self) -> (Duration, u64) {
        (self.due, self.seq)
    }
}

impl PartialEq for TimerEntry {
    fn eq(&self, o: &Self) -> bool {
        self.order() == o.order()
    }
}
impl Eq for TimerEntry {}
impl PartialOrd for TimerEntry {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for TimerEntry {
    // Куча `BinaryHeap` — максимальная: раньше срок (и раньше постановка) — больше.
    fn cmp(&self, o: &Self) -> Ordering {
        o.order().cmp(&self.order())
    }
}

impl TimerEntry {
    /// Запись ещё что-то исполнит: контекст жив, у таймера окна — владелец
    /// жив и номер не снят `clear_timer`.
    fn live(&self, armed: &HashSet<u64>) -> bool {
        !self.ctx.is_empty()
            && match &self.work {
                Delayed::Timer(k) => armed.contains(&k.serial) && erase(&k.owner).is_some(),
                Delayed::Native(_, _, serial) => serial.is_none_or(|s| armed.contains(&s)),
                Delayed::Prioritized(.., serial) => armed.contains(serial),
            }
    }
}

/// Сроки цикла: куча по сроку и постановке. Отмена таймера (`clear_timer`) —
/// за O(1): запись остаётся в куче мёртвой и снимается, дойдя до вершины;
/// куча чистится целиком, когда мёртвых отменённых больше половины.
#[derive(Default)]
struct TimerHeap {
    heap: BinaryHeap<TimerEntry>,
    /// Серийные номера таймеров окна, чьи записи в куче не отменены.
    armed: HashSet<u64>,
    /// Отменённые записи, ещё лежащие в куче.
    cancelled: usize,
}

#[cfg(feature = "testing")]
thread_local! {
    /// Записей кучи, пройденных обходами и снятием мёртвых с вершины (для тестов).
    static HEAP_STEPS: Cell<usize> = const { Cell::new(0) };
}

/// Записей кучи сроков, пройденных на этом потоке: обход `retain` и снятие
/// мёртвых с вершины (линейная цена таймеров — счёт, не время).
#[cfg(feature = "testing")]
pub(crate) fn timer_heap_steps() -> usize {
    HEAP_STEPS.with(Cell::get)
}

#[cfg(feature = "testing")]
fn count_steps(n: usize) {
    HEAP_STEPS.with(|c| c.set(c.get() + n));
}

#[cfg(not(feature = "testing"))]
fn count_steps(_: usize) {}

impl TimerHeap {
    fn push(&mut self, e: TimerEntry) {
        if let Some(serial) = e.work.serial() {
            self.armed.insert(serial);
        }
        self.heap.push(e);
    }

    /// Отмена записи таймера с серийным номером `serial` (если она в куче).
    fn cancel(&mut self, serial: u64) {
        if self.armed.remove(&serial) {
            self.cancelled += 1;
            if self.cancelled * 2 > self.heap.len() {
                self.retain(|_| true);
            }
        }
    }

    /// Снимает с вершины мёртвые записи (отменённые, с собранным владельцем
    /// или контекстом) и отдаёт живую вершину.
    fn peek(&mut self) -> Option<&TimerEntry> {
        while let Some(top) = self.heap.peek() {
            if top.live(&self.armed) {
                break;
            }
            let e = self.heap.pop().expect("peek");
            count_steps(1);
            self.forget(&e);
        }
        self.heap.peek()
    }

    fn pop(&mut self) -> Option<TimerEntry> {
        self.peek()?;
        let e = self.heap.pop().expect("peek");
        self.forget(&e);
        Some(e)
    }

    /// Запись вынута из кучи.
    fn forget(&mut self, e: &TimerEntry) {
        if let Some(serial) = e.work.serial()
            && !self.armed.remove(&serial)
        {
            self.cancelled -= 1;
        }
    }

    /// Оставляет живые записи, для которых `keep` — истина.
    fn retain(&mut self, mut keep: impl FnMut(&TimerEntry) -> bool) {
        count_steps(self.heap.len());
        let armed = std::mem::take(&mut self.armed);
        self.heap.retain(|e| e.live(&armed) && keep(e));
        self.armed = self
            .heap
            .iter()
            .filter_map(|e| e.work.serial())
            .collect();
        self.cancelled = 0;
    }

    /// Есть живая запись с точным сроком раньше `limit`. Вершина точная — без обхода.
    fn precise_before(&mut self, limit: Duration) -> bool {
        match self.peek() {
            Some(top) if top.due < limit && !top.precise => {}
            top => return top.is_some_and(|e| e.due < limit),
        }
        self.heap.iter().any(|e| e.precise && e.due < limit && e.live(&self.armed))
    }

    fn clear(&mut self) {
        *self = TimerHeap::default();
    }

    fn is_empty(&mut self) -> bool {
        self.peek().is_none()
    }
}

/// Таймеры окна в очереди ([`TIMER_QUEUES`]): без задержки они встают в [`TaskSource::Timer`]
/// сразу, созревшие — в [`DELAYED`] из [`TimerHeap`]. Отмена — как у кучи: за O(1), мёртвая
/// задача снимается, дойдя до начала очереди; отменённых больше половины — очередь чистится
/// целиком.
#[derive(Default)]
struct QueuedTimers {
    /// Серийные номера неотменённых таймеров очереди.
    armed: HashSet<u64>,
    /// Отменённые задачи, ещё стоящие в очереди.
    cancelled: usize,
}

impl QueuedTimers {
    fn pushed(&mut self, t: &Task) {
        if let Work::Timer(k) = &t.work {
            self.armed.insert(k.serial);
        }
    }

    /// Задача вынута из очереди.
    fn popped(&mut self, t: &Task) {
        if let Work::Timer(k) = &t.work
            && !self.armed.remove(&k.serial)
        {
            self.cancelled -= 1;
        }
    }

    /// Таймер не отменён, контекст и владелец живы; прочие задачи очереди — живые.
    fn live(&self, t: &Task) -> bool {
        match &t.work {
            Work::Timer(k) => self.armed.contains(&k.serial) && !t.ctx.is_empty() && erase(&k.owner).is_some(),
            _ => true,
        }
    }

    /// Отмена таймера `serial`; `false` — в очереди его нет.
    fn cancel(&mut self, q: &mut VecDeque<Task>, serial: u64) -> bool {
        if !self.armed.remove(&serial) {
            return false;
        }
        self.cancelled += 1;
        if self.cancelled * 2 > q.len() {
            self.sweep(q);
        }
        true
    }

    /// Снимает мёртвые задачи с начала очереди.
    fn trim(&mut self, q: &mut VecDeque<Task>) {
        while q.front().is_some_and(|t| !self.live(t)) {
            count_steps(1);
            let t = q.pop_front().expect("front");
            self.popped(&t);
        }
    }

    /// Снимает все мёртвые задачи; счёт — заново по очереди.
    fn sweep(&mut self, q: &mut VecDeque<Task>) {
        count_steps(q.len());
        q.retain(|t| self.live(t));
        *self = QueuedTimers::default();
        for t in q.iter() {
            self.pushed(t);
        }
    }
}

// ---------- кадры ----------

/// Тело кадра (HTML «update the rendering», ADR 042): область в контексте
/// главного окна и время тика кадра (`frame_time`) по часам цикла.
pub type FrameHook = for<'s, 'i> fn(&mut Scope<'s, 'i>, Duration);

/// Часы кадров (ADR 042 п. 1): сетка тиков `k · period` от нуля часов цикла,
/// кадр — по заказу, один в работе.
struct Frames {
    /// Период сетки; `None` — кадров нет, заказ ждёт.
    period: Option<Duration>,
    /// Тело кадра и контекст, в котором исполняется его задача.
    hook: Option<(FrameHook, Weak<Context>)>,
    /// Заказан кадр, который ещё не начался.
    requested: bool,
    /// Срок заказанного кадра (тик) и номер постановки — для порядка с таймерами.
    due: Option<(Duration, u64)>,
    /// Задача кадра в очереди [`RENDERING`] или исполняется.
    in_work: bool,
    /// Задача кадра исполняется.
    running: bool,
    /// Тик прошлого кадра.
    last: Option<Duration>,
    /// Конец задачи прошлого кадра по часам цикла, до первого кадра — начало часов
    /// (Blink `MainThreadOnly::last_frame_time`, `main_thread_scheduler_impl.cc:574`, `:2886`).
    last_end: Duration,
    /// Кадр голодает (Blink `RenderingPrioritizationState::kRenderingStarved`): задача кадра
    /// выбирается раньше задач источников, пока не исполнится (ADR 125).
    starved: bool,
}

/// Blink `kDefaultRenderingStarvationThreshold` (`main_thread_scheduler_impl.h:118-119`):
/// столько без кадра — и кадр получает приоритет.
const RENDERING_STARVATION_THRESHOLD: Duration = Duration::from_millis(100);

/// Первый тик сетки `k · period`, не раньше `now` и позже `last`.
fn next_tick(now: Duration, period: Duration, last: Option<Duration>) -> Duration {
    let p = period.as_nanos();
    let mut k = now.as_nanos().div_ceil(p);
    if let Some(l) = last {
        k = k.max(l.as_nanos() / p + 1);
    }
    Duration::from_nanos(u64::try_from(k.saturating_mul(p)).unwrap_or(u64::MAX))
}

// ---------- доставка из другого потока ----------

/// Обработчик доставки на потоке цикла: значение (`None` — ручка отброшена
/// без доставки).
type Arrival = Box<dyn for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Option<Box<dyn Any + Send>>) -> Result<(), JsValue<'s>>>;

/// Ожидаемая доставка: источник и контекст будущей задачи, обработчик.
struct Awaiting {
    source: TaskSource,
    ctx: Weak<Context>,
    arrival: Arrival,
}

/// Почтовый ящик цикла, общий с ручками [`Remote`], [`Sender`] и сигналами
/// других потоков. Ни изолята, ни кучи в нём нет: только номера и
/// `Send`-данные (ADR 014).
pub(crate) struct Shared {
    inbox: Mutex<Inbox>,
    ready: Condvar,
    /// Номер последней постановки: общий у задач цикла и доставок, поэтому доставка стоит в
    /// очереди там, где пришла (Chrome `PostImmediateTaskImpl` берёт номер на потоке отправителя).
    seq: AtomicU64,
    /// HTML «closing flag» цикла ([`TerminateHandle::close`]): задачи не исполняются
    /// и отбрасываются.
    pub(crate) closing: AtomicBool,
    /// Принудительное прерывание уже заказано ([`TerminateHandle::terminate`]).
    pub(crate) forcing: AtomicBool,
    /// Цикл отдал поток: [`run_worker`] вернулся или цикл уничтожен.
    pub(crate) yielded: Arc<AtomicBool>,
    /// Принудительное прерывание подано (поток-сторож): остаток входа исполняется
    /// под ним — исключения в обработчик ошибок не идут, микрозадачи отбрасываются.
    pub(crate) terminated: Arc<AtomicBool>,
}

/// Что пришло в ящик.
pub(crate) enum Delivery {
    /// Номер ожидания [`remote`] и значение (`None` — ручка отброшена без доставки).
    Remote(u64, Option<Box<dyn Any + Send>>),
    /// Сообщение канала [`channel`].
    Channel(u64, Box<dyn Any + Send>),
    /// Последний [`Sender`] канала отброшен.
    ChannelClosed(u64),
}

/// Доставка в ящике, её номер постановки и группа, в которой она числится «в пути».
struct Item {
    seq: u64,
    what: Delivery,
    group: Option<Arc<crate::workers::GroupInner>>,
}

#[derive(Default)]
struct Inbox {
    items: VecDeque<Item>,
    /// Цикл уничтожен: доставки отбрасываются.
    closed: bool,
    /// Пробуждения: доставки и сигналы без доставки (группа активности,
    /// остановка). Доставку считает и он: цикл разбирает ящик не только перед
    /// ожиданием (`has_pending` после `run_one` в [`run_worker`]), и доставка,
    /// пришедшая после снятия счётчика и уже разобранная в очередь, иначе
    /// не будила бы ожидание — задача стояла бы в очереди спящего цикла.
    pokes: u64,
    /// Группа активности цикла: доставки числятся в ней «в пути», пока цикл
    /// их не разобрал.
    group: Option<Arc<crate::workers::GroupInner>>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            inbox: Mutex::new(Inbox::default()),
            ready: Condvar::new(),
            seq: AtomicU64::new(0),
            closing: AtomicBool::new(false),
            forcing: AtomicBool::new(false),
            yielded: Arc::new(AtomicBool::new(false)),
            terminated: Arc::new(AtomicBool::new(false)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inbox> {
        self.inbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_seq(&self) -> u64 {
        // `Relaxed`: единый порядок изменений счётчика даёт рост и уникальность, данные передаёт замок ящика.
        self.seq.fetch_add(1, AtomicOrdering::Relaxed) + 1
    }

    /// Номер последней постановки.
    fn last_seq(&self) -> u64 {
        self.seq.load(AtomicOrdering::Relaxed)
    }

    pub(crate) fn post(&self, what: Delivery) {
        let mut inbox = self.lock();
        if inbox.closed {
            drop(inbox);
            // Значение освобождается вне замка.
            drop(what);
            return;
        }
        let group = inbox.group.clone();
        if let Some(g) = &group {
            g.sent();
        }
        // Под замком: порядок ящика — порядок номеров.
        let seq = self.next_seq();
        inbox.items.push_back(Item { seq, what, group });
        inbox.pokes += 1;
        drop(inbox);
        self.ready.notify_all();
    }

    /// Будит ожидание цикла без доставки.
    pub(crate) fn poke(&self) {
        self.lock().pokes += 1;
        self.ready.notify_all();
    }

    /// Счётчик пробуждений (снимается до проверок, после которых цикл ждёт).
    fn pokes(&self) -> u64 {
        self.lock().pokes
    }

    pub(crate) fn set_group(&self, group: Option<Arc<crate::workers::GroupInner>>) {
        self.lock().group = group;
    }

    fn closing(&self) -> bool {
        self.closing.load(AtomicOrdering::Acquire)
    }
}

/// Будит ожидание цикла из другого потока: условие остановки [`run_until_idle_or`] проверяется сразу, а не в
/// конце отрезка. Задачи цикла не ставит.
#[derive(Clone)]
pub struct LoopWaker(Arc<Shared>);

impl LoopWaker {
    pub fn wake(&self) {
        self.0.poke();
    }
}

/// Пробуждение этого цикла для других потоков.
pub fn waker(rs: &mut RuntimeScope<'_, '_>) -> LoopWaker {
    LoopWaker(state(rs.pin()).remote.clone())
}

/// Пробуждение цикла доставкой из другого потока или сигналом (группа
/// активности, остановка) — для [`Clock::wait_until_woken`].
pub struct Wake<'a> {
    shared: &'a Shared,
    /// Счётчик пробуждений до проверок цикла.
    pokes: u64,
}

impl Wake<'_> {
    /// Ждать доставку или пробуждение до реального срока `until` (`None` — без
    /// срока). `true` — доставка или пробуждение есть.
    pub fn wait(&self, until: Option<Instant>) -> bool {
        let mut inbox = self.shared.lock();
        loop {
            if !inbox.items.is_empty() || inbox.pokes != self.pokes {
                return true;
            }
            let timeout = match until {
                None => None,
                Some(u) => match u.checked_duration_since(Instant::now()) {
                    Some(d) if !d.is_zero() => Some(d),
                    _ => return false,
                },
            };
            inbox = match timeout {
                None => self.shared.ready.wait(inbox).unwrap_or_else(PoisonError::into_inner),
                Some(d) => {
                    self.shared
                        .ready
                        .wait_timeout(inbox, d)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

/// Ручка одной доставки в цикл событий из другого потока ([`remote`]): `Send`,
/// данных движка не содержит. [`Remote::deliver`] кладёт значение в почтовый
/// ящик цикла; поток цикла превращает его в задачу. Отброшена без доставки —
/// обработчик получит `None`. Цикл (`Runtime`) уничтожен раньше — доставка
/// тихо отбрасывается.
pub struct Remote<T: Send + 'static> {
    shared: Arc<Shared>,
    id: u64,
    sent: bool,
    _value: PhantomData<fn(T)>,
}

impl<T: Send + 'static> Remote<T> {
    /// Доставляет значение (с любого потока, в том числе с потока цикла).
    pub fn deliver(mut self, value: T) {
        self.sent = true;
        self.shared.post(Delivery::Remote(self.id, Some(Box::new(value))));
    }
}

impl<T: Send + 'static> Drop for Remote<T> {
    fn drop(&mut self) {
        if !self.sent {
            self.shared.post(Delivery::Remote(self.id, None));
        }
    }
}

/// Ожидание доставки из другого потока (сеть, таймеры процесса брокера): ручка
/// [`Remote`] уходит исполнителю, а `on_arrival` исполнится задачей источника
/// `source` в текущем контексте, когда значение придёт (`None` — ручка
/// отброшена без доставки). Правила замыкания — как у [`post_task`]
/// (`'static`, без `Gc`; объект — через `Root`, держится до исполнения или
/// сброса). Пока ожидание не завершено, цикл не простаивает ([`has_pending`],
/// [`run_until_idle`] ждут доставку). Контекст собран — ожидание снимается,
/// поздняя доставка отбрасывается.
pub fn remote<T, F>(cx: &mut Scope<'_, '_>, source: TaskSource, on_arrival: F) -> Remote<T>
where
    T: Send + 'static,
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Option<T>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    let detached = is_detached(s, ctx);
    let ctx = Weak::new(s, ctx);
    let st = state(s);
    let id = st.next_seq();
    if detached {
        // Снятый контекст: доставка отбрасывается (обработчика нет).
        return Remote { shared: st.remote.clone(), id, sent: false, _value: PhantomData };
    }
    let arrival: Arrival = Box::new(move |cx, value| {
        let value = value.map(|b| *b.downcast::<T>().expect("тип доставки задан ручкой"));
        on_arrival(cx, value)
    });
    st.awaiting.insert(id, Awaiting { source, ctx, arrival });
    Remote {
        shared: st.remote.clone(),
        id,
        sent: false,
        _value: PhantomData,
    }
}

/// Обработчик сообщений канала на потоке цикла.
type Handler = Rc<RefCell<dyn for<'s, 'i> FnMut(&mut Scope<'s, 'i>, Box<dyn Any + Send>) -> Result<(), JsValue<'s>>>>;

/// Канал ([`channel`]): источник и контекст задач, обработчик.
struct Channel {
    source: TaskSource,
    ctx: Weak<Context>,
    handler: Handler,
}

/// Общая часть копий [`Sender`]: последняя отброшена — канал закрывается.
struct SenderInner {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for SenderInner {
    fn drop(&mut self) {
        self.shared.post(Delivery::ChannelClosed(self.id));
    }
}

/// Многоразовая ручка доставки в цикл событий из любого потока ([`channel`]):
/// `Send + Sync + Clone`, данных движка не содержит. Каждое [`Sender::send`] —
/// отдельная задача на потоке цикла, в порядке отправки (из одного потока).
/// Цикл уничтожен или контекст канала собран (снят) — сообщения тихо
/// отбрасываются; последняя копия отброшена — обработчик освобождается после
/// уже отправленных сообщений.
pub struct Sender<T: Send + 'static> {
    inner: Arc<SenderInner>,
    _value: PhantomData<fn(T)>,
}

impl<T: Send + 'static> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Sender {
            inner: self.inner.clone(),
            _value: PhantomData,
        }
    }
}

impl<T: Send + 'static> Sender<T> {
    /// Отправляет значение (с любого потока, в том числе с потока цикла — всё
    /// равно задачей). Пока цикл его не разобрал, оно «в пути» в группе
    /// активности цикла ([`crate::event_loop::ActivityGroup`]).
    pub fn send(&self, value: T) {
        self.inner.shared.post(Delivery::Channel(self.inner.id, Box::new(value)));
    }
}

/// Закрепляет сигнатуру замыкания-обработчика (время жизни результата — от области).
fn handler_fn<F>(f: F) -> F
where
    F: for<'s, 'i> FnMut(&mut Scope<'s, 'i>, Box<dyn Any + Send>) -> Result<(), JsValue<'s>> + 'static,
{
    f
}

/// Межпотоковый канал в цикл событий (ADR 043 п. 2а): ручка [`Sender`] уходит
/// другим потокам, а `on_message` исполняется задачей источника `source` в
/// текущем контексте на каждое пришедшее значение. Правила замыкания — как у
/// [`post_task`] (`'static`, без `Gc`; объект — через `Root`, держится, пока
/// канал открыт). Открытый канал без сообщений цикл не держит
/// ([`has_pending`]); сообщение в ящике — держит. Контекст собран или снят —
/// канал закрывается, сообщения отбрасываются.
pub fn channel<T, F>(cx: &mut Scope<'_, '_>, source: TaskSource, on_message: F) -> Sender<T>
where
    T: Send + 'static,
    F: for<'s, 'i> FnMut(&mut Scope<'s, 'i>, T) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    let detached = is_detached(s, ctx);
    let ctx = Weak::new(s, ctx);
    let st = state(s);
    let id = st.next_seq();
    if !detached {
        let mut f = on_message;
        let handler: Handler = Rc::new(RefCell::new(handler_fn(move |cx, value| {
            let value = *value.downcast::<T>().expect("тип сообщения задан каналом");
            f(cx, value)
        })));
        st.channels.insert(id, Channel { source, ctx, handler });
    }
    Sender {
        inner: Arc::new(SenderInner {
            shared: st.remote.clone(),
            id,
        }),
        _value: PhantomData,
    }
}

/// Обработчик неперехваченной ошибки (HTML «report an exception»); зовётся в
/// контексте задачи. По умолчанию — `message` в stderr.
pub type ErrorHook = for<'s, 'i> fn(&mut Scope<'s, 'i>, &Uncaught<'s>);

/// Неперехваченная ошибка: исключение и сведения сообщения V8 (без
/// исполнения JS).
pub struct Uncaught<'s> {
    pub exception: JsValue<'s>,
    /// Текст V8: `Uncaught TypeError: …`; у прерванной сторожем задачи —
    /// `terminated by the watchdog: …`.
    pub message: String,
    pub resource: String,
    /// Строка места броска, с 1; 0 — места нет.
    pub line: u32,
    /// Столбец места броска, с 1 (как `ErrorEvent.colno`); 0 — места нет
    /// (V8 отдаёт -1, если у сообщения нет скрипта).
    pub column: u32,
    /// Задачу прервал поток-сторож ([`set_watchdog`]): исключения нет
    /// (`exception` — `undefined`), это не ошибка страницы.
    pub interrupted: bool,
    /// Флаг V8 `IsSharedCrossOrigin` сообщения (происхождение скрипта места
    /// броска): `false` — ошибку, возможно, надо приглушить (HTML «muted
    /// errors»; Blink решает ещё и по имени ресурса — это делает клей).
    pub shared_cross_origin: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectionKind {
    /// HTML `unhandledrejection`.
    Unhandled,
    /// HTML `rejectionhandled`.
    Handled,
}

/// Уведомление об отклонённом промисе (задача источника `DomManipulation`).
pub struct Rejection<'s> {
    pub kind: RejectionKind,
    pub promise: JsObject<'s>,
    pub reason: JsValue<'s>,
}

/// Обработчик уведомлений об отклонённых промисах; по умолчанию —
/// `Uncaught (in promise) …` в stderr для `Unhandled`.
pub type RejectionHook = for<'s, 'i> fn(&mut Scope<'s, 'i>, &Rejection<'s>);

/// Наблюдатель задач цикла (Blink `base::sequence_manager::TaskTimeObserver`): зовётся вокруг
/// каждой задачи вне JS; время — реальное, не часы цикла.
pub trait TaskObserver {
    fn will_process(&self, start: Instant);
    fn did_process(&self, start: Instant, end: Instant);
}

/// Пределы [`run_until_idle`]: число задач и время по часам цикла.
#[derive(Clone, Copy, Debug)]
pub struct RunLimits {
    pub max_tasks: usize,
    pub max_time: Duration,
}

impl Default for RunLimits {
    fn default() -> Self {
        RunLimits {
            max_tasks: usize::MAX,
            max_time: Duration::MAX,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// Задач и таймеров не осталось.
    Idle,
    TaskLimit,
    TimeLimit,
}

/// Что держит цикл событий после выхода `run_until_idle` по пределу ([`idle_reason`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleReason {
    /// Есть готовые к исполнению задачи или незавершённые доставки (загрузки).
    Busy { tasks: usize, loads: usize },
    /// Очередь пуста, загрузок нет: ближайший срок через `next_in` по часам цикла, всего сроков `timers`.
    Timer { next_in: Duration, timers: usize },
    /// Очередь пуста, ближайший срок — кадр анимации (`requestAnimationFrame`), таймеров раньше нет.
    Frame { next_in: Duration },
    /// Очередь пуста, ближайший срок — смена периода простоя (`requestIdleCallback`).
    IdlePeriod { next_in: Duration },
    /// Сроков и задач нет, цикл держит фоновая работа: задачи V8 (`engine`) или воркеры группы.
    Background { engine: bool, workers: bool },
}

pub(crate) struct EventLoop {
    clock: Rc<dyn Clock>,
    last_now: Duration,
    queues: [VecDeque<Task>; SOURCES],
    /// Очереди приоритетов ([`post_prioritized_task`]).
    prioritized: PriorityQueues,
    timers: TimerHeap,
    /// Таймеры окна, уже стоящие в очереди, — по номеру очереди.
    queued_timers: [QueuedTimers; SOURCES],
    /// Созревших задач подряд, исполненных при ждущей задаче без задержки (Chrome
    /// `immediate_starvation_count_`).
    delayed_run: usize,
    error_hook: ErrorHook,
    rejection_hook: RejectionHook,
    /// HTML «about-to-be-notified rejected promises list»: промис, причина и
    /// контекст создания промиса (текущий, если его нет).
    about_to_notify: Vec<(v8::Global<v8::Promise>, v8::Global<v8::Value>, v8::Global<Context>)>,
    /// Blink `Microtask::EnqueueEndOfCheckpointTask`: задачи конца ближайшей контрольной точки.
    end_of_checkpoint: Vec<(Weak<Context>, NativeTask)>,
    /// HTML «outstanding rejected promises weak set».
    outstanding: Vec<Weak<v8::Promise>>,
    /// Срок сторожа на один вход в JS сверху ([`set_watchdog`]).
    watchdog: Option<Duration>,
    /// Нативные микрозадачи в очереди V8 ([`queue_native_microtask`]): номер
    /// (данные функции-микрозадачи) → замыкание.
    native_micro: HashMap<u64, NativeTask>,
    /// Почтовый ящик для ручек [`Remote`] других потоков.
    remote: Arc<Shared>,
    /// Очередь задач переднего плана V8 изолята ([`attach_engine`]).
    engine: Option<Arc<crate::engine::Queue>>,
    /// Ожидаемые доставки ([`remote`]): номер → обработчик.
    awaiting: HashMap<u64, Awaiting>,
    /// Снятые контексты ([`detach_context`]) по хешу идентичности их глобального объекта:
    /// поиск — O(1), а не перебор всех снятых; собранные снимаются в `purge`.
    detached: HashMap<i32, Vec<Weak<Context>>>,
    /// Часы кадров ([`request_frame`]).
    frames: Frames,
    /// Периоды простоя (Blink `IdleHelper`): когда открыта очередь `Idle`.
    idle: idle::IdleHelper,
    /// Последняя выбранная задача — из очереди `Idle`.
    picked_idle: bool,
    /// Наблюдатель задач ([`set_task_observer`]).
    observer: Option<Rc<dyn TaskObserver>>,
    /// Открытые каналы ([`channel`]): номер → обработчик.
    channels: HashMap<u64, Channel>,
    /// Членство в группе активности ([`crate::event_loop::join_group`]).
    pub(crate) group: Option<crate::workers::Membership>,
}

impl Drop for EventLoop {
    /// Цикл уничтожен (`Runtime::drop`, изолят ещё жив): ящик закрывается —
    /// поздние доставки отбрасываются на своём потоке; пришедшие, но не
    /// разобранные значения и обработчики освобождаются здесь; цикл выходит из
    /// группы активности и отдал поток.
    fn drop(&mut self) {
        let items = {
            let mut inbox = self.remote.lock();
            inbox.closed = true;
            inbox.group = None;
            std::mem::take(&mut inbox.items)
        };
        for item in items {
            if let Some(g) = item.group {
                g.received(1);
            }
            drop(item.what);
        }
        if let Some(m) = self.group.take() {
            m.leave();
        }
        if let Some(q) = self.engine.take() {
            crate::engine::unregister(&q);
        }
        self.remote.yielded.store(true, AtomicOrdering::SeqCst);
    }
}

impl EventLoop {
    /// Срок кадра наступил: задача кадра с временем тика — в очередь [`RENDERING`],
    /// в контексте тела.
    fn queue_frame(&mut self, tick: Duration) {
        self.frames.due = None;
        let Some((_, ctx)) = &self.frames.hook else {
            return;
        };
        let ctx = ctx.clone();
        self.frames.requested = false;
        self.frames.in_work = true;
        self.push_at(RENDERING, ctx, Work::Frame(tick));
    }

    /// Срок кадра наступил, пока шла задача: кадр встаёт в очередь раньше задачи, которую
    /// ставят сейчас. Chrome: `BeginMainFrame` ставит поток композитора в момент тика
    /// (`cc/trees/proxy_impl.cc:848`), номер — при постановке. Созревший за ту же задачу таймер
    /// номера ещё не имеет (`task_queue_impl.cc:689` — при выборе), поэтому кадра не держит, даже
    /// если его срок раньше тика.
    fn queue_due_frame(&mut self) {
        let Some((tick, _)) = self.frames.due else {
            return;
        };
        if tick <= self.now() {
            self.purge_frame_hook();
            self.queue_frame(tick);
        }
    }

    pub(crate) fn new() -> Self {
        EventLoop {
            clock: Rc::new(HostClock::new()),
            last_now: Duration::ZERO,
            queues: Default::default(),
            prioritized: Default::default(),
            timers: TimerHeap::default(),
            queued_timers: Default::default(),
            delayed_run: 0,
            error_hook: default_error_hook,
            rejection_hook: default_rejection_hook,
            about_to_notify: Vec::new(),
            end_of_checkpoint: Vec::new(),
            outstanding: Vec::new(),
            watchdog: None,
            native_micro: HashMap::new(),
            remote: Arc::new(Shared::new()),
            engine: None,
            channels: HashMap::new(),
            group: None,
            awaiting: HashMap::new(),
            detached: HashMap::new(),
            frames: Frames {
                period: None,
                hook: None,
                requested: false,
                due: None,
                in_work: false,
                running: false,
                last: None,
                // `HostClock` идёт от создания цикла.
                last_end: Duration::ZERO,
                starved: false,
            },
            idle: idle::IdleHelper::new(),
            picked_idle: false,
            observer: None,
        }
    }

    fn next_seq(&self) -> u64 {
        self.remote.next_seq()
    }

    fn now(&mut self) -> Duration {
        let t = self.clock.now().max(self.last_now);
        self.last_now = t;
        t
    }

    /// Задачи снятых контекстов сюда не доходят: их не ставят ([`is_detached`]), а уже
    /// стоявшие снимает [`detach_context`].
    fn push(&mut self, source: TaskSource, ctx: Weak<Context>, work: Work) {
        self.push_at(source as usize, ctx, work);
    }

    /// В очередь с номером `queue` (источник или [`RENDERING`]). Цикл
    /// закрывается — задача отбрасывается.
    fn push_at(&mut self, queue: usize, ctx: Weak<Context>, work: Work) {
        let seq = self.next_seq();
        self.enqueue(queue, Task { seq, ctx, work });
    }

    /// Задача с выданным номером — в конец очереди; порядок с более поздними у доставок
    /// восстанавливает [`Self::take_deliveries`].
    fn enqueue(&mut self, queue: usize, task: Task) {
        if self.remote.closing() {
            return;
        }
        self.queued_timers[queue].pushed(&task);
        self.queues[queue].push_back(task);
        if queue == TaskSource::Idle as usize {
            let now = self.now();
            self.idle.posted(now);
        }
    }

    /// Задача без задержки — в очередь при постановке (Chrome `TaskQueueImpl::PostImmediateTaskImpl`,
    /// `task_queue_impl.cc:414`); задержанная получает номер, созрев ([`Self::next_task`]). Кадр,
    /// чей срок наступил, — раньше неё.
    fn push_immediate(&mut self, source: TaskSource, ctx: Weak<Context>, work: Work) {
        self.queue_due_frame();
        self.push(source, ctx, work);
    }

    /// Снимает мёртвые таймеры с начала очереди: готовой работой они не считаются.
    fn trim_timers(&mut self) {
        for i in TIMER_QUEUES {
            self.queued_timers[i].trim(&mut self.queues[i]);
        }
    }

    /// Обстановка для решений периодов простоя: пробуждение цикла — ближайший срок таймера,
    /// отложенной задачи или заказанного кадра.
    fn idle_env(&mut self) -> idle::Env {
        idle::Env {
            now: self.now(),
            wake: self.next_due_tasks(),
            queued: !self.queues[TaskSource::Idle as usize].is_empty(),
            seq: self.remote.last_seq(),
        }
    }

    /// Ждут ли кадр (заказан со сроком или в работе): иначе длинный период простоя.
    fn frames_expected(&self) -> bool {
        self.frames.due.is_some() || self.frames.in_work
    }

    /// В очередь приоритета `source` ([`post_prioritized_task`]); номер постановки — общий с
    /// источниками. Цикл закрывается — задача отбрасывается.
    fn push_prioritized(&mut self, source: TaskPrioritySource, continuation: bool, ctx: Weak<Context>, work: Work) {
        if self.remote.closing() {
            return;
        }
        let seq = self.next_seq();
        self.prioritized.push(source, continuation, Task { seq, ctx, work });
    }

    /// Задача исполнилась (Blink `DidProcessIdleTask` для задачи простоя, затем
    /// `DidProcessTask` наблюдателя задач периода).
    fn idle_after_task(&mut self, was_idle: bool) {
        let e = self.idle_env();
        if was_idle {
            let front = self.queues[TaskSource::Idle as usize].front().map(|t| t.seq);
            self.idle.after_idle_task(&e, front);
        }
        let e = self.idle_env();
        self.idle.after_task(&e);
    }

    /// Пришедшие задачи V8 (`crate::engine`); цикл закрывается — отбрасываются.
    fn take_engine(&mut self) -> Vec<v8::Task> {
        let Some(q) = &self.engine else {
            return Vec::new();
        };
        let tasks = q.take();
        if self.remote.closing() {
            return Vec::new();
        }
        tasks
    }

    /// Пришедшие доставки — в очереди своих источников на место по номеру, полученному при
    /// приходе ([`Shared::post`]): задачи, поставленные после прихода, уже могли встать;
    /// отброшенные ручки — обработчик с `None`. Обработчик снятого ожидания
    /// или закрытого канала (собран контекст) не ищется — значение
    /// отбрасывается. Разобранное перестаёт быть «в пути» в группе активности
    /// после того, как цикл отмечен занятым.
    fn take_deliveries(&mut self) {
        let items = std::mem::take(&mut self.remote.lock().items);
        if items.is_empty() {
            return;
        }
        self.group_busy();
        // Очереди, где доставка встала за более поздней задачей.
        let mut late = [false; SOURCES];
        for Item { seq, what, group } in items {
            match what {
                Delivery::Remote(id, value) => {
                    if let Some(a) = self.awaiting.remove(&id) {
                        let arrival = a.arrival;
                        let task: NativeTask = Box::new(move |cx| arrival(cx, value));
                        late[a.source as usize] |= self.is_late(a.source, seq);
                        self.enqueue(a.source as usize, Task { seq, ctx: a.ctx, work: Work::Native(task) });
                    }
                }
                Delivery::Channel(id, value) => {
                    if let Some(c) = self.channels.get(&id) {
                        let handler = c.handler.clone();
                        let (source, ctx) = (c.source, c.ctx.clone());
                        let task: NativeTask = Box::new(move |cx| (handler.borrow_mut())(cx, value));
                        late[source as usize] |= self.is_late(source, seq);
                        self.enqueue(source as usize, Task { seq, ctx, work: Work::Native(task) });
                    }
                }
                Delivery::ChannelClosed(id) => drop(self.channels.remove(&id)),
            }
            if let Some(g) = group {
                g.received(1);
            }
        }
        for (q, _) in self.queues.iter_mut().zip(late).filter(|(_, late)| *late) {
            // Два возрастающих ряда: устойчивая сортировка сливает их за линейное время.
            q.make_contiguous().sort_by_key(|t| t.seq);
        }
    }

    /// В очереди `source` уже стоит задача, поставленная после номера `seq`.
    fn is_late(&self, source: TaskSource, seq: u64) -> bool {
        self.queues[source as usize].back().is_some_and(|t| t.seq > seq)
    }

    /// Цикл закрывается: всё, что ждёт исполнения, отбрасывается.
    fn discard_all(&mut self) {
        self.take_deliveries();
        for q in &mut self.queues {
            q.clear();
        }
        self.prioritized.retain(|_| false);
        self.timers.clear();
        self.queued_timers = Default::default();
        self.awaiting.clear();
        self.channels.clear();
        self.frames.requested = false;
        self.frames.due = None;
        self.frames.in_work = false;
        self.idle.end();
    }

    /// Цикл занят (членство в группе активности).
    pub(crate) fn group_busy(&mut self) {
        if let Some(m) = &mut self.group {
            m.set_idle(false);
        }
    }

    /// Цикл простаивает: ничего не ждёт исполнения (членство в группе активности).
    pub(crate) fn group_idle(&mut self) {
        if let Some(m) = &mut self.group {
            m.set_idle(true);
        }
    }

    /// Остальные циклы группы простаивают и сообщений в пути нет (без группы — да).
    fn group_quiet(&self) -> bool {
        self.group.as_ref().is_none_or(|m| m.quiet())
    }

    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.remote
    }

    /// Срок кадра — по заказу, если есть период и тело и кадр не в работе:
    /// первый тик сетки не раньше `now` и позже прошлого кадра.
    fn schedule_frame(&mut self) {
        let f = &self.frames;
        if !f.requested || f.in_work || f.due.is_some() {
            return;
        }
        let Some(period) = self.frame_period() else {
            return;
        };
        let last = self.frames.last;
        let tick = next_tick(self.now(), period, last);
        let seq = self.next_seq();
        self.frames.due = Some((tick, seq));
    }

    /// Период кадров, если кадры есть: без периода или тела кадров нет, заказ ждёт.
    fn frame_period(&self) -> Option<Duration> {
        let f = &self.frames;
        f.period.filter(|_| f.hook.is_some())
    }

    /// Контекст тела кадра собран — тела нет, срок снят (заказ остаётся).
    fn purge_frame_hook(&mut self) {
        if self.frames.hook.as_ref().is_some_and(|(_, c)| c.is_empty()) {
            self.frames.hook = None;
            self.frames.due = None;
        }
    }

    /// Задача исполнилась, `end` — её конец по часам цикла (Blink
    /// `UpdateRenderingPrioritizationStateOnTaskCompleted`, `main_thread_scheduler_impl.cc:2870-2911`):
    /// кадр (`frame` — его тело начало работу) снимает голодание и отмечает конец; иначе кадр
    /// голодает, если с конца прошлого прошло не меньше порога. Ввода и render-blocking с
    /// отдельными приоритетами у цикла нет — их ветвей тоже (ADR 125, долги).
    fn rendering_after_task(&mut self, frame: bool, end: Duration) {
        let f = &mut self.frames;
        if frame {
            f.last_end = end;
            f.starved = false;
        } else if end.saturating_sub(f.last_end) >= RENDERING_STARVATION_THRESHOLD {
            f.starved = true;
        }
    }

    /// Кадр кончился или его задача снята: кадр больше не в работе, заказ — на срок.
    fn frame_done(&mut self) {
        self.frames.in_work = false;
        self.schedule_frame();
    }

    /// Ближайший срок задачи: таймер (и отложенная задача) или кадр.
    fn next_due_tasks(&mut self) -> Option<Duration> {
        let t = self.timers.peek().map(|e| e.due);
        let f = self.frames.due.map(|(d, _)| d);
        match (t, f) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Ближайший срок: таймер, кадр или смена периода простоя при непустой очереди `Idle`.
    fn next_due(&mut self) -> Option<Duration> {
        let queued = !self.queues[TaskSource::Idle as usize].is_empty();
        match (self.next_due_tasks(), self.idle.due(queued)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Ближайшее пробуждение требует точного ожидания (Chromium
    /// `SequenceManagerImpl::NextWakeUpNeedsHighRes`): есть точный срок, и он раньше
    /// ближайшего гибкого с его допуском [`precise::LEEWAY`].
    fn needs_precise_wait(&mut self) -> bool {
        let queued = !self.queues[TaskSource::Idle as usize].is_empty();
        let precise_frames = self.frames.period.is_some_and(|p| p < precise::MAX_DELAY);
        let frame = self.frames.due.map(|(d, _)| d);
        let timer = self.timers.peek().filter(|e| !e.precise).map(|e| e.due);
        let flexible = [timer, self.idle.due(queued), frame.filter(|_| !precise_frames)];
        let limit = flexible.into_iter().flatten().min().map_or(Duration::MAX, |d| d.saturating_add(precise::LEEWAY));
        frame.is_some_and(|d| precise_frames && d < limit) || self.timers.precise_before(limit)
    }

    /// [`known_work`].
    fn known_work(&mut self) -> Option<Duration> {
        self.trim_timers();
        let ready = self.engine.as_ref().is_some_and(|q| q.has_ready());
        if ready || !self.prioritized.is_empty() || self.queues.iter().any(|q| !q.is_empty()) {
            return Some(Duration::ZERO);
        }
        let now = self.now();
        // Кадр, заказанный в теле кадра, срок получит после него.
        let ordered = self.frames.requested && self.frames.due.is_none();
        let next = self.frame_period().filter(|_| ordered).map(|p| next_tick(now, p, self.frames.last));
        let due = [self.next_due_tasks(), next].into_iter().flatten().min()?;
        Some(due.saturating_sub(now))
    }

    /// Снимает собранные тело кадра и снятые контексты; мёртвые записи сроков
    /// снимаются с вершины кучи (`TimerHeap::peek`) и с начала очереди, а не обходом.
    fn purge(&mut self) {
        self.purge_frame_hook();
        self.trim_timers();
        self.detached.retain(|_, v| {
            v.retain(|d| !d.is_empty());
            !v.is_empty()
        });
    }

    /// Причина, по которой цикл не пуст (только чтение состояния); `engine` — фоновая работа V8.
    fn idle_reason(&mut self, engine: bool) -> IdleReason {
        // Очередь простоя (`requestIdleCallback`) ждёт периода простоя — это срок, не готовая задача.
        let idle_q = TaskSource::Idle as usize;
        self.trim_timers();
        let sources: usize = self.queues.iter().enumerate().filter(|(i, _)| *i != idle_q).map(|(_, q)| q.len()).sum();
        let cancelled: usize = self.queued_timers.iter().map(|t| t.cancelled).sum();
        let tasks = sources - cancelled + self.prioritized.len();
        let loads = self.awaiting.len();
        if tasks > 0 || loads > 0 {
            return IdleReason::Busy { tasks, loads };
        }
        let engine = engine || self.engine.as_ref().is_some_and(|q| q.has_ready());
        let workers = !self.group_quiet();
        if engine || workers {
            return IdleReason::Background { engine, workers };
        }
        let now = self.now();
        let left = |d: Duration| d.saturating_sub(now);
        let timers = self.timers.heap.len().saturating_sub(self.timers.cancelled);
        let timer = self.timers.peek().map(|e| e.due);
        let frame = self.frames.due.map(|(d, _)| d);
        let queued = !self.queues[TaskSource::Idle as usize].is_empty();
        let idle = self.idle.due(queued);
        let min = [timer, frame, idle].into_iter().flatten().min();
        match min {
            None => IdleReason::Busy { tasks, loads },
            Some(d) if timer == Some(d) => IdleReason::Timer { next_in: left(d), timers },
            Some(d) if frame == Some(d) => IdleReason::Frame { next_in: left(d) },
            Some(d) => IdleReason::IdlePeriod { next_in: left(d) },
        }
    }

    fn has_pending(&mut self) -> bool {
        if self.remote.closing() {
            self.discard_all();
            return false;
        }
        self.purge();
        self.take_deliveries();
        self.awaiting.retain(|_, a| !a.ctx.is_empty());
        self.channels.retain(|_, c| !c.ctx.is_empty());
        !self.timers.is_empty()
            || self.frames.due.is_some()
            || self.queues.iter().any(|q| !q.is_empty())
            || !self.prioritized.is_empty()
            || !self.awaiting.is_empty()
    }

    /// Отложенный `EnableLongIdlePeriod` (управляющая задача Blink — раньше всех), таймеры и
    /// кадр со сроком — в очереди (по сроку, затем по постановке), затем голодающий кадр
    /// (ADR 125), затем самая ранняя задача не-`Idle` среди источников и очередей приоритетов
    /// (ADR 133: приоритет, затем постановка; источники — [`NORMAL_RANK`]), иначе первая
    /// задача `Idle`, если её пускает период простоя.
    fn next_task(&mut self) -> Option<Task> {
        if self.remote.closing() {
            self.discard_all();
            return None;
        }
        self.take_deliveries();
        self.purge_frame_hook();
        let now = self.now();
        if self.idle.enable_at.is_some_and(|t| t <= now) {
            let e = self.idle_env();
            self.idle.enable_long(&e);
        }
        loop {
            let timer = self.timers.peek().map(TimerEntry::order).filter(|o| o.0 <= now);
            let frame = self.frames.due.filter(|o| o.0 <= now);
            match (timer, frame) {
                (_, Some(f)) if timer.is_none_or(|t| f < t) => self.queue_frame(f.0),
                (Some(_), _) => {
                    let e = self.timers.pop().expect("peek");
                    match e.work {
                        Delayed::Timer(key) => self.push_at(DELAYED, e.ctx, Work::Timer(key)),
                        Delayed::Native(source, f, serial) => {
                            let queue = if source == TaskSource::Idle { source as usize } else { DELAYED };
                            let work = match serial {
                                Some(serial) => Work::Cancelable(serial, f),
                                None => Work::Native(f),
                            };
                            self.push_at(queue, e.ctx, work)
                        }
                        Delayed::Prioritized(source, continuation, f, serial) => {
                            self.push_prioritized(source, continuation, e.ctx, Work::Cancelable(serial, f))
                        }
                    }
                }
                _ => break,
            }
        }
        let delayed_run = std::mem::take(&mut self.delayed_run);
        // Голодающий кадр (Blink: очередь кадра — `kVeryHighPriority`,
        // `main_thread_scheduler_impl.cc:2957-2960`) — раньше задач источников.
        if self.frames.starved && !self.queues[RENDERING].is_empty() {
            return self.queues[RENDERING].pop_front();
        }
        self.trim_timers();
        let idle = TaskSource::Idle as usize;
        let best = (0..SOURCES)
            .filter(|&i| i != idle && i != DELAYED)
            .filter_map(|i| self.queues[i].front().map(|t| (t.seq, i)))
            .min();
        let prioritized = self.prioritized.best().filter(|&(rank, seq, _)| best.is_none_or(|(s, _)| (rank, seq) < (NORMAL_RANK, s)));
        // Самая ранняя задача без задержки: `(ранг, номер)`.
        let immediate = prioritized.map(|(rank, seq, _)| (rank, seq)).or(best.map(|(seq, _)| (NORMAL_RANK, seq)));
        if let Some(seq) = self.queues[DELAYED].front().map(|t| t.seq) {
            // Ждёт ли задача без задержки того же ранга (Chrome `ChooseWithPriority`).
            let waiting = immediate.is_some_and(|(rank, _)| rank == NORMAL_RANK);
            let starved = waiting && delayed_run >= MAX_DELAYED_STARVATION_TASKS;
            if !starved && immediate.is_none_or(|i| (NORMAL_RANK, seq) < i) {
                self.delayed_run = if waiting { delayed_run + 1 } else { 0 };
                return self.pop_queue(DELAYED);
            }
        }
        if let Some((_, _, i)) = prioritized {
            return self.prioritized.pop(i);
        }
        if let Some((_, i)) = best {
            return self.pop_queue(i);
        }
        if !self.idle_runnable() {
            return None;
        }
        self.picked_idle = true;
        self.queues[idle].pop_front()
    }

    fn pop_queue(&mut self, queue: usize) -> Option<Task> {
        let task = self.queues[queue].pop_front()?;
        self.queued_timers[queue].popped(&task);
        Some(task)
    }

    /// Очередь `Idle` не пуста и других готовых задач нет: шаги Blink перед выбором задачи
    /// простоя (`IdleHelper::before_idle`) и пускает ли период её первую задачу.
    fn idle_runnable(&mut self) -> bool {
        let Some(front) = self.queues[TaskSource::Idle as usize].front().map(|t| t.seq) else {
            return false;
        };
        let e = self.idle_env();
        let frames = self.frames_expected();
        self.idle.before_idle(&e, frames);
        self.idle.eligible(front)
    }
}

pub(crate) fn state(isolate: &mut v8::Isolate) -> &mut EventLoop {
    isolate
        .get_slot_mut::<EventLoop>()
        .expect("Runtime без цикла событий")
}

/// Вход прерван: сторожем или принудительным прерыванием воркера
/// ([`TerminateHandle::terminate`]).
fn interrupted(isolate: &mut v8::Isolate) -> bool {
    crate::watchdog::fired() || state(isolate).remote.terminated.load(AtomicOrdering::Acquire)
}

// ---------- глубина JS и контрольная точка ----------

thread_local! {
    /// Вызовы JS из нативного кода ядра и колбэки из JS в нативный код,
    /// которые сейчас на стеке. 0 — стек JS пуст (если клей сам не вошёл в
    /// JS мимо ядра: тогда контрольную точку ставит он, `glue::microtask_checkpoint`).
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static CHECKPOINTING: Cell<bool> = const { Cell::new(false) };
    /// Идёт задача цикла (вложенный цикл запрещён).
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    /// Исполнено задач циклами потока ([`task_count_for_testing`]).
    static TASKS: Cell<u64> = const { Cell::new(0) };
    /// Идёт задача V8 ([`run_engine_task`]): её исключения сообщает [`on_message`].
    static ENGINE_TASK: Cell<bool> = const { Cell::new(false) };
}

/// На стеке есть JS или колбэк из JS (любой колбэк проходит `protect`).
#[cfg(feature = "testing")]
pub(crate) fn js_on_stack() -> bool {
    DEPTH.with(Cell::get) != 0
}

/// Отметка «на стеке JS или колбэк из JS»; снимается при выходе и раскрутке.
pub(crate) struct InJs(());

impl InJs {
    #[inline]
    pub(crate) fn enter() -> Self {
        // Сторож сработал — JS этого входа прерывается сразу.
        crate::watchdog::sticky();
        DEPTH.with(|d| d.set(d.get() + 1));
        InJs(())
    }
}

impl Drop for InJs {
    #[inline]
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Аналог Blink `v8::MicrotasksScope` (`kRunMicrotasks`, `V8RunMicrotasksScope`): пока
/// исполняется `f`, контрольные точки отложены (глубина [`InJs`] не 0) — и после
/// колбэков JS, и в конце вложенных областей; при выходе из верхней области (стек JS
/// пуст) — контрольная точка. Внутри колбэка из JS — только отсрочка, точку поставит
/// возврат из верхнего колбэка.
pub fn microtasks_scope<'s, 'i, R>(cx: &mut Scope<'s, 'i>, f: impl FnOnce(&mut Scope<'s, 'i>) -> R) -> R {
    let r = {
        let _defer = InJs::enter();
        f(cx)
    };
    checkpoint(cx.pin());
    r
}

struct Flag(&'static std::thread::LocalKey<Cell<bool>>);
impl Drop for Flag {
    fn drop(&mut self) {
        self.0.with(|f| f.set(false));
    }
}

/// HTML «perform a microtask checkpoint», если стек JS пуст: микрозадачи V8
/// до опустошения очереди, затем «notify about rejected promises» (задачи
/// `DomManipulation`). Внутри вложенного вызова и повторно — ничего. Вход
/// прерван сторожем — очередь отбрасывается, а не исполняется.
pub(crate) fn checkpoint(scope: &mut PinScope<'_, '_, ()>) {
    if DEPTH.with(Cell::get) != 0 || CHECKPOINTING.with(Cell::get) {
        return;
    }
    CHECKPOINTING.with(|f| f.set(true));
    let _reset = Flag(&CHECKPOINTING);
    if interrupted(scope) {
        crate::watchdog::drain(scope);
        state(scope).end_of_checkpoint.clear();
    } else {
        scope.perform_microtask_checkpoint();
        run_end_of_checkpoint(scope);
    }
    let list = std::mem::take(&mut state(scope).about_to_notify);
    for (p, reason, ctx) in list {
        let ctx = Local::new(scope, &ctx);
        // Blink `RejectedPromises::Message::Report`: у снятого контекста (`!ContextIsValid`)
        // ни события, ни сообщения.
        if is_detached(scope, ctx) {
            continue;
        }
        let ctx = Weak::new(scope, ctx);
        state(scope).push(
            TaskSource::DomManipulation,
            ctx,
            Work::Rejection {
                kind: RejectionKind::Unhandled,
                promise: p,
                reason,
            },
        );
    }
}

/// Задачи [`queue_end_of_checkpoint_task`] по порядку постановки, каждая в своём контексте
/// (снятый или собранный — пропуск); `Err` — в обработчик неперехваченных ошибок.
fn run_end_of_checkpoint(p: &mut PinScope<'_, '_, ()>) {
    let list = std::mem::take(&mut state(p).end_of_checkpoint);
    for (ctx, f) in list {
        v8::scope!(let hs, p);
        let Some(ctx) = ctx.to_local(hs) else { continue };
        if is_detached(hs, ctx) {
            continue;
        }
        let cs = &mut v8::ContextScope::new(hs, ctx);
        v8::scope!(let s, cs);
        if let Err(exc) = f(Scope::from_pin(s)) {
            report(s, exc.0, None);
        }
    }
}

/// Колбэк V8 об отклонении без обработчика и о позднем обработчике. JS не
/// исполняет, только учёт.
pub(crate) extern "C" fn on_promise_reject(msg: v8::PromiseRejectMessage) {
    let r = catch_unwind(AssertUnwindSafe(|| {
        v8::callback_scope!(unsafe cb, &msg);
        v8::scope!(let scope, cb);
        let promise = msg.get_promise();
        match msg.get_event() {
            v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
                let reason = msg
                    .get_value()
                    .unwrap_or_else(|| v8::undefined(scope).into());
                let ctx = promise
                    .get_creation_context(scope)
                    .unwrap_or_else(|| scope.get_current_context());
                let p = v8::Global::new(scope, promise);
                let r = v8::Global::new(scope, reason);
                let c = v8::Global::new(scope, ctx);
                state(scope).about_to_notify.push((p, r, c));
            }
            v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
                let st = state(scope);
                if let Some(i) = st.about_to_notify.iter().position(|(g, ..)| *g == promise) {
                    st.about_to_notify.remove(i);
                    return;
                }
                let Some(i) = st.outstanding.iter().position(|w| *w == promise) else {
                    return;
                };
                st.outstanding.remove(i);
                let reason = promise.result(scope);
                let ctx = promise
                    .get_creation_context(scope)
                    .unwrap_or_else(|| scope.get_current_context());
                if is_detached(scope, ctx) {
                    return;
                }
                let ctx = Weak::new(scope, ctx);
                let p = v8::Global::new(scope, promise);
                let r = v8::Global::new(scope, reason);
                state(scope).push(
                    TaskSource::DomManipulation,
                    ctx,
                    Work::Rejection {
                        kind: RejectionKind::Handled,
                        promise: p,
                        reason: r,
                    },
                );
            }
            _ => {}
        }
    }));
    if r.is_err() {
        eprintln!("untra-js: panic while tracking rejected promises");
    }
}

// ---------- сообщения об ошибках ----------

fn default_error_hook(_cx: &mut Scope<'_, '_>, u: &Uncaught<'_>) {
    eprintln!("{}", u.message);
}

fn default_rejection_hook(cx: &mut Scope<'_, '_>, r: &Rejection<'_>) {
    if r.kind == RejectionKind::Unhandled {
        let s = cx.pin();
        let m = v8::Exception::create_message(s, r.reason.0).get(s);
        let m = m.to_rust_string_lossy(s);
        let m = m.strip_prefix("Uncaught ").unwrap_or(&m);
        eprintln!("Uncaught (in promise) {m}");
    }
}

/// Передаёт исключение обработчику неперехваченных ошибок (`message` —
/// сообщение `TryCatch`, иначе строится по исключению). Под прерыванием
/// (сторож, принудительное прерывание воркера) — ничего: это не исключение страницы, о прерывании сообщает вход.
pub(crate) fn report<'s>(
    scope: &mut PinScope<'s, '_>,
    exc: Local<'s, v8::Value>,
    message: Option<Local<'s, v8::Message>>,
) {
    if interrupted(scope) || scope.is_execution_terminating() {
        return;
    }
    let msg = message.unwrap_or_else(|| v8::Exception::create_message(scope, exc));
    let text = msg.get(scope).to_rust_string_lossy(scope);
    let resource = msg
        .get_script_resource_name(scope)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    // Нет места — V8 отдаёт строку -1 (`None`) и столбец -1 (`usize::MAX`).
    let line = msg
        .get_line_number(scope)
        .and_then(|l| u32::try_from(l).ok())
        .unwrap_or(0);
    let column = u32::try_from(msg.get_start_column())
        .ok()
        .and_then(|c| c.checked_add(1))
        .filter(|_| line != 0)
        .unwrap_or(0);
    let u = Uncaught {
        exception: JsValue(exc),
        message: text,
        resource,
        line,
        column,
        interrupted: false,
        shared_cross_origin: msg.is_shared_cross_origin(),
    };
    call_error_hook(scope, u);
}

fn call_error_hook<'s>(scope: &mut PinScope<'s, '_>, u: Uncaught<'s>) {
    let hook = state(scope).error_hook;
    let r = catch_unwind(AssertUnwindSafe(|| {
        v8::scope!(let inner, scope);
        let u = Uncaught {
            exception: JsValue(Local::new(inner, u.exception.0)),
            ..u
        };
        hook(Scope::from_pin(inner), &u);
    }));
    if r.is_err() {
        eprintln!("untra-js: panic in the uncaught error handler");
    }
}

fn report_panic(scope: &mut PinScope<'_, '_>, panic: &(dyn std::any::Any + Send)) {
    let e = panic_error(panic);
    match exception_value(scope, e) {
        Some(exc) => report(scope, exc, None),
        None => eprintln!("untra-js: panic in a task"),
    }
}

// ---------- интерфейс уровня 3 ----------

/// Ставит задачу в очередь `source`. Исполняется в текущем контексте; если
/// он собран к тому времени — отбрасывается.
pub fn post_task<F>(cx: &mut Scope<'_, '_>, source: TaskSource, task: F)
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    if is_detached(s, ctx) {
        return;
    }
    let ctx = Weak::new(s, ctx);
    state(s).push(source, ctx, Work::Native(Box::new(task)));
}

/// Ставит задачу в очередь `source`, когда по часам цикла пройдёт `delay` (HTML
/// «run steps after a timeout»: без уровня вложенности и отмены): среди
/// таймеров — по сроку, затем по постановке; `delay` 0 — в очередь сразу. Контекст — как у
/// [`post_task`].
pub fn post_delayed_task<F>(cx: &mut Scope<'_, '_>, source: TaskSource, delay: Duration, task: F)
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    if is_detached(s, ctx) {
        return;
    }
    let ctx = Weak::new(s, ctx);
    let st = state(s);
    if delay.is_zero() {
        st.push_immediate(source, ctx, Work::Native(Box::new(task)));
        return;
    }
    let due = st.now().saturating_add(delay);
    let seq = st.next_seq();
    st.timers.push(TimerEntry { seq, ctx, due, work: Delayed::Native(source, Box::new(task), None), precise: false });
}

/// Ставит задачу простоя (Blink `IdleTaskRunner::PostIdleTask`): она исполнится в периоде
/// простоя, начатом после постановки, когда других готовых задач нет; аргумент — срок
/// периода по часам цикла. Контекст — как у [`post_task`].
pub fn post_idle_task<F>(cx: &mut Scope<'_, '_>, task: F)
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Duration) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    if is_detached(s, ctx) {
        return;
    }
    let ctx = Weak::new(s, ctx);
    state(s).push(TaskSource::Idle, ctx, Work::Idle(Box::new(task)));
}

/// Отменяемая задача ([`post_cancelable_delayed_task`], [`post_prioritized_task`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TaskHandle(u64);

/// [`post_delayed_task`] с отменой (Blink `PostCancelableDelayedTask`): до исполнения задачу
/// снимает [`cancel_task`] — и со срока, и из очереди `source`. Контекст снят — задачи нет,
/// отмена ничего не делает.
pub fn post_cancelable_delayed_task<F>(cx: &mut Scope<'_, '_>, source: TaskSource, delay: Duration, task: F) -> TaskHandle
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    let st = state(s);
    let serial = st.next_seq();
    if is_detached(s, ctx) {
        return TaskHandle(serial);
    }
    let ctx = Weak::new(s, ctx);
    let st = state(s);
    if delay.is_zero() {
        st.push_immediate(source, ctx, Work::Cancelable(serial, Box::new(task)));
        return TaskHandle(serial);
    }
    let due = st.now().saturating_add(delay);
    let seq = st.next_seq();
    st.timers.push(TimerEntry { seq, ctx, due, work: Delayed::Native(source, Box::new(task), Some(serial)), precise: false });
    TaskHandle(serial)
}

/// Снимает задачу [`post_cancelable_delayed_task`] или [`post_prioritized_task`], если она ещё
/// не исполнилась.
pub fn cancel_task(cx: &mut Scope<'_, '_>, handle: TaskHandle) {
    let st = state(cx.pin());
    st.timers.cancel(handle.0);
    let keep = |t: &Task| !matches!(t.work, Work::Cancelable(serial, _) if serial == handle.0);
    for q in &mut st.queues {
        q.retain(keep);
    }
    st.prioritized.retain(keep);
}

/// Ставит задачу `scheduler` (ADR 133): порядок — по приоритету `source` в момент выбора,
/// продолжение (`continuation`, `scheduler.yield()`) — раньше задач своего приоритета, затем
/// общий с [`TaskSource`] порядок постановки; `UserVisible` без `continuation` — наравне с
/// источниками. `delay` не 0 — в очередь в срок, среди таймеров — по сроку, затем по
/// постановке. Отмена — [`cancel_task`]; контекст — как у [`post_task`].
pub fn post_prioritized_task<F>(
    cx: &mut Scope<'_, '_>,
    source: TaskPrioritySource,
    continuation: bool,
    delay: Duration,
    task: F,
) -> TaskHandle
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    let detached = is_detached(s, ctx);
    let ctx = Weak::new(s, ctx);
    let st = state(s);
    let serial = st.next_seq();
    if detached {
        return TaskHandle(serial);
    }
    if delay.is_zero() {
        st.queue_due_frame();
        st.push_prioritized(source, continuation, ctx, Work::Cancelable(serial, Box::new(task)));
    } else {
        let due = st.now().saturating_add(delay);
        let seq = st.next_seq();
        let work = Delayed::Prioritized(source, continuation, Box::new(task), serial);
        st.timers.push(TimerEntry { seq, ctx, due, work, precise: false });
    }
    TaskHandle(serial)
}

/// Исполняет `f` с данными продолжения `data` (V8 «continuation preserved embedder data»):
/// V8 переносит их в реакции промисов, созданные внутри, — данные видны и после `await`.
/// Прежние данные возвращаются.
pub fn with_continuation_data<'s, 'i, R>(
    cx: &mut Scope<'s, 'i>,
    data: JsValue<'s>,
    f: impl FnOnce(&mut Scope<'s, 'i>) -> R,
) -> R {
    let s = cx.pin();
    let before = s.get_continuation_preserved_embedder_data();
    s.set_continuation_preserved_embedder_data(data.0);
    let r = f(cx);
    cx.pin().set_continuation_preserved_embedder_data(before);
    r
}

/// Данные продолжения ([`with_continuation_data`]) исполняемого кода; нет — `undefined`.
pub fn continuation_data<'s>(cx: &mut Scope<'s, '_>) -> JsValue<'s> {
    JsValue(cx.pin().get_continuation_preserved_embedder_data())
}

/// Снятие контекста (`glue::detach_context`).
pub(crate) fn detach_context(s: &mut PinScope<'_, '_>, ctx: Local<'_, Context>) {
    if is_detached(s, ctx) {
        return;
    }
    let h = global_hash(s, ctx);
    let weak = Weak::new(s, ctx);
    let st = state(s);
    let frame = &st.queues[RENDERING];
    let frame_dropped = frame.iter().any(|t| t.ctx == weak && matches!(t.work, Work::Frame(_)));
    for q in &mut st.queues {
        q.retain(|t| t.ctx != weak);
    }
    for i in TIMER_QUEUES {
        st.queued_timers[i].sweep(&mut st.queues[i]);
    }
    st.prioritized.retain(|t| t.ctx != weak);
    st.timers.retain(|e| e.ctx != weak);
    if st.frames.hook.as_ref().is_some_and(|(_, c)| *c == weak) {
        st.frames.hook = None;
        st.frames.due = None;
    }
    if frame_dropped {
        st.frame_done();
    }
    st.awaiting.retain(|_, a| a.ctx != weak);
    st.channels.retain(|_, c| c.ctx != weak);
    st.detached.entry(h).or_default().push(weak);
    crate::module::detach(s, ctx);
}

/// Хеш идентичности глобального объекта контекста — ключ `EventLoop::detached`.
fn global_hash(s: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>) -> i32 {
    ctx.global(s).get_identity_hash().get()
}

/// Контекст снят ([`detach_context`]); без снятых — без поиска.
pub(crate) fn is_detached(s: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>) -> bool {
    if state(s).detached.is_empty() {
        return false;
    }
    let h = global_hash(s, ctx);
    state(s).detached.get(&h).is_some_and(|v| v.iter().any(|d| *d == ctx))
}

// `v8::Isolate::GetIncumbentContext()` — экспорт V8 (`include/v8-isolate.h`); крейт
// `v8` его не привязывает. Через прослойку `v8_api.cc` (ADR 057): хендл ответа —
// указатель `Local` крейта, пустой — нулевой.
unsafe extern "C" {
    fn untra_isolate_incumbent_context(isolate: *mut std::ffi::c_void) -> *const Context;
}

/// Контекст incumbent-области (HTML «incumbent settings object», V8
/// `GetIncumbentContext`: контекст верхнего кадра JS, иначе верх стека запасных
/// incumbent, иначе входной или контекст микрозадачи); нет — текущий.
fn incumbent_context<'s>(s: &mut PinScope<'s, '_>) -> Local<'s, Context> {
    incumbent_context_raw(s).unwrap_or_else(|| s.get_current_context())
}

/// Ответ `v8::Isolate::GetIncumbentContext()` как есть: пустой хендл — `None`.
pub(crate) fn incumbent_context_raw<'s>(s: &mut PinScope<'s, '_>) -> Option<Local<'s, Context>> {
    // SAFETY: `UnsafeRawIsolatePtr` — `repr(transparent)` над указателем изолята.
    let isolate: *mut std::ffi::c_void = unsafe { std::mem::transmute(s.as_raw_isolate_ptr()) };
    // SAFETY: изолят текущий, область хендлов `s` открыта: хендл ответа — в ней.
    let raw = unsafe { untra_isolate_incumbent_context(isolate) };
    let p = std::ptr::NonNull::new(raw.cast_mut())?;
    // SAFETY: `Local` — `#[repr(C)]` из `NonNull<T>` и `PhantomData` (крейт `v8`
    // 152.2.0, `src/handle.rs`); хендл живёт в области `s`.
    Some(unsafe { std::mem::transmute::<std::ptr::NonNull<Context>, Local<'s, Context>>(p) })
}

/// `queueMicrotask(f)`: `f` — в очередь микрозадач V8; исключение уходит в
/// обработчик неперехваченных ошибок, а не глотается. Постановка ничего не
/// проверяет (Blink `UniversalGlobalScope::queueMicrotask`); при исполнении — как
/// `IsCallbackFunctionRunnable` Blink: не сняты ни контекст создания `f`, ни
/// incumbent-контекст постановки (`CallbackFunctionBase` запоминает его при
/// преобразовании аргумента). Функция-микрозадача создаётся в incumbent-контексте:
/// он — её контекст при исполнении, и она держит его до исполнения.
pub fn queue_microtask<'s>(cx: &mut Scope<'s, '_>, f: JsFunction<'s>) {
    let s = cx.pin();
    let incumbent = incumbent_context(s);
    let s = &mut v8::ContextScope::new(s, incumbent);
    let wrapper = v8::Function::builder(microtask_trampoline)
        .data(f.0.into())
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(s)
        .expect("функция микрозадачи");
    s.enqueue_microtask(wrapper);
}

fn microtask_trampoline<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    guard(scope, args, &mut rv, |s, a| {
        let f = Local::<v8::Function>::try_from(a.data())
            .map_err(|_| Error::internal("microtask"))?;
        // `IsCallbackFunctionRunnable` Blink: текущий контекст — incumbent постановки
        // (контекст функции-микрозадачи), второй — контекст создания `f`.
        let ctx = s.get_current_context();
        if is_detached(s, ctx) || f.get_creation_context(s).is_some_and(|c| is_detached(s, c)) {
            return Ok(None);
        }
        let undefined = v8::undefined(s).into();
        let (exc, msg) = {
            v8::tc_scope!(let tc, s);
            if f.call(tc, undefined, &[]).is_some() {
                return Ok(None);
            }
            (tc.exception(), tc.message())
        };
        if let Some(exc) = exc {
            report(s, exc, msg);
        }
        Ok(None)
    });
}

/// Нативная микрозадача с данными (HTML «queue a microtask» из алгоритмов платформы,
/// как `EventLoop::EnqueueMicrotask` Blink): тело `f` — [`NativeFn`] (без захвата),
/// состояние — значение `data` ([`Args::data`]; держится функцией-микрозадачей,
/// странице не видно; `Gc` — через обёртку). В ту же очередь микрозадач V8, что
/// реакции промисов и `queueMicrotask`, в порядке постановки; исполняется в контексте
/// постановки, аргументов нет. `Err` (исключение, в том
/// числе брошенное вложенным вызовом) и паника — в обработчик неперехваченных
/// ошибок, очередь идёт дальше. Исполнение прервано — микрозадачи не будет.
/// Снятие контекста микрозадачу не отменяет: `EventLoop::EnqueueMicrotask` Blink
/// контекст не смотрит ни при постановке, ни при исполнении.
pub fn queue_microtask_fn<'s, F: NativeFn>(cx: &mut Scope<'s, '_>, f: F, data: JsValue<'s>) {
    let _ = f;
    let s = cx.pin();
    let func = v8::Function::builder_raw(fn_microtask_trampoline::<F>.map_fn_to())
        .data(data.0)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(s);
    if let Some(func) = func {
        s.enqueue_microtask(func);
    }
}

/// Сырой колбэк микрозадачи [`queue_microtask_fn`]: создаётся только там, где
/// значение `F` получено.
fn fn_microtask_trampoline<'s, F: NativeFn>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    // SAFETY: `fn_microtask_trampoline::<F>` создаётся только в
    // `queue_microtask_fn`, получившей значение `F`.
    let f: F = unsafe { conjure() };
    guard(scope, args, &mut rv, move |s, a| {
        let r = catch_unwind(AssertUnwindSafe(|| {
            v8::tc_scope!(let tc, s);
            if let Err(e) = f(Scope::from_pin(tc), &Args(a)) {
                throw(tc, e);
            }
            (tc.exception(), tc.message())
        }));
        match r {
            Ok((Some(exc), msg)) => report(s, exc, msg),
            Ok(_) => {}
            Err(panic) => report_panic(s, &*panic),
        }
        Ok(None)
    });
}

/// Задача конца контрольной точки микрозадач (Blink `Microtask::EnqueueEndOfCheckpointTask`;
/// HTML «perform a microtask checkpoint», шаг «cleanup Indexed Database transactions»): `task`
/// исполняется один раз — в ближайшей контрольной точке после опустошения очереди микрозадач,
/// до уведомления об отклонённых промисах, в контексте постановки, по порядку постановки.
/// Микрозадачи, поставленные ею, ждут следующей контрольной точки. Прерывание сторожем —
/// задачи отбрасываются. Правила замыкания — как у [`post_task`].
pub fn queue_end_of_checkpoint_task<F>(cx: &mut Scope<'_, '_>, task: F)
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let ctx = s.get_current_context();
    if is_detached(s, ctx) {
        return;
    }
    let ctx = Weak::new(s, ctx);
    state(s).end_of_checkpoint.push((ctx, Box::new(task)));
}

/// Нативная микрозадача (DOM «notify mutation observers» и подобные): `task` — в ту же
/// очередь микрозадач V8, что реакции промисов и `queueMicrotask`, в порядке постановки.
/// Правила замыкания — как у [`post_task`] (`'static`, без `Gc`; объект — через `Root`).
/// Исполняется в контексте постановки (функция-микрозадача создана в нём и держит его
/// до исполнения, как реакция промиса); `Err` и паника — в обработчик неперехваченных
/// ошибок, очередь идёт дальше. Сторож и глубина JS — как у колбэка из JS. Очередь
/// отброшена (сторож) или изолят уничтожен — замыкание удаляется, не исполняясь.
pub fn queue_native_microtask<F>(cx: &mut Scope<'_, '_>, task: F)
where
    F: for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static,
{
    let s = cx.pin();
    let st = state(s);
    let id = st.next_seq();
    st.native_micro.insert(id, Box::new(task));
    // Номер — точное `f64` (до 2^53 постановок).
    let data = v8::Number::new(s, id as f64);
    let f = v8::Function::builder(native_microtask_trampoline)
        .data(data.into())
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(s);
    match f {
        Some(f) => s.enqueue_microtask(f),
        // Исполнение прервано: микрозадачи не будет.
        None => drop(state(s).native_micro.remove(&id)),
    }
}

fn native_microtask_trampoline<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    guard(scope, args, &mut rv, |s, a| {
        let id = Local::<v8::Number>::try_from(a.data())
            .map_err(|_| Error::internal("native microtask"))?
            .value() as u64;
        let Some(task) = state(s).native_micro.remove(&id) else {
            return Ok(None);
        };
        let r = catch_unwind(AssertUnwindSafe(|| {
            v8::scope!(let inner, s);
            if let Err(exc) = task(Scope::from_pin(inner)) {
                report(inner, exc.0, None);
            }
        }));
        if let Err(panic) = r {
            report_panic(s, &*panic);
        }
        Ok(None)
    });
}

/// Очередь микрозадач V8 отброшена (сторож): замыкания нативных микрозадач — тоже.
pub(crate) fn drop_native_microtasks(isolate: &mut v8::Isolate) {
    let list = std::mem::take(&mut state(isolate).native_micro);
    drop(list);
}

/// Передаёт исключение обработчику неперехваченных ошибок (HTML «report an
/// exception»). Места броска у голого значения нет: сообщение V8 строится
/// сейчас (у объекта ошибки — место создания, иначе — текущий кадр JS). Если
/// исключение поймано вызовом ядра — [`report_caught`].
pub fn report_exception<'s>(cx: &mut Scope<'s, '_>, exc: JsValue<'s>) {
    report(cx.pin(), exc.0, None);
}

/// [`report_exception`] для исключения, пойманного вызовом ядра
/// ([`JsFunction::call_caught`], [`JsObject::get_caught`]): место, имя
/// ресурса и текст — из сообщения V8, созданного в момент броска.
pub fn report_caught<'s>(cx: &mut Scope<'s, '_>, caught: Caught<'s>) {
    report(cx.pin(), caught.value, caught.message);
}

pub fn set_error_hook(rs: &mut RuntimeScope<'_, '_>, hook: ErrorHook) {
    state(rs.pin()).error_hook = hook;
}

pub fn set_rejection_hook(rs: &mut RuntimeScope<'_, '_>, hook: RejectionHook) {
    state(rs.pin()).rejection_hook = hook;
}

/// Наблюдатель задач цикла; новый заменяет прежнего, `None` — снят.
pub fn set_task_observer(rs: &mut RuntimeScope<'_, '_>, observer: Option<Rc<dyn TaskObserver>>) {
    state(rs.pin()).observer = observer;
}

/// Поток-сторож: JS одного входа сверху (задача цикла; скрипт клея —
/// `glue::watched`), занявший поток на `timeout` процессорного времени, прерывается
/// (`TerminateExecution` V8); ожидание срока не расходует. `None` — выключен (по
/// умолчанию). Прерванная задача — в обработчик ошибок с `Uncaught::interrupted`, её
/// микрозадачи отбрасываются, цикл продолжается. Действует с следующего входа.
pub fn set_watchdog(rs: &mut RuntimeScope<'_, '_>, timeout: Option<Duration>) {
    state(rs.pin()).watchdog = timeout;
}

/// Взвод сторожа на вход в JS сверху (`None` — выключен или вход вложенный).
pub(crate) fn arm_watchdog(isolate: &mut v8::Isolate) -> Option<crate::watchdog::Watch> {
    let timeout = state(isolate).watchdog;
    crate::watchdog::arm(isolate, timeout)
}

/// Снимает взвод; сработал — сообщение в обработчик ошибок
/// (`Uncaught::interrupted`).
fn finish_watchdog(scope: &mut PinScope<'_, '_>, watch: Option<crate::watchdog::Watch>) {
    let Some(w) = watch else {
        return;
    };
    if w.finish(scope) {
        report_interruption(scope, "task");
    }
}

/// Вход `what`, прерванный сторожем, — в обработчик ошибок.
fn report_interruption(scope: &mut PinScope<'_, '_>, what: &str) {
    let u = Uncaught {
        exception: JsValue(v8::undefined(scope).into()),
        message: interruption(scope, what),
        resource: String::new(),
        line: 0,
        column: 0,
        interrupted: true,
        shared_cross_origin: true,
    };
    call_error_hook(scope, u);
}

/// Сообщение о входе `what`, прерванном сторожем.
fn interruption(isolate: &mut v8::Isolate, what: &str) -> String {
    let ms = state(isolate).watchdog.unwrap_or_default().as_millis();
    format!("terminated by the watchdog: {what} ran longer than {ms} ms")
}

/// Заказ кадра (HTML «update the rendering», ADR 042 п. 1), идемпотентно: срок —
/// первый тик сетки периода ([`set_frame_period`]) не раньше `now` и позже прошлого
/// кадра; в срок задача кадра (источник кадров, только у цикла) с временем тика встаёт в общий порядок с
/// таймерами и задачами; голодающий кадр (100 мс без кадра, ADR 125) — раньше задач.
/// Кадр уже в очереди — заказ исполнит он; заказ из кадра — на
/// тик после его конца. Нет периода или тела ([`set_frame_hook`]) — заказ ждёт их.
pub fn request_frame(rs: &mut RuntimeScope<'_, '_>) {
    let st = state(rs.pin());
    let f = &mut st.frames;
    if f.in_work && !f.running {
        return;
    }
    f.requested = true;
    st.schedule_frame();
}

/// Есть ли у цикла кадры (период [`set_frame_period`] и тело [`set_frame_hook`]): нет —
/// [`request_frame`] ждёт их, и работу, которую сделал бы кадр, вызывающий делает сам.
pub fn frames_available(rs: &mut RuntimeScope<'_, '_>) -> bool {
    state(rs.pin()).frame_period().is_some()
}

/// Период сетки кадров (`glue::set_frame_period`): `None` — кадров нет, заказ ждёт.
/// Срок заказанного кадра пересчитывается по новому периоду.
pub(crate) fn set_frame_period(s: &mut v8::Isolate, period: Option<Duration>) {
    assert!(period.is_none_or(|p| !p.is_zero()), "untra-js: нулевой период кадров");
    let st = state(s);
    if st.frames.period == period {
        return;
    }
    st.frames.period = period;
    st.frames.due = None;
    st.schedule_frame();
}

/// Тело кадра и контекст его задачи (`glue::set_frame_hook`); действует последний
/// вызов. Снятый контекст — тела нет.
pub(crate) fn set_frame_hook(s: &mut PinScope<'_, '_, ()>, ctx: Local<'_, Context>, hook: FrameHook) {
    if is_detached(s, ctx) {
        return;
    }
    let ctx = Weak::new(s, ctx);
    let st = state(s);
    st.frames.hook = Some((hook, ctx));
    st.schedule_frame();
}

/// Часы цикла. Только пока нет таймеров (их сроки — по прежним часам).
pub fn set_clock(rs: &mut RuntimeScope<'_, '_>, clock: impl Clock + 'static) {
    let st = state(rs.pin());
    st.purge();
    assert!(
        st.timers.is_empty() && st.queued_timers.iter().all(|t| t.armed.is_empty()),
        "untra-js: смена часов при живых таймерах"
    );
    st.clock = Rc::new(clock);
    st.last_now = Duration::ZERO;
    // Сетка кадров — от нуля новых часов; отсчёт голодания — от их начала (ADR 125).
    st.frames.last = None;
    st.frames.due = None;
    st.frames.last_end = st.now();
    st.frames.starved = false;
    st.idle = idle::IdleHelper::new();
    st.schedule_frame();
}

/// Время часов цикла.
pub fn now(rs: &mut RuntimeScope<'_, '_>) -> Duration {
    state(rs.pin()).now()
}

/// Есть ли задачи, таймеры, заказанный кадр со сроком ([`request_frame`]) или
/// ожидаемые доставки ([`remote`]) или фоновая работа V8, которая поставит
/// задачу (асинхронная компиляция WebAssembly).
pub fn has_pending(rs: &mut RuntimeScope<'_, '_>) -> bool {
    let engine = rs.pin().has_pending_background_tasks();
    state(rs.pin()).has_pending() || engine
}

/// Когда циклу снова есть что делать без внешнего входа (для хозяина потока, который
/// прокачивает цикл между своими заданиями): `None` — ничего (`run_until_idle` вернул бы
/// `Idle`); `Some(ZERO)` — сейчас: готовые задачи (и задача простоя, которую пустил бы
/// период простоя — то же условие, что у выбора задачи), задачи V8, ожидаемые доставки
/// ([`remote`]), фоновая работа V8 или занятая группа активности (`run_until_idle` ждёт их
/// сам, не вращаясь); иначе — через сколько наступит ближайший срок по часам цикла (таймер,
/// кадр, период простоя). Без задач, как `run_until_idle`, отмечает цикл простаивающим в
/// группе. JS не исполняет. Из задачи или колбэка JS — паника.
#[track_caller]
pub fn next_work(rs: &mut RuntimeScope<'_, '_>) -> Option<Duration> {
    assert_outermost();
    let engine = rs.pin().has_pending_background_tasks();
    let st = state(rs.pin());
    let ready = st.engine.as_ref().is_some_and(|q| q.has_ready());
    let pending = st.has_pending() || engine || ready;
    if !pending {
        st.group_idle();
    }
    let idle = TaskSource::Idle as usize;
    let queued = !st.prioritized.is_empty() || st.queues.iter().enumerate().any(|(i, q)| i != idle && !q.is_empty());
    if engine || ready || queued || !st.awaiting.is_empty() || !st.group_quiet() {
        return Some(Duration::ZERO);
    }
    if !pending {
        return None;
    }
    let now = st.now();
    let due = st.next_due();
    // Сроков на сейчас нет — `next_task` дошёл бы до очереди простоя: то же решение, что у него.
    if due.is_some_and(|d| d <= now) || st.idle_runnable() {
        return Some(Duration::ZERO);
    }
    // Шаги периода простоя могли сдвинуть его срок.
    st.next_due().map(|due| due.saturating_sub(now))
}

/// Через сколько по часам цикла страница займётся работой, срок которой известен: ноль — задачи
/// готовы или ждёт очередь простоя, иначе ближайший таймер или заказанный кадр (в теле кадра —
/// следующий по сетке); `None` — такой работы нет. В отличие от [`next_work`], состояния не меняет,
/// годится и внутри задачи, а доставок из других потоков не считает: срок их прихода неизвестен.
pub fn known_work(cx: &mut Scope<'_, '_>) -> Option<Duration> {
    state(cx.pin()).known_work()
}

/// Что держит цикл: готовые задачи и загрузки либо ближайший срок. Для сообщения о пределе
/// `run_until_idle`; состояние не меняет, JS не исполняет.
#[track_caller]
pub fn idle_reason(rs: &mut RuntimeScope<'_, '_>) -> IdleReason {
    assert_outermost();
    let engine = rs.pin().has_pending_background_tasks();
    state(rs.pin()).idle_reason(engine)
}

#[track_caller]
fn assert_outermost() {
    assert!(
        !RUNNING.with(Cell::get) && DEPTH.with(Cell::get) == 0,
        "untra-js: вложенный цикл событий (run_one/run_until_idle из задачи или колбэка)"
    );
}

/// Исполняет одну готовую задачу (таймеры со сроком — тоже), не ожидая.
/// `false` — готовых нет. Из задачи или колбэка JS — паника.
#[track_caller]
pub fn run_one(rs: &mut RuntimeScope<'_, '_>) -> bool {
    assert_outermost();
    step(rs).1
}

/// Число задач, исполненных циклами потока. Служебные задачи V8 не в счёте: срок их прихода — по
/// настенным часам, и от хода страницы он не зависит.
pub fn task_count_for_testing() -> u64 {
    TASKS.get()
}

/// Шаг цикла: пришедшие задачи V8 (служебные задачи движка, исполняются попутно
/// перед задачей страницы и задачей не считаются), затем одна готовая задача.
/// `(исполнены задачи V8, исполнена задача)`.
fn step(rs: &mut RuntimeScope<'_, '_>) -> (bool, bool) {
    RUNNING.with(|f| f.set(true));
    let _reset = Flag(&RUNNING);
    let p = rs.pin();
    let engine = state(p).take_engine();
    let ran_engine = !engine.is_empty();
    if ran_engine {
        state(p).group_busy();
    }
    let observer = state(p).observer.clone();
    let begin = || {
        observer.as_ref().map(|o| {
            let start = Instant::now();
            o.will_process(start);
            (o, start)
        })
    };
    for t in engine {
        let seen = begin();
        run_engine_task(p, t);
        if let Some((o, start)) = seen {
            o.did_process(start, Instant::now());
        }
    }
    let st = state(p);
    let Some(task) = st.next_task() else {
        return (ran_engine, false);
    };
    st.group_busy();
    let was_idle = std::mem::take(&mut st.picked_idle);
    let seen = begin();
    TASKS.set(TASKS.get() + 1);
    let frame = run_task(p, task);
    if let Some((o, start)) = seen {
        o.did_process(start, Instant::now());
    }
    let st = state(p);
    let end = st.now();
    st.rendering_after_task(frame, end);
    st.idle_after_task(was_idle);
    (ran_engine, true)
}

/// Исполняет задачи и таймеры, пока они есть, ожидая сроки таймеров по
/// часам цикла (виртуальные часы переводятся) и доставки из других потоков
/// ([`remote`]), но не больше `limits`: `max_time` — по часам цикла и, для
/// ожидания доставок, реальным временем (виртуальное время, пока ждётся
/// доставка, стоит — [`Clock::wait_until_woken`]). Бесконечный JS внутри
/// задачи предел не прерывает — это делает сторож ([`set_watchdog`]). Часы,
/// не дошедшие в `wait_until` до срока, — `TimeLimit` (без вечного цикла).
///
/// В группе активности ([`join_group`]) `Idle` — только если простаивают и все
/// остальные циклы группы и сообщений в пути нет; иначе цикл ждёт доставку или
/// простой группы так же, как доставку [`remote`].
#[track_caller]
pub fn run_until_idle(rs: &mut RuntimeScope<'_, '_>, limits: RunLimits) -> RunOutcome {
    run_until_idle_or(rs, limits, &|| false).expect("условие «никогда» не останавливает")
}

/// [`run_until_idle`] с условием остановки: `stop` проверяется между задачами (рядом с пределом
/// числа задач); истинное — цикл возвращает `None`, не исполняя следующую задачу. Пределы `limits` —
/// одни на весь вызов, как у [`run_until_idle`]; простой цикла (`Idle`) главнее условия.
#[track_caller]
pub fn run_until_idle_or(
    rs: &mut RuntimeScope<'_, '_>,
    limits: RunLimits,
    stop: &dyn Fn() -> bool,
) -> Option<RunOutcome> {
    assert_outermost();
    let start = state(rs.pin()).now();
    let deadline = start.saturating_add(limits.max_time);
    let real_deadline = Instant::now().checked_add(limits.max_time);
    let mut done = 0usize;
    loop {
        // Фоновая работа V8, которая поставит задачу (асинхронная компиляция
        // WebAssembly), держит цикл, как ожидаемая доставка.
        let engine = rs.pin().has_pending_background_tasks();
        let st = state(rs.pin());
        // Счётчик пробуждений — до проверок: простой группы после них разбудит ожидание.
        let pokes = st.remote.pokes();
        let pending = st.has_pending() || engine || st.engine.as_ref().is_some_and(|q| q.has_ready());
        if !pending {
            st.group_idle();
        }
        let quiet = st.group_quiet();
        if !pending && quiet {
            return Some(RunOutcome::Idle);
        }
        if stop() {
            return None;
        }
        if st.now() > deadline {
            return Some(RunOutcome::TimeLimit);
        }
        if done >= limits.max_tasks {
            return Some(RunOutcome::TaskLimit);
        }
        match step(rs) {
            (_, true) => {
                done += 1;
                continue;
            }
            (true, false) => continue,
            (false, false) => {}
        }
        let st = state(rs.pin());
        let due = st.next_due();
        let clock = st.clock.clone();
        if !st.awaiting.is_empty() || !quiet || engine {
            // Ждём доставку, задачу V8, простой группы, срок таймера или предел.
            let target = due.map_or(deadline, |d| d.min(deadline));
            let shared = st.remote.clone();
            let precise = precise::Wait::begin(cfg!(windows) && st.needs_precise_wait());
            clock.wait_until_woken(target, &Wake { shared: &shared, pokes }, real_deadline);
            drop(precise);
            if !shared.lock().items.is_empty() || shared.pokes() != pokes {
                continue;
            }
            let now = state(rs.pin()).now();
            // Реальный предел, предел часов или часы стоят (виртуальное время
            // ждёт доставку) — иначе цикл крутился бы вечно.
            if real_deadline.is_some_and(|r| Instant::now() >= r) || now >= deadline || now < target {
                return Some(RunOutcome::TimeLimit);
            }
            continue;
        }
        let Some(due) = due else {
            return Some(RunOutcome::Idle);
        };
        if due > deadline {
            clock.wait_until(deadline);
            return Some(RunOutcome::TimeLimit);
        }
        clock.wait_until(due);
        if state(rs.pin()).now() < due {
            // Часы не дошли до срока: иначе цикл крутился бы вечно.
            return Some(RunOutcome::TimeLimit);
        }
    }
}

/// Цикл воркера (ADR 043 п. 2в): исполняет задачи и таймеры без пределов,
/// ожидая сроки таймеров ([`Clock::wait_until_woken`]: виртуальные часы сами не
/// идут), доставки и сигналы, пока не подан `stop` ([`Stop::stop`]) или не
/// поднят флаг «закрывается» ([`TerminateHandle::close`]); текущая задача
/// доигрывает. Флаг поднят — всё, что ждёт исполнения, отбрасывается. Пока ждать
/// нечего, цикл простаивает в своей группе активности. После возврата цикл
/// «отдал поток»: принудительное прерывание ([`TerminateHandle::terminate`]) не
/// нужно. Из задачи или колбэка JS — паника.
#[track_caller]
pub fn run_worker(rs: &mut RuntimeScope<'_, '_>, stop: &Stop) {
    assert_outermost();
    let shared = state(rs.pin()).remote.clone();
    stop.bind(&shared);
    shared.yielded.store(false, AtomicOrdering::SeqCst);
    loop {
        let pokes = shared.pokes();
        if stop.is_stopped() || shared.closing() {
            break;
        }
        if run_one(rs) {
            continue;
        }
        let engine = rs.pin().has_pending_background_tasks();
        let st = state(rs.pin());
        if !st.has_pending() && !engine {
            st.group_idle();
        }
        let due = st.next_due().unwrap_or(Duration::MAX);
        let clock = st.clock.clone();
        let _precise = precise::Wait::begin(cfg!(windows) && st.needs_precise_wait());
        clock.wait_until_woken(due, &Wake { shared: &shared, pokes }, None);
    }
    let st = state(rs.pin());
    if shared.closing() {
        st.discard_all();
    }
    // Остановленный цикл больше ничего не исполнит: он выходит из группы, а
    // пришедшее перестаёт быть «в пути».
    shared.set_group(None);
    st.take_deliveries();
    if let Some(m) = st.group.take() {
        m.leave();
    }
    // Пара с `TerminateHandle::terminate` (`forcing`) и сторожем (`yielded`):
    // при SeqCst хотя бы одна сторона видит запись другой — либо здесь видно
    // `forcing` и прерывание снимается, либо сторож видит «отдан» и не прерывает.
    shared.yielded.store(true, AtomicOrdering::SeqCst);
    if shared.forcing.load(AtomicOrdering::SeqCst) {
        // Прерывание, поданное до отметки «отдан», снимается: изолят снова
        // исполняет JS (снятие воркера владельцем, `Runtime::drop`).
        crate::watchdog::barrier();
        rs.pin().cancel_terminate_execution();
        shared.terminated.store(false, AtomicOrdering::Release);
    }
}

/// `true` — исполнена задача кадра (её тело начало работу, Blink `WillBeginFrame`).
fn run_task(p: &mut PinScope<'_, '_, ()>, task: Task) -> bool {
    v8::scope!(let hs, p);
    let frame = match task.work {
        Work::Frame(t) => Some(t),
        _ => None,
    };
    let Some(ctx) = task.ctx.to_local(hs) else {
        if frame.is_some() {
            state(hs).frame_done();
        }
        return false;
    };
    if let Some(t) = frame {
        let st = state(hs);
        st.frames.running = true;
        let period = st.frames.period;
        st.idle.will_begin_frame(t, period);
    }
    let cs = &mut v8::ContextScope::new(hs, ctx);
    let _mark = roots::Mark::new();
    let watch = arm_watchdog(cs);
    let r = catch_unwind(AssertUnwindSafe(|| {
        v8::scope!(let s, cs);
        match task.work {
            Work::Native(f) | Work::Cancelable(_, f) => {
                let r = f(Scope::from_pin(s));
                if let Err(exc) = r {
                    report(s, exc.0, None);
                }
            }
            Work::Idle(f) => {
                // Blink `IdleHelper::WillProcessIdleTask`: срок периода простоя.
                let deadline = state(s).idle.deadline;
                if let Err(exc) = f(Scope::from_pin(s), deadline) {
                    report(s, exc.0, None);
                }
            }
            Work::Timer(key) => fire_timer(s, key),
            Work::Frame(t) => {
                let hook = state(s).frames.hook.as_ref().map(|(h, _)| *h);
                if let Some(hook) = hook {
                    hook(Scope::from_pin(s), t);
                }
            }
            Work::Rejection {
                kind,
                promise,
                reason,
            } => notify_rejection(s, kind, &promise, &reason),
        }
        checkpoint(s);
    }));
    if let Err(panic) = r {
        report_panic(cs, &*panic);
        checkpoint(cs);
    }
    finish_watchdog(cs, watch);
    if let Some(t) = frame {
        // Конец кадра: заказ из него — на тик после конца, пропущенные не догоняются.
        let st = state(cs);
        st.frames.running = false;
        st.frames.last = Some(t);
        st.frame_done();
        let e = st.idle_env();
        st.idle.did_commit_frame(&e);
    }
    frame.is_some()
}

/// Задача V8: вход сверху (сторож, корни), затем контрольная точка микрозадач
/// (HTML — после каждой задачи; V8 рассчитывает на неё после очистки
/// `FinalizationRegistry`). Контекст задача выбирает сама; исключения колбэков
/// V8 ловит подробным `TryCatch` и сообщает слушателю ([`on_message`]).
/// Прерывание сторожем отбрасывает микрозадачи; контекст прерванной задачи
/// неизвестен, поэтому обработчик ошибок зовётся в контексте тела кадра (главное
/// окно), а без него сообщение — в stderr.
fn run_engine_task(p: &mut PinScope<'_, '_, ()>, task: v8::Task) {
    v8::scope!(let hs, p);
    let _mark = roots::Mark::new();
    let watch = arm_watchdog(hs);
    ENGINE_TASK.with(|f| f.set(true));
    let reset = Flag(&ENGINE_TASK);
    task.run();
    drop(reset);
    checkpoint(hs);
    if !watch.is_some_and(|w| w.finish(hs)) {
        return;
    }
    let main = state(hs).frames.hook.as_ref().map(|(_, ctx)| ctx.clone());
    match main.and_then(|ctx| ctx.to_local(hs)) {
        Some(ctx) => report_interruption(&mut v8::ContextScope::new(hs, ctx), "V8 task"),
        None => eprintln!("{}", interruption(hs, "V8 task")),
    }
}

/// Слушатель сообщений изолята: исключение колбэка задачи V8 (очистка
/// `FinalizationRegistry`) — в обработчик неперехваченных ошибок в контексте,
/// куда вошла задача (Blink `V8Initializer::MessageHandlerInMainThread`). Вне
/// задач V8 исключения ловит и сообщает само ядро — слушатель молчит.
pub(crate) extern "C" fn on_message(message: Local<v8::Message>, exc: Local<v8::Value>) {
    if !ENGINE_TASK.with(Cell::get) {
        return;
    }
    let r = catch_unwind(AssertUnwindSafe(|| {
        v8::callback_scope!(unsafe cb, message);
        v8::scope!(let s, cb);
        report(s, exc, Some(message));
    }));
    if r.is_err() {
        eprintln!("untra-js: panic while reporting a V8 task error");
    }
}

/// Очередь задач переднего плана V8 изолята — в его цикл событий (`Runtime`, сразу
/// после создания цикла). Слушатель сообщений ([`on_message`]) — кроме создателя
/// снимка: список слушателей лежит в куче и попал бы в снимок.
pub(crate) fn attach_engine(isolate: &mut v8::Isolate, creator: bool) {
    let wake = state(isolate).remote.clone();
    let q = crate::engine::register(isolate, wake);
    state(isolate).engine = Some(q);
    if !creator {
        isolate.add_message_listener(on_message);
    }
}

fn notify_rejection(
    s: &mut PinScope<'_, '_>,
    kind: RejectionKind,
    promise: &v8::Global<v8::Promise>,
    reason: &v8::Global<v8::Value>,
) {
    let p = Local::new(s, promise);
    if kind == RejectionKind::Unhandled && p.has_handler() {
        return;
    }
    let reason = Local::new(s, reason);
    let hook = state(s).rejection_hook;
    let r = Rejection {
        kind,
        promise: JsObject(p.into()),
        reason: JsValue(reason),
    };
    hook(Scope::from_pin(s), &r);
    if kind == RejectionKind::Unhandled && !p.has_handler() {
        let w = Weak::new(s, p);
        let st = state(s);
        st.outstanding.retain(|w| !w.is_empty());
        st.outstanding.push(w);
    }
}

// ---------- таймеры ----------

/// Уровень вложенности, выше которого задержка не меньше [`MIN_NESTED`]
/// (Chrome `dom_timer.cc` `kSpecCompliantMaxTimerNestingLevel`: уровень
/// увеличивается до сравнения, сравнение `>`).
pub(crate) const CLAMP_NESTING: u32 = 6;
pub(crate) const MIN_NESTED: Duration = Duration::from_millis(4);

/// Таймеры одного глобального объекта (HTML «map of active timers»): GC-объект,
/// которым владеет окно (`Member<Timers>`). Цикл держит его слабо: умерло
/// окно — умерли и его таймеры с колбэками. Номера — свои у каждого `Timers`,
/// с 1, общие для `setTimeout`/`setInterval`.
pub struct Timers {
    list: MemberVec<TimerRec>,
    /// Номера и серийные номера записей.
    ids: GcCell<TimerIds>,
    /// Уровень вложенности таймера, который сейчас срабатывает (0 — нет;
    /// Chrome `DOMTimerCoordinator::timer_nesting_level_`, свой у каждого
    /// контекста исполнения).
    nesting: Cell<u32>,
}

impl Timers {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Timers {
            list: MemberVec::new(),
            ids: GcCell::new(TimerIds::default()),
            nesting: Cell::new(0),
        }
    }

    fn find<'s>(&self, cx: &mut Scope<'s, '_>, id: i32) -> Option<(usize, u64)> {
        self.ids.with(cx, |t| t.by_id.get(&id).copied())
    }

    /// Снимает запись `k` за O(1): на её место встаёт последняя.
    fn remove(&self, cx: &mut Scope<'_, '_>, k: usize) {
        self.list.swap_remove(cx, k);
        self.ids.with(cx, |t| {
            let id = t.at.swap_remove(k);
            t.by_id.remove(&id);
            if let Some(&moved) = t.at.get(k) {
                t.by_id.get_mut(&moved).expect("номер таймера").0 = k;
            }
        });
    }
}

/// Номера таймеров `Timers`: номер → (индекс записи в `list`, серийный номер),
/// номер записи по индексу, последний выданный номер.
#[derive(Default)]
struct TimerIds {
    by_id: HashMap<i32, (usize, u64)>,
    at: Vec<i32>,
    next: i32,
}

// SAFETY: посещает список записей; в `ids` и `nesting` GC-ссылок нет.
unsafe impl Trace for Timers {
    const NAME: &'static str = "untra::Timers";
    const CNAME: &'static std::ffi::CStr = c"untra Timers";
    fn trace(&self, v: &mut Visitor<'_>) {
        self.list.trace(v);
    }
}

#[derive(Clone, Copy)]
struct TimerMeta {
    interval: Duration,
    repeat: bool,
    nesting: u32,
}

pub(crate) struct TimerRec {
    /// Функция или строка исходника (строковый обработчик).
    callback: TracedRef,
    /// Массив аргументов (внутренний, странице не виден) или пусто.
    args: TracedRef,
    meta: GcCell<TimerMeta>,
}

// SAFETY: посещает обе ссылки; в `meta` GC-ссылок нет.
unsafe impl Trace for TimerRec {
    const NAME: &'static str = "untra::Timer";
    const CNAME: &'static std::ffi::CStr = c"untra Timer";
    fn trace(&self, v: &mut Visitor<'_>) {
        self.callback.trace(v);
        self.args.trace(v);
    }
}

fn clamp(timeout: Duration, nesting: u32) -> Duration {
    if nesting > CLAMP_NESTING && timeout < MIN_NESTED {
        MIN_NESTED
    } else {
        timeout
    }
}

/// HTML «timer initialization steps» для функции: `callback(...args)` с
/// `this` — глобальным объектом текущего контекста через `timeout_ms`
/// (отрицательное — 0), повтор — `repeat`. Возвращает номер (> 0).
pub fn set_timer<'s>(
    cx: &mut Scope<'s, '_>,
    timers: Gc<'s, Timers>,
    callback: JsFunction<'s>,
    args: &[JsValue<'s>],
    timeout_ms: i32,
    repeat: bool,
) -> i32 {
    start_timer(cx, timers, callback.into(), args, timeout_ms, repeat)
}

/// HTML «timer initialization steps» для строки: при срабатывании `code`
/// компилируется и исполняется как классический скрипт в глобальной области
/// контекста таймера (не `eval` в области вызова); ошибка компиляции или
/// исполнения — в обработчик ошибок. Номер, срок и повтор — как у
/// [`set_timer`]. Строка, которую V8 не может создать, — пустой скрипт.
pub fn set_timer_source<'s>(
    cx: &mut Scope<'s, '_>,
    timers: Gc<'s, Timers>,
    code: &str,
    timeout_ms: i32,
    repeat: bool,
) -> i32 {
    let s = cx.pin();
    let code = v8::String::new(s, code).unwrap_or_else(|| v8::String::empty(s));
    start_timer(cx, timers, JsValue(code.into()), &[], timeout_ms, repeat)
}

fn start_timer<'s>(
    cx: &mut Scope<'s, '_>,
    timers: Gc<'s, Timers>,
    callback: JsValue<'s>,
    args: &[JsValue<'s>],
    timeout_ms: i32,
    repeat: bool,
) -> i32 {
    let nesting = timers.nesting.get().saturating_add(1);
    let interval = clamp(Duration::from_millis(timeout_ms.max(0) as u64), nesting);
    let id = timers.ids.with(cx, |t| {
        loop {
            t.next = if t.next == i32::MAX { 1 } else { t.next + 1 };
            if !t.by_id.contains_key(&t.next) {
                break t.next;
            }
        }
    });
    let rec = Gc::new(
        cx,
        TimerRec {
            callback: TracedRef::empty(),
            args: TracedRef::empty(),
            meta: GcCell::new(TimerMeta {
                interval,
                repeat,
                nesting,
            }),
        },
    );
    rec.callback.set(cx, Some(callback));
    if !args.is_empty() {
        let s = cx.pin();
        let items: Vec<Local<v8::Value>> = args.iter().map(|a| a.0).collect();
        let arr = v8::Array::new_with_elements(s, &items);
        rec.args.set(cx, Some(JsValue(arr.into())));
    }
    let serial = state(cx.pin()).next_seq();
    timers.list.push(cx, rec);
    timers.ids.with(cx, |t| {
        t.by_id.insert(id, (t.at.len(), serial));
        t.at.push(id);
    });
    let s = cx.pin();
    let due = state(s).now().saturating_add(interval);
    schedule(s, &timers, id, serial, due, interval);
    id
}

/// `interval` — задержка таймера: ноль — он встаёт в очередь сейчас, а не в срок.
fn schedule(
    s: &mut PinScope<'_, '_>,
    timers: &Gc<'_, Timers>,
    id: i32,
    serial: u64,
    due: Duration,
    interval: Duration,
) {
    let ctx = s.get_current_context();
    if is_detached(s, ctx) {
        return;
    }
    let ctx = Weak::new(s, ctx);
    let owner = cppgc::WeakPersistent::new(&timers.raw());
    let st = state(s);
    let key = TimerKey { owner, id, serial, due };
    if interval.is_zero() {
        st.push_immediate(TaskSource::Timer, ctx, Work::Timer(key));
        return;
    }
    let seq = st.next_seq();
    let precise = interval < precise::MAX_TIMEOUT;
    st.timers.push(TimerEntry { seq, ctx, due, work: Delayed::Timer(key), precise });
}

/// `clearTimeout`/`clearInterval`: таймер снимается и отпускает колбэк.
/// Неизвестный номер — ничего.
pub fn clear_timer(cx: &mut Scope<'_, '_>, timers: Gc<'_, Timers>, id: i32) {
    let Some((k, serial)) = timers.find(cx, id) else {
        return;
    };
    timers.remove(cx, k);
    let st = state(cx.pin());
    if !TIMER_QUEUES.iter().any(|&i| st.queued_timers[i].cancel(&mut st.queues[i], serial)) {
        st.timers.cancel(serial);
    }
}

/// Уровень вложенности срабатывающего таймера у его владельца; по выходе —
/// 0 (Chrome `DOMTimer::Fired`).
struct Nesting<'s>(Gc<'s, Timers>);
impl<'s> Nesting<'s> {
    fn set(owner: Gc<'s, Timers>, level: u32) -> Self {
        owner.nesting.set(level);
        Nesting(owner)
    }
}
impl Drop for Nesting<'_> {
    fn drop(&mut self) {
        self.0.nesting.set(0);
    }
}

fn fire_timer(s: &mut PinScope<'_, '_>, key: TimerKey) {
    let Some(raw) = erase(&key.owner) else {
        return;
    };
    let owner: Gc<'_, Timers> = Gc::rooted(raw);
    let cx = Scope::from_pin(s);
    let Some((k, serial)) = owner.find(cx, key.id) else {
        return;
    };
    if serial != key.serial {
        return;
    }
    let rec = owner.list.get(cx, k).expect("запись таймера");
    let mut meta = rec.meta.get(cx);
    // Колбэк видит уровень до роста повтора (Chrome `DOMTimer::Fired`:
    // `SetTimerNestingLevel(nesting_level_)` раньше увеличения).
    let level = meta.nesting;
    if meta.repeat {
        // Chrome `TimerBase`: следующий срок без дрейфа от прежнего; уровень
        // вложенности растёт с каждым повтором.
        meta.nesting = meta.nesting.saturating_add(1);
        meta.interval = clamp(meta.interval, meta.nesting);
        rec.meta.set(cx, meta);
        let now = state(cx.pin()).now();
        let next = if meta.interval.is_zero() {
            now
        } else {
            let late = (now.saturating_sub(key.due)).as_nanos() % meta.interval.as_nanos();
            now + meta.interval - Duration::from_nanos(late as u64)
        };
        schedule(cx.pin(), &owner, key.id, serial, next, meta.interval);
    } else {
        owner.remove(cx, k);
    }
    let Some(callback) = rec.callback.get(cx) else {
        return;
    };
    let _nesting = Nesting::set(owner, level);
    let Some(f) = callback.as_function() else {
        run_timer_source(cx.pin(), callback.0);
        return;
    };
    let args = rec.args.get(cx);
    let s = cx.pin();
    let mut argv: Vec<Local<v8::Value>> = Vec::new();
    if let Some(a) = args.and_then(|a| Local::<v8::Array>::try_from(a.0).ok()) {
        for i in 0..a.length() {
            argv.push(a.get_index(s, i).unwrap_or_else(|| v8::undefined(s).into()));
        }
    }
    let this = s.get_current_context().global(s).into();
    let (exc, msg) = {
        let _js = InJs::enter();
        v8::tc_scope!(let tc, s);
        match f.0.call(tc, this, &argv) {
            Some(_) => (None, None),
            None => (tc.exception(), tc.message()),
        }
    };
    if let Some(exc) = exc {
        report(s, exc, msg);
    }
    // Микрозадачи колбэка видят его уровень вложенности (как в Chrome:
    // контрольная точка — внутри исполнения таймера).
    checkpoint(s);
}

/// Строковый обработчик: классический скрипт в текущем (таймера) контексте,
/// компилируется при каждом срабатывании, как у Chrome `ScheduledAction`.
fn run_timer_source<'s>(s: &mut PinScope<'s, '_>, code: Local<'s, v8::Value>) {
    let Ok(code) = Local::<v8::String>::try_from(code) else {
        return;
    };
    let (exc, msg) = {
        let _js = InJs::enter();
        v8::tc_scope!(let tc, s);
        match v8::Script::compile(tc, code, None).and_then(|x| x.run(tc)) {
            Some(_) => (None, None),
            None => (tc.exception(), tc.message()),
        }
    };
    if let Some(exc) = exc {
        report(s, exc, msg);
    }
    checkpoint(s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fallible, JsPromise, Runtime, glue};

    type Log = Rc<RefCell<Vec<&'static str>>>;

    /// Цикл на виртуальных часах с одним контекстом.
    struct Env {
        ctx: glue::GlobalRef<Context>,
        clock: VirtualClock,
        rt: Runtime,
        log: Log,
    }

    impl Env {
        fn new() -> Self {
            crate::init(crate::InitOptions::default());
            let mut rt = Runtime::new();
            let clock = VirtualClock::new();
            let c = clock.clone();
            let ctx = rt.scope(|rs| {
                set_clock(rs, c);
                let hs = glue::runtime_pin(rs);
                let ctx = glue::new_context(hs, None);
                glue::GlobalRef::new(hs, ctx)
            });
            Env { ctx, clock, rt, log: Log::default() }
        }

        fn with<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, &Log) -> R) -> R {
            let (ctx, log) = (&self.ctx, &self.log);
            self.rt.scope(|rs| {
                let hs = glue::runtime_pin(rs);
                let c = ctx.get(hs);
                let s = &mut v8::ContextScope::new(hs, c);
                f(glue::cx(s), log)
            })
        }

        /// Исполняет всё и отдаёт порядок.
        fn run(&mut self) -> String {
            let r = self.rt.scope(|rs| run_until_idle(rs, RunLimits::default()));
            assert_eq!(r, RunOutcome::Idle);
            self.log.borrow_mut().drain(..).collect::<Vec<_>>().join(",")
        }
    }

    const UB: TaskPrioritySource = TaskPrioritySource::Fixed(TaskPriority::UserBlocking);
    const UV: TaskPrioritySource = TaskPrioritySource::Fixed(TaskPriority::UserVisible);
    const BG: TaskPrioritySource = TaskPrioritySource::Fixed(TaskPriority::Background);

    fn post(cx: &mut Scope<'_, '_>, log: &Log, p: TaskPrioritySource, cont: bool, ms: u64, id: &'static str) -> TaskHandle {
        let log = log.clone();
        post_prioritized_task(cx, p, cont, Duration::from_millis(ms), move |_| {
            log.borrow_mut().push(id);
            Ok(())
        })
    }

    /// Тело задачи: пишет `id`.
    fn write(log: &Log, id: &'static str) -> impl for<'s, 'i> FnOnce(&mut Scope<'s, 'i>) -> Result<(), JsValue<'s>> + 'static {
        let log = log.clone();
        move |_| {
            log.borrow_mut().push(id);
            Ok(())
        }
    }

    fn post_source(cx: &mut Scope<'_, '_>, log: &Log, source: TaskSource, id: &'static str) {
        post_task(cx, source, write(log, id));
    }

    #[test]
    fn priorities_and_continuations_among_sources() {
        let mut e = Env::new();
        e.with(|cx, log| {
            let idle = log.clone();
            post_idle_task(cx, move |_, _| {
                idle.borrow_mut().push("idle");
                Ok(())
            });
            post(cx, log, BG, false, 0, "bg");
            post(cx, log, BG, true, 0, "bg+");
            post_source(cx, log, TaskSource::Networking, "net");
            post(cx, log, UV, false, 0, "uv");
            post_source(cx, log, TaskSource::DomManipulation, "dom");
            post(cx, log, UV, true, 0, "uv+");
            post(cx, log, UB, false, 0, "ub");
            post(cx, log, UB, true, 0, "ub+");
        });
        assert_eq!(e.run(), "ub+,ub,uv+,net,uv,dom,bg+,bg,idle");
    }

    /// Кадр, срок которого (16 мс) наступил во время задачи, — раньше `user-visible`,
    /// поставленной после срока, и позже поставленной до него; `user-blocking` — раньше кадра.
    #[test]
    fn frame_due_during_task_precedes_tasks_posted_after_it() {
        thread_local!(static FRAMES: RefCell<Log> = RefCell::default());
        let mut e = Env::new();
        FRAMES.set(e.log.clone());
        let clock = e.clock.clone();
        e.with(|cx, log| {
            glue::set_frame_period(cx.pin(), Some(Duration::from_millis(16)));
            let ctx = cx.pin().get_current_context();
            glue::set_frame_hook(cx.pin(), ctx, |_, _| FRAMES.with_borrow(|l| l.borrow_mut().push("frame")));
            let log = log.clone();
            post_prioritized_task(cx, UV, false, Duration::ZERO, move |cx| {
                post(cx, &log, UV, false, 0, "before");
                clock.advance(Duration::from_millis(20));
                post(cx, &log, UV, false, 0, "after");
                post(cx, &log, UB, false, 0, "ub");
                Ok(())
            });
        });
        // Тик 0 прошёл бы сразу: заказ — после него, срок — 16 мс.
        e.clock.advance(Duration::from_millis(1));
        e.rt.scope(request_frame);
        assert_eq!(e.run(), "ub,before,frame,after");
    }

    thread_local! {
        /// Таймеры и журнал теста — для функций страницы ([`timer_env`]).
        static TIMERS: RefCell<Option<crate::Root<Timers>>> = const { RefCell::new(None) };
        static JS_LOG: RefCell<Log> = RefCell::default();
    }

    /// [`Env`] с функциями JS: `timeout(f, мс)`, `interval(f, мс)`, `clear(номер)`, `note(слово)`
    /// и `post(слово)` — задача источника `DomManipulation`, пишущая слово.
    fn timer_env() -> Env {
        fn timer<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>, repeat: bool) -> Fallible<JsValue<'s>> {
            let f = a.get(0).as_function().expect("функция");
            let ms = a.get(1).0.int32_value(cx.pin()).unwrap_or(0);
            let t = TIMERS.with_borrow(|t| t.as_ref().expect("Timers").get(cx));
            let id = set_timer(cx, t, f, &[], ms, repeat);
            Ok(JsValue(v8::Integer::new(cx.pin(), id).into()))
        }
        fn timeout<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
            timer(cx, a, false)
        }
        fn interval<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
            timer(cx, a, true)
        }
        fn clear<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
            let id = a.get(0).0.int32_value(cx.pin()).unwrap_or(0);
            let t = TIMERS.with_borrow(|t| t.as_ref().expect("Timers").get(cx));
            clear_timer(cx, t, id);
            Ok(JsValue::undefined(cx))
        }
        fn word<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> &'static str {
            a.get(0).to_string_lossy(cx).leak()
        }
        fn note<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
            let w = word(cx, a);
            JS_LOG.with_borrow(|l| l.borrow_mut().push(w));
            Ok(JsValue::undefined(cx))
        }
        fn message<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
            let w = word(cx, a);
            JS_LOG.with_borrow(|l| post_source(cx, l, TaskSource::DomManipulation, w));
            Ok(JsValue::undefined(cx))
        }
        let mut e = Env::new();
        JS_LOG.set(e.log.clone());
        e.with(|cx, _| {
            let t = Gc::new(cx, Timers::new());
            TIMERS.set(Some(crate::Root::new(t)));
            let fns = [
                ("timeout", JsFunction::native(cx, timeout, "timeout", 2)),
                ("interval", JsFunction::native(cx, interval, "interval", 2)),
                ("clear", JsFunction::native(cx, clear, "clear", 1)),
                ("note", JsFunction::native(cx, note, "note", 1)),
                ("post", JsFunction::native(cx, message, "post", 1)),
            ];
            let s = cx.pin();
            let global = s.get_current_context().global(s);
            for (name, f) in fns {
                let k = v8::String::new(s, name).unwrap();
                global.set(s, k.into(), f.unwrap().0.into());
            }
        });
        e
    }

    fn script(cx: &mut Scope<'_, '_>, src: &str) {
        let s = cx.pin();
        let code = v8::String::new(s, src).unwrap();
        v8::Script::compile(s, code, None).and_then(|x| x.run(s)).expect("скрипт теста");
    }

    impl Env {
        fn eval(&mut self, src: &str) {
            self.with(|cx, _| script(cx, src));
        }
    }

    impl Drop for Env {
        /// Корень таймеров отпускается раньше изолята.
        fn drop(&mut self) {
            TIMERS.take();
        }
    }

    /// Таймер без задержки стоит в очереди с постановки, с задержкой — с созревания: `t1`
    /// созрел раньше выбора, но идёт после всего, что поставлено без задержки.
    #[test]
    fn zero_timeout_is_numbered_when_set() {
        let mut e = timer_env();
        e.eval("timeout(() => note('t1'), 1); timeout(() => note('a'), 0); post('b'); timeout(() => note('c'), 0)");
        e.clock.advance(Duration::from_millis(5));
        assert_eq!(e.run(), "a,b,c,t1");
    }

    /// Созревшие таймеры уступают ждущей задаче без задержки после каждых трёх (Chrome
    /// `kMaxDelayedStarvationTasks`, `task_queue_selector.cc:172-216`; порядок снят в Chrome 157).
    #[test]
    fn ripe_timers_do_not_starve_immediate_tasks() {
        let mut e = timer_env();
        e.eval(
            "for (let i = 1; i <= 12; i++) timeout(() => {
               note('d' + i);
               if (i === 1) { timeout(() => note('z1'), 0); post('z2'); timeout(() => note('z3'), 0) }
             }, 1)",
        );
        e.clock.advance(Duration::from_millis(30));
        assert_eq!(e.run(), "d1,d2,d3,d4,z1,d5,d6,d7,z2,d8,d9,d10,z3,d11,d12");
        // Снятие созревшего: он уже в очереди.
        e.eval("timeout(() => { note('x'); clear(y) }, 1); var y = timeout(() => note('y'), 1); timeout(() => note('w'), 1)");
        e.clock.advance(Duration::from_millis(5));
        assert_eq!(e.run(), "x,w");
    }

    /// Непрерывный поток задач без задержки (каждая — 1 мс) не держит ни таймер, ни кадр: оба
    /// исполняются следующей задачей после срока.
    #[test]
    fn immediate_chain_does_not_starve_timers_and_frames() {
        fn chain(cx: &mut Scope<'_, '_>, clock: VirtualClock, n: u32) {
            post_task(cx, TaskSource::DomManipulation, move |cx| {
                clock.advance(Duration::from_millis(1));
                JS_LOG.with_borrow(|l| l.borrow_mut().push("."));
                if n > 1 {
                    chain(cx, clock, n - 1);
                }
                Ok(())
            });
        }
        let mut e = timer_env();
        e.with(|cx, _| {
            glue::set_frame_period(cx.pin(), Some(Duration::from_millis(16)));
            let ctx = cx.pin().get_current_context();
            glue::set_frame_hook(cx.pin(), ctx, |_, _| JS_LOG.with_borrow(|l| l.borrow_mut().push("frame")));
        });
        e.clock.advance(Duration::from_millis(1));
        e.rt.scope(request_frame);
        e.eval("timeout(() => note('timer'), 5)");
        let clock = e.clock.clone();
        e.with(|cx, _| chain(cx, clock, 30));
        let log = e.run();
        let at = |w: &str| log.split(',').position(|x| x == w).expect(w);
        // Созрел на 5-й задаче, 6-я уже стоит; кадр — на 15-й, 16-я уже стоит.
        assert!(at("timer") <= 6 && at("frame") <= 17, "{log}");
    }

    /// За задачу созрели таймер (6 мс) и кадр (16 мс), затем поставлен таймер без задержки: кадр
    /// стоит с тика — первым, созревший таймер получает номер при выборе — последним. Тик ещё не
    /// наступил — кадр в свой срок. Задача короче порога голодания (100 мс).
    #[test]
    fn due_frame_precedes_zero_timeout_despite_ripe_timer() {
        for (busy, want) in [(20, "frame,zero,timer"), (10, "zero,timer,frame")] {
            let mut e = timer_env();
            e.with(|cx, _| {
                glue::set_frame_period(cx.pin(), Some(Duration::from_millis(16)));
                let ctx = cx.pin().get_current_context();
                glue::set_frame_hook(cx.pin(), ctx, |_, _| JS_LOG.with_borrow(|l| l.borrow_mut().push("frame")));
            });
            // Тик 0 прошёл бы сразу: заказ — после него, срок — 16 мс.
            e.clock.advance(Duration::from_millis(1));
            e.rt.scope(request_frame);
            e.eval("timeout(() => note('timer'), 5)");
            let clock = e.clock.clone();
            e.with(|cx, _| {
                post_task(cx, TaskSource::DomManipulation, move |cx| {
                    clock.advance(Duration::from_millis(busy));
                    script(cx, "timeout(() => note('zero'), 0)");
                    Ok(())
                });
            });
            assert_eq!(e.run(), want, "занято {busy} мс");
        }
    }

    /// Повтор интервала без задержки ставится до колбэка — раньше сообщения из него; с зажимом
    /// 4 мс (седьмой уровень) — после.
    #[test]
    fn zero_interval_repeat_precedes_message_from_callback() {
        let mut e = timer_env();
        e.eval(
            "let n = 0; const id = interval(() => {
               n++; note('i' + n); post('m' + n); if (n === 8) clear(id);
             }, 0);",
        );
        assert_eq!(e.run(), "i1,i2,m1,i3,m2,i4,m3,i5,m4,i6,m5,m6,i7,m7,i8,m8");
    }

    /// Нативные задачи без задержки — наравне с [`post_task`]; отменяемая снимается из очереди.
    #[test]
    fn zero_delay_native_tasks_are_numbered_when_posted() {
        let mut e = Env::new();
        e.with(|cx, log| {
            post_delayed_task(cx, TaskSource::Networking, Duration::ZERO, write(log, "a"));
            post_source(cx, log, TaskSource::DomManipulation, "b");
            post_cancelable_delayed_task(cx, TaskSource::Timer, Duration::ZERO, write(log, "c"));
            let h = post_cancelable_delayed_task(cx, TaskSource::Timer, Duration::ZERO, write(log, "never"));
            post_source(cx, log, TaskSource::DomManipulation, "d");
            cancel_task(cx, h);
        });
        assert_eq!(e.run(), "a,b,c,d");
    }

    /// Снятые таймеры без задержки: очередь не растёт, работой не считаются, живые целы.
    #[test]
    fn cleared_zero_timeouts_leave_queue() {
        let mut e = timer_env();
        let queued = |e: &mut Env| e.with(|cx, _| state(cx.pin()).queues[TaskSource::Timer as usize].len());
        e.eval("for (let i = 0; i < 10000; i++) clear(timeout(() => note('never'), 0))");
        assert_eq!(queued(&mut e), 0);
        assert_eq!(e.rt.scope(next_work), None);
        // Живой в конце: мёртвых перед ним не больше половины очереди.
        e.eval("var ids = []; for (let i = 0; i < 1000; i++) ids.push(timeout(() => note('never'), 0)); \
                timeout(() => note('live'), 0); ids.forEach(clear)");
        assert!(queued(&mut e) <= 2, "{}", queued(&mut e));
        assert!(matches!(e.rt.scope(idle_reason), IdleReason::Busy { tasks: 1, loads: 0 }));
        assert_eq!(e.run(), "live");
        // Одна мёртвая среди живых: ни задачи, ни работы от неё нет.
        e.eval("var a = timeout(() => note('a'), 0), b = timeout(() => note('b'), 0), c = timeout(() => note('c'), 0); clear(b)");
        assert!(matches!(e.rt.scope(idle_reason), IdleReason::Busy { tasks: 2, loads: 0 }));
        assert!(e.rt.scope(run_one) && e.rt.scope(run_one));
        assert!(!e.rt.scope(has_pending));
        assert_eq!(e.run(), "a,c");
        // Живую забрали, мёртвая осталась одна: срока работы от неё нет.
        e.eval("timeout(() => note('d'), 0); clear(timeout(() => note('never'), 0))");
        assert!(e.rt.scope(run_one));
        e.with(|cx, _| assert_eq!(known_work(cx), None));
        assert_eq!(e.run(), "d");
        // Снятие из колбэка и снятие контекста.
        e.eval("timeout(() => { note('x'); clear(y) }, 0); var y = timeout(() => note('y'), 0)");
        assert_eq!(e.run(), "x");
        e.eval("var p = timeout(() => note('p'), 0); timeout(() => note('q'), 0); timeout(() => note('r'), 0); clear(p)");
        e.with(|cx, _| {
            let s = cx.pin();
            let ctx = s.get_current_context();
            detach_context(s, ctx);
        });
        assert_eq!(queued(&mut e), 0);
        assert!(!e.rt.scope(has_pending));
        assert_eq!(e.run(), "");
    }

    /// Доставка слова с другого потока; возвращается, когда она в ящике.
    fn deliver(r: Remote<&'static str>, v: &'static str) {
        std::thread::spawn(move || r.deliver(v)).join().unwrap();
    }

    fn remote_word(cx: &mut Scope<'_, '_>, log: &Log, source: TaskSource) -> Remote<&'static str> {
        let log = log.clone();
        remote(cx, source, move |_, v: Option<&'static str>| {
            log.borrow_mut().push(v.unwrap_or("нет"));
            Ok(())
        })
    }

    /// Доставка с другого потока занимает место по приходу: и среди других источников, и среди
    /// задач и таймеров своего, поставленных после неё в той же задаче.
    #[test]
    fn delivery_is_numbered_on_arrival() {
        let mut e = Env::new();
        e.with(|cx, log| {
            let r = [(); 4].map(|()| remote_word(cx, log, TaskSource::Networking));
            let [r1, r2, r3, r4] = r;
            deliver(r1, "net1");
            post_source(cx, log, TaskSource::DomManipulation, "msg1");
            post_source(cx, log, TaskSource::Networking, "own1");
            deliver(r2, "net2");
            deliver(r3, "net3");
            post_source(cx, log, TaskSource::Networking, "own2");
            post_delayed_task(cx, TaskSource::Timer, Duration::ZERO, write(log, "timer"));
            deliver(r4, "net4");
        });
        assert_eq!(e.run(), "net1,msg1,own1,net2,net3,own2,timer,net4");
    }

    /// Сообщение канала, отправленное внутри задачи, — между местными, поставленными до и после него.
    #[test]
    fn channel_messages_keep_place_among_local_tasks() {
        let mut e = Env::new();
        e.with(|cx, log| {
            let l = log.clone();
            let tx = channel(cx, TaskSource::DomManipulation, move |_, v: &'static str| {
                l.borrow_mut().push(v);
                Ok(())
            });
            let log = log.clone();
            post_task(cx, TaskSource::DomManipulation, move |cx| {
                post_source(cx, &log, TaskSource::DomManipulation, "a");
                tx.send("b");
                post_source(cx, &log, TaskSource::Networking, "c");
                tx.send("d");
                post_source(cx, &log, TaskSource::DomManipulation, "e");
                Ok(())
            });
        });
        assert_eq!(e.run(), "a,b,c,d,e");
    }

    /// Номера выдаются под замком: при отправке со многих потоков ящик упорядочен по номерам,
    /// и они не повторяются.
    #[test]
    fn inbox_order_matches_numbers_across_threads() {
        let shared = Shared::new();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..2_000 {
                        shared.post(Delivery::ChannelClosed(0));
                        shared.next_seq();
                    }
                });
            }
        });
        let seqs: Vec<u64> = shared.lock().items.iter().map(|i| i.seq).collect();
        assert_eq!(seqs.len(), 16_000);
        assert!(seqs.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(shared.last_seq(), 32_000);
    }

    #[test]
    fn shared_priority_moves_queued_and_delayed_tasks() {
        let mut e = Env::new();
        let p = SharedPriority::new(TaskPriority::Background);
        let dynamic = TaskPrioritySource::Shared(p.clone());
        e.with(|cx, log| {
            post(cx, log, dynamic.clone(), false, 0, "c1");
            post(cx, log, UV, false, 0, "v1");
            post(cx, log, dynamic.clone(), false, 0, "c2");
            post(cx, log, dynamic.clone(), false, 5, "late");
            post(cx, log, UV, false, 5, "v5");
            // Равный приоритет — порядок постановки, а не смены.
            p.set(TaskPriority::UserVisible);
            post(cx, log, UV, false, 0, "v2");
        });
        assert!(e.rt.scope(run_one));
        assert_eq!(*e.log.borrow(), ["c1"]);
        p.set(TaskPriority::Background);
        assert_eq!(e.run(), "c1,v1,v2,c2,v5,late");
    }

    #[test]
    fn delay_waits_for_clock_and_cancel_drops_task() {
        let mut e = Env::new();
        let (queued, delayed) = e.with(|cx, log| {
            post(cx, log, BG, false, 10, "b10");
            post(cx, log, UB, false, 30, "u30");
            (post(cx, log, UV, false, 0, "never"), post(cx, log, UV, false, 20, "never20"))
        });
        e.with(|cx, _| {
            cancel_task(cx, queued);
            cancel_task(cx, delayed);
        });
        assert_eq!(e.rt.scope(next_work), Some(Duration::from_millis(10)));
        e.with(|cx, _| assert_eq!(known_work(cx), Some(Duration::from_millis(10))));
        assert_eq!(e.run(), "b10,u30");
        assert_eq!(e.clock.now(), Duration::from_millis(30));
        assert_eq!(e.rt.scope(next_work), None);
        e.with(|cx, log| {
            assert_eq!(known_work(cx), None);
            post(cx, log, UV, false, 0, "ready");
            assert_eq!(known_work(cx), Some(Duration::ZERO));
        });
    }

    /// Условие точного ожидания (по исходнику Chromium 157, `NextWakeUpNeedsHighRes`): что
    /// ждёт цикл — `t<мс>` (таймер окна), `d<мс>` (отложенная задача), `f` (кадр 16 мс).
    #[test]
    fn precise_wait_follows_nearest_wake_up() {
        let needs = |work: &[(char, u64)]| {
            let mut e = Env::new();
            e.with(|cx, _| {
                let timers = Gc::new(cx, Timers::new());
                for &(kind, ms) in work {
                    match kind {
                        't' => {
                            set_timer_source(cx, timers, "", ms as i32, false);
                        }
                        'd' => post_delayed_task(cx, TaskSource::Networking, Duration::from_millis(ms), |_| Ok(())),
                        _ => {
                            glue::set_frame_period(cx.pin(), Some(Duration::from_millis(ms)));
                            let ctx = cx.pin().get_current_context();
                            glue::set_frame_hook(cx.pin(), ctx, |_, _| ());
                            state(cx.pin()).frames.requested = true;
                            state(cx.pin()).schedule_frame();
                        }
                    }
                }
                state(cx.pin()).needs_precise_wait()
            })
        };
        assert!(!needs(&[]));
        assert!(needs(&[('t', 1)]));
        assert!(needs(&[('t', 31)]));
        assert!(!needs(&[('t', 32)]));
        assert!(!needs(&[('d', 5)]));
        // Гибкий срок впереди: точный позже него меньше чем на 16 мс — ожидание точное.
        assert!(needs(&[('d', 5), ('t', 20)]));
        assert!(!needs(&[('d', 5), ('t', 21)]));
        assert!(needs(&[('t', 5), ('d', 1)]));
        assert!(needs(&[('f', 16)]));
        assert!(!needs(&[('f', 40)]));
    }

    /// Отменённый точный таймер точности не держит; повтор короткого — держит.
    #[test]
    fn precise_wait_ignores_cancelled_timer_and_keeps_interval() {
        let mut e = Env::new();
        let owner = e.with(|cx, _| {
            let timers = Gc::new(cx, Timers::new());
            let id = set_timer_source(cx, timers, "", 10, false);
            set_timer_source(cx, timers, "", 100, false);
            assert!(state(cx.pin()).needs_precise_wait());
            clear_timer(cx, timers, id);
            assert!(!state(cx.pin()).needs_precise_wait());
            set_timer_source(cx, timers, "", 10, true);
            crate::Root::new(timers)
        });
        e.clock.advance(Duration::from_millis(10));
        assert!(e.rt.scope(run_one));
        e.with(|cx, _| assert!(state(cx.pin()).needs_precise_wait()));
        drop(owner);
    }

    #[test]
    fn detached_context_drops_prioritized_tasks() {
        let mut e = Env::new();
        e.with(|cx, log| {
            post(cx, log, UB, false, 0, "now");
            post(cx, log, UB, false, 5, "later");
            let s = cx.pin();
            let ctx = s.get_current_context();
            detach_context(s, ctx);
            post(cx, log, UB, false, 0, "after");
        });
        assert_eq!(e.run(), "");
        assert!(!e.rt.scope(has_pending));
    }

    #[test]
    fn continuation_data_follows_promise_reactions() {
        thread_local!(static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
        fn see<'s>(cx: &mut Scope<'s, '_>, _: &Args<'s>) -> Fallible<JsValue<'s>> {
            let d = continuation_data(cx).to_string_lossy(cx);
            SEEN.with(|v| v.borrow_mut().push(d));
            Ok(JsValue::undefined(cx))
        }
        let mut e = Env::new();
        e.with(|cx, _| {
            let data = JsValue(v8::String::new(cx.pin(), "state").unwrap().into());
            let p = JsPromise::new(cx).unwrap();
            let undefined = JsValue::undefined(cx);
            with_continuation_data(cx, data, |cx| {
                p.promise(cx).upon_fulfillment(cx, see, undefined).unwrap();
            });
            p.promise(cx).upon_fulfillment(cx, see, undefined).unwrap();
            assert!(continuation_data(cx).is_undefined());
            p.resolve(cx, undefined).unwrap();
            checkpoint(cx.pin());
            assert!(continuation_data(cx).is_undefined());
        });
        assert_eq!(SEEN.with(RefCell::take), ["state", "undefined"]);
    }
}
