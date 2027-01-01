//! `ResizeObserver`, `ResizeObserverEntry`, `ResizeObserverSize` (Resize Observer §3; Blink 157
//! `core/resize_observer/`). Наблюдение держит элемент (`NodeRare::layout_observers`, Blink
//! `Element::ResizeObserverData`): элемент → наблюдение → наблюдатель; наблюдатель знает свои
//! наблюдения слабо, наблюдение цель — слабо. Наблюдатели окна — слабый список в порядке
//! создания (Blink `ResizeObserverController::observers_`) в объекте кадра окна
//! (`rendering::AnimationFrames`). Сбор и доставка — шаг «update the rendering» после колбэков
//! кадра ([`run`]): цикл по глубине с ошибкой «loop completed» (Blink
//! `LocalFrameView::NotifyResizeObservers`).

use crate::node::{Node, current_window};
use crate::rendering::{self, WindowBag};
use crate::{Dom, DomRect, Window};
use untra_bindings::{
    ResizeObserverBoxOptions, ResizeObserverEntryMethods, ResizeObserverMethods, ResizeObserverOptions,
    ResizeObserverSizeMethods,
};
use untra_js::{
    AnyGc, Fallible, Gc, GcCell, JsFunction, JsObject, JsValue, Member, MemberVec, Scope, Trace, TracedRef,
    WeakMember, Wrappable, WrapperSlot, event_loop,
};
use untra_layout::LayoutUnit;

/// Blink `ResizeObserverController::kDepthBottom`.
const DEPTH_BOTTOM: usize = usize::MAX;

/// Наблюдаемый бокс (Blink `ResizeObserverBoxOptions`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BoxKind {
    Content,
    Border,
    DevicePixelContent,
}

/// Логический размер в единицах раскладки (1/64 px; Blink `LogicalSize`). Начальный —
/// `kIndefiniteSize` (-1) по обеим осям: первое сравнение всегда расходится.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct RawSize {
    inline: i64,
    block: i64,
}

const INDEFINITE: RawSize = RawSize { inline: -64, block: -64 };

#[derive(Trace)]
pub struct ResizeObserver {
    wrapper: WrapperSlot,
    callback: TracedRef,
    /// Наблюдения в порядке `observe` (Blink `observations_`, слабые: держит элемент).
    observations: MemberVec<ObservationSlot>,
    /// Наблюдения текущего сбора (Blink `active_observations_`).
    active: MemberVec<ResizeObservation>,
    /// Blink `skipped_observations_`.
    #[no_trace]
    skipped: GcCell<bool>,
}

impl Wrappable for ResizeObserver {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ResizeObserver"
    }
}

/// Слабая ячейка наблюдателя в списке окна.
#[derive(Trace)]
pub struct ObserverSlot {
    o: WeakMember<ResizeObserver>,
}

/// Слабая ячейка наблюдения в списке наблюдателя.
#[derive(Trace)]
pub struct ObservationSlot {
    o: WeakMember<ResizeObservation>,
}

/// Blink `ResizeObservation`.
#[derive(Trace)]
pub struct ResizeObservation {
    target: WeakMember<Node>,
    observer: Member<ResizeObserver>,
    #[no_trace]
    observed: BoxKind,
    /// Последний сообщённый размер наблюдаемого бокса (Blink `observation_size_`).
    #[no_trace]
    size: GcCell<RawSize>,
}

#[derive(Trace)]
pub struct ResizeObserverEntry {
    wrapper: WrapperSlot,
    target: Member<Node>,
    /// Один объект на запись (Blink `content_rect_`).
    content_rect: Member<DomRect>,
    content_box: Member<ResizeObserverSize>,
    border_box: Member<ResizeObserverSize>,
    device_pixel_content_box: Member<ResizeObserverSize>,
}

impl Wrappable for ResizeObserverEntry {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ResizeObserverEntry"
    }
}

#[derive(Trace)]
pub struct ResizeObserverSize {
    wrapper: WrapperSlot,
    #[no_trace]
    inline: f64,
    #[no_trace]
    block: f64,
}

impl Wrappable for ResizeObserverSize {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ResizeObserverSize"
    }
}

impl ResizeObserverSize {
    fn new<'s>(cx: &mut Scope<'s, '_>, inline: f32, block: f32) -> Gc<'s, ResizeObserverSize> {
        Gc::new(cx, ResizeObserverSize { wrapper: WrapperSlot::new(), inline: f64::from(inline), block: f64::from(block) })
    }
}

/// Размеры бокса элемента для наблюдения и записи (Blink `ResizeObserverUtilities`), в единицах
/// раскладки: поле содержимого — смещение (левое и верхнее поле) и физический размер без полос
/// прокрутки; рамка; смещение рамки (дробная часть — привязка к пикселям устройства).
#[derive(Clone, Copy, Default)]
struct BoxSizes {
    /// Есть `LayoutBox` (не строчный бокс и не без бокса).
    boxed: bool,
    horizontal: bool,
    padding_left: i64,
    padding_top: i64,
    content_w: i64,
    content_h: i64,
    border_w: i64,
    border_h: i64,
    origin_x: i64,
    origin_y: i64,
    scale: f64,
}

fn raw(u: LayoutUnit) -> i64 {
    i64::from(u.raw())
}

fn px(raw: i64) -> f32 {
    (raw as f64 / 64.0) as f32
}

/// Строчный бокс (`display: inline` без атомарной внутренней раскладки): не `LayoutBox` Blink.
pub(crate) fn is_inline_display(display: &str) -> bool {
    let words: Vec<&str> = display.split_ascii_whitespace().collect();
    !words.is_empty() && words.iter().all(|w| matches!(*w, "inline" | "flow" | "list-item" | "ruby")) && words.iter().any(|w| matches!(*w, "inline" | "ruby"))
}

/// Замещаемый элемент: бокс и при `display: inline` (Blink `LayoutReplaced`).
pub(crate) fn is_replaced(el: &Node) -> bool {
    ["img", "video", "canvas", "iframe", "embed", "object", "input", "select", "textarea", "button", "audio"]
        .iter()
        .any(|n| el.is_html_element(n))
}

fn box_sizes<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> BoxSizes {
    let Some(style) = crate::style::computed_style(cx, el) else { return BoxSizes::default() };
    let display = style.value("display").unwrap_or_default();
    if display == "none" || display == "contents" || (is_inline_display(&display) && !is_replaced(&el)) {
        return BoxSizes::default();
    }
    let horizontal = style.value("writing-mode").is_none_or(|w| w == "horizontal-tb");
    let scale = Node::owner_document(el, cx).and_then(|d| crate::node::window_of(cx, d)).map_or(1.0, |w| w.device_scale());
    crate::style::element_layout(cx, el, |l, tree, scroll, i| {
        let b = l.box_model(scroll, i)?;
        let viewport_element = l.scrolling_element(tree) == Some(i);
        let bw = raw(b.border_box.size.width);
        let bh = raw(b.border_box.size.height);
        let (bl, br, bt, bb) = (raw(b.border.left), raw(b.border.right), raw(b.border.top), raw(b.border.bottom));
        let (pl, pr, pt, pb) = (raw(b.padding.left), raw(b.padding.right), raw(b.padding.top), raw(b.padding.bottom));
        // Поле отступа без полос прокрутки: `clientWidth`/`clientHeight` раскладки; у элемента
        // прокрутки окна они — окно, а своих полос у него нет.
        let (cw, ch) = if viewport_element {
            (bw - bl - br, bh - bt - bb)
        } else {
            let c = l.client_size(tree, i);
            (raw(c.width), raw(c.height))
        };
        Some(BoxSizes {
            boxed: true,
            horizontal,
            padding_left: pl,
            padding_top: pt,
            content_w: (cw - pl - pr).max(0),
            content_h: (ch - pt - pb).max(0),
            border_w: bw,
            border_h: bh,
            origin_x: raw(b.border_box.offset.left),
            origin_y: raw(b.border_box.offset.top),
            scale,
        })
    })
    .flatten()
    .unwrap_or_default()
}

/// Blink `SnapSizeToPixel`: размер `size` у начала `location` (единицы 1/64), целые пиксели.
fn snap_size_to_pixel(size: i64, location: i64) -> i64 {
    let fraction = location % 64;
    let round = |v: i64| (v + 32).div_euclid(64);
    let result = round(fraction + size) - round(fraction);
    if result == 0 && size.abs() > 4 {
        return if size > 0 { 1 } else { -1 };
    }
    result
}

impl BoxSizes {
    /// Логический размер наблюдаемого бокса (Blink `ResizeObservation::ComputeTargetSize`).
    fn observed(&self, kind: BoxKind) -> RawSize {
        if !self.boxed {
            return RawSize { inline: 0, block: 0 };
        }
        let (w, h) = match kind {
            BoxKind::Content => (self.content_w, self.content_h),
            BoxKind::Border => (self.border_w, self.border_h),
            BoxKind::DevicePixelContent => {
                let (w, h) = self.device_pixels();
                (w * 64, h * 64)
            }
        };
        self.logical(w, h)
    }

    fn logical(&self, w: i64, h: i64) -> RawSize {
        if self.horizontal { RawSize { inline: w, block: h } } else { RawSize { inline: h, block: w } }
    }

    /// Поле содержимого в пикселях устройства (Blink `ComputeSnappedDevicePixelContentBox`):
    /// размер и смещение рамки в масштабе устройства, привязка по дробной части смещения.
    fn device_pixels(&self) -> (i64, i64) {
        let s = |v: i64| (v as f64 * self.scale) as i64;
        (snap_size_to_pixel(s(self.content_w), s(self.origin_x)), snap_size_to_pixel(s(self.content_h), s(self.origin_y)))
    }
}

/// Глубина цели (Blink `ResizeObservation::TargetDepth`): сама цель и предки-элементы.
fn target_depth<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> usize {
    let mut depth = 0;
    let mut cur = Some(el);
    while let Some(n) = cur {
        depth += 1;
        cur = n.parent(cx).filter(|p| p.is_element());
    }
    depth
}

impl ResizeObservation {
    /// Blink `ObservationSizeOutOfSync`.
    fn out_of_sync<'s>(&self, cx: &mut Scope<'s, '_>) -> bool {
        let Some(t) = self.target.get(cx) else { return false };
        let now = box_sizes(cx, t).observed(self.observed);
        now != self.size.get(cx)
    }
}

impl ResizeObserver {
    /// Живые наблюдения по порядку (мёртвые ячейки уходят).
    fn live_observations<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, ObservationBag> {
        let out = Gc::new(cx, ObservationBag { v: MemberVec::new() });
        let mut i = 0;
        while let Some(s) = self.observations.get(cx, i) {
            match s.o.get(cx) {
                Some(o) => {
                    out.v.push(cx, o);
                    i += 1;
                }
                None => self.observations.remove(cx, i),
            }
        }
        out
    }

    /// Blink `ResizeObserver::GatherObservations`.
    fn gather<'s>(&self, cx: &mut Scope<'s, '_>, deeper_than: usize) -> usize {
        let mut min = DEPTH_BOTTOM;
        let list = self.live_observations(cx);
        for k in 0..list.v.len(cx) {
            let Some(o) = list.v.get(cx, k) else { continue };
            if !o.out_of_sync(cx) {
                continue;
            }
            let Some(t) = o.target.get(cx) else { continue };
            let depth = target_depth(cx, t);
            if depth > deeper_than {
                self.active.push(cx, o);
                min = min.min(depth);
            } else {
                self.skipped.set(cx, true);
            }
        }
        min
    }

    /// Blink `ResizeObserver::ClearObservations`.
    fn clear<'s>(&self, cx: &mut Scope<'s, '_>) {
        while let Some(last) = self.active.len(cx).checked_sub(1) {
            self.active.remove(cx, last);
        }
        self.skipped.set(cx, false);
    }

    fn remove_active<'s>(&self, cx: &mut Scope<'s, '_>, o: Gc<'s, ResizeObservation>) {
        let mut i = 0;
        while let Some(a) = self.active.get(cx, i) {
            if Gc::ptr_eq(a, o) {
                self.active.remove(cx, i);
                return;
            }
            i += 1;
        }
    }

    fn remove_observation<'s>(&self, cx: &mut Scope<'s, '_>, o: Gc<'s, ResizeObservation>) {
        let mut i = 0;
        while let Some(s) = self.observations.get(cx, i) {
            if s.o.get(cx).is_some_and(|x| Gc::ptr_eq(x, o)) {
                self.observations.remove(cx, i);
                return;
            }
            i += 1;
        }
    }
}

/// Запись для цели по её текущей раскладке (Blink `ResizeObserverEntry::ResizeObserverEntry`).
fn entry<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Gc<'s, ResizeObserverEntry> {
    let b = box_sizes(cx, target);
    let (rect, content, border, device) = if b.boxed {
        let c = b.logical(b.content_w, b.content_h);
        let r = b.logical(b.border_w, b.border_h);
        let (dw, dh) = b.device_pixels();
        let d = b.logical(dw * 64, dh * 64);
        (
            [px(b.padding_left), px(b.padding_top), px(b.content_w), px(b.content_h)],
            (px(c.inline), px(c.block)),
            (px(r.inline), px(r.block)),
            (px(d.inline), px(d.block)),
        )
    } else {
        ([0.0; 4], (0.0, 0.0), (0.0, 0.0), (0.0, 0.0))
    };
    let rect = DomRect::new(cx, false, rect.map(f64::from));
    let content = ResizeObserverSize::new(cx, content.0, content.1);
    let border = ResizeObserverSize::new(cx, border.0, border.1);
    let device = ResizeObserverSize::new(cx, device.0, device.1);
    let e = Gc::new(
        cx,
        ResizeObserverEntry {
            wrapper: WrapperSlot::new(),
            target: Member::empty(),
            content_rect: Member::empty(),
            content_box: Member::empty(),
            border_box: Member::empty(),
            device_pixel_content_box: Member::empty(),
        },
    );
    e.target.set(cx, Some(target));
    e.content_rect.set(cx, Some(rect));
    e.content_box.set(cx, Some(content));
    e.border_box.set(cx, Some(border));
    e.device_pixel_content_box.set(cx, Some(device));
    e
}

/// Список записей на время доставки.
#[derive(Trace)]
struct EntryBag {
    v: MemberVec<ResizeObserverEntry>,
}

/// Наблюдения на время обхода.
#[derive(Trace)]
struct ObservationBag {
    v: MemberVec<ResizeObservation>,
}

/// Наблюдатели на время прохода.
#[derive(Trace)]
struct ObserverBag {
    v: MemberVec<ResizeObserver>,
}

/// Blink `ResizeObserver::DeliverObservations`.
fn deliver<'s>(cx: &mut Scope<'s, '_>, ro: Gc<'s, ResizeObserver>) {
    if ro.active.is_empty(cx) {
        return;
    }
    let bag = Gc::new(cx, EntryBag { v: MemberVec::new() });
    let mut i = 0;
    while let Some(o) = ro.active.get(cx, i) {
        i += 1;
        let Some(t) = o.target.get(cx) else { continue };
        let live = Node::owner_document(t, cx)
            .and_then(|d| crate::node::window_of(cx, d))
            .is_some_and(|w| !w.is_closed(cx));
        if !live {
            continue;
        }
        let size = box_sizes(cx, t).observed(o.observed);
        o.size.set(cx, size);
        let e = entry(cx, t);
        bag.v.push(cx, e);
    }
    if bag.v.is_empty(cx) {
        ro.clear(cx);
        return;
    }
    if let Some(f) = ro.callback.get(cx).and_then(JsValue::as_function) {
        let realm: JsObject<'s> = f.into();
        let mut items: Vec<JsValue<'s>> = Vec::new();
        let mut k = 0;
        while let Some(e) = bag.v.get(cx, k) {
            items.push(untra_js::to_js_in(cx, e, realm).into());
            k += 1;
        }
        let arr = JsObject::array(cx, &items);
        let this: JsValue<'s> = untra_js::to_js_in(cx, ro, realm).into();
        if let Err(c) = f.call_caught(cx, this, &[arr.into(), this]) {
            event_loop::report_caught(cx, c);
        }
    }
    ro.clear(cx);
}

/// Наблюдатели окна в порядке создания (мёртвые ячейки уходят).
fn observers_of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, ObserverBag> {
    let out = Gc::new(cx, ObserverBag { v: MemberVec::new() });
    let Some(a) = w.animation_frames(cx) else { return out };
    let list = &a.resize_observers;
    let mut i = 0;
    while let Some(s) = list.get(cx, i) {
        match s.o.get(cx) {
            Some(o) => {
                out.v.push(cx, o);
                i += 1;
            }
            None => list.remove(cx, i),
        }
    }
    out
}

/// Шаг «update the rendering» для наблюдателей размеров документов кадра (Blink
/// `LocalFrameView::RunResizeObserverSteps`: `NotifyResizeObservers` по всем кадрам, пока
/// хоть один доставил): у каждого окна сбор глубже прежнего минимума и доставка; пропущенные
/// мелкие наблюдения без доставки — `ErrorEvent` «loop completed» на окне (раз за кадр) и заказ
/// следующего кадра. В конце — сброс глубины и флага ошибки (`ClearResizeObserverLimit`).
pub(crate) fn run<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, WindowBag>) {
    let count = docs.v.len(cx);
    let mut touched = false;
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        touched |= w.animation_frames(cx).is_some_and(|a| !a.resize_observers.is_empty(cx));
    }
    if !touched {
        return;
    }
    loop {
        let mut again = false;
        for i in 0..count {
            let w = docs.v.get(cx, i).expect("документ кадра");
            // Blink `LocalFrameView::RunResizeObserverSteps` пропускаемый кадр не смотрит.
            if w.is_closed(cx) || crate::frame_view::throttled(cx, w) {
                continue;
            }
            again |= notify(cx, w);
        }
        if !again {
            break;
        }
    }
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if let Some(a) = w.animation_frames(cx) {
            a.resize_state.set(cx, (0, false));
        }
    }
}

/// Blink `LocalFrameView::NotifyResizeObservers` для окна `w`; `true` — нужен ещё проход.
fn notify<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let Some(a) = w.animation_frames(cx) else { return false };
    let observers = observers_of(cx, w);
    let count = observers.v.len(cx);
    if count == 0 {
        return false;
    }
    let (min_depth, error_sent) = a.resize_state.get(cx);
    let mut shallowest = DEPTH_BOTTOM;
    for k in 0..count {
        let Some(ro) = observers.v.get(cx, k) else { continue };
        shallowest = shallowest.min(ro.gather(cx, min_depth));
    }
    a.resize_state.set(cx, (shallowest, error_sent));
    if shallowest != DEPTH_BOTTOM {
        for k in 0..count {
            let Some(ro) = observers.v.get(cx, k) else { continue };
            deliver(cx, ro);
        }
        return true;
    }
    let skipped = (0..count).any(|k| observers.v.get(cx, k).is_some_and(|ro| ro.skipped.get(cx)));
    if !skipped {
        return false;
    }
    for k in 0..count {
        let Some(ro) = observers.v.get(cx, k) else { continue };
        ro.clear(cx);
    }
    if !error_sent {
        loop_error(cx, w);
        event_loop::request_frame(cx);
        let (d, _) = a.resize_state.get(cx);
        a.resize_state.set(cx, (d, true));
        // Обработчик ошибки мог изменить раскладку: ещё один проход.
        return true;
    }
    false
}

/// `ErrorEvent` «ResizeObserver loop completed with undelivered notifications.» на окне (Blink
/// `LocalDOMWindow::DispatchErrorEvent` без приглушения; место — `CaptureSourceLocation` окна без
/// скрипта: URL документа, строка и столбец 0, `error` — `null`).
fn loop_error<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if w.error_reporting(cx) {
        return;
    }
    let report = crate::events::ErrorReport {
        message: "ResizeObserver loop completed with undelivered notifications.".into(),
        filename: w.url(cx).to_string(),
        lineno: 0,
        colno: 0,
        error: JsValue::null(cx),
    };
    let e = crate::events::error_event(cx, &report);
    w.set_error_reporting(cx, true);
    crate::events::dispatch(cx, crate::events::Target::Window(w), e, None);
    w.set_error_reporting(cx, false);
}

impl ResizeObserver {
    /// Blink `ResizeObserver::observeInternal`: повторное наблюдение с другим блоком — замена.
    fn observe_box<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, box_: ResizeObserverBoxOptions) {
        let observed = match box_ {
            ResizeObserverBoxOptions::ContentBox => BoxKind::Content,
            ResizeObserverBoxOptions::BorderBox => BoxKind::Border,
            ResizeObserverBoxOptions::DevicePixelContentBox => BoxKind::DevicePixelContent,
        };
        let data = rendering::element_observers(cx, target);
        let mut i = 0;
        while let Some(o) = data.resize.get(cx, i) {
            if o.observer.get(cx).is_some_and(|x| Gc::ptr_eq(x, this)) {
                if o.observed == observed {
                    return;
                }
                this.remove_observation(cx, o);
                this.remove_active(cx, o);
                data.resize.remove(cx, i);
                break;
            }
            i += 1;
        }
        let o = Gc::new(
            cx,
            ResizeObservation { target: WeakMember::empty(), observer: Member::empty(), observed, size: GcCell::new(INDEFINITE) },
        );
        o.target.set(cx, Some(target));
        o.observer.set(cx, Some(this));
        data.resize.push(cx, o);
        let slot = Gc::new(cx, ObservationSlot { o: WeakMember::empty() });
        slot.o.set(cx, Some(o));
        this.observations.push(cx, slot);
        rendering::observation_added(cx);
    }
}

impl ResizeObserverMethods<Dom> for ResizeObserver {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, callback: JsFunction<'s>) -> Fallible<Gc<'s, Self>> {
        let ro = Gc::new(
            cx,
            ResizeObserver {
                wrapper: WrapperSlot::new(),
                callback: TracedRef::empty(),
                observations: MemberVec::new(),
                active: MemberVec::new(),
                skipped: GcCell::new(false),
            },
        );
        ro.callback.set(cx, Some(callback.into()));
        // Blink: наблюдатель — в контроллере окна создания (`LocalDOMWindow::From(script_state)`).
        if let Some(w) = current_window(cx) {
            let a = rendering::frames_of(cx, w);
            let slot = Gc::new(cx, ObserverSlot { o: WeakMember::empty() });
            slot.o.set(cx, Some(ro));
            a.resize_observers.push(cx, slot);
        }
        Ok(ro)
    }

    fn observe<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        target: Gc<'s, Node>,
        options: ResizeObserverOptions,
    ) {
        Self::observe_box(this, cx, target, options.box_);
    }

    fn observe_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) {
        Self::observe_box(this, cx, target, ResizeObserverBoxOptions::ContentBox);
    }

    fn unobserve<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) {
        let Some(data) = rendering::element_observers_opt(cx, target) else { return };
        let mut i = 0;
        while let Some(o) = data.resize.get(cx, i) {
            if o.observer.get(cx).is_some_and(|x| Gc::ptr_eq(x, this)) {
                this.remove_observation(cx, o);
                this.remove_active(cx, o);
                data.resize.remove(cx, i);
                return;
            }
            i += 1;
        }
    }

    fn disconnect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let list = this.live_observations(cx);
        for k in 0..list.v.len(cx) {
            let Some(o) = list.v.get(cx, k) else { continue };
            if let Some(t) = o.target.get(cx)
                && let Some(data) = rendering::element_observers_opt(cx, t)
            {
                let mut i = 0;
                while let Some(x) = data.resize.get(cx, i) {
                    if Gc::ptr_eq(x, o) {
                        data.resize.remove(cx, i);
                        break;
                    }
                    i += 1;
                }
            }
        }
        while let Some(last) = this.observations.len(cx).checked_sub(1) {
            this.observations.remove(cx, last);
        }
        this.clear(cx);
    }
}

impl ResizeObserverEntryMethods<Dom> for ResizeObserverEntry {
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.target.get(cx).expect("цель записи")
    }
    fn content_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomRect> {
        this.content_rect.get(cx).expect("contentRect")
    }
    fn content_box_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        vec![this.content_box.get(cx).expect("contentBoxSize").into()]
    }
    fn border_box_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        vec![this.border_box.get(cx).expect("borderBoxSize").into()]
    }
    fn device_pixel_content_box_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        vec![this.device_pixel_content_box.get(cx).expect("devicePixelContentBoxSize").into()]
    }
}

impl ResizeObserverSizeMethods<Dom> for ResizeObserverSize {
    fn inline_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.inline
    }
    fn block_size<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.block
    }
}

#[cfg(test)]
mod tests {
    use super::snap_size_to_pixel;

    /// Blink `SnapSizeToPixel`: округление конца и начала по дробной части начала.
    #[test]
    fn snap() {
        assert_eq!(snap_size_to_pixel(100 * 64, 0), 100);
        assert_eq!(snap_size_to_pixel(100 * 64 + 32, 0), 101);
        assert_eq!(snap_size_to_pixel(100 * 64, 32), 100);
        assert_eq!(snap_size_to_pixel(100 * 64 + 31, 32), 100);
        assert_eq!(snap_size_to_pixel(100 * 64 + 32, 32), 100);
        assert_eq!(snap_size_to_pixel(100 * 64 + 32, 31), 101);
        assert_eq!(snap_size_to_pixel(10, 0), 1);
        assert_eq!(snap_size_to_pixel(0, 0), 0);
    }
}
