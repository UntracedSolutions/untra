//! `IntersectionObserver`, `IntersectionObserverEntry` (Intersection Observer; Blink 157
//! `core/intersection_observer/`). Владение как у Blink: элемент держит наблюдения
//! (`rendering::ElementObservers`), наблюдение — наблюдателя и свои записи, цель — слабо;
//! наблюдатель знает свои наблюдения слабо, наблюдения с записями к доставке — сильно.
//! Наблюдатели документа окна (`rendering::AnimationFrames`: `io_explicit`, `io_implicit`) —
//! слабые списки в порядке первого `observe` (Blink `IntersectionObserverController`).
//! Вычисление — шаг «update the rendering» после наблюдателей размеров ([`run`]); доставка —
//! задачей в окне наблюдателя (Blink `PostTaskToDeliverNotifications`).

use crate::node::{Node, current_window, dom_err, window_of};
use crate::rendering::{self, WindowBag};
use crate::{Dom, DomRect, Window};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_bindings::{
    DocumentOrElement, DoubleOrSequenceDouble, IntersectionObserverEntryMethods, IntersectionObserverInit,
    IntersectionObserverMethods,
};
use untra_js::{
    AnyGc, Error, Fallible, Gc, GcCell, JsFunction, JsObject, JsValue, Member, MemberVec, Root, Scope, Trace,
    TracedRef, WeakMember, Wrappable, WrapperSlot, event_loop,
};
use untra_layout::ScrollOffset;

// ---------- разбор параметров (Blink `ParseMargin`, `ParseThresholds`) ----------

/// Длина поля корня или прокрутки (Blink `Length`: `Fixed` — целые CSS px, хранится как float;
/// `Percent`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Margin {
    Fixed(f32),
    Percent(f32),
}

impl Margin {
    fn is_zero(self) -> bool {
        match self {
            Margin::Fixed(v) | Margin::Percent(v) => v == 0.0,
        }
    }
}

/// Множитель абсолютной единицы к CSS px (Blink `ConversionToCanonicalUnitsScaleFactor`);
/// `None` — не абсолютная единица длины.
fn absolute_unit_scale(unit: &str) -> Option<f64> {
    Some(match unit.to_ascii_lowercase().as_str() {
        "px" => 1.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 25.4 / 4.0,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 96.0 / 6.0,
        _ => return None,
    })
}

/// Blink `ParseMargin`: токены CSS через пробелы — процент или абсолютная длина
/// (`floor` в целые px); больше четырёх — «Extra text», иное — «must be specified». Число
/// токена — из исходного текста (Blink хранит его в `double`).
pub(crate) fn parse_margin(text: &str, name: &str) -> Result<Vec<Margin>, String> {
    use cssparser::{Parser, Token};
    let mut p = Parser::new(text);
    let mut out = Vec::new();
    loop {
        let start = p.position();
        let Ok(tok) = p.next() else { break };
        let tok = tok.clone();
        if out.len() == 4 {
            return Err(format!("Extra text found at the end of {name}Margin."));
        }
        let src = p.slice_from(start).trim_start();
        let bad = || format!("{name}Margin must be specified in absolute length units or percent.");
        match tok {
            Token::Percentage { .. } => {
                let v: f64 = src.trim_end_matches('%').parse().map_err(|_| bad())?;
                out.push(Margin::Percent(v as f32));
            }
            Token::Dimension { ref unit, .. } => {
                let Some(scale) = absolute_unit_scale(unit) else { return Err(bad()) };
                let num = &src[..src.len() - unit.len()];
                let v: f64 = num.parse().map_err(|_| bad())?;
                out.push(Margin::Fixed((v * scale).floor() as i32 as f32));
            }
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

/// Blink `NormalizeMargins`: (top, right, bottom, left) по правилу сокращения `margin`.
fn normalize(m: &[Margin]) -> [Margin; 4] {
    match *m {
        [] => [Margin::Fixed(0.0); 4],
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d, ..] => [a, b, c, d],
    }
}

/// WTF `String::Number(float)`: 6 значащих цифр, хвостовые нули срезаны; порядок вне
/// [-6, 6) — экспоненциальная запись (`double-conversion` `ToPrecision`).
pub(crate) fn format_float(v: f32) -> String {
    let v = f64::from(v);
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return if v.is_nan() { "NaN".into() } else if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let sci = format!("{v:.5e}");
    let (mant, exp) = sci.split_once('e').expect("экспонента");
    let exp: i32 = exp.parse().expect("порядок");
    if !(-6..6).contains(&exp) {
        let mant = trim_zeros(mant);
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mant}e{sign}{:02}", exp.abs());
    }
    let prec = (5 - exp).max(0) as usize;
    trim_zeros(&format!("{v:.prec$}")).to_string()
}

fn trim_zeros(s: &str) -> &str {
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { s }
}

/// Blink `StringifyMargin`.
fn stringify_margin(m: Option<&[Margin; 4]>) -> String {
    let Some(m) = m else { return "0px 0px 0px 0px".into() };
    m.iter()
        .map(|l| match *l {
            Margin::Percent(v) => format!("{}%", format_float(v)),
            Margin::Fixed(v) => format!("{}px", v as i32),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Blink `ParseThresholds`: `ClampedNumeric<float>`, пусто — `[0]`, вне [0, 1] — `RangeError`,
/// затем сортировка.
pub(crate) fn parse_thresholds(values: &[f64]) -> Result<Vec<f32>, String> {
    let mut t: Vec<f32> = values.iter().map(|&v| if v.is_nan() { f32::NAN } else { v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32 }).collect();
    if t.is_empty() {
        t.push(0.0);
    }
    if t.iter().any(|v| v.is_nan() || *v < 0.0 || *v > 1.0) {
        return Err("Threshold values must be numbers between 0 and 1".into());
    }
    t.sort_by(f32::total_cmp);
    Ok(t)
}

/// `base::Milliseconds(double)`: микросекунды с насыщением и отбрасыванием дроби (NaN — 0).
fn delay_micros(ms: f64) -> i64 {
    let us = ms * 1000.0;
    if us.is_nan() { 0 } else { us as i64 }
}

// ---------- объекты ----------

#[derive(Trace)]
pub struct IntersectionObserver {
    wrapper: WrapperSlot,
    callback: TracedRef,
    /// Окно создания (контекст исполнения наблюдателя).
    window: Member<Window>,
    /// Явный корень (Blink `root_`, слабо).
    root: WeakMember<Node>,
    #[no_trace]
    implicit: bool,
    #[no_trace]
    margin: [Margin; 4],
    /// `None` — нулевые поля прокрутки (Blink хранит пустым).
    #[no_trace]
    scroll_margin: Option<[Margin; 4]>,
    #[no_trace]
    thresholds: Vec<f32>,
    #[no_trace]
    delay_us: i64,
    #[no_trace]
    track_visibility: bool,
    /// Внутренний наблюдатель Blink (`IntersectionObserver::Create(Document&, …)`): колбэк на
    /// Rust, доставка синхронно после шага пересечений (`kDeliverDuringPostLifecycleSteps`).
    #[no_trace]
    native: Option<NativeCallback>,
    /// Наблюдения в порядке `observe` (Blink `observations_`, слабые).
    observations: MemberVec<ObservationSlot>,
    /// Наблюдения с записями к доставке (Blink `active_observations_`).
    active: MemberVec<IntersectionObservation>,
}

impl Wrappable for IntersectionObserver {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IntersectionObserver"
    }
}

/// Колбэк внутреннего наблюдателя: записи по порядку ([`EntryBag::entry`]).
pub(crate) type NativeCallback = for<'s, 'a> fn(&mut Scope<'s, 'a>, Gc<'s, IntersectionObserver>, Gc<'s, EntryBag>);

impl IntersectionObserver {
    /// Внутренний наблюдатель с неявным корнем (Blink `IntersectionObserver::Create(Document&,
    /// callback, …, Params)`): поля прокрутки `scroll_margin` (top, right, bottom, left), пороги
    /// как даны, без задержки и видимости; контекст — окно `window`.
    pub(crate) fn internal<'s>(
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        scroll_margin: [Margin; 4],
        thresholds: Vec<f32>,
        callback: NativeCallback,
    ) -> Gc<'s, Self> {
        let io = Gc::new(
            cx,
            IntersectionObserver {
                wrapper: WrapperSlot::new(),
                callback: TracedRef::empty(),
                window: Member::empty(),
                root: WeakMember::empty(),
                implicit: true,
                margin: [Margin::Fixed(0.0); 4],
                scroll_margin: (!scroll_margin.iter().all(|m| m.is_zero())).then_some(scroll_margin),
                thresholds,
                delay_us: 0,
                track_visibility: false,
                native: Some(callback),
                observations: MemberVec::new(),
                active: MemberVec::new(),
            },
        );
        io.window.set(cx, Some(window));
        io
    }
}

/// Слабая ячейка наблюдателя в списках окна.
#[derive(Trace)]
pub struct ObserverSlot {
    o: WeakMember<IntersectionObserver>,
}

#[derive(Trace)]
pub struct ObservationSlot {
    o: WeakMember<IntersectionObservation>,
}

/// Blink `IntersectionObservation`.
#[derive(Trace)]
pub struct IntersectionObservation {
    target: WeakMember<Node>,
    /// Пусто после `Disconnect`.
    observer: Member<IntersectionObserver>,
    records: MemberVec<IntersectionObserverEntry>,
    /// Blink `last_threshold_index_` (`None` — ещё не было: первая запись приходит всегда).
    #[no_trace]
    last_index: GcCell<Option<usize>>,
    #[no_trace]
    last_visible: GcCell<bool>,
    /// Blink `last_run_time_` (часы цикла событий).
    #[no_trace]
    last_run: GcCell<Option<Duration>>,
    /// Blink `needs_update_`: вычислить на ближайшем шаге; у нового наблюдения — да, после
    /// вычисления — нет, отложенное задержкой — остаётся.
    #[no_trace]
    needs_update: GcCell<bool>,
    /// Состояние кадров на прошлом шаге этого наблюдения ([`FrameState`]).
    #[no_trace]
    seen: GcCell<Option<FrameState>>,
}

/// Прокрутка документа кадра после его раскладки: смещение окна и ненулевые смещения
/// контейнеров прокрутки по плотным индексам (Blink `PaintLayerScrollableArea::UpdateScrollOffset`
/// → `SetIntersectionObservationState(kScrollAndVisibilityOnly)`).
#[derive(PartialEq, Default)]
struct FrameScroll {
    window: ScrollOffset,
    containers: Vec<(u32, ScrollOffset)>,
}

/// Состояние кадров, от которого зависит геометрия наблюдения (Blink
/// `LocalFrameView::intersection_observation_state_` → флаги `k…RootObserversNeedUpdate`):
/// число раскладок (любая раскладка — `kDesired`, как инвалидация отрисовки после неё), новые
/// наблюдения (`observe` — `kRequired`) и прокрутка кадров — своего у явного корня, своего и
/// предков у неявного (флаг неявного корня наследуется вниз по дереву кадров).
#[derive(PartialEq, Clone)]
struct FrameState {
    layouts: u64,
    required: u64,
    frames: Vec<Arc<FrameScroll>>,
}

thread_local! {
    /// Вызовы `observe` на потоке (Blink `IntersectionObserver::observe` →
    /// `SetIntersectionObservationState(kRequired)`).
    static REQUIRED: Cell<u64> = const { Cell::new(0) };
    /// Вычисления геометрии на потоке ([`intersection_count_for_testing`]).
    static COMPUTED: Cell<u64> = const { Cell::new(0) };
    /// Чтения стиля ради отсечения на потоке ([`intersection_style_reads_for_testing`]).
    static STYLE_READS: Cell<u64> = const { Cell::new(0) };
}

/// Число вычислений геометрии пересечений на потоке (Blink
/// `IntersectionObservation::HasPendingUpdateForTesting`): кадры без изменений его не растят.
pub fn intersection_count_for_testing() -> u64 {
    COMPUTED.with(Cell::get)
}

/// Число чтений вычисленного стиля ради цепочек отсечения на потоке: за проход — не больше раза
/// на элемент ([`ClipStyles`]).
pub fn intersection_style_reads_for_testing() -> u64 {
    STYLE_READS.with(Cell::get)
}

/// Прямоугольник в CSS px (Blink `gfx::RectF` записи).
type Rect4 = [f32; 4];

#[derive(Trace)]
pub struct IntersectionObserverEntry {
    wrapper: WrapperSlot,
    target: Member<Node>,
    #[no_trace]
    time: f64,
    #[no_trace]
    root_bounds: Option<Rect4>,
    #[no_trace]
    bounding: Rect4,
    #[no_trace]
    intersection: Rect4,
    #[no_trace]
    ratio: f32,
    #[no_trace]
    intersecting: bool,
    #[no_trace]
    visible: bool,
}

impl Wrappable for IntersectionObserverEntry {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "IntersectionObserverEntry"
    }
}

// ---------- геометрия (Blink `IntersectionGeometry`) ----------

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct R {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl R {
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
    fn to_f32(self) -> Rect4 {
        [self.x as f32, self.y as f32, self.w as f32, self.h as f32]
    }
    fn translate(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
    }
}

/// `gfx::RectF::InclusiveIntersect` по выбранным осям: касание краями — пересечение; иначе
/// прямоугольник пуст и `false`.
fn clip(r: &mut R, c: R, x: bool, y: bool) -> bool {
    let (l, rr) = if x { (r.x.max(c.x), r.right().min(c.right())) } else { (r.x, r.right()) };
    let (t, b) = if y { (r.y.max(c.y), r.bottom().min(c.bottom())) } else { (r.y, r.bottom()) };
    if l > rr || t > b {
        *r = R::default();
        return false;
    }
    *r = R { x: l, y: t, w: rr - l, h: b - t };
    true
}

/// Blink `ComputeMargin`: процент — от опорной длины (`float`), в целые px; фиксированная —
/// как есть.
fn margin_px(m: Margin, reference: f64) -> f64 {
    match m {
        Margin::Fixed(v) => f64::from(v),
        Margin::Percent(p) => (f64::from(reference as f32 * p) / 100.0) as i32 as f64,
    }
}

/// Blink `ApplyMargin`: расширение на поля (top, right, bottom, left) от размера `r`.
fn apply_margin(r: &mut R, m: &[Margin; 4]) {
    let (w, h) = (r.w, r.h);
    let (t, rt, b, l) = (margin_px(m[0], h), margin_px(m[1], w), margin_px(m[2], h), margin_px(m[3], w));
    *r = R { x: r.x - l, y: r.y - t, w: w + l + rt, h: h + t + b };
}

/// Боксы элемента в координатах окна его документа.
#[derive(Clone, Copy)]
struct Boxes {
    border: R,
    /// Поле отступа без полос прокрутки (Blink `OverflowClipRect`).
    clip: R,
    /// Начало поля содержимого.
    content_x: f64,
    content_y: f64,
}

fn px(u: untra_layout::LayoutUnit) -> f64 {
    u.to_f64()
}

fn boxes<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Boxes> {
    crate::style::element_layout(cx, el, |l, tree, scroll, i| {
        let b = l.box_model(scroll, i)?;
        let border = R {
            x: px(b.border_box.offset.left),
            y: px(b.border_box.offset.top),
            w: px(b.border_box.size.width),
            h: px(b.border_box.size.height),
        };
        let (bl, bt) = (px(b.border.left), px(b.border.top));
        let (cw, ch) = if l.scrolling_element(tree) == Some(i) {
            (border.w - bl - px(b.border.right), border.h - bt - px(b.border.bottom))
        } else {
            let c = l.client_size(tree, i);
            (px(c.width), px(c.height))
        };
        Some(Boxes {
            border,
            clip: R { x: border.x + bl, y: border.y + bt, w: cw, h: ch },
            content_x: border.x + bl + px(b.padding.left),
            content_y: border.y + bt + px(b.padding.top),
        })
    })
    .flatten()
}

/// `position` в той мере, в какой он выбирает содержащий блок.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Position {
    Static,
    Absolute,
    Fixed,
    /// `relative`, `sticky`; стиля или значения нет.
    Other,
}

/// Свойства элемента, нужные для цепочки отсечения.
#[derive(Clone, Copy)]
struct ClipStyle {
    position: Position,
    clip_x: bool,
    clip_y: bool,
    /// Контейнер прокрутки (`hidden`, `auto`, `scroll`; не `clip`).
    scroller: bool,
}

impl ClipStyle {
    fn read<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<ClipStyle> {
        STYLE_READS.with(|n| n.set(n.get() + 1));
        let s = crate::style::computed_style(cx, el)?;
        let ox = s.value("overflow-x").unwrap_or_default();
        let oy = s.value("overflow-y").unwrap_or_default();
        let contain = s.value("contain").unwrap_or_default();
        let paint = contain.split_ascii_whitespace().any(|w| matches!(w, "paint" | "strict" | "content"));
        let scroll = |o: &str| matches!(o, "hidden" | "auto" | "scroll");
        Some(ClipStyle {
            position: match s.value("position").as_deref() {
                Some("static") => Position::Static,
                Some("absolute") => Position::Absolute,
                Some("fixed") => Position::Fixed,
                _ => Position::Other,
            },
            clip_x: paint || ox != "visible",
            clip_y: paint || oy != "visible",
            scroller: scroll(&ox) || scroll(&oy),
        })
    }
}

struct ClipEntry {
    el: Root<Node>,
    /// `None` — стиля нет.
    style: Option<ClipStyle>,
}

/// Прочитанные за проход [`run`] свойства отсечения: у целей с общими предками каждый предок
/// читается раз. Скриптов внутри прохода нет, но чтение стиля и раскладка могут сдвинуть версию
/// стилей документа — тогда прочитанное раньше отбрасывается.
#[derive(Default)]
struct ClipStyles {
    /// Версия стилей, при которой прочитаны записи.
    version: u64,
    /// По `Node::style_index`; он не уникален (у каждого документа свой, вне раскладки — прежний),
    /// поэтому элемент сверяется.
    seen: HashMap<u32, Vec<ClipEntry>>,
}

impl ClipStyles {
    fn get<'s>(&mut self, cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<ClipStyle> {
        if self.version == crate::node::style_version()
            && let Some(list) = self.seen.get(&el.style_index.get(cx))
            && let Some(e) = list.iter().find(|e| Gc::ptr_eq(e.el.get(cx), el))
        {
            return e.style;
        }
        let st = ClipStyle::read(cx, el);
        // После чтения: оно само собирает стили и может сменить и версию, и индекс.
        let version = crate::node::style_version();
        if self.version != version {
            self.seen.clear();
            self.version = version;
        }
        self.seen.entry(el.style_index.get(cx)).or_default().push(ClipEntry { el: Root::new(el), style: st });
        st
    }
}

/// Родитель-элемент по плоскому дереву (Blink: цепочка `LayoutObject` идёт по
/// `FlatTreeTraversal`): у ребёнка теневого корня — хозяин, у назначенного узла — слот.
fn parent_element<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    crate::flat_tree::parent(cx, n).filter(|p| p.is_element())
}

/// Элемент задаёт окно (корень документа и `body`, чей `overflow` уходит окну): своего
/// отсечения у него нет — его делает окно.
pub(crate) fn viewport_defining<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    defines_viewport(cx, el, &mut ClipStyles::default())
}

fn defines_viewport<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, styles: &mut ClipStyles) -> bool {
    let Some(parent) = el.parent(cx) else { return false };
    if parent.is_document() {
        return true;
    }
    if !el.is_html_element("body") || !parent.is_html_element("html") || !parent.parent(cx).is_some_and(|d| d.is_document()) {
        return false;
    }
    styles.get(cx, parent).is_some_and(|s| !s.clip_x && !s.clip_y)
}

/// Содержащий блок (Blink `LayoutObject::Container`): `fixed` — окно (`None`), `absolute` —
/// ближайший позиционированный предок, иначе родитель.
fn container<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, styles: &mut ClipStyles) -> Option<Gc<'s, Node>> {
    match styles.get(cx, el).map_or(Position::Other, |s| s.position) {
        Position::Fixed => None,
        Position::Absolute => {
            let mut cur = parent_element(cx, el);
            while let Some(a) = cur {
                if defines_viewport(cx, a, styles) && a.parent(cx).is_some_and(|p| p.is_document()) {
                    return None;
                }
                if styles.get(cx, a).is_some_and(|s| s.position != Position::Static) {
                    return Some(a);
                }
                cur = parent_element(cx, a);
            }
            None
        }
        _ => parent_element(cx, el),
    }
}

/// Отсечение `rect` контейнерами прокрутки и `overflow` по цепочке содержащих блоков от `from`
/// до `stop` (Blink `MapToVisualRectInAncestorSpace` с `kEdgeInclusive`; поля прокрутки
/// расширяют отсечение контейнеров прокрутки). Возврат: пересекается ли и дошли ли до `stop`.
fn clip_chain<'s>(
    cx: &mut Scope<'s, '_>,
    from: Gc<'s, Node>,
    stop: Option<Gc<'s, Node>>,
    scroll_margin: Option<&[Margin; 4]>,
    rect: &mut R,
    styles: &mut ClipStyles,
) -> (bool, bool) {
    let mut cur = from;
    loop {
        let Some(cb) = container(cx, cur, styles) else { return (true, false) };
        if stop.is_some_and(|s| Gc::ptr_eq(s, cb)) {
            return (true, true);
        }
        if !defines_viewport(cx, cb, styles)
            && let Some(st) = styles.get(cx, cb)
            && (st.clip_x || st.clip_y)
            && let Some(b) = boxes(cx, cb)
        {
            let mut c = b.clip;
            if st.scroller
                && let Some(m) = scroll_margin
            {
                apply_margin(&mut c, m);
            }
            if !clip(rect, c, st.clip_x, st.clip_y) {
                return (false, false);
            }
        }
        cur = cb;
    }
}

/// Окно просмотра окна `w` в его координатах без полос прокрутки и `scrollbar-gutter` (Blink
/// `InitializeRootRect`: `LayoutView::OverflowClipRect` → `ExcludeScrollbars`).
fn viewport_rect<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<R> {
    let v = crate::style::window_layout(cx, w, |l, _| l.content_viewport())?;
    Some(R { x: 0.0, y: 0.0, w: v.width.to_f64(), h: v.height.to_f64() })
}

/// Содержимое кадра элемента `owner` размера `size` в документе окна `w` видно в окне просмотра верхнего
/// кадра (Blink `IntersectionGeometry` с `kForFrameViewportIntersection`). Раскладку самого кадра не читает.
pub(crate) fn frame_in_view<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, w: Gc<'s, Window>, size: (u32, u32)) -> bool {
    let Some(b) = boxes(cx, owner) else { return false };
    let mut rect = R { x: b.content_x, y: b.content_y, w: f64::from(size.0), h: f64::from(size.1) };
    let styles = &mut ClipStyles::default();
    if !clip_chain(cx, owner, None, None, &mut rect, styles).0 {
        return false;
    }
    let (ok, top, ..) = climb_frames(cx, w, &mut rect, None, styles);
    ok && viewport_rect(cx, top).is_some_and(|v| clip(&mut rect, v, true, true)) && rect.w > 0.0 && rect.h > 0.0
}

/// Итог вычисления (Blink `IntersectionGeometry`).
struct Geometry {
    target: R,
    intersection: R,
    root: Option<R>,
    ratio: f32,
    index: usize,
    visible: bool,
}

/// Окно документа узла.
fn node_window<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    let doc = if n.is_document() { Some(n) } else { Node::owner_document(n, cx) };
    doc.and_then(|d| window_of(cx, d))
}

/// Верхнее окно и смещение начала окна `w` в нём; по пути — отсечение `rect` окнами кадров и
/// цепочками элементов-кадров. `None` в первом — пересечения нет.
fn climb_frames<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    rect: &mut R,
    sm: Option<&[Margin; 4]>,
    styles: &mut ClipStyles,
) -> (bool, Gc<'s, Window>, f64, f64) {
    let (mut w, mut ox, mut oy) = (w, 0.0, 0.0);
    let mut ok = true;
    while let Some(parent) = w.parent_window(cx) {
        let Some(frame_el) = w.frames_state(cx).and_then(|f| f.frame_element.get(cx)) else { break };
        if ok {
            match viewport_rect(cx, w) {
                Some(v) => ok = clip(rect, v, true, true),
                None => ok = false,
            }
        }
        let Some(b) = boxes(cx, frame_el) else {
            ok = false;
            w = parent;
            continue;
        };
        rect.translate(b.content_x, b.content_y);
        ox += b.content_x;
        oy += b.content_y;
        if ok {
            ok = clip_chain(cx, frame_el, None, sm, rect, styles).0;
        }
        w = parent;
    }
    (ok, w, ox, oy)
}

impl IntersectionObserver {
    fn root_valid<'s>(&self, cx: &mut Scope<'s, '_>) -> bool {
        self.implicit || self.root.get(cx).is_some()
    }

    /// Blink `IntersectionGeometry` для цели `target`; `report_implicit` — окно цели
    /// одного происхождения с верхним (Blink `kReportImplicitRootBounds`).
    fn geometry<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        target: Gc<'s, Node>,
        report_implicit: bool,
        styles: &mut ClipStyles,
    ) -> Geometry {
        let report = !self.implicit || report_implicit;
        let invalid = Geometry {
            target: R::default(),
            intersection: R::default(),
            root: report.then(R::default),
            ratio: 0.0,
            index: 0,
            visible: false,
        };
        // Blink `GetTargetLayoutObject`: `isConnected` с учётом теней.
        if !crate::shadow::is_connected(cx, target) {
            return invalid;
        }
        let Some(target_rect) = crate::style::element_layout(cx, target, |l, _, scroll, i| {
            l.box_model(scroll, i)?;
            let r = l.bounding_client_rect(scroll, i);
            Some(R { x: px(r.offset.left), y: px(r.offset.top), w: px(r.size.width), h: px(r.size.height) })
        })
        .flatten() else {
            return invalid;
        };
        let Some(win) = node_window(cx, target) else { return invalid };
        let (margin, sm) = if report { (Some(&self.margin), self.scroll_margin.as_ref()) } else { (None, None) };
        let mut rect = target_rect;
        let (root_rect, ok, ox, oy) = match self.root.get(cx) {
            Some(root) if root.is_document() => {
                // Корень — документ: окно его кадра; цель — в этом документе.
                if !node_window(cx, root).is_some_and(|w| Gc::ptr_eq(w, win)) {
                    return invalid;
                }
                let (mut ok, _) = clip_chain(cx, target, None, sm, &mut rect, styles);
                let Some(mut root_rect) = viewport_rect(cx, win) else { return invalid };
                if let Some(m) = margin {
                    apply_margin(&mut root_rect, m);
                }
                let mut c = root_rect;
                if let Some(m) = sm {
                    apply_margin(&mut c, m);
                }
                ok = ok && clip(&mut rect, c, true, true);
                (root_rect, ok, 0.0, 0.0)
            }
            Some(root) => {
                // Явный корень-элемент: в цепочке содержащих блоков цели.
                if !node_window(cx, root).is_some_and(|w| Gc::ptr_eq(w, win)) || Gc::ptr_eq(root, target) {
                    return invalid;
                }
                if !chain_reaches(cx, target, root, styles) {
                    return invalid;
                }
                let (mut ok, _) = clip_chain(cx, target, Some(root), sm, &mut rect, styles);
                let (Some(st), Some(b)) = (styles.get(cx, root), boxes(cx, root)) else { return invalid };
                let mut root_rect = if st.clip_x && st.clip_y { b.clip } else { b.border };
                if let Some(m) = margin {
                    apply_margin(&mut root_rect, m);
                }
                let mut c = root_rect;
                if st.scroller
                    && let Some(m) = sm
                {
                    apply_margin(&mut c, m);
                }
                ok = ok && clip(&mut rect, c, true, true);
                (root_rect, ok, 0.0, 0.0)
            }
            None => {
                // Неявный корень: окно верхнего кадра через кадры-предки.
                let (mut ok, _) = clip_chain(cx, target, None, sm, &mut rect, styles);
                let (climbed, top, ox, oy) = climb_frames(cx, win, &mut rect, sm, styles);
                ok = ok && climbed;
                let Some(mut root_rect) = viewport_rect(cx, top) else { return invalid };
                if let Some(m) = margin {
                    apply_margin(&mut root_rect, m);
                }
                let mut c = root_rect;
                if let Some(m) = sm {
                    apply_margin(&mut c, m);
                }
                ok = ok && clip(&mut rect, c, true, true);
                (root_rect, ok, ox, oy)
            }
        };
        let (intersection, ratio, index) = if ok {
            let mut i = rect;
            i.translate(-ox, -oy);
            let (tw, th) = (target_rect.w as f32, target_rect.h as f32);
            let ratio = if tw == 0.0 || th == 0.0 {
                1.0
            } else {
                ((i.w as f32 * i.h as f32) / (tw * th)).min(1.0)
            };
            let index = self.thresholds.iter().take_while(|t| **t <= ratio).count();
            (i, ratio, index)
        } else {
            (R::default(), 0.0, 0)
        };
        let visible = index > 0 && self.track_visibility && is_visible(cx, target, intersection);
        Geometry { target: target_rect, intersection, root: report.then_some(root_rect), ratio, index, visible }
    }
}

/// Корень `root` в цепочке содержащих блоков цели (без отсечения).
fn chain_reaches<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, root: Gc<'s, Node>, styles: &mut ClipStyles) -> bool {
    let mut cur = target;
    loop {
        let Some(cb) = container(cx, cur, styles) else { return false };
        if Gc::ptr_eq(cb, root) {
            return true;
        }
        cur = cb;
    }
}

/// Видимость цели (Intersection Observer v2; Blink `ComputeVisibilityInfo`), приближение: без
/// эффектов у цели и предков (`opacity` < 1, `transform`, `filter`) и сверху в точке центра
/// пересечения — цель или её потомок.
fn is_visible<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, at: R) -> bool {
    let mut cur = Some(target);
    while let Some(el) = cur {
        if let Some(s) = crate::style::computed_style(cx, el) {
            let opacity = s.value("opacity").and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0);
            let none = |v: Option<String>| v.is_none_or(|v| v == "none");
            if opacity < 1.0 || !none(s.value("transform")) || !none(s.value("filter")) {
                return false;
            }
        }
        cur = parent_element(cx, el);
    }
    let Some(doc) = Node::owner_document(target, cx) else { return false };
    let Some(hits) = crate::style::elements_at_point(cx, doc, at.x + at.w / 2.0, at.y + at.h / 2.0) else { return false };
    let Some(&top) = hits.first() else { return false };
    crate::style::style_element(cx, doc, top).is_some_and(|hit| crate::node::is_inclusive_ancestor(cx, target, hit))
}

// ---------- наблюдения, записи, доставка ----------

impl IntersectionObservation {
    /// Blink `IntersectionObservation::ComputeIntersection` (флаги кадров `state` →
    /// `needs_update_`, `ShouldCompute`, задержка, запись при смене индекса порога или видимости).
    fn compute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        report_implicit: bool,
        now: Duration,
        state: &FrameState,
        styles: &mut ClipStyles,
    ) {
        let (Some(io), Some(target)) = (this.observer.get(cx), this.target.get(cx)) else { return };
        if !io.root_valid(cx) {
            return;
        }
        let changed = this.seen.with(cx, |seen| {
            let changed = seen.as_ref() != Some(state);
            if changed {
                *seen = Some(state.clone());
            }
            changed
        });
        if changed {
            this.needs_update.set(cx, true);
        }
        if !this.needs_update.get(cx) {
            return;
        }
        if let Some(last) = this.last_run.get(cx)
            && i128::from(io.delay_us) > now.saturating_sub(last).as_micros() as i128
        {
            event_loop::request_frame(cx);
            return;
        }
        this.last_run.set(cx, Some(now));
        this.needs_update.set(cx, false);
        COMPUTED.with(|n| n.set(n.get() + 1));
        let g = io.geometry(cx, target, report_implicit, styles);
        if this.last_index.get(cx) == Some(g.index) && this.last_visible.get(cx) == g.visible {
            return;
        }
        let time = match io.window.get(cx) {
            Some(w) => {
                let origin = w.time_origin(cx);
                crate::performance::now_since(cx, origin)
            }
            None => 0.0,
        };
        let e = Gc::new(
            cx,
            IntersectionObserverEntry {
                wrapper: WrapperSlot::new(),
                target: Member::empty(),
                time,
                root_bounds: g.root.map(R::to_f32),
                bounding: g.target.to_f32(),
                intersection: g.intersection.to_f32(),
                ratio: g.ratio,
                intersecting: g.index > 0,
                visible: g.visible,
            },
        );
        e.target.set(cx, Some(target));
        this.records.push(cx, e);
        report_updates(cx, io, this);
        this.last_index.set(cx, Some(g.index));
        this.last_visible.set(cx, g.visible);
    }

    /// Blink `IntersectionObservation::Disconnect`.
    fn disconnect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if let Some(t) = this.target.get(cx)
            && let Some(data) = rendering::element_observers_opt(cx, t)
        {
            remove_from(cx, &data.intersection, this);
        }
        clear_vec(cx, &this.records);
        this.observer.set(cx, None);
    }
}

fn remove_from<'s>(cx: &mut Scope<'s, '_>, v: &MemberVec<IntersectionObservation>, o: Gc<'s, IntersectionObservation>) -> bool {
    let mut i = 0;
    while let Some(x) = v.get(cx, i) {
        if Gc::ptr_eq(x, o) {
            v.remove(cx, i);
            return true;
        }
        i += 1;
    }
    false
}

/// Цель `el` перешла в другой документ: наблюдатели с неявным корнем — в контроллер окна её
/// нового документа (Blink `ElementIntersectionObserverData::TrackWithController`).
pub(crate) fn adopted<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, data: Gc<'s, rendering::ElementObservers>) {
    let Some(w) = node_window(cx, el) else { return };
    let mut i = 0;
    while let Some(o) = data.intersection.get(cx, i) {
        if let Some(io) = o.observer.get(cx)
            && io.root.get(cx).is_none()
        {
            let a = rendering::frames_of(cx, w);
            track(cx, &a.io_implicit, io);
        }
        i += 1;
    }
}

fn clear_vec<T: Trace + 'static>(cx: &mut Scope<'_, '_>, v: &MemberVec<T>) {
    while let Some(last) = v.len(cx).checked_sub(1) {
        v.remove(cx, last);
    }
}

/// Blink `IntersectionObserver::ReportUpdates`: первая запись — наблюдатель встаёт к доставке
/// в своём окне и задача доставки ставится в очередь этого окна. Мир наблюдателя здесь не важен:
/// обход отрисовки идёт в контексте вершины, а в свой мир входит [`deliver`].
fn report_updates<'s>(cx: &mut Scope<'s, '_>, io: Gc<'s, IntersectionObserver>, o: Gc<'s, IntersectionObservation>) {
    let needs_scheduling = io.active.is_empty(cx);
    let mut i = 0;
    let mut present = false;
    while let Some(x) = io.active.get(cx, i) {
        present |= Gc::ptr_eq(x, o);
        i += 1;
    }
    if !present {
        io.active.push(cx, o);
    }
    if !needs_scheduling || io.native.is_some() {
        return;
    }
    let Some(w) = io.window.get(cx) else { return };
    if w.is_closed(cx) {
        return;
    }
    let a = rendering::frames_of(cx, w);
    let mut i = 0;
    let mut queued = false;
    while let Some(x) = a.io_pending.get(cx, i) {
        queued |= Gc::ptr_eq(x, io);
        i += 1;
    }
    if !queued {
        a.io_pending.push(cx, io);
    }
    untra_js::with_main_world_of(cx, w, |cx| {
        event_loop::post_task(cx, event_loop::TaskSource::DomManipulation, |cx| {
            deliver_pending(cx);
            Ok(())
        });
    });
}

/// Blink `IntersectionObserverController::DeliverNotifications` окна текущего контекста.
fn deliver_pending<'s>(cx: &mut Scope<'s, '_>) {
    let Some(w) = current_window(cx) else { return };
    let Some(a) = w.animation_frames(cx) else { return };
    let bag = Gc::new(cx, PendingBag { v: MemberVec::new() });
    while let Some(io) = a.io_pending.get(cx, 0) {
        a.io_pending.remove(cx, 0);
        bag.v.push(cx, io);
    }
    let mut i = 0;
    while let Some(io) = bag.v.get(cx, i) {
        i += 1;
        deliver(cx, io);
    }
}

#[derive(Trace)]
struct PendingBag {
    v: MemberVec<IntersectionObserver>,
}

/// Записи наблюдателя на время доставки.
#[derive(Trace)]
pub(crate) struct EntryBag {
    v: MemberVec<IntersectionObserverEntry>,
}

impl EntryBag {
    /// Цель и `isIntersecting` записи `i`.
    pub(crate) fn entry<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<(Gc<'s, Node>, bool)> {
        let e = self.v.get(cx, i)?;
        Some((e.target.get(cx)?, e.intersecting))
    }

    pub(crate) fn len(&self, cx: &mut Scope<'_, '_>) -> usize {
        self.v.len(cx)
    }
}

/// Наблюдения на время обхода.
#[derive(Trace)]
struct ObservationBag {
    v: MemberVec<IntersectionObservation>,
}

impl IntersectionObserver {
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

    /// Записи всех наблюдений по порядку (Blink `TakeRecords` по `observations_`).
    fn take_records<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, EntryBag> {
        let bag = Gc::new(cx, EntryBag { v: MemberVec::new() });
        let list = self.live_observations(cx);
        for k in 0..list.v.len(cx) {
            let Some(o) = list.v.get(cx, k) else { continue };
            while let Some(e) = o.records.get(cx, 0) {
                o.records.remove(cx, 0);
                bag.v.push(cx, e);
            }
        }
        clear_vec(cx, &self.active);
        bag
    }

    fn remove_observation<'s>(&self, cx: &mut Scope<'s, '_>, o: Gc<'s, IntersectionObservation>) {
        let mut i = 0;
        while let Some(s) = self.observations.get(cx, i) {
            if s.o.get(cx).is_some_and(|x| Gc::ptr_eq(x, o)) {
                self.observations.remove(cx, i);
                break;
            }
            i += 1;
        }
        remove_from(cx, &self.active, o);
    }
}

/// Blink `IntersectionObserver::Deliver`: массив, вызов и сообщение об ошибке — в контексте функции
/// (`V8IntersectionObserverCallback::InvokeAndReportException`); снятому контексту вызова нет.
fn deliver<'s>(cx: &mut Scope<'s, '_>, io: Gc<'s, IntersectionObserver>) {
    if io.active.is_empty(cx) {
        return;
    }
    let bag = io.take_records(cx);
    if bag.v.is_empty(cx) {
        return;
    }
    let Some(f) = io.callback.get(cx).and_then(JsValue::as_function) else { return };
    let realm: JsObject<'s> = f.into();
    let mut items: Vec<JsValue<'s>> = Vec::new();
    let mut i = 0;
    while let Some(e) = bag.v.get(cx, i) {
        items.push(untra_js::to_js_in(cx, e, realm).into());
        i += 1;
    }
    let this: JsValue<'s> = untra_js::to_js_in(cx, io, realm).into();
    untra_js::with_context_of(cx, realm, |cx| {
        let arr = JsObject::array(cx, &items);
        if let Err(c) = f.call_caught(cx, this, &[arr.into(), this]) {
            event_loop::report_caught(cx, c);
        }
    });
}

/// Живые наблюдатели списка `list` в сумку `out` (мёртвые ячейки уходят).
fn live_observers<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ObserverSlot>, out: Gc<'s, PendingBag>) {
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
}

/// Живые наблюдатели списка `list` по порядку.
fn observers_in<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ObserverSlot>) -> Gc<'s, PendingBag> {
    let out = Gc::new(cx, PendingBag { v: MemberVec::new() });
    live_observers(cx, list, out);
    out
}

fn track<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<ObserverSlot>, io: Gc<'s, IntersectionObserver>) {
    let mut i = 0;
    while let Some(s) = list.get(cx, i) {
        if s.o.get(cx).is_some_and(|x| Gc::ptr_eq(x, io)) {
            return;
        }
        i += 1;
    }
    let slot = Gc::new(cx, ObserverSlot { o: WeakMember::empty() });
    slot.o.set(cx, Some(io));
    list.push(cx, slot);
}

/// Прокрутка документа окна `w` после его раскладки ([`FrameScroll`]); без раскладки — пусто.
fn frame_scroll<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> FrameScroll {
    // Раскладка — до чтения числа элементов: она пересобирает их список.
    if crate::style::window_layout(cx, w, |_, _| ()).is_none() {
        return FrameScroll::default();
    }
    let doc = w.document(cx);
    let n = doc.rare(cx).map_or(0, |r| r.style_elements.len(cx));
    let n = u32::try_from(n).unwrap_or(u32::MAX);
    crate::style::window_tree(cx, w, |l, tree, scroll| {
        let containers = (0..n)
            .filter(|&i| l.is_scroll_container(i))
            .map(|i| (i, l.scroll_offset(tree, scroll, i)))
            .filter(|&(_, o)| o != ScrollOffset::default())
            .collect();
        FrameScroll { window: l.window_scroll(scroll), containers }
    })
    .unwrap_or_default()
}

/// Прокрутка кадра `w` и его предков (неявный корень).
fn frame_chain<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, WindowBag>, scrolls: &[Arc<FrameScroll>], w: Gc<'s, Window>) -> Vec<Arc<FrameScroll>> {
    let mut out = Vec::new();
    let mut cur = Some(w);
    while let Some(c) = cur {
        let at = (0..docs.v.len(cx)).find(|&i| docs.v.get(cx, i).is_some_and(|d| Gc::ptr_eq(d, c)));
        out.push(at.and_then(|i| scrolls.get(i).cloned()).unwrap_or_default());
        cur = c.parent_window(cx);
    }
    out
}

/// Наблюдатели пересечений есть в документе окна `w` или вложенных в него кадров из `docs`.
fn observed_below<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, WindowBag>, w: Gc<'s, Window>) -> bool {
    (0..docs.v.len(cx)).any(|i| {
        let mut cur = docs.v.get(cx, i).filter(|d| {
            d.animation_frames(cx).is_some_and(|a| !a.io_explicit.is_empty(cx) || !a.io_implicit.is_empty(cx))
        });
        while let Some(d) = cur {
            if Gc::ptr_eq(d, w) {
                return true;
            }
            cur = d.parent_window(cx);
        }
        false
    })
}

/// Шаг «update the rendering» для пересечений (HTML «run the update intersection observations
/// steps», Blink `LocalFrameView::UpdateViewportIntersectionsForSubtree` →
/// `IntersectionObserverController::ComputeIntersections`): по документам кадра — наблюдатели с
/// явным корнем в документе, затем с неявным для целей документа; время — часы цикла. Как у
/// Blink, раскладка всех кадров — до шага (`UpdateLifecyclePhases`), затем состояние кадров
/// ([`FrameState`]); наблюдение считается, только если оно изменилось или ждёт задержки.
pub(crate) fn run<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, WindowBag>) {
    let count = docs.v.len(cx);
    let now = event_loop::now(cx);
    let top = docs.v.get(cx, 0);
    let mut any = false;
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        any |= !w.is_closed(cx) && w.animation_frames(cx).is_some_and(|a| !a.io_explicit.is_empty(cx) || !a.io_implicit.is_empty(cx));
    }
    if !any {
        deliver_native(cx, docs);
        return;
    }
    // Пропускаемый кадр раскладывается, только если наблюдатели есть в нём или во вложенных (Blink:
    // `ShouldThrottleRendering` при `kRequired`).
    let mut used = vec![true; count];
    for (i, used) in used.iter_mut().enumerate() {
        let w = docs.v.get(cx, i).expect("документ кадра");
        *used = !crate::frame_view::throttled(cx, w) || observed_below(cx, docs, w);
    }
    let mut scrolls = Vec::with_capacity(count);
    for (i, &used) in used.iter().enumerate() {
        let w = docs.v.get(cx, i).expect("документ кадра");
        let s = if w.is_closed(cx) || !used { FrameScroll::default() } else { frame_scroll(cx, w) };
        scrolls.push(Arc::new(s));
    }
    let layouts = crate::style::layout_count_for_testing();
    let required = REQUIRED.with(Cell::get);
    let mut styles = ClipStyles::default();
    for i in 0..count {
        let w = docs.v.get(cx, i).expect("документ кадра");
        if w.is_closed(cx) {
            continue;
        }
        let Some(a) = w.animation_frames(cx) else { continue };
        if a.io_explicit.is_empty(cx) && a.io_implicit.is_empty(cx) {
            continue;
        }
        let report_implicit = top.is_none_or(|t| Gc::ptr_eq(t, w) || w.same_origin(cx, &t));
        let explicit = FrameState { layouts, required, frames: vec![scrolls[i].clone()] };
        let implicit = FrameState { layouts, required, frames: frame_chain(cx, docs, &scrolls, w) };
        let list = observers_in(cx, &a.io_explicit);
        for j in 0..list.v.len(cx) {
            let Some(io) = list.v.get(cx, j) else { continue };
            let obs = io.live_observations(cx);
            for k in 0..obs.v.len(cx) {
                let Some(o) = obs.v.get(cx, k) else { continue };
                IntersectionObservation::compute(o, cx, report_implicit, now, &explicit, &mut styles);
            }
        }
        let doc = w.document(cx);
        let list = observers_in(cx, &a.io_implicit);
        for j in 0..list.v.len(cx) {
            let Some(io) = list.v.get(cx, j) else { continue };
            let obs = io.live_observations(cx);
            for k in 0..obs.v.len(cx) {
                let Some(o) = obs.v.get(cx, k) else { continue };
                let mine = o.target.get(cx).and_then(|t| Node::owner_document(t, cx)).is_some_and(|d| Gc::ptr_eq(d, doc));
                if mine {
                    IntersectionObservation::compute(o, cx, report_implicit, now, &implicit, &mut styles);
                }
            }
        }
    }
    deliver_native(cx, docs);
}

/// Blink `LocalFrameView::DeliverSynchronousIntersectionObservations`: внутренние наблюдатели
/// документов кадра с записями — по порядку окон и списков, каждый раз.
fn deliver_native<'s>(cx: &mut Scope<'s, '_>, docs: Gc<'s, WindowBag>) {
    let list = Gc::new(cx, PendingBag { v: MemberVec::new() });
    for i in 0..docs.v.len(cx) {
        let w = docs.v.get(cx, i).expect("документ кадра");
        let Some(a) = w.animation_frames(cx) else { continue };
        live_observers(cx, &a.io_explicit, list);
        live_observers(cx, &a.io_implicit, list);
    }
    let seen = Gc::new(cx, PendingBag { v: MemberVec::new() });
    for j in 0..list.v.len(cx) {
        let Some(io) = list.v.get(cx, j) else { continue };
        let dup = (0..seen.v.len(cx)).any(|k| seen.v.get(cx, k).is_some_and(|x| Gc::ptr_eq(x, io)));
        if io.native.is_some() && !dup {
            seen.v.push(cx, io);
        }
    }
    for j in 0..seen.v.len(cx) {
        let Some(io) = seen.v.get(cx, j) else { continue };
        let Some(cb) = io.native else { continue };
        if io.active.is_empty(cx) {
            continue;
        }
        let bag = io.take_records(cx);
        if bag.len(cx) > 0 {
            cb(cx, io, bag);
        }
    }
}

// ---------- интерфейсы ----------

impl IntersectionObserverMethods<Dom> for IntersectionObserver {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        callback: JsFunction<'s>,
        options: IntersectionObserverInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let delay_us = delay_micros(options.delay);
        if options.track_visibility && delay_us < 100_000 {
            return Err(dom_err(
                "NotSupportedError",
                "To enable the 'trackVisibility' option, you must also use a 'delay' option with a value of at least 100. Visibility is more expensive to compute than the basic intersection; enabling this option may negatively affect your page's performance. Please make sure you *really* need visibility tracking before enabling the 'trackVisibility' option.",
            ));
        }
        let margin = parse_margin(&options.root_margin, "root").map_err(|m| dom_err("SyntaxError", m))?;
        let scroll = parse_margin(&options.scroll_margin, "scroll").map_err(|m| dom_err("SyntaxError", m))?;
        let values = match options.threshold {
            DoubleOrSequenceDouble::Double(v) => vec![v],
            DoubleOrSequenceDouble::SequenceDouble(v) => v,
        };
        let thresholds = parse_thresholds(&values).map_err(Error::Range)?;
        let root = options.root.map(|r| match r {
            DocumentOrElement::Document(n) | DocumentOrElement::Element(n) => n,
        });
        let scroll = normalize(&scroll);
        let io = Gc::new(
            cx,
            IntersectionObserver {
                wrapper: WrapperSlot::new(),
                callback: TracedRef::empty(),
                window: Member::empty(),
                root: WeakMember::empty(),
                implicit: root.is_none(),
                margin: normalize(&margin),
                scroll_margin: (!scroll.iter().all(|m| m.is_zero())).then_some(scroll),
                thresholds,
                delay_us,
                track_visibility: options.track_visibility,
                native: None,
                observations: MemberVec::new(),
                active: MemberVec::new(),
            },
        );
        io.callback.set(cx, Some(callback.into()));
        io.root.set(cx, root);
        let w = current_window(cx);
        io.window.set(cx, w);
        Ok(io)
    }

    fn root<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.root.get(cx)
    }

    fn root_margin<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        stringify_margin(Some(&this.margin))
    }

    fn scroll_margin<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        stringify_margin(this.scroll_margin.as_ref())
    }

    fn thresholds<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<f64> {
        this.thresholds.iter().map(|&t| f64::from(t)).collect()
    }

    fn delay<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        // `TimeDelta::InMilliseconds`: целые мс к нулю; насыщенное значение — граница `int64`.
        match this.delay_us {
            i64::MAX => i64::MAX as f64,
            i64::MIN => i64::MIN as f64,
            us => (us / 1000) as f64,
        }
    }

    fn track_visibility<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.track_visibility
    }

    fn observe<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Fallible<()> {
        if !this.root_valid(cx) {
            return Ok(());
        }
        let data = rendering::element_observers(cx, target);
        let mut i = 0;
        while let Some(o) = data.intersection.get(cx, i) {
            if o.observer.get(cx).is_some_and(|x| Gc::ptr_eq(x, this)) {
                return Ok(());
            }
            i += 1;
        }
        let o = Gc::new(
            cx,
            IntersectionObservation {
                target: WeakMember::empty(),
                observer: Member::empty(),
                records: MemberVec::new(),
                last_index: GcCell::new(None),
                last_visible: GcCell::new(false),
                last_run: GcCell::new(None),
                needs_update: GcCell::new(true),
                seen: GcCell::new(None),
            },
        );
        REQUIRED.with(|n| n.set(n.get().wrapping_add(1)));
        o.target.set(cx, Some(target));
        o.observer.set(cx, Some(this));
        data.intersection.push(cx, o);
        let slot = Gc::new(cx, ObservationSlot { o: WeakMember::empty() });
        slot.o.set(cx, Some(o));
        this.observations.push(cx, slot);
        match this.root.get(cx) {
            Some(root) => {
                if let Some(w) = node_window(cx, root) {
                    let a = rendering::frames_of(cx, w);
                    track(cx, &a.io_explicit, this);
                }
            }
            None => {
                if let Some(w) = node_window(cx, target) {
                    let a = rendering::frames_of(cx, w);
                    track(cx, &a.io_implicit, this);
                }
            }
        }
        rendering::observation_added(cx);
        Ok(())
    }

    fn unobserve<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Fallible<()> {
        let Some(data) = rendering::element_observers_opt(cx, target) else { return Ok(()) };
        let mut i = 0;
        while let Some(o) = data.intersection.get(cx, i) {
            if o.observer.get(cx).is_some_and(|x| Gc::ptr_eq(x, this)) {
                IntersectionObservation::disconnect(o, cx);
                this.remove_observation(cx, o);
                return Ok(());
            }
            i += 1;
        }
        Ok(())
    }

    fn disconnect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        let list = this.live_observations(cx);
        for k in 0..list.v.len(cx) {
            let Some(o) = list.v.get(cx, k) else { continue };
            IntersectionObservation::disconnect(o, cx);
        }
        clear_vec(cx, &this.observations);
        clear_vec(cx, &this.active);
        Ok(())
    }

    fn take_records<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Vec<AnyGc<'s>>> {
        let bag = this.take_records(cx);
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(e) = bag.v.get(cx, i) {
            out.push(AnyGc::from(e));
            i += 1;
        }
        Ok(out)
    }
}

fn rect<'s>(cx: &mut Scope<'s, '_>, r: Rect4) -> Gc<'s, DomRect> {
    DomRect::new(cx, false, r.map(f64::from))
}

impl IntersectionObserverEntryMethods<Dom> for IntersectionObserverEntry {
    fn time<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.time
    }
    fn root_bounds<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, DomRect>> {
        this.root_bounds.map(|r| rect(cx, r))
    }
    fn bounding_client_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomRect> {
        rect(cx, this.bounding)
    }
    fn intersection_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomRect> {
        rect(cx, this.intersection)
    }
    fn is_intersecting<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.intersecting
    }
    fn is_visible<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.visible
    }
    fn intersection_ratio<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(this.ratio)
    }
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.target.get(cx).expect("цель записи")
    }
}

#[cfg(test)]
mod tests {
    use super::{Margin, format_float, normalize, parse_margin, parse_thresholds, stringify_margin};

    #[test]
    fn margins() {
        assert_eq!(parse_margin("", "root"), Ok(vec![]));
        assert_eq!(parse_margin(" 10px  5% ", "root"), Ok(vec![Margin::Fixed(10.0), Margin::Percent(5.0)]));
        assert_eq!(parse_margin("1.9px -1.5px 1in 1PT", "root"), Ok(vec![
            Margin::Fixed(1.0),
            Margin::Fixed(-2.0),
            Margin::Fixed(96.0),
            Margin::Fixed(1.0)
        ]));
        assert_eq!(parse_margin("1px 1px 1px 1px 1px", "root"), Err("Extra text found at the end of rootMargin.".into()));
        assert_eq!(parse_margin("0", "scroll"), Err("scrollMargin must be specified in absolute length units or percent.".into()));
        assert_eq!(parse_margin("1em", "root"), Err("rootMargin must be specified in absolute length units or percent.".into()));
        let m = normalize(&parse_margin("1px 33.3%", "root").expect("поле"));
        assert_eq!(stringify_margin(Some(&m)), "1px 33.3% 1px 33.3%");
        assert_eq!(stringify_margin(None), "0px 0px 0px 0px");
        assert_eq!(stringify_margin(Some(&normalize(&[]))), "0px 0px 0px 0px");
    }

    #[test]
    fn floats() {
        assert_eq!(format_float(12.5), "12.5");
        assert_eq!(format_float(100.0), "100");
        assert_eq!(format_float(1.0 / 3.0), "0.333333");
        assert_eq!(format_float(-0.5), "-0.5");
        assert_eq!(format_float(1234567.0), "1.23457e+06");
    }

    #[test]
    fn thresholds() {
        assert_eq!(parse_thresholds(&[]), Ok(vec![0.0]));
        assert_eq!(parse_thresholds(&[1.0, 0.25, 0.0]), Ok(vec![0.0, 0.25, 1.0]));
        assert!(parse_thresholds(&[1.5]).is_err());
        assert!(parse_thresholds(&[-0.1]).is_err());
    }
}
