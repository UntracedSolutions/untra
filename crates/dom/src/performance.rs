//! `Performance` (HR Time §4, Performance Timeline, User Timing L3): время от
//! начала навигации окна по часам цикла событий, `timeOrigin` — системные часы
//! хоста в момент создания окна; буфер отметок и замеров (`mark`, `measure`).
//! Запись навигации окна — [`crate::navigation_timing`], наблюдатели —
//! [`crate::performance_observer`]; записи `resource` — от страницы
//! ([`crate::navigation_timing::add_resource_timing`]), буфер их ограничен; отрисовка не создаётся.

use crate::events::{self, Listeners, Target};
use crate::performance_observer::{self, Observers};
use crate::{Dom, Window};
use std::cell::Cell;
use std::cmp::Ordering;
use std::time::Duration;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods,
    PerformanceEntryMethods, PerformanceMarkMethods, PerformanceMarkOptions,
    PerformanceMeasureMethods, PerformanceMethods, VisibilityStateEntryMethods,
};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{
    AnyGc, Error, Fallible, Gc, JsObject, JsValue, Member, MemberVec, Scope, Serialized, Trace, TracedRef,
    Wrappable, WrapperSlot,
};

/// HR Time «coarsen time» без cross-origin isolation: вниз до 100 мкс (как
/// `TimeClamper` Chrome по шагу; его дрожания нет), мс.
pub(crate) fn coarsen(d: Duration) -> f64 {
    let units = d.as_micros() / 100;
    // До 2^53 единиц по 100 мкс — точное целое f64.
    units as f64 / 10.0
}

/// «current high resolution time» окна: мс от его начала навигации по часам
/// цикла событий.
pub(crate) fn now_since(cx: &mut Scope<'_, '_>, origin: Duration) -> f64 {
    coarsen(event_loop::now(cx).saturating_sub(origin))
}

use crate::navigation_timing::{self as nav, TIMING_NAMES};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryKind {
    Mark,
    Measure,
    /// `PerformanceNavigationTiming` документа окна.
    Navigation,
    /// `PerformanceResourceTiming` загрузки ресурса.
    Resource,
    /// `VisibilityStateEntry` — видимость страницы (имя записи).
    VisibilityState,
}

thread_local! {
    /// Номер следующей записи (Blink `index_seq`).
    static NEXT_INDEX: Cell<u64> = const { Cell::new(0) };
}

/// Запись `PerformanceEntry` (вид — [`EntryKind`]).
#[derive(Trace)]
pub struct PerformanceEntry {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: EntryKind,
    /// Порядок создания: место среди записей с одним `startTime`.
    #[no_trace]
    index: u64,
    #[no_trace]
    name: String,
    #[no_trace]
    start: f64,
    #[no_trace]
    duration: f64,
    /// `detail` — клон значения страницы (User Timing: «StructuredDeserialize(
    /// StructuredSerialize(detail))»), без значения — `null`.
    detail: TracedRef,
    /// Окно записи навигации: её отметки — живые отметки документа окна.
    pub(crate) window: Member<Window>,
    /// Загрузка записи `resource`.
    #[no_trace]
    resource: Option<Box<nav::Resource>>,
}

impl Wrappable for PerformanceEntry {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match self.kind {
            EntryKind::Mark => "PerformanceMark",
            EntryKind::Measure => "PerformanceMeasure",
            EntryKind::Navigation => "PerformanceNavigationTiming",
            EntryKind::Resource => "PerformanceResourceTiming",
            EntryKind::VisibilityState => "VisibilityStateEntry",
        }
    }
}

impl PerformanceEntry {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        kind: EntryKind,
        name: String,
        start: f64,
        duration: f64,
        detail: Option<JsValue<'s>>,
    ) -> Fallible<Gc<'s, PerformanceEntry>> {
        let detail = match detail {
            Some(v) if !v.is_undefined() && !v.is_null() => {
                Some(Serialized::serialize(cx, v, false)?.deserialize(cx))
            }
            _ => None,
        };
        let e = Self::alloc(cx, kind, name, start, duration, None);
        if let Some(d) = detail {
            e.detail.set(cx, Some(d));
        }
        Ok(e)
    }

    fn alloc<'s>(
        cx: &mut Scope<'s, '_>,
        kind: EntryKind,
        name: String,
        start: f64,
        duration: f64,
        resource: Option<Box<nav::Resource>>,
    ) -> Gc<'s, PerformanceEntry> {
        Gc::new(
            cx,
            PerformanceEntry {
                wrapper: WrapperSlot::new(),
                kind,
                index: NEXT_INDEX.replace(NEXT_INDEX.get() + 1),
                name,
                start,
                duration,
                detail: TracedRef::empty(),
                window: Member::empty(),
                resource,
            },
        )
    }

    pub(crate) fn resource(&self) -> Option<&nav::Resource> {
        self.resource.as_deref()
    }

    pub(crate) fn entry_type(&self) -> &'static str {
        match self.kind {
            EntryKind::Mark => "mark",
            EntryKind::Measure => "measure",
            EntryKind::Navigation => "navigation",
            EntryKind::Resource => "resource",
            EntryKind::VisibilityState => "visibility-state",
        }
    }

    /// Фильтр `getEntriesByName(name, type)`.
    pub(crate) fn is_named(&self, name: &str, entry_type: Option<&str>) -> bool {
        self.name == name && entry_type.is_none_or(|t| self.entry_type() == t)
    }

    /// Blink `PerformanceEntry::StartTimeCompareLessThan`: при равном времени навигация первая,
    /// остальные — в порядке создания.
    fn order(&self, other: &PerformanceEntry) -> Ordering {
        let later = |e: &PerformanceEntry| e.kind != EntryKind::Navigation;
        self.start
            .partial_cmp(&other.start)
            .unwrap_or(Ordering::Equal)
            .then(later(self).cmp(&later(other)))
            .then(self.index.cmp(&other.index))
    }

    /// Запись навигации окна `w` (Blink `DocumentLoader::CreateNavigationTimingInstance`): имя —
    /// URL документа, начало — 0.
    fn navigation<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, PerformanceEntry> {
        let url = w.nav_timing().url();
        let e = Self::new(cx, EntryKind::Navigation, url, 0.0, 0.0, None).expect("без detail");
        e.window.set(cx, Some(w));
        e
    }

    fn detail<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        self.detail.get(cx).unwrap_or_else(|| JsValue::null(cx))
    }
}

/// Номера записей списка `list` по фильтру в порядке Blink `StartTimeCompareLessThan`.
fn sorted_indices(
    cx: &mut Scope<'_, '_>,
    list: &MemberVec<PerformanceEntry>,
    keep: impl Fn(&PerformanceEntry) -> bool,
) -> Vec<usize> {
    let mut found: Vec<usize> = (0..list.len(cx)).filter(|&i| list.get(cx, i).is_some_and(|e| keep(&e))).collect();
    found.sort_by(|&a, &b| match (list.get(cx, a), list.get(cx, b)) {
        (Some(a), Some(b)) => a.order(&b),
        _ => Ordering::Equal,
    });
    found
}

/// Записи списка по фильтру, по времени начала.
pub(crate) fn sorted<'s>(
    cx: &mut Scope<'s, '_>,
    list: &MemberVec<PerformanceEntry>,
    keep: impl Fn(&PerformanceEntry) -> bool,
) -> Vec<AnyGc<'s>> {
    let found = sorted_indices(cx, list, keep);
    found.into_iter().filter_map(|i| list.get(cx, i).map(AnyGc::from)).collect()
}

/// Все записи `from` по времени начала — в конец `to`.
pub(crate) fn copy_sorted(cx: &mut Scope<'_, '_>, from: &MemberVec<PerformanceEntry>, to: &MemberVec<PerformanceEntry>) {
    for i in sorted_indices(cx, from, |_| true) {
        if let Some(e) = from.get(cx, i) {
            to.push(cx, e);
        }
    }
}

/// Отметка с проверками User Timing «mark constructor»: имя `PerformanceTiming`
/// — `SyntaxError`, отрицательное `startTime` — `TypeError`; время по умолчанию —
/// сейчас.
fn new_mark<'s>(
    cx: &mut Scope<'s, '_>,
    name: String,
    options: PerformanceMarkOptions<'s>,
    now: f64,
) -> Fallible<Gc<'s, PerformanceEntry>> {
    if TIMING_NAMES.contains(&name.as_str()) {
        return Err(Error::Dom {
            name: "SyntaxError",
            message: format!(
                "'{name}' is part of the PerformanceTiming interface, and cannot be used as a mark name."
            ),
        });
    }
    let start = match options.start_time {
        Some(t) if t < 0.0 => {
            return Err(Error::Type(format!("'{name}' cannot have a negative start time.")));
        }
        Some(t) => t,
        None => now,
    };
    PerformanceEntry::new(cx, EntryKind::Mark, name, start, 0.0, options.detail)
}

/// Blink `kDefaultResourceTimingBufferSize`.
const RESOURCE_BUFFER_SIZE: u32 = 250;

/// `Performance` окна: один на окно (`[Replaceable]` атрибут `performance`).
#[derive(Trace)]
pub struct Performance {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Начало навигации окна по часам цикла событий.
    #[no_trace]
    origin: Duration,
    /// `timeOrigin`: то же начало по системным часам хоста, мс от эпохи Unix.
    #[no_trace]
    wall_origin: f64,
    /// Буфер записей (Performance Timeline «performance entry buffer») в порядке добавления.
    entries: MemberVec<PerformanceEntry>,
    /// Записей `resource` в `entries` и их предел (Blink `resource_timing_buffer_size_limit_`).
    #[no_trace]
    resources: Cell<u32>,
    #[no_trace]
    resource_limit: Cell<u32>,
    /// Записи сверх предела, ждущие `resourcetimingbufferfull` (Blink
    /// `resource_timing_secondary_buffer_`).
    secondary: MemberVec<PerformanceEntry>,
    /// Задача `resourcetimingbufferfull` поставлена.
    #[no_trace]
    full_pending: Cell<bool>,
    /// Записи, не попавшие в буфер сразу (`droppedEntriesCount`).
    #[no_trace]
    dropped: Cell<u32>,
    pub(crate) observers: Observers,
    /// Окно (у воркера нет): `timing`, `navigation`, отметки навигации в `measure`.
    pub(crate) window: Member<Window>,
    timing: Member<nav::PerformanceTiming>,
    navigation: Member<nav::PerformanceNavigation>,
}

impl Wrappable for Performance {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Performance"
    }
}

impl Performance {
    /// `performance` окна: в буфере сразу запись навигации (Blink: создаётся при фиксации
    /// документа, `Performance::getEntries` видит её с первого скрипта) и видимости страницы
    /// (`WindowPerformance::AddVisibilityStateEntry`, время 0): страница всегда на переднем плане
    /// (как [`crate::frames::page_visible`]), смен видимости нет — выгрузка кадра записи не даёт.
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Performance> {
        let (origin, wall_origin) = (w.time_origin(cx), w.wall_origin(cx));
        let p = Self::with_origins(cx, origin, wall_origin);
        p.window.set(cx, Some(w));
        let e = PerformanceEntry::navigation(cx, w);
        p.entries.push(cx, e);
        let v = PerformanceEntry::new(cx, EntryKind::VisibilityState, "visible".into(), 0.0, 0.0, None).expect("без detail");
        p.entries.push(cx, v);
        p
    }

    /// Новый документ в переиспользованном окне кадра: новая запись навигации вместо прежней.
    pub(crate) fn reset_navigation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::clear(this, cx, EntryKind::Navigation, None);
        if let Some(w) = this.window.get(cx) {
            let e = PerformanceEntry::navigation(cx, w);
            this.entries.push(cx, e);
        }
    }

    /// `performance` с заданным началом отсчёта (у воркера — момент создания его глобального).
    pub(crate) fn with_origins<'s>(cx: &mut Scope<'s, '_>, origin: Duration, wall_origin: f64) -> Gc<'s, Performance> {
        Gc::new(
            cx,
            Performance {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                origin,
                wall_origin,
                entries: MemberVec::new(),
                resources: Cell::new(0),
                resource_limit: Cell::new(RESOURCE_BUFFER_SIZE),
                secondary: MemberVec::new(),
                full_pending: Cell::new(false),
                dropped: Cell::new(0),
                observers: Observers::new(),
                window: Member::empty(),
                timing: Member::empty(),
                navigation: Member::empty(),
            },
        )
    }

    fn now(&self, cx: &mut Scope<'_, '_>) -> f64 {
        now_since(cx, self.origin)
    }

    /// Записи буфера типа `entry_type` — в конец `to` (Blink `getBufferedEntriesByType`).
    pub(crate) fn copy_by_type(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, entry_type: &str, to: &MemberVec<PerformanceEntry>) {
        for i in 0..this.entries.len(cx) {
            if let Some(e) = this.entries.get(cx, i).filter(|e| e.entry_type() == entry_type) {
                to.push(cx, e);
            }
        }
    }

    /// Запись в буфер и наблюдателям её типа.
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) {
        this.entries.push(cx, e);
        performance_observer::notify(cx, this, e);
    }

    pub(crate) fn origin(&self) -> Duration {
        self.origin
    }

    /// Отброшенные записи `resource` (Blink `GetDroppedEntriesForTypes`).
    pub(crate) fn dropped_resources(&self) -> u32 {
        self.dropped.get()
    }

    /// Blink `Performance::AddResourceTimingWithUnparsedServerTiming`: наблюдателям — сразу, в
    /// буфер — пока есть место и не ждёт `resourcetimingbufferfull`; иначе — во вторичный.
    pub(crate) fn add_resource<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, r: nav::Resource) {
        let (name, start, duration) = (r.name().to_owned(), r.start(), r.duration());
        let e = PerformanceEntry::alloc(cx, EntryKind::Resource, name, start, duration, Some(Box::new(r)));
        performance_observer::notify(cx, this, e);
        if !this.full_pending.get() && this.has_resource_room() {
            this.push_resource(cx, e);
            return;
        }
        this.dropped.set(this.dropped.get() + 1);
        this.secondary.push(cx, e);
        if !this.full_pending.replace(true) {
            let wrapper = untra_js::to_js(cx, this);
            untra_js::with_context_of(cx, wrapper, |cx| {
                event_loop::post_task(cx, TaskSource::DomManipulation, |cx| {
                    if let Some(p) = performance_observer::current_performance(cx) {
                        Self::fire_resource_buffer_full(p, cx);
                    }
                    Ok(())
                });
            });
        }
    }

    fn has_resource_room(&self) -> bool {
        self.resources.get() < self.resource_limit.get()
    }

    fn push_resource<'s>(&self, cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) {
        self.entries.push(cx, e);
        self.resources.set(self.resources.get() + 1);
    }

    /// Blink `Performance::FireResourceTimingBufferFull`: событие, пока буфер полон, затем перенос
    /// вторичного буфера; обработчик места не освободил — остаток отброшен.
    fn fire_resource_buffer_full<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        while !this.secondary.is_empty(cx) {
            let before = this.secondary.len(cx);
            if !this.has_resource_room() {
                events::fire(cx, Target::Performance(this), "resourcetimingbufferfull", false);
            }
            while this.has_resource_room()
                && let Some(e) = this.secondary.get(cx, 0)
            {
                this.secondary.remove(cx, 0);
                this.push_resource(cx, e);
            }
            if this.secondary.len(cx) >= before {
                while !this.secondary.is_empty(cx) {
                    this.secondary.remove(cx, 0);
                }
                break;
            }
        }
        this.full_pending.set(false);
    }

    /// Blink `Performance::NotifyNavigationTimingToObservers`: после `loadEventEnd`.
    pub(crate) fn notify_navigation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let len = this.entries.len(cx);
        let found = (0..len).filter_map(|i| this.entries.get(cx, i)).find(|e| e.kind == EntryKind::Navigation);
        if let Some(e) = found {
            performance_observer::notify(cx, this, e);
        }
    }

    fn clear(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, kind: EntryKind, name: Option<&str>) {
        let mut i = 0;
        while i < this.entries.len(cx) {
            let hit = this
                .entries
                .get(cx, i)
                .is_some_and(|e| e.kind == kind && name.is_none_or(|n| e.name == n));
            if hit {
                this.entries.remove(cx, i);
            } else {
                i += 1;
            }
        }
    }

    /// User Timing «convert a mark to a timestamp» (Blink `UserTiming::FindExistingMarkStartTime`):
    /// имя — последняя отметка с ним, иначе имя `PerformanceTiming` — его значение от
    /// `navigationStart` (0 — `InvalidAccessError`, у воркера — `TypeError`); число —
    /// отрицательное — `TypeError` с именем замера.
    fn mark_time(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, measure: &str, mark: &MarkRef) -> Fallible<f64> {
        match mark {
            MarkRef::Time(t) if *t < 0.0 => {
                Err(Error::Type(format!("'{measure}' cannot have a negative time stamp.")))
            }
            MarkRef::Time(t) => Ok(*t),
            MarkRef::Name(n) => {
                let len = this.entries.len(cx);
                let found = (0..len)
                    .rev()
                    .filter_map(|i| this.entries.get(cx, i))
                    .find(|e| e.kind == EntryKind::Mark && e.name == *n)
                    .map(|e| e.start);
                if let Some(t) = found {
                    return Ok(t);
                }
                if !TIMING_NAMES.contains(&n.as_str()) {
                    return Err(Error::Dom { name: "SyntaxError", message: format!("The mark '{n}' does not exist.") });
                }
                let Some(w) = this.window.get(cx) else {
                    return Err(Error::Type(format!(
                        "When converting a mark name ('{n}') to a timestamp given a name that is a read only attribute in the PerformanceTiming interface, the global object has to be a Window object."
                    )));
                };
                let value = nav::timing_value(cx, &w, n).unwrap_or(0);
                if value == 0 {
                    return Err(Error::Dom {
                        name: "InvalidAccessError",
                        message: format!(
                            "'{n}' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information."
                        ),
                    });
                }
                let start = nav::timing_value(cx, &w, "navigationStart").unwrap_or(0);
                Ok((value - start) as f64)
            }
        }
    }
}

/// Отметка или время в `measure`.
enum MarkRef {
    Name(String),
    Time(f64),
}

impl From<untra_bindings::DoubleOrString> for MarkRef {
    fn from(v: untra_bindings::DoubleOrString) -> Self {
        match v {
            untra_bindings::DoubleOrString::Double(t) => MarkRef::Time(t),
            untra_bindings::DoubleOrString::String(s) => MarkRef::Name(s),
        }
    }
}

impl EventTargetMethods<Dom> for Performance {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Performance(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Performance(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        event: Gc<'s, crate::Event>,
    ) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Performance(this), event)
    }
}

impl PerformanceMethods<Dom> for Performance {
    fn now<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.now(cx)
    }
    /// HR Time: начало навигации по системным часам хоста, огрублённое так же.
    fn time_origin<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.wall_origin
    }
    /// HR Time «toJSON»: `timeOrigin`; у окна — `timing` и `navigation` их `toJSON` (Blink
    /// `WindowPerformance::BuildJSONValue`).
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        use untra_bindings::{PerformanceNavigationMethods as _, PerformanceTimingMethods as _};
        let o = JsObject::object(cx);
        let t = JsValue::number(cx, this.wall_origin);
        // Новый обычный объект: определение не срывается (кроме прерывания).
        let _ = o.create_data_property(cx, "timeOrigin", t);
        if let (Some(timing), Some(navigation)) = (Self::timing(this, cx), Self::navigation(this, cx)) {
            let t = nav::PerformanceTiming::to_json(timing, cx);
            let _ = o.create_data_property(cx, "timing", t.into());
            let n = nav::PerformanceNavigation::to_json(navigation, cx);
            let _ = o.create_data_property(cx, "navigation", n.into());
        }
        o
    }
    /// `performance.timing` окна (у воркера члена нет): один объект.
    fn timing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, nav::PerformanceTiming>> {
        if let Some(t) = this.timing.get(cx) {
            return Some(t);
        }
        let t = nav::PerformanceTiming::new(cx, this.window.get(cx)?);
        this.timing.set(cx, Some(t));
        Some(t)
    }
    fn navigation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, nav::PerformanceNavigation>> {
        if let Some(n) = this.navigation.get(cx) {
            return Some(n);
        }
        let n = nav::PerformanceNavigation::new(cx, this.window.get(cx)?);
        this.navigation.set(cx, Some(n));
        Some(n)
    }
    /// Новый объект на каждое чтение (у воркера члена нет).
    fn memory<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::memory_info::MemoryInfo>> {
        let w = this.window.get(cx)?;
        crate::memory_info::MemoryInfo::of_window(cx, w)
    }
    fn get_entries<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        sorted(cx, &this.entries, |_| true)
    }
    fn get_entries_by_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, entry_type: String) -> Vec<AnyGc<'s>> {
        sorted(cx, &this.entries, |e| e.entry_type() == entry_type)
    }
    fn get_entries_by_name<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        entry_type: Option<String>,
    ) -> Vec<AnyGc<'s>> {
        sorted(cx, &this.entries, |e| e.is_named(&name, entry_type.as_deref()))
    }
    fn mark<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        mark_name: String,
        mark_options: PerformanceMarkOptions<'s>,
    ) -> Fallible<Gc<'s, PerformanceEntry>> {
        let now = this.now(cx);
        let m = new_mark(cx, mark_name, mark_options, now)?;
        Self::add(this, cx, m);
        Ok(m)
    }
    fn clear_marks<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, mark_name: Option<String>) {
        Self::clear(this, cx, EntryKind::Mark, mark_name.as_deref());
    }
    /// User Timing «measure»: проверки словаря, конец и начало по шагам
    /// спецификации; тексты — Chrome 157 (`./x chrome`).
    fn measure<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        measure_name: String,
        start_or_measure_options: untra_bindings::PerformanceMeasureOptionsOrString<'s>,
        end_mark: Option<String>,
    ) -> Fallible<Gc<'s, PerformanceEntry>> {
        use untra_bindings::PerformanceMeasureOptionsOrString as U;
        let (opts, start_mark) = match start_or_measure_options {
            U::PerformanceMeasureOptions(o) => (Some(o), None),
            U::String(s) => (None, Some(s)),
        };
        let opts = opts.filter(|o| {
            o.detail.is_some() || o.start.is_some() || o.duration.is_some() || o.end.is_some()
        });
        const PREFIX: &str = "If a non-empty PerformanceMeasureOptions object was passed, ";
        if let Some(o) = &opts {
            if end_mark.is_some() {
                return Err(Error::Type(format!("{PREFIX}|end_mark| must not be passed.")));
            }
            if o.start.is_none() && o.end.is_none() {
                return Err(Error::Type(format!(
                    "{PREFIX}at least one of its 'start' or 'end' properties must be present."
                )));
            }
            if o.start.is_some() && o.duration.is_some() && o.end.is_some() {
                return Err(Error::Type(format!(
                    "{PREFIX}it must not have all of its 'start', 'duration', and 'end' properties defined"
                )));
            }
        }
        let (o_start, o_duration, o_end, detail) = match opts {
            Some(o) => (o.start.map(MarkRef::from), o.duration, o.end.map(MarkRef::from), o.detail),
            None => (None, None, None, None),
        };
        let end = if let Some(m) = &end_mark {
            Self::mark_time(this, cx, &measure_name, &MarkRef::Name(m.clone()))?
        } else if let Some(e) = &o_end {
            Self::mark_time(this, cx, &measure_name, e)?
        } else if let (Some(s), Some(d)) = (&o_start, o_duration) {
            Self::mark_time(this, cx, &measure_name, s)? + d
        } else {
            this.now(cx)
        };
        let start = if let Some(s) = &o_start {
            Self::mark_time(this, cx, &measure_name, s)?
        } else if let (Some(d), Some(_)) = (o_duration, &o_end) {
            end - d
        } else if let Some(s) = start_mark {
            Self::mark_time(this, cx, &measure_name, &MarkRef::Name(s))?
        } else {
            0.0
        };
        let m = PerformanceEntry::new(cx, EntryKind::Measure, measure_name, start, end - start, detail)?;
        Self::add(this, cx, m);
        Ok(m)
    }
    fn clear_measures<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, measure_name: Option<String>) {
        Self::clear(this, cx, EntryKind::Measure, measure_name.as_deref());
    }
    fn clear_resource_timings<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::clear(this, cx, EntryKind::Resource, None);
        this.resources.set(0);
    }
    /// Меняет только предел: лишние записи остаются (Blink).
    fn set_resource_timing_buffer_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, max_size: u32) {
        this.resource_limit.set(max_size);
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
    }
}

impl PerformanceEntryMethods<Dom> for PerformanceEntry {
    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.name.clone()
    }
    fn entry_type<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.entry_type().into()
    }
    fn start_time<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.start
    }
    fn duration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        match this.kind {
            EntryKind::Navigation => nav::navigation_duration(cx, this),
            _ => this.duration,
        }
    }
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        match this.kind {
            EntryKind::Navigation => nav::navigation_json(cx, this),
            EntryKind::Resource => nav::resource_entry_json(cx, this),
            _ => entry_json(cx, this),
        }
    }
}

/// Performance Timeline «toJSON»: `name`, `entryType`, `startTime`, `duration` (Chrome
/// добавляет `navigationId` — его нет, SPEC, долги).
pub(crate) fn entry_json<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> JsObject<'s> {
    let o = JsObject::object(cx);
    let d = <PerformanceEntry as PerformanceEntryMethods<Dom>>::duration(e, cx);
    let fields = [
        ("name", JsValue::string(cx, &e.name)),
        ("entryType", JsValue::string(cx, e.entry_type())),
        ("startTime", JsValue::number(cx, e.start)),
        ("duration", JsValue::number(cx, d)),
    ];
    for (k, v) in fields {
        let _ = o.create_data_property(cx, k, v);
    }
    o
}

impl PerformanceMarkMethods<Dom> for PerformanceEntry {
    /// User Timing «PerformanceMark constructor»: отметка вне буфера; время — от
    /// начала навигации окна или создания воркера текущего контекста (иначе — 0).
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        mark_name: String,
        mark_options: PerformanceMarkOptions<'s>,
    ) -> Fallible<Gc<'s, Self>> {
        let global = untra_js::current_global(cx);
        let origin = match (
            global.and_then(|g| g.downcast::<Window>()),
            global.and_then(|g| g.downcast::<crate::worker::WorkerScope>()),
        ) {
            (Some(w), _) => Some(w.time_origin(cx)),
            (None, Some(s)) => Some(s.time_origin()),
            _ => None,
        };
        let now = origin.map_or(0.0, |o| now_since(cx, o));
        new_mark(cx, mark_name, mark_options, now)
    }
    fn detail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        this.detail(cx)
    }
}

impl PerformanceMeasureMethods<Dom> for PerformanceEntry {
    fn detail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        this.detail(cx)
    }
}

impl VisibilityStateEntryMethods<Dom> for PerformanceEntry {}
