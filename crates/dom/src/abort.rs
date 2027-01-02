//! `AbortController` и `AbortSignal` (DOM §3.1–3.2): прерывание, зависимые
//! сигналы (`any`), сигнал по сроку (`timeout`), алгоритмы прерывания — внутренний
//! API уровня 3 (`add_algorithm`, `remove_algorithm`) для слушателей,
//! `fetch` и `scheduler`.
//!
//! Сборка мусора (DOM §3.2.1): зависимый сигнал и сигнал по сроку живут, пока
//! могут сработать и у них есть слушатели `abort` или алгоритмы. Каждый сигнал
//! держит своего хранителя ([`Keep`]): слабая ссылка на сигнал и сильная — только
//! пока сигнал «активен» (не прерван, есть слушатели или алгоритмы). Источник
//! держит хранителей зависимых, задача срока — хранителя сигнала (`Root`):
//! зависимый достижим, пока достижим хоть один источник, и только активным.
//! Источник по сроку сработает и без ссылок на него со страницы, поэтому зависимый
//! держит его сильно, пока сам не прерван: иначе сигнал `any([timeout(ms)])`, у которого ещё нет слушателя,
//! после сборки мусора не прервался бы никогда (Blink держит сигнал задачей срока).

use crate::Dom;
use crate::events::{self, Listeners, Removal, Target};
use crate::inflight::Held;
use crate::scheduler::{Priority, Scheduled};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use untra_bindings::{
    AbortControllerMethods, AbortSignalMethods, AddEventListenerOptionsOrBoolean,
    BooleanOrEventListenerOptions, EventTargetMethods,
};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{
    AnyGc, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsValue, Member, MemberVec, Root, Scope, Trace,
    TracedRef, WeakMember, Wrappable, WrapperSlot,
};

/// Состояние сигнала: прерван, зависимый (`any`), по сроку (`timeout`).
#[derive(Clone, Copy, Default)]
struct State {
    aborted: bool,
    dependent: bool,
    timer: bool,
}

#[derive(Trace)]
pub struct AbortSignal {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// DOM «abort reason».
    reason: TracedRef,
    #[no_trace]
    state: GcCell<State>,
    /// Свой хранитель (см. модуль).
    keep: Member<Keep>,
    /// DOM «abort algorithms».
    algorithms: MemberVec<AbortAlgorithm>,
    /// DOM «source signals» — хранители источников (слабо).
    sources: MemberVec<Keep>,
    /// Источники по сроку зависимого сигнала — сильно, пока он не прерван (см. модуль).
    timers: MemberVec<AbortSignal>,
    /// DOM «dependent signals» — хранители зависимых.
    dependents: MemberVec<Keep>,
    /// Объект — `TaskSignal` ([`crate::scheduler`]): `priority` задан.
    #[no_trace]
    task: bool,
    priority: Member<Priority>,
}

impl AbortSignal {
    /// Часть `TaskSignal`; у обычного сигнала — `None`.
    pub(crate) fn priority_part<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Priority>> {
        self.priority.get(cx)
    }
    pub(crate) fn keeper<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Keep> {
        self.keep.get(cx).expect("хранитель сигнала")
    }
    pub(crate) fn is_dependent(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.state.get(cx).dependent
    }
}

/// Хранитель сигнала: `weak` — всегда, `strong` — пока сигнал активен.
#[derive(Trace)]
pub(crate) struct Keep {
    weak: WeakMember<AbortSignal>,
    strong: Member<AbortSignal>,
}

impl Keep {
    pub(crate) fn signal<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, AbortSignal>> {
        self.weak.get(cx)
    }
}

/// Алгоритм прерывания (DOM «abort algorithms»): исполняется при прерывании
/// сигнала, до события `abort`. Виды — поля: снятие слушателя, прерывание
/// вызова `fetch()` (его управление — в [`FETCHES`] под номером алгоритма, [`follow_fetch`])
/// функция связи с потоками (`untra_web::AbortSignals::on_abort`, [`StreamSignals`]) или
/// отмена задачи `scheduler` ([`Scheduled`]).
#[derive(Trace)]
pub(crate) struct AbortAlgorithm {
    #[no_trace]
    id: u64,
    removal: Member<Removal>,
    #[no_trace]
    fetch: bool,
    /// Функция связи: вызывается с причиной первым аргументом.
    func: TracedRef,
    /// Пустой объект realm вызова `fetch()`: причина — в нём (Blink `FetchManager::Loader`
    /// держит `ScriptState`). Не сам промис: исполненный держал бы `Response` с телом.
    realm: TracedRef,
    scheduled: Member<Scheduled>,
}

static ALGO_IDS: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Управление вызовами `fetch()` с сигналом: номер алгоритма → `FetchController`
    /// (не `Send` — в GC-объект не кладётся; владеет цикл страницы, см. [`Held`]).
    /// Запись живёт до завершения вызова или прерывания сигнала.
    static FETCHES: RefCell<HashMap<u64, Held<untra_web::FetchController>>> = RefCell::new(HashMap::new());
}

impl AbortAlgorithm {
    /// Снять слушателя (DOM «add an event listener» шаг 6).
    pub(crate) fn remove_listener<'s>(cx: &mut Scope<'s, '_>, r: Gc<'s, Removal>) -> Gc<'s, AbortAlgorithm> {
        let a = Gc::new(
            cx,
            AbortAlgorithm {
                id: ALGO_IDS.fetch_add(1, Ordering::Relaxed),
                removal: Member::empty(),
                fetch: false,
                func: TracedRef::empty(),
                realm: TracedRef::empty(),
                scheduled: Member::empty(),
            },
        );
        a.removal.set(cx, Some(r));
        a
    }

    /// Отменить задачу `scheduler` (Blink `DOMTask::OnAbort`).
    pub(crate) fn cancel_scheduled<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Scheduled>) -> Gc<'s, AbortAlgorithm> {
        let a = Gc::new(
            cx,
            AbortAlgorithm {
                id: ALGO_IDS.fetch_add(1, Ordering::Relaxed),
                removal: Member::empty(),
                fetch: false,
                func: TracedRef::empty(),
                realm: TracedRef::empty(),
                scheduled: Member::empty(),
            },
        );
        a.scheduled.set(cx, Some(t));
        a
    }

    fn run<'s>(&self, cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>) {
        if let Some(f) = self.func.get(cx).and_then(|f| f.as_function()) {
            // Алгоритм — внутренний (Blink `AbortSignal::AlgorithmHandle`): исключения нет.
            let this = JsValue::undefined(cx);
            let reason = reason_in(cx, s, f.into());
            let _ = f.call(cx, this, &[reason]);
        }
        if let Some(r) = self.removal.get(cx) {
            r.run(cx);
        }
        if let Some(t) = self.scheduled.get(cx) {
            Scheduled::on_abort(t, cx, s);
        }
        if self.fetch {
            let held = FETCHES.with(|f| f.borrow_mut().remove(&self.id));
            let Some(ctl) = held.as_ref().and_then(Held::get) else { return };
            let reason = match self.realm.get(cx).and_then(JsValue::as_object) {
                Some(o) => reason_in(cx, s, o),
                None => reason(cx, s),
            };
            ctl.abort(cx, reason);
        }
    }
}

impl Wrappable for AbortSignal {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.task { "TaskSignal" } else { "AbortSignal" }
    }
}

/// DOM «create»: новый сигнал (не прерван) со своим хранителем.
pub(crate) fn new_signal<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, AbortSignal> {
    new_signal_with(cx, None)
}

/// Новый `TaskSignal` с частью приоритета `part`.
pub(crate) fn new_task_signal<'s>(cx: &mut Scope<'s, '_>, part: Gc<'s, Priority>) -> Gc<'s, AbortSignal> {
    new_signal_with(cx, Some(part))
}

fn new_signal_with<'s>(cx: &mut Scope<'s, '_>, part: Option<Gc<'s, Priority>>) -> Gc<'s, AbortSignal> {
    let s = Gc::new(
        cx,
        AbortSignal {
            wrapper: WrapperSlot::new(),
            listeners: MemberVec::new(),
            reason: TracedRef::empty(),
            state: GcCell::new(State::default()),
            keep: Member::empty(),
            algorithms: MemberVec::new(),
            sources: MemberVec::new(),
            timers: MemberVec::new(),
            dependents: MemberVec::new(),
            task: part.is_some(),
            priority: Member::empty(),
        },
    );
    s.priority.set(cx, part);
    let k = Gc::new(cx, Keep { weak: WeakMember::empty(), strong: Member::empty() });
    k.weak.set(cx, Some(s));
    s.keep.set(cx, Some(k));
    s
}

/// DOM «aborted».
pub(crate) fn aborted(cx: &mut Scope<'_, '_>, s: Gc<'_, AbortSignal>) -> bool {
    s.state.get(cx).aborted
}

/// DOM «abort reason» для текущего мира: чужому — новый клон при каждом чтении (Blink
/// `ScriptValue::V8ValueFor`).
pub(crate) fn reason<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>) -> JsValue<'s> {
    match s.reason.get(cx) {
        Some(v) => events::world_safe_value(cx, v),
        None => JsValue::undefined(cx),
    }
}

/// [`reason`] в realm создания `o` (снятый контекст — в текущем).
fn reason_in<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>, o: JsObject<'s>) -> JsValue<'s> {
    match untra_js::with_context_of(cx, o, |cx| reason(cx, s)) {
        Some(v) => v,
        None => reason(cx, s),
    }
}

/// Причина по умолчанию (DOM «signal abort» шаг 2): `DOMException` `AbortError`
/// со стеком места создания, как Chrome 157. Сбой построителя — его исключение
/// (`Error::into_value` снимает его с изолята); `undefined` — только при
/// прерывании исполнения, которое остаётся брошенным.
fn default_reason<'s>(cx: &mut Scope<'s, '_>, name: &'static str, message: &str) -> JsValue<'s> {
    let e = Error::Dom { name, message: message.to_string() };
    e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx))
}

fn set_aborted<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>, reason: JsValue<'s>) {
    s.reason.set(cx, Some(reason));
    s.state.with(cx, |st| st.aborted = true);
    // Прерванному источники не нужны (Blink `DependentSignalCompositionManager::Settle`).
    while let Some(last) = s.timers.len(cx).checked_sub(1) {
        s.timers.remove(cx, last);
    }
}

/// DOM §3.2.1: активный зависимый сигнал или сигнал по сроку держит хранитель
/// (не прерван, есть слушатели `abort` или алгоритмы). Зовётся при смене
/// слушателей, алгоритмов и при прерывании.
///
/// Сигнал по сроку, который может прервать активный зависимый, тоже активен (его
/// срабатывание наблюдаемо): зависимый при смене активности обновляет источники.
pub(crate) fn refresh(cx: &mut Scope<'_, '_>, s: Gc<'_, AbortSignal>) {
    let st = s.state.get(cx);
    let observed = |cx: &mut Scope<'_, '_>| {
        !s.algorithms.is_empty(cx)
            || events::has_listener(cx, &s.listeners, "abort")
            || (st.timer
                && (0..s.dependents.len(cx)).any(|i| {
                    s.dependents.get(cx, i).is_some_and(|k| k.strong.get(cx).is_some())
                }))
    };
    // Смену приоритета зависимого `TaskSignal` видит слушатель `prioritychange` (Blink
    // `AbortSignal::HasPendingActivity` по `kPriority`), и после прерывания.
    let prioritized = s.priority.get(cx).is_some_and(|p| p.follows(cx))
        && events::has_listener(cx, &s.listeners, "prioritychange");
    let active = ((st.dependent || st.timer) && !st.aborted && observed(cx)) || prioritized;
    let Some(k) = s.keep.get(cx) else { return };
    let was = k.strong.get(cx).is_some();
    k.strong.set(cx, if active { Some(s) } else { None });
    if st.dependent && was != active {
        for i in 0..s.sources.len(cx) {
            let src = s.sources.get(cx, i).and_then(|k| k.weak.get(cx));
            if let Some(src) = src.filter(|x| x.state.get(cx).timer) {
                refresh(cx, src);
            }
        }
    }
}

/// DOM «add» алгоритм прерывания: у прерванного сигнала — ничего (`None`);
/// иначе номер для [`remove_algorithm`].
pub(crate) fn add_algorithm<'s>(
    cx: &mut Scope<'s, '_>,
    s: Gc<'s, AbortSignal>,
    a: Gc<'s, AbortAlgorithm>,
) -> Option<u64> {
    if aborted(cx, s) {
        return None;
    }
    s.algorithms.push(cx, a);
    refresh(cx, s);
    Some(a.id)
}

/// DOM «remove» алгоритм прерывания по номеру.
pub(crate) fn remove_algorithm(cx: &mut Scope<'_, '_>, s: Gc<'_, AbortSignal>, id: u64) {
    let n = s.algorithms.len(cx);
    if let Some(i) = (0..n).find(|&i| s.algorithms.get(cx, i).is_some_and(|a| a.id == id)) {
        s.algorithms.remove(cx, i);
    }
    refresh(cx, s);
}

/// Fetch «fetch()» шаги 10–11: алгоритм сигнала `s` прерывает вызов причиной сигнала.
/// Завершённый вызов снимает свой алгоритм (как Chrome: `FetchManager::Loader` убирает его
/// по окончании загрузки), иначе алгоритмы копились бы у долгоживущего сигнала и держали
/// бы зависимый сигнал и сигнал по сроку (DOM §3.2.1).
/// Текущий контекст — realm промиса вызова: причина отказа — его значение.
pub(crate) fn follow_fetch<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>, ctl: untra_web::FetchController) {
    if ctl.is_finished() || aborted(cx, s) || never_aborts(cx, s) {
        return;
    }
    let id = ALGO_IDS.fetch_add(1, Ordering::Relaxed);
    let a = Gc::new(
        cx,
        AbortAlgorithm {
            id,
            removal: Member::empty(),
            fetch: true,
            func: TracedRef::empty(),
            realm: TracedRef::empty(),
            scheduled: Member::empty(),
        },
    );
    let realm = JsObject::object(cx);
    a.realm.set(cx, Some(realm.into()));
    add_algorithm(cx, s, a);
    // Запись снимается уведомлением, алгоритм — задачей цикла, которой запись отпускает
    // ручку (уведомление приходит без области). Сигнал — слабо, через хранителя.
    ctl.on_finish(move || {
        let held = FETCHES.with(|f| f.borrow_mut().remove(&id));
        drop(held);
    });
    let keep = Root::new(s.keep.get(cx).expect("хранитель сигнала"));
    let held = Held::new(cx, ctl, move |cx| {
        if let Some(s) = keep.get(cx).weak.get(cx) {
            remove_algorithm(cx, s, id);
        }
    });
    FETCHES.with(|f| {
        let mut f = f.borrow_mut();
        // Записи закрытых страниц потока.
        f.retain(|_, h| h.alive());
        f.insert(id, held);
    });
}

/// Зависимый сигнал без живых источников (сигнал `Request` без `init.signal`) прерван быть
/// не может: алгоритм ему не нужен, и вызов не держит наблюдателя завершения (иначе
/// непрочитанное тело ответа держало бы цикл занятым до сборки мусора).
pub(crate) fn never_aborts(cx: &mut Scope<'_, '_>, s: Gc<'_, AbortSignal>) -> bool {
    s.state.get(cx).dependent && (0..s.sources.len(cx)).all(|i| s.sources.get(cx, i).and_then(|k| k.weak.get(cx)).is_none())
}

/// Временный список сигналов (DOM «dependentSignalsToAbort»): `Gc` в контейнере
/// Rust запрещён.
#[derive(Trace)]
struct Batch {
    signals: MemberVec<AbortSignal>,
    algorithms: MemberVec<AbortAlgorithm>,
}

/// DOM «signal abort»: причина (нет — `AbortError`), зависимые получают ту же
/// причину сразу, затем шаги прерывания сигнала и зависимых по порядку.
pub(crate) fn signal_abort<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>, reason: Option<JsValue<'s>>) {
    if aborted(cx, s) {
        return;
    }
    let reason = match reason.filter(|r| !r.is_undefined()) {
        Some(r) => r,
        None => default_reason(cx, "AbortError", "signal is aborted without reason"),
    };
    set_aborted(cx, s, reason);
    let batch = Gc::new(cx, Batch { signals: MemberVec::new(), algorithms: MemberVec::new() });
    for i in 0..s.dependents.len(cx) {
        let Some(d) = s.dependents.get(cx, i).and_then(|k| k.weak.get(cx)) else { continue };
        if !aborted(cx, d) {
            set_aborted(cx, d, reason);
            batch.signals.push(cx, d);
        }
    }
    run_abort_steps(cx, s);
    for i in 0..batch.signals.len(cx) {
        if let Some(d) = batch.signals.get(cx, i) {
            run_abort_steps(cx, d);
        }
    }
}

/// DOM «run the abort steps»: алгоритмы (список очищается), событие `abort`
/// (доверенное, не всплывает, не отменяется).
fn run_abort_steps<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>) {
    let batch = Gc::new(cx, Batch { signals: MemberVec::new(), algorithms: MemberVec::new() });
    while let Some(a) = s.algorithms.get(cx, 0) {
        batch.algorithms.push(cx, a);
        s.algorithms.remove(cx, 0);
    }
    for i in 0..batch.algorithms.len(cx) {
        if let Some(a) = batch.algorithms.get(cx, i) {
            a.run(cx, s);
        }
    }
    events::fire(cx, Target::Signal(s), "abort", false);
    refresh(cx, s);
}

/// Хранитель `k` — в список, без хранителей собранных сигналов.
pub(crate) fn push_keep<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<Keep>, k: Gc<'s, Keep>) {
    let mut i = 0;
    while i < list.len(cx) {
        match list.get(cx, i) {
            Some(x) if Gc::ptr_eq(x, k) => return,
            Some(x) if x.weak.get(cx).is_none() => list.remove(cx, i),
            _ => i += 1,
        }
    }
    list.push(cx, k);
}

/// DOM «create a dependent abort signal»: прерванный источник — сигнал сразу
/// прерван его причиной; иначе источники — независимые сигналы (у зависимого —
/// его источники).
fn dependent<'s>(cx: &mut Scope<'s, '_>, signals: Vec<AnyGc<'s>>) -> Gc<'s, AbortSignal> {
    let r = new_signal(cx);
    make_dependent(cx, r, signals);
    r
}

/// [`dependent`] для нового сигнала `r` (`AbortSignal.any`, `TaskSignal.any`).
pub(crate) fn make_dependent<'s>(cx: &mut Scope<'s, '_>, r: Gc<'s, AbortSignal>, signals: Vec<AnyGc<'s>>) {
    for x in signals.iter().filter_map(|a| a.downcast::<AbortSignal>()) {
        if aborted(cx, x) {
            let reason = x.reason.get(cx).unwrap_or_else(|| JsValue::undefined(cx));
            set_aborted(cx, r, reason);
            return;
        }
    }
    r.state.with(cx, |st| st.dependent = true);
    let rk = r.keep.get(cx).expect("хранитель сигнала");
    for x in signals.iter().filter_map(|a| a.downcast::<AbortSignal>()) {
        if !x.state.get(cx).dependent {
            link(cx, r, rk, x);
        } else {
            for i in 0..x.sources.len(cx) {
                if let Some(src) = x.sources.get(cx, i).and_then(|k| k.weak.get(cx)) {
                    link(cx, r, rk, src);
                }
            }
        }
    }
}

/// Источник `src` зависимого `r` (хранитель `rk`): оба списка без повторов.
fn link<'s>(cx: &mut Scope<'s, '_>, r: Gc<'s, AbortSignal>, rk: Gc<'s, Keep>, src: Gc<'s, AbortSignal>) {
    let sk = src.keep.get(cx).expect("хранитель сигнала");
    push_keep(cx, &r.sources, sk);
    push_keep(cx, &src.dependents, rk);
    let held = (0..r.timers.len(cx)).any(|i| r.timers.get(cx, i).is_some_and(|t| Gc::ptr_eq(t, src)));
    if src.state.get(cx).timer && !held {
        r.timers.push(cx, src);
    }
}

impl AbortSignalMethods<Dom> for AbortSignal {
    /// DOM `AbortSignal.abort(reason)`: новый сигнал, уже прерванный (без события).
    fn abort<'s>(cx: &mut Scope<'s, '_>, reason: Option<JsValue<'s>>) -> AnyGc<'s> {
        let s = new_signal(cx);
        let reason = match reason.filter(|r| !r.is_undefined()) {
            Some(r) => r,
            None => default_reason(cx, "AbortError", "signal is aborted without reason"),
        };
        set_aborted(cx, s, reason);
        s.into()
    }
    /// DOM `AbortSignal.timeout(ms)`: задача источника таймеров через `ms` по
    /// часам цикла прерывает сигнал `TimeoutError`. Задача держит хранителя:
    /// сигнал без слушателей может быть собран раньше — тогда задача ничего не делает.
    fn timeout<'s>(cx: &mut Scope<'s, '_>, milliseconds: u64) -> AnyGc<'s> {
        let s = new_signal(cx);
        s.state.with(cx, |st| st.timer = true);
        let keep = Root::new(s.keep.get(cx).expect("хранитель сигнала"));
        event_loop::post_delayed_task(cx, TaskSource::Timer, Duration::from_millis(milliseconds), move |cx| {
            let k = keep.get(cx);
            if let Some(s) = k.weak.get(cx) {
                let r = default_reason(cx, "TimeoutError", "signal timed out");
                signal_abort(cx, s, Some(r));
            }
            Ok(())
        });
        s.into()
    }
    fn any<'s>(cx: &mut Scope<'s, '_>, signals: Vec<AnyGc<'s>>) -> AnyGc<'s> {
        dependent(cx, signals).into()
    }
    fn aborted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        aborted(cx, this)
    }
    fn reason<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        reason(cx, this)
    }
    /// DOM `throwIfAborted()`: бросает причину.
    fn throw_if_aborted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        if !aborted(cx, this) {
            return Ok(());
        }
        let r = reason(cx, this);
        Err(Error::value(cx, r))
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
        refresh(cx, this);
    }
}

impl EventTargetMethods<Dom> for AbortSignal {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Signal(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Signal(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Signal(this), event)
    }
}

/// DOM §3.1 `AbortController`: один сигнал на контроллер.
#[derive(Trace)]
pub struct AbortController {
    wrapper: WrapperSlot,
    signal: Member<AbortSignal>,
    /// Объект — `TaskController` ([`crate::scheduler`]).
    #[no_trace]
    task: bool,
}

impl AbortController {
    pub(crate) fn with_signal<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, AbortSignal>, task: bool) -> Gc<'s, Self> {
        let c = Gc::new(cx, AbortController { wrapper: WrapperSlot::new(), signal: Member::empty(), task });
        c.signal.set(cx, Some(s));
        c
    }
    pub(crate) fn own_signal<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, AbortSignal> {
        self.signal.get(cx).expect("сигнал контроллера")
    }
}

impl Wrappable for AbortController {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.task { "TaskController" } else { "AbortController" }
    }
}

impl AbortControllerMethods<Dom> for AbortController {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let s = new_signal(cx);
        Ok(AbortController::with_signal(cx, s, false))
    }
    fn signal<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AnyGc<'s> {
        this.own_signal(cx).into()
    }
    /// DOM «signal abort» сигнала контроллера.
    fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, reason: Option<JsValue<'s>>) {
        let s = this.own_signal(cx);
        signal_abort(cx, s, reason);
    }
}

/// Связь `AbortSignal` с потоками (`untra_web::AbortSignals`, ставит [`crate::new_window`]):
/// сигнал контроллера записи и `signal` у `pipeTo` — алгоритмы прерывания этого модуля.
pub struct StreamSignals;

impl untra_web::AbortSignals for StreamSignals {
    fn create<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        let s = new_signal(cx);
        Some(untra_js::to_js(cx, s).into())
    }

    fn abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: JsValue<'s>, reason: JsValue<'s>) {
        if let Some(s) = signal.downcast::<AbortSignal>(cx) {
            signal_abort(cx, s, Some(reason));
        }
    }

    fn aborted<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>) -> Option<JsValue<'s>> {
        let s = signal.downcast::<AbortSignal>()?;
        aborted(cx, s).then(|| reason(cx, s))
    }

    /// DOM «add»: у прерванного сигнала (и не сигнала) алгоритм не добавляется, номер — пустой.
    fn on_abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>, algorithm: JsFunction<'s>) -> u64 {
        let id = ALGO_IDS.fetch_add(1, Ordering::Relaxed);
        let Some(s) = signal.downcast::<AbortSignal>().filter(|s| !aborted(cx, *s)) else { return id };
        let a = Gc::new(
            cx,
            AbortAlgorithm {
                id,
                removal: Member::empty(),
                fetch: false,
                func: TracedRef::empty(),
                realm: TracedRef::empty(),
                scheduled: Member::empty(),
            },
        );
        a.func.set(cx, Some(algorithm.into()));
        add_algorithm(cx, s, a);
        id
    }

    fn signal_value<'s>(&self, cx: &mut Scope<'s, '_>, signal: AnyGc<'s>) -> Option<JsValue<'s>> {
        let s = signal.downcast::<AbortSignal>()?;
        Some(untra_js::to_js(cx, s).into())
    }

    fn dependent<'s>(&self, cx: &mut Scope<'s, '_>, sources: Vec<AnyGc<'s>>) -> Option<JsValue<'s>> {
        let s = dependent(cx, sources);
        Some(untra_js::to_js(cx, s).into())
    }

    /// DOM «remove»: алгоритм сразу уходит из списка сигнала. Как `RemoveAlgorithm` в Blink,
    /// у уже прерванного сигнала ничего не делает: исполняемый список взят до вызовов.
    fn remove_abort<'s>(&self, cx: &mut Scope<'s, '_>, signal: JsValue<'s>, id: u64) {
        if let Some(s) = signal.downcast::<AbortSignal>(cx).filter(|s| !aborted(cx, *s)) {
            remove_algorithm(cx, s, id);
        }
    }
}
