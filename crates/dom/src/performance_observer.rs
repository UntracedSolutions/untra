// Copyright 2015 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! `PerformanceObserver`, `PerformanceObserverEntryList` (Performance Timeline; Blink 157
//! `core/timing/performance_observer.cc`, `performance_observer_entry_list.cc`, часть
//! `performance.cc` о наблюдателях). Списки наблюдателей — у [`Performance`]: зарегистрированный
//! жив, пока жив `performance`; записи ждут в очереди наблюдателя до задачи доставки.

use crate::performance::{self, Performance, PerformanceEntry};
use crate::{ConsoleSource, Dom, Window};
use std::cell::Cell;
use untra_bindings::{
    PerformanceObserverEntryListMethods, PerformanceObserverInit,
    PerformanceObserverMethods, WindowMethods as _, WorkerGlobalScopeMethods as _,
};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{
    AnyGc, Error, Fallible, Gc, JsFunction, JsObject, JsValue, Member, MemberVec, Scope, Trace, TracedRef, Wrappable,
    WrapperSlot,
};

/// Типы записей окна по алфавиту (Blink `supportedEntryTypeMask` при признаках Chrome 157 по
/// умолчанию: `back-forward-cache-restoration`, `container` и `scroll` выключены).
const WINDOW_TYPES: [&str; 15] = [
    "element",
    "event",
    "first-input",
    "interaction-contentful-paint",
    "largest-contentful-paint",
    "layout-shift",
    "long-animation-frame",
    "longtask",
    "mark",
    "measure",
    "navigation",
    "paint",
    "resource",
    "soft-navigation",
    "visibility-state",
];

/// Типы записей воркера (Blink `kTypesAlwaysSupported`).
const WORKER_TYPES: [&str; 3] = ["mark", "measure", "resource"];

/// Типы записей глобального объекта текущего контекста.
fn supported(cx: &mut Scope<'_, '_>) -> &'static [&'static str] {
    if crate::worker::current_scope(cx).is_some() { &WORKER_TYPES } else { &WINDOW_TYPES }
}

/// Бит типа в фильтре наблюдателя (Blink `PerformanceEntry::EntryType`); неизвестный — 0.
fn bit(entry_type: &str) -> u32 {
    WINDOW_TYPES.iter().position(|t| *t == entry_type).map_or(0, |i| 1 << i)
}

/// Вид наблюдателя — первым удачным разбором `observe` и навсегда (Blink `PerformanceObserverType`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ObserverType {
    Unknown,
    EntryTypes,
    Type,
}

/// Записи одной доставки; до неё — очередь наблюдателя.
#[derive(Trace)]
pub struct PerformanceObserverEntryList {
    wrapper: WrapperSlot,
    entries: MemberVec<PerformanceEntry>,
}

impl Wrappable for PerformanceObserverEntryList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PerformanceObserverEntryList"
    }
}

impl PerformanceObserverEntryList {
    fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        Gc::new(cx, PerformanceObserverEntryList { wrapper: WrapperSlot::new(), entries: MemberVec::new() })
    }
}

impl PerformanceObserverEntryListMethods<Dom> for PerformanceObserverEntryList {
    fn get_entries<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        performance::sorted(cx, &this.entries, |_| true)
    }
    fn get_entries_by_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, entry_type: String) -> Vec<AnyGc<'s>> {
        performance::sorted(cx, &this.entries, |e| e.entry_type() == entry_type)
    }
    fn get_entries_by_name<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        entry_type: Option<String>,
    ) -> Vec<AnyGc<'s>> {
        performance::sorted(cx, &this.entries, |e| e.is_named(&name, entry_type.as_deref()))
    }
}

#[derive(Trace)]
pub struct PerformanceObserver {
    wrapper: WrapperSlot,
    callback: TracedRef,
    performance: Member<Performance>,
    /// Очередь записей в порядке поступления (Blink `performance_entries_`); `None` — пуста.
    queue: Member<PerformanceObserverEntryList>,
    /// Типы [`bit`], за которыми наблюдает (Blink `filter_options_`).
    #[no_trace]
    filter: Cell<u32>,
    #[no_trace]
    kind: Cell<ObserverType>,
    #[no_trace]
    registered: Cell<bool>,
    /// Доставка после `observe` сообщает `droppedEntriesCount` (Blink `requires_dropped_entries_`).
    #[no_trace]
    requires_dropped: Cell<bool>,
}

impl Wrappable for PerformanceObserver {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PerformanceObserver"
    }
}

/// Наблюдатели `performance` (Blink `Performance::observers_`, `active_observers_`).
#[derive(Trace)]
pub(crate) struct Observers {
    registered: MemberVec<PerformanceObserver>,
    /// С записями к доставке, в порядке активации; не пуст — задача доставки поставлена.
    active: MemberVec<PerformanceObserver>,
}

impl Observers {
    pub(crate) fn new() -> Observers {
        Observers { registered: MemberVec::new(), active: MemberVec::new() }
    }
}

fn position(cx: &mut Scope<'_, '_>, list: &MemberVec<PerformanceObserver>, o: Gc<'_, PerformanceObserver>) -> Option<usize> {
    (0..list.len(cx)).find(|&i| list.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, o)))
}

/// Новая запись — наблюдателям её типа (Blink `Performance::NotifyObserversOfEntry`).
pub(crate) fn notify<'s>(cx: &mut Scope<'s, '_>, p: Gc<'s, Performance>, e: Gc<'s, PerformanceEntry>) {
    let t = bit(e.entry_type());
    let mut i = 0;
    while let Some(o) = p.observers.registered.get(cx, i) {
        i += 1;
        if o.filter.get() & t != 0 {
            o.queue(cx).entries.push(cx, e);
            activate(cx, p, o);
        }
    }
}

fn post_delivery(cx: &mut Scope<'_, '_>) {
    event_loop::post_task(cx, TaskSource::DomManipulation, |cx| {
        deliver_all(cx);
        Ok(())
    });
}

/// Blink `Performance::ActivateObserver`: первый активный ставит задачу доставки — в очередь окна
/// `performance` (у воркера контекст один), какой бы контекст ни поставил запись.
fn activate<'s>(cx: &mut Scope<'s, '_>, p: Gc<'s, Performance>, o: Gc<'s, PerformanceObserver>) {
    let active = &p.observers.active;
    if active.is_empty(cx) {
        match p.window.get(cx) {
            Some(w) => {
                untra_js::with_main_world_of(cx, w, post_delivery);
            }
            None => post_delivery(cx),
        }
    }
    if position(cx, active, o).is_none() {
        active.push(cx, o);
    }
}

#[derive(Trace)]
struct ObserverBag {
    v: MemberVec<PerformanceObserver>,
}

/// Blink `Performance::DeliverObservationsTimerFired`: активированные колбэками — следующей задачей.
fn deliver_all(cx: &mut Scope<'_, '_>) {
    let Some(p) = current_performance(cx) else { return };
    let bag = Gc::new(cx, ObserverBag { v: MemberVec::new() });
    while let Some(o) = p.observers.active.get(cx, 0) {
        p.observers.active.remove(cx, 0);
        bag.v.push(cx, o);
    }
    let mut i = 0;
    while let Some(o) = bag.v.get(cx, i) {
        i += 1;
        deliver(cx, o);
    }
}

/// Blink `PerformanceObserver::Deliver`. Отброшенные записи бывают только у `resource`: прочие
/// типы с ограниченным буфером (`kDroppableEntryTypes`) здесь не создаются. Параметры, вызов и
/// сообщение об ошибке — в контексте функции (`InvokeAndReportException`).
fn deliver<'s>(cx: &mut Scope<'s, '_>, o: Gc<'s, PerformanceObserver>) {
    // Колбэк предыдущего наблюдателя мог снять кадр.
    if untra_js::current_context_detached(cx) {
        return;
    }
    let Some(list) = o.take(cx) else { return };
    let dropped = o.requires_dropped.replace(false);
    let Some(f) = o.callback.get(cx).and_then(JsValue::as_function) else { return };
    let realm: JsObject<'s> = f.into();
    let entries: JsValue<'s> = untra_js::to_js_in(cx, list, realm).into();
    let this: JsValue<'s> = untra_js::to_js_in(cx, o, realm).into();
    untra_js::with_context_of(cx, realm, |cx| {
        let options = JsObject::object(cx);
        if dropped {
            let n = match o.performance.get(cx) {
                Some(p) if o.filter.get() & bit("resource") != 0 => p.dropped_resources(),
                _ => 0,
            };
            let n = JsValue::number(cx, f64::from(n));
            // Новый обычный объект: определение не срывается (кроме прерывания).
            let _ = options.create_data_property(cx, "droppedEntriesCount", n);
        }
        if let Err(c) = f.call_caught(cx, this, &[entries, this, options.into()]) {
            event_loop::report_caught(cx, c);
        }
    });
}

/// `performance` глобального объекта текущего контекста.
pub(crate) fn current_performance<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Performance>> {
    if let Some(w) = crate::node::current_window(cx) {
        return Some(Window::performance(w, cx));
    }
    let s = crate::worker::current_scope(cx)?;
    Some(crate::worker::WorkerScope::performance(s, cx))
}

/// Предупреждение в консоль страницы или воркера (Blink `kJavaScript`, `kWarning`).
fn warn(text: String) {
    crate::websocket::console("warning", ConsoleSource::Javascript, text);
}

fn warn_unsupported(entry_type: &str) {
    warn(format!("The entry type '{entry_type}' does not exist or isn't supported."));
}

impl PerformanceObserver {
    fn queue<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, PerformanceObserverEntryList> {
        if let Some(q) = self.queue.get(cx) {
            return q;
        }
        let q = PerformanceObserverEntryList::new(cx);
        self.queue.set(cx, Some(q));
        q
    }

    fn take<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, PerformanceObserverEntryList>> {
        let q = self.queue.get(cx);
        self.queue.set(cx, None);
        q
    }

    /// Вид наблюдателя не меняется: `false` — уже другой.
    fn set_kind(&self, kind: ObserverType) -> bool {
        let ok = matches!(self.kind.get(), ObserverType::Unknown) || self.kind.get() == kind;
        if ok {
            self.kind.set(kind);
        }
        ok
    }

    /// `observe({type, buffered: true})`: записи буфера — в очередь, вся она — по времени.
    fn add_buffered<'s>(&self, cx: &mut Scope<'s, '_>, p: Gc<'s, Performance>, entry_type: &str) {
        let q = self.queue(cx);
        Performance::copy_by_type(p, cx, entry_type, &q.entries);
        let next = PerformanceObserverEntryList::new(cx);
        performance::copy_sorted(cx, &q.entries, &next.entries);
        self.queue.set(cx, (!next.entries.is_empty(cx)).then_some(next));
    }
}

fn modification(message: &str) -> Error {
    Error::Dom { name: "InvalidModificationError", message: message.into() }
}

impl PerformanceObserverMethods<Dom> for PerformanceObserver {
    fn supported_entry_types<'s>(cx: &mut Scope<'s, '_>) -> Vec<String> {
        supported(cx).iter().map(|t| t.to_string()).collect()
    }

    fn constructor<'s>(cx: &mut Scope<'s, '_>, callback: JsFunction<'s>) -> Fallible<Gc<'s, Self>> {
        let Some(p) = current_performance(cx) else {
            return Err(Error::Type("No 'worker' or 'window' in current context.".into()));
        };
        let o = Gc::new(
            cx,
            PerformanceObserver {
                wrapper: WrapperSlot::new(),
                callback: TracedRef::empty(),
                performance: Member::empty(),
                queue: Member::empty(),
                filter: Cell::new(0),
                kind: Cell::new(ObserverType::Unknown),
                registered: Cell::new(false),
                requires_dropped: Cell::new(false),
            },
        );
        o.callback.set(cx, Some(callback.into()));
        o.performance.set(cx, Some(p));
        Ok(o)
    }

    fn observe<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: PerformanceObserverInit) -> Fallible<()> {
        let p = this.performance.get(cx).expect("задан конструктором");
        let known = supported(cx);
        let mut activated = false;
        match (options.entry_types, options.type_) {
            (Some(_), Some(_)) => {
                return Err(Error::Type("An observe() call must not include both entryTypes and type arguments.".into()));
            }
            (None, None) => {
                return Err(Error::Type("An observe() call must include either entryTypes or type arguments.".into()));
            }
            (Some(types), None) => {
                if !this.set_kind(ObserverType::EntryTypes) {
                    return Err(modification(
                        "This PerformanceObserver has performed observe({type:...}, therefore it cannot perform observe({entryTypes:...})",
                    ));
                }
                let mut filter = 0;
                for t in &types {
                    if known.contains(&t.as_str()) {
                        filter |= bit(t);
                    } else {
                        warn_unsupported(t);
                    }
                }
                if filter == 0 {
                    return Ok(());
                }
                if options.buffered || options.duration_threshold.is_some() {
                    warn("The PerformanceObserver does not support buffered flag with the entryTypes argument.".into());
                }
                this.filter.set(filter);
            }
            (None, Some(t)) => {
                if !this.set_kind(ObserverType::Type) {
                    return Err(modification(
                        "This observer has performed observe({entryTypes:...}, therefore it cannot perform observe({type:...})",
                    ));
                }
                if !known.contains(&t.as_str()) {
                    warn_unsupported(&t);
                    return Ok(());
                }
                if options.buffered {
                    this.add_buffered(cx, p, &t);
                    activated = true;
                }
                // `durationThreshold` — только для записей `event`: их нет (SPEC, долги).
                this.filter.set(this.filter.get() | bit(&t));
            }
        }
        this.requires_dropped.set(true);
        if !this.registered.replace(true) {
            p.observers.registered.push(cx, this);
        }
        if activated {
            activate(cx, p, this);
        }
        Ok(())
    }

    fn disconnect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.queue.set(cx, None);
        if let Some(p) = this.performance.get(cx)
            && let Some(i) = position(cx, &p.observers.registered, this)
        {
            p.observers.registered.remove(cx, i);
        }
        this.registered.set(false);
        this.filter.set(0);
    }

    fn take_records<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        let Some(q) = this.take(cx) else { return Vec::new() };
        (0..q.entries.len(cx)).filter_map(|i| q.entries.get(cx, i).map(AnyGc::from)).collect()
    }
}
