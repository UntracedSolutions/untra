//! `scheduler` (Prioritized Task Scheduling; Blink 157 `core/scheduler/dom_scheduler.cc`,
//! `dom_task.cc`, `dom_task_continuation.cc`, `dom_task_signal.cc`, `dom_task_controller.cc`).
//!
//! Порядок задач — у цикла событий ([`event_loop::post_prioritized_task`], ADR 133). Здесь —
//! промисы, отмена и наследование: на время колбэка `postTask` данными продолжения V8
//! ([`event_loop::with_continuation_data`]) стоит состояние задачи, и `yield()` внутри неё, в
//! том числе после `await`, берёт её сигнал и приоритет.
//!
//! `TaskSignal` и `TaskController` — типы [`AbortSignal`] и [`AbortController`] с частью
//! приоритета ([`Priority`]), как подклассы Blink.

use crate::abort::{self, AbortAlgorithm, AbortController, AbortSignal, Keep};
use crate::events::{self, Target};
use crate::{Dom, Window};
use std::time::Duration;
use untra_bindings::{
    SchedulerMethods, SchedulerPostTaskOptions, TaskControllerInit, TaskControllerMethods, TaskPriority,
    TaskPriorityOrTaskSignal, TaskSignalAnyInit, TaskSignalMethods,
};
use untra_js::event_loop::{self, SharedPriority, TaskHandle, TaskPrioritySource};
use untra_js::{
    AnyGc, Args, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member, MemberVec, Root,
    Scope, Trace, TracedPromise, TracedRef, Wrappable, WrapperSlot,
};

fn to_loop(p: TaskPriority) -> event_loop::TaskPriority {
    match p {
        TaskPriority::UserBlocking => event_loop::TaskPriority::UserBlocking,
        TaskPriority::UserVisible => event_loop::TaskPriority::UserVisible,
        TaskPriority::Background => event_loop::TaskPriority::Background,
    }
}

fn from_loop(p: event_loop::TaskPriority) -> TaskPriority {
    match p {
        event_loop::TaskPriority::UserBlocking => TaskPriority::UserBlocking,
        event_loop::TaskPriority::UserVisible => TaskPriority::UserVisible,
        event_loop::TaskPriority::Background => TaskPriority::Background,
    }
}

/// Часть `TaskSignal` у [`AbortSignal`] (Blink `DOMTaskSignal`).
#[derive(Trace)]
pub(crate) struct Priority {
    /// Приоритет, общий с очередями цикла событий.
    #[no_trace]
    value: SharedPriority,
    /// Идёт смена (Blink `is_priority_changing_`).
    #[no_trace]
    changing: GcCell<bool>,
    /// Источники приоритета зависимого сигнала (слабо).
    sources: MemberVec<Keep>,
    /// Зависимые по приоритету.
    dependents: MemberVec<Keep>,
}

impl Priority {
    fn new<'s>(cx: &mut Scope<'s, '_>, p: TaskPriority) -> Gc<'s, Priority> {
        Gc::new(
            cx,
            Priority {
                value: SharedPriority::new(to_loop(p)),
                changing: GcCell::new(false),
                sources: MemberVec::new(),
                dependents: MemberVec::new(),
            },
        )
    }

    /// Приоритет может смениться: жив источник (Blink `!IsSettledFor(kPriority)`).
    pub(crate) fn follows(&self, cx: &mut Scope<'_, '_>) -> bool {
        (0..self.sources.len(cx)).any(|i| self.sources.get(cx, i).is_some_and(|k| k.signal(cx).is_some()))
    }
}

/// Blink `DOMTaskSignal::SignalPriorityChange`: приоритет, событие `prioritychange`, затем
/// зависимые сигналы по снимку списка.
fn change_priority<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>, p: TaskPriority) -> Fallible<()> {
    let Some(part) = s.priority_part(cx) else { return Ok(()) };
    if part.changing.get(cx) {
        return Err(Error::Dom {
            name: "NotAllowedError",
            message: "Cannot change priority when a prioritychange event is in progress.".to_string(),
        });
    }
    let previous = from_loop(part.value.get());
    if previous == p {
        return Ok(());
    }
    part.changing.set(cx, true);
    part.value.set(to_loop(p));
    let event = events::Event::task_priority_change(cx, previous);
    events::dispatch(cx, Target::Signal(s), event, None);
    let snapshot = Gc::new(cx, Dependents { signals: MemberVec::new() });
    for i in 0..part.dependents.len(cx) {
        if let Some(d) = part.dependents.get(cx, i).and_then(|k| k.signal(cx)) {
            snapshot.signals.push(cx, d);
        }
    }
    let mut result = Ok(());
    for i in 0..snapshot.signals.len(cx) {
        if let Some(d) = snapshot.signals.get(cx, i) {
            result = result.and(change_priority(cx, d, p));
        }
    }
    part.changing.set(cx, false);
    result
}

/// Снимок зависимых сигналов: `Gc` в контейнере Rust запрещён.
#[derive(Trace)]
struct Dependents {
    signals: MemberVec<AbortSignal>,
}

impl TaskSignalMethods<Dom> for AbortSignal {
    /// Blink `DOMTaskSignal::any`: прерывание — как у `AbortSignal.any`, приоритет —
    /// фиксированный или вслед за сигналом (у зависимого — за его источниками).
    fn any<'s>(
        cx: &mut Scope<'s, '_>,
        signals: Vec<AnyGc<'s>>,
        init: TaskSignalAnyInit<'s, Dom>,
    ) -> Gc<'s, AbortSignal> {
        let (source, p) = match init.priority {
            TaskPriorityOrTaskSignal::TaskPriority(p) => (None, p),
            TaskPriorityOrTaskSignal::TaskSignal(s) => (Some(s), TaskSignalMethods::priority(s, cx)),
        };
        let part = Priority::new(cx, p);
        let r = abort::new_task_signal(cx, part);
        abort::make_dependent(cx, r, signals);
        let Some(source) = source else { return r };
        let Some(from) = source.priority_part(cx) else { return r };
        if from.sources.is_empty(cx) {
            // Без источников зависимый `any` фиксирован: следовать не за чем.
            if !source.is_dependent(cx) {
                follow(cx, r, part, source);
            }
            return r;
        }
        for i in 0..from.sources.len(cx) {
            if let Some(x) = from.sources.get(cx, i).and_then(|k| k.signal(cx)) {
                follow(cx, r, part, x);
            }
        }
        r
    }
    fn priority<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> TaskPriority {
        this.priority_part(cx).map_or(TaskPriority::UserVisible, |p| from_loop(p.value.get()))
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
        abort::refresh(cx, this);
    }
}

/// Приоритет сигнала `r` (часть `part`) следует за сигналом контроллера `source`.
fn follow<'s>(cx: &mut Scope<'s, '_>, r: Gc<'s, AbortSignal>, part: Gc<'s, Priority>, source: Gc<'s, AbortSignal>) {
    let Some(from) = source.priority_part(cx) else { return };
    let (rk, sk) = (r.keeper(cx), source.keeper(cx));
    abort::push_keep(cx, &part.sources, sk);
    abort::push_keep(cx, &from.dependents, rk);
}

impl TaskControllerMethods<Dom> for AbortController {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, init: TaskControllerInit) -> Fallible<Gc<'s, Self>> {
        let part = Priority::new(cx, init.priority);
        let s = abort::new_task_signal(cx, part);
        Ok(AbortController::with_signal(cx, s, true))
    }
    fn set_priority<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, priority: TaskPriority) -> Fallible<()> {
        let s = this.own_signal(cx);
        change_priority(cx, s, priority)
    }
}

/// `scheduler` окна или воркера (Blink `DOMScheduler`).
#[derive(Trace)]
pub struct Scheduler {
    wrapper: WrapperSlot,
    /// Окно; у воркера пусто: снятого воркера страница не видит.
    window: Member<Window>,
}

impl Wrappable for Scheduler {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Scheduler"
    }
}

impl Scheduler {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>) -> Gc<'s, Scheduler> {
        let s = Gc::new(cx, Scheduler { wrapper: WrapperSlot::new(), window: Member::empty() });
        s.window.set(cx, window);
        s
    }

    /// Blink `IsContextDestroyed`: окно снято.
    fn detached(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.window.get(cx).is_some_and(|w| w.is_closed(cx))
    }

    fn check_attached(&self, cx: &mut Scope<'_, '_>) -> Fallible<()> {
        if self.detached(cx) {
            return Err(Error::Dom {
                name: "NotSupportedError",
                message: "Current window is detached".to_string(),
            });
        }
        Ok(())
    }
}

impl SchedulerMethods<Dom> for Scheduler {
    /// Blink `DOMScheduler::postTask`.
    fn post_task<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        callback: JsFunction<'s>,
        options: SchedulerPostTaskOptions<'s>,
    ) -> Fallible<JsPromise<'s>> {
        this.check_attached(cx)?;
        let signal = options.signal.and_then(|s| s.downcast::<AbortSignal>());
        let delay = Duration::from_millis(options.delay);
        Scheduled::post(cx, this, Some(callback), signal, options.priority, delay)
    }

    /// Blink `DOMScheduler::yield`: сигнал и приоритет — исполняемой задачи `postTask`.
    fn yield_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        this.check_attached(cx)?;
        let (signal, priority) = inherited(cx, this);
        Scheduled::post(cx, this, None, signal, priority, Duration::ZERO)
    }
}

/// Состояние задачи для `yield()` внутри неё (Blink `SchedulerTaskContext`): массив
/// `[scheduler, сигнал | undefined, приоритет | undefined]`; без приоритета — приоритет
/// сигнала. Страница его не видит.
fn task_state<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Scheduled>) -> JsValue<'s> {
    let scheduler = match t.scheduler.get(cx) {
        Some(s) => untra_js::to_js(cx, s).into(),
        None => JsValue::undefined(cx),
    };
    let signal = match t.signal.get(cx) {
        Some(s) => untra_js::to_js(cx, s).into(),
        None => JsValue::undefined(cx),
    };
    let priority = match t.priority {
        Some(p) => JsValue::number(cx, f64::from(p as u8)),
        None => JsValue::undefined(cx),
    };
    JsObject::array(cx, &[scheduler, signal, priority]).into()
}

/// Сигнал и приоритет исполняемой задачи; состояние чужого `scheduler` не наследуется
/// (Blink `SchedulerTaskContext::CanPropagateTo`).
fn inherited<'s>(
    cx: &mut Scope<'s, '_>,
    this: Gc<'s, Scheduler>,
) -> (Option<Gc<'s, AbortSignal>>, Option<TaskPriority>) {
    let Some(state) = event_loop::continuation_data(cx).as_object() else { return (None, None) };
    let item = |cx: &mut Scope<'s, '_>, key: &str| state.get(cx, key).ok();
    let owner = item(cx, "0").and_then(|v| v.downcast::<Scheduler>(cx));
    if !owner.is_some_and(|o| Gc::ptr_eq(o, this)) {
        return (None, None);
    }
    let signal = item(cx, "1").and_then(|v| v.downcast::<AbortSignal>(cx));
    let priority = item(cx, "2").and_then(|v| v.to_number(cx).ok()).and_then(|n| {
        [TaskPriority::UserBlocking, TaskPriority::UserVisible, TaskPriority::Background]
            .into_iter()
            .find(|p| f64::from(*p as u8) == n)
    });
    (signal, priority)
}

/// Ход задачи (Blink `DOMTask::ExecutionState`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// Ещё не исполнена или исполняется колбэк: прерывание отклоняет промис.
    Pending,
    /// Промис задачи получил исход: прерывание ничего не меняет.
    Settled,
}

/// Поставленная задача `postTask` (Blink `DOMTask`) или продолжение `yield` без колбэка
/// (`DOMTaskContinuation`). Держит её задача цикла событий.
#[derive(Trace)]
pub(crate) struct Scheduled {
    scheduler: Member<Scheduler>,
    promise: TracedPromise,
    callback: TracedRef,
    signal: Member<AbortSignal>,
    /// Фиксированный приоритет; нет — приоритет `signal`.
    #[no_trace]
    priority: Option<TaskPriority>,
    #[no_trace]
    handle: GcCell<Option<TaskHandle>>,
    /// Алгоритм прерывания у `signal`.
    #[no_trace]
    algorithm: GcCell<Option<u64>>,
    #[no_trace]
    stage: GcCell<Stage>,
}

impl Scheduled {
    /// Ставит задачу; прерванный `signal` — промис, отклонённый его причиной.
    fn post<'s>(
        cx: &mut Scope<'s, '_>,
        scheduler: Gc<'s, Scheduler>,
        callback: Option<JsFunction<'s>>,
        signal: Option<Gc<'s, AbortSignal>>,
        priority: Option<TaskPriority>,
        delay: Duration,
    ) -> Fallible<JsPromise<'s>> {
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        if let Some(s) = signal.filter(|s| abort::aborted(cx, *s)) {
            let reason = abort::reason(cx, s);
            let _ = promise.reject(cx, reason);
            return Ok(promise);
        }
        let followed = match priority {
            Some(_) => None,
            None => signal.and_then(|s| s.priority_part(cx)),
        };
        let (source, priority) = match followed {
            Some(part) => (TaskPrioritySource::Shared(part.value.clone()), None),
            None => {
                let p = priority.unwrap_or(TaskPriority::UserVisible);
                (TaskPrioritySource::Fixed(to_loop(p)), Some(p))
            }
        };
        let t = Gc::new(
            cx,
            Scheduled {
                scheduler: Member::empty(),
                promise: TracedPromise::empty(),
                callback: TracedRef::empty(),
                signal: Member::empty(),
                priority,
                handle: GcCell::new(None),
                algorithm: GcCell::new(None),
                stage: GcCell::new(Stage::Pending),
            },
        );
        t.scheduler.set(cx, Some(scheduler));
        t.promise.set(cx, Some(promise));
        t.callback.set(cx, callback.map(Into::into));
        t.signal.set(cx, signal);
        if let Some(s) = signal.filter(|s| !abort::never_aborts(cx, *s)) {
            let a = AbortAlgorithm::cancel_scheduled(cx, t);
            let id = abort::add_algorithm(cx, s, a);
            t.algorithm.set(cx, id);
        }
        let root = Root::new(t);
        let handle = event_loop::post_prioritized_task(cx, source, callback.is_none(), delay, move |cx| {
            let t = root.get(cx);
            Self::run(t, cx);
            Ok(())
        });
        t.handle.set(cx, Some(handle));
        Ok(promise)
    }

    /// Blink `DOMTask::Invoke`, `DOMTaskContinuation::Invoke`.
    fn run<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.scheduler.get(cx).is_some_and(|s| s.detached(cx)) {
            Self::remove_algorithm(this, cx);
            return;
        }
        let Some(f) = this.callback.get(cx).and_then(JsValue::as_function) else {
            let undefined = JsValue::undefined(cx);
            Self::settle(this, cx, Ok(undefined));
            Self::remove_algorithm(this, cx);
            return;
        };
        let state = task_state(cx, this);
        // Realm колбэка снят — колбэк не вызывается, промис остаётся без исхода.
        let waits = untra_js::with_context_of(cx, f.into(), |cx| {
            event_loop::with_continuation_data(cx, state, |cx| Self::invoke(this, cx, f))
        });
        if waits != Some(true) {
            Self::remove_algorithm(this, cx);
        }
    }

    /// Вызывает колбэк и передаёт исход промису; `true` — исход ждёт промис колбэка, и
    /// алгоритм прерывания снимет он (Blink `OnPendingPromiseSettled`).
    fn invoke<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: JsFunction<'s>) -> bool {
        let receiver = JsValue::undefined(cx);
        let result = f.call(cx, receiver, &[]);
        let waits = match result {
            Ok(v) => v.as_promise().is_some_and(|p| {
                let signal = this.signal.get(cx);
                let data = match (signal, this.algorithm.get(cx)) {
                    (Some(s), Some(id)) => {
                        let s: JsValue<'s> = untra_js::to_js(cx, s).into();
                        let id = JsValue::number(cx, id as f64);
                        JsObject::array(cx, &[s, id]).into()
                    }
                    _ => JsValue::undefined(cx),
                };
                p.then(cx, result_settled, result_settled, data).is_ok()
            }),
            Err(_) => false,
        };
        Self::settle(this, cx, result);
        waits
    }

    /// Исход промиса; окно снято (и самим колбэком) — промис остаётся без исхода (Blink
    /// `ScriptPromiseResolverBase::PrepareToResolveOrReject`).
    fn settle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, result: Result<JsValue<'s>, JsValue<'s>>) {
        this.stage.set(cx, Stage::Settled);
        if this.scheduler.get(cx).is_some_and(|s| s.detached(cx)) {
            return;
        }
        let Some(p) = this.promise.get(cx) else { return };
        // Ошибка — прерванное исполнение: промис остаётся без исхода.
        let _ = match result {
            Ok(v) => p.resolve(cx, v),
            Err(e) => p.reject(cx, e),
        };
    }

    fn remove_algorithm<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if let (Some(s), Some(id)) = (this.signal.get(cx), this.algorithm.get(cx)) {
            this.algorithm.set(cx, None);
            abort::remove_algorithm(cx, s, id);
        }
    }

    /// Прерывание сигнала `s` (Blink `DOMTask::OnAbort`, `DOMTaskContinuation::OnAbort`).
    pub(crate) fn on_abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>) {
        if let Some(h) = this.handle.get(cx) {
            event_loop::cancel_task(cx, h);
        }
        if this.stage.get(cx) == Stage::Settled {
            return;
        }
        let reason = abort::reason(cx, s);
        Self::settle(this, cx, Err(reason));
    }
}

/// Промис колбэка получил исход: алгоритм прерывания `[сигнал, номер]` больше не нужен.
fn result_settled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(data) = a.data().as_object() {
        let signal = data.get(cx, "0").ok().and_then(|v| v.downcast::<AbortSignal>(cx));
        let id = data.get(cx, "1").ok().and_then(|v| v.to_number(cx).ok());
        if let (Some(s), Some(id)) = (signal, id) {
            abort::remove_algorithm(cx, s, id as u64);
        }
    }
    Ok(JsValue::undefined(cx))
}
