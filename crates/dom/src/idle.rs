//! `requestIdleCallback`, `cancelIdleCallback`, `IdleDeadline` (Cooperative Scheduling of
//! Background Tasks; Blink 157 `core/scheduler/scripted_idle_task_controller.cc`,
//! `window_idle_tasks.cc`, `idle_deadline.cc`).
//!
//! Записи колбэков — у окна ([`IdleTasks`], Blink — дополнение контекста исполнения: новый
//! документ того же окна их сохраняет). Задачи цикла записей не держат, только номер: задача
//! простоя ([`event_loop::post_idle_task`]) и, при `timeout`, отменяемая отложенная задача
//! ([`event_loop::post_cancelable_delayed_task`], Blink `PostCancelableDelayedTask`); кто
//! сработал первым, тот вызывает колбэк и снимает запись, второй уходит без вызова.

use crate::node::current_window;
use crate::{Dom, Window};
use std::time::Duration;
use untra_bindings::{IdleDeadlineMethods, IdleRequestOptions};
use untra_js::event_loop::{self, TaskHandle, TaskSource};
use untra_js::{Gc, GcCell, JsFunction, JsValue, MemberVec, Scope, Trace, TracedRef, Wrappable, WrapperSlot};

/// Колбэки окна (Blink `ScriptedIdleTaskController::idle_tasks_`).
#[derive(Trace)]
pub(crate) struct IdleTasks {
    entries: MemberVec<IdleEntry>,
    /// Последний выданный номер (Blink `next_callback_id_`).
    #[no_trace]
    last: GcCell<i32>,
}

#[derive(Trace)]
struct IdleEntry {
    #[no_trace]
    id: i32,
    callback: TracedRef,
    /// Отложенная задача таймаута.
    #[no_trace]
    timeout: Option<TaskHandle>,
}

/// Как вызван колбэк (Blink `IdleDeadline::CallbackType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Called {
    /// В периоде простоя: срок — срок периода.
    WhenIdle,
    /// Таймаутом: срок — момент вызова.
    ByTimeout,
}

/// `requestIdleCallback` (Blink `ScriptedIdleTaskController::RegisterCallback`): снятое окно —
/// 0 без записи.
pub(crate) fn request<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    callback: JsFunction<'s>,
    timeout: u32,
) -> u32 {
    if w.is_closed(cx) {
        return 0;
    }
    let tasks = tasks_of(cx, w);
    let id = next_id(cx, tasks);
    let wrapper = untra_js::to_js(cx, w);
    let posted = untra_js::with_context_of(cx, wrapper, |cx| {
        event_loop::post_idle_task(cx, move |cx, deadline| {
            run(cx, id, deadline, Called::WhenIdle);
            Ok(())
        });
        (timeout > 0).then(|| {
            let delay = Duration::from_millis(u64::from(timeout));
            event_loop::post_cancelable_delayed_task(cx, TaskSource::Timer, delay, move |cx| {
                let now = event_loop::now(cx);
                run(cx, id, now, Called::ByTimeout);
                Ok(())
            })
        })
    });
    let Some(timeout) = posted else { return 0 };
    let entry = Gc::new(cx, IdleEntry { id, callback: TracedRef::empty(), timeout });
    entry.callback.set(cx, Some(callback.into()));
    tasks.entries.push(cx, entry);
    id as u32
}

/// `cancelIdleCallback` (Blink `ScriptedIdleTaskController::CancelCallback`): номер вне `int`
/// или 0 — ничего.
pub(crate) fn cancel<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, handle: u32) {
    let Ok(id) = i32::try_from(handle) else { return };
    if id == 0 {
        return;
    }
    let Some(tasks) = w.idle_tasks(cx) else { return };
    if let Some(e) = take(cx, tasks, id)
        && let Some(t) = e.timeout
    {
        event_loop::cancel_task(cx, t);
    }
}

/// Окно закрыто (Blink `ScriptedIdleTaskController::ContextDestroyed`): записи сняты.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(tasks) = w.idle_tasks(cx) else { return };
    while let Some(e) = tasks.entries.get(cx, 0) {
        tasks.entries.remove(cx, 0);
        if let Some(t) = e.timeout {
            event_loop::cancel_task(cx, t);
        }
    }
}

fn tasks_of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, IdleTasks> {
    if let Some(t) = w.idle_tasks(cx) {
        return t;
    }
    let t = Gc::new(cx, IdleTasks { entries: MemberVec::new(), last: GcCell::new(0) });
    w.set_idle_tasks(cx, Some(t));
    t
}

/// Blink `NextCallbackId`: следующий положительный `int`, занятые пропускаются.
fn next_id<'s>(cx: &mut Scope<'s, '_>, tasks: Gc<'s, IdleTasks>) -> i32 {
    let mut id = tasks.last.get(cx);
    loop {
        id = id.checked_add(1).unwrap_or(1);
        if find(cx, tasks, id).is_none() {
            tasks.last.set(cx, id);
            return id;
        }
    }
}

fn find<'s>(cx: &mut Scope<'s, '_>, tasks: Gc<'s, IdleTasks>, id: i32) -> Option<usize> {
    let mut i = 0;
    while let Some(e) = tasks.entries.get(cx, i) {
        if e.id == id {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn take<'s>(cx: &mut Scope<'s, '_>, tasks: Gc<'s, IdleTasks>, id: i32) -> Option<Gc<'s, IdleEntry>> {
    let i = find(cx, tasks, id)?;
    let e = tasks.entries.get(cx, i)?;
    tasks.entries.remove(cx, i);
    Some(e)
}

/// Blink `ScriptedIdleTaskController::RunCallback`: запись снимается (с отменой таймаута),
/// колбэк получает `IdleDeadline`; исключение сообщается.
fn run<'s>(cx: &mut Scope<'s, '_>, id: i32, deadline: Duration, called: Called) {
    let Some(w) = current_window(cx) else { return };
    let Some(tasks) = w.idle_tasks(cx) else { return };
    let Some(e) = take(cx, tasks, id) else { return };
    if called == Called::WhenIdle
        && let Some(t) = e.timeout
    {
        event_loop::cancel_task(cx, t);
    }
    let Some(f) = e.callback.get(cx).and_then(JsValue::as_function) else { return };
    let d = Gc::new(cx, IdleDeadline { wrapper: WrapperSlot::new(), deadline, called });
    let arg: JsValue<'s> = untra_js::to_js(cx, d).into();
    let this = JsValue::undefined(cx);
    if let Err(exc) = f.call_caught(cx, this, &[arg]) {
        event_loop::report_caught(cx, exc);
    }
}

#[derive(Trace)]
pub struct IdleDeadline {
    wrapper: WrapperSlot,
    /// Срок по часам цикла.
    #[no_trace]
    deadline: Duration,
    #[no_trace]
    called: Called,
}

impl Wrappable for IdleDeadline {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IdleDeadline"
    }
}

impl IdleDeadlineMethods<Dom> for IdleDeadline {
    /// Blink `IdleDeadline::timeRemaining`: до срока, огрублено как `performance.now()`;
    /// прошедший срок — 0 (`ShouldYieldForHighPriorityWork` у цикла не бывает).
    fn time_remaining<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let now = event_loop::now(cx);
        crate::performance::coarsen(this.deadline.saturating_sub(now))
    }
    fn did_timeout<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.called == Called::ByTimeout
    }
}

/// Параметр `timeout` словаря (WebIDL `unsigned long`, по умолчанию 0).
pub(crate) fn timeout_of(options: &IdleRequestOptions) -> u32 {
    options.timeout
}
