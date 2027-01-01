//! Геометрия и описание узла для автоматизации (CDP `DOM.getContentQuads`, `DOM.getBoxModel`,
//! `DOM.scrollIntoViewIfNeeded`, `DOM.describeNode`; Blink `InspectorDOMAgent`,
//! `InspectorHighlight`): нативно по раскладке, код страницы не исполняется. Координаты — окна
//! просмотра документа узла, CSS px; в окно корневого кадра их переводит [`crate::frame_geometry`].

use crate::node::{self, Node, NodeKind};
use crate::style::{self, LayoutNode};
use crate::Window;
use untra_bindings::{ScrollContainer, BooleanOrScrollIntoViewOptions, ScrollLogicalPosition, ScrollResult};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{AnyGc, Error, Fallible, Gc, JsPromise, Root, Scope, Trace, TracedPromise};
use untra_css::{PropertyId, Unit, Value};
use untra_layout::{BoxEdges, Child, Layout, LayoutUnit, PhysicalRect, ScrollAlign, ScrollState, ScrolledArea, TextMeasure};

/// Четырёхугольник: x, y левого верхнего, правого верхнего, правого нижнего, левого нижнего углов.
pub type Quad = [f64; 8];

/// Блочная модель узла (CDP `DOM.BoxModel`).
#[derive(Clone, Debug, PartialEq)]
pub struct NodeBoxModel {
    pub content: Quad,
    pub padding: Quad,
    pub border: Quad,
    pub margin: Quad,
    /// Ширина и высота рамки (`offsetWidth`/`offsetHeight`; у текста — описанный прямоугольник).
    pub width: i32,
    pub height: i32,
}

/// Почему геометрии нет.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryError {
    /// Узел вне дерева документа.
    Detached,
    /// У узла нет бокса (`display: none`, не элемент и не текст, документ без окна).
    NoLayout,
}

/// Описание узла (CDP `DOM.Node` без детей и `frameId`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeDescription {
    pub node_type: u16,
    pub node_name: String,
    /// `localName` элемента, у прочих — пусто.
    pub local_name: String,
    /// `nodeValue`, `null` — пусто.
    pub node_value: String,
    /// Атрибуты элемента подряд: имя, значение.
    pub attributes: Vec<String>,
    pub child_node_count: u32,
    pub connected: bool,
}

fn quad(r: PhysicalRect) -> Quad {
    let (l, t) = (r.offset.left.to_f64(), r.offset.top.to_f64());
    let (rt, b) = (l + r.size.width.to_f64(), t + r.size.height.to_f64());
    [l, t, rt, t, rt, b, l, b]
}

fn connected<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    crate::shadow::is_connected(cx, n)
}

/// Прямоугольники узла в окне: у элемента — рамки (у строчного — по фрагменту), у текста — по
/// строкам.
fn rects(l: &Layout, scroll: &ScrollState, n: LayoutNode) -> Vec<PhysicalRect> {
    match n {
        LayoutNode::Element(i) => l.client_rects(scroll, i),
        LayoutNode::Text(i) => l.text_rects(scroll, i),
    }
}

/// Основа CDP `DOM.getContentQuads` (Blink `InspectorHighlight::GetContentQuads` →
/// `LayoutObject::AbsoluteQuads`) в координатах окна узла: у элемента — рамки бокса (у строчного — по фрагменту в
/// строке), у текстового узла — его текст по строкам. Ошибка — узел вне документа или без
/// бокса (Chrome: «Could not compute content quads.»).
pub(crate) fn content_quads<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Result<Vec<Quad>, GeometryError> {
    if !connected(cx, node) {
        return Err(GeometryError::Detached);
    }
    let r = style::node_layout(cx, node, |l, scroll, n| rects(l, scroll, n)).ok_or(GeometryError::NoLayout)?;
    if r.is_empty() {
        return Err(GeometryError::NoLayout);
    }
    Ok(r.into_iter().map(quad).collect())
}

/// Основа CDP `DOM.getBoxModel` (Blink `InspectorHighlight::GetBoxModel`) в координатах окна узла: поля содержимого, отступа,
/// рамки и внешнего отступа бокса элемента; у текста — описанный прямоугольник строк без полей.
pub(crate) fn box_model<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Result<NodeBoxModel, GeometryError> {
    if !connected(cx, node) {
        return Err(GeometryError::Detached);
    }
    style::node_layout(cx, node, |l, scroll, n| match n {
        LayoutNode::Element(i) => {
            let m = l.box_model(scroll, i)?;
            let b = m.border_box;
            // Сжатие (`grow` ложно) или расширение прямоугольника на ширины сторон.
            let edge = |r: PhysicalRect, e: untra_layout::BoxEdges, grow: bool| {
                let mut o = r;
                if grow {
                    o.offset.left = r.offset.left - e.left;
                    o.offset.top = r.offset.top - e.top;
                    o.size.width = r.size.width + e.left + e.right;
                    o.size.height = r.size.height + e.top + e.bottom;
                } else {
                    o.offset.left = r.offset.left + e.left;
                    o.offset.top = r.offset.top + e.top;
                    o.size.width = r.size.width - e.left - e.right;
                    o.size.height = r.size.height - e.top - e.bottom;
                }
                o
            };
            let padding = edge(b, m.border, false);
            let content = edge(padding, m.padding, false);
            let margin = edge(b, m.margin, true);
            let size = l.offset_size(i);
            Some(NodeBoxModel {
                content: quad(content),
                padding: quad(padding),
                border: quad(b),
                margin: quad(margin),
                width: size.width.round(),
                height: size.height.round(),
            })
        }
        LayoutNode::Text(i) => {
            let r = enclosing(&l.text_rects(scroll, i))?;
            let q = quad(r);
            Some(NodeBoxModel {
                content: q,
                padding: q,
                border: q,
                margin: q,
                width: r.size.width.round(),
                height: r.size.height.round(),
            })
        }
    })
    .flatten()
    .ok_or(GeometryError::NoLayout)
}

/// Описанный целочисленный прямоугольник объединения (`PhysicalRect::EnclosingRect`);
/// пусто — `None`.
fn enclosing(rs: &[PhysicalRect]) -> Option<PhysicalRect> {
    let first = rs.first()?;
    let (mut l, mut t) = (first.offset.left.to_f64(), first.offset.top.to_f64());
    let (mut r, mut b) = (l + first.size.width.to_f64(), t + first.size.height.to_f64());
    for x in &rs[1..] {
        l = l.min(x.offset.left.to_f64());
        t = t.min(x.offset.top.to_f64());
        r = r.max(x.offset.left.to_f64() + x.size.width.to_f64());
        b = b.max(x.offset.top.to_f64() + x.size.height.to_f64());
    }
    let (l, t, r, b) = (l.floor(), t.floor(), r.ceil(), b.ceil());
    let u = untra_layout::LayoutUnit::from_f64;
    Some(PhysicalRect {
        offset: untra_layout::PhysicalOffset { left: u(l), top: u(t) },
        size: untra_layout::PhysicalSize { width: u(r - l), height: u(b - t) },
    })
}

/// Прямоугольник относительно рамки узла (CDP `DOM.Rect` у `scrollIntoViewIfNeeded`), CSS px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Логическое положение `ScrollIntoViewOptions` (`ScrollLogicalPosition` без `auto`: его
/// разрешает вызывающий — `block` → `Start`, `inline` → `Nearest`, Blink `ResolveAutoAlignment`
/// без экспериментального `ScrollIntoViewAlignAuto`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Logical {
    Start,
    Center,
    End,
    Nearest,
}

/// Выравнивания по физическим осям `(x, y)` для логических `inline`/`block` (Blink
/// `ResolveToPhysicalAlignment`, `PhysicalToLogical`): `horizontal` — горизонтальный
/// `writing-mode`; `inline_rev`/`block_rev` — физическое начало оси справа или снизу.
fn physical(inline: Logical, block: Logical, horizontal: bool, inline_rev: bool, block_rev: bool) -> (ScrollAlign, ScrollAlign) {
    let resolve = |pos: Logical, rev: bool| match pos {
        Logical::Center => ScrollAlign::CENTER_ALWAYS,
        Logical::Nearest => ScrollAlign::TO_EDGE_IF_NEEDED,
        Logical::Start if rev => ScrollAlign::END_ALWAYS,
        Logical::Start => ScrollAlign::START_ALWAYS,
        Logical::End if rev => ScrollAlign::START_ALWAYS,
        Logical::End => ScrollAlign::END_ALWAYS,
    };
    if horizontal {
        (resolve(inline, inline_rev), resolve(block, block_rev))
    } else {
        (resolve(block, block_rev), resolve(inline, inline_rev))
    }
}

/// Объект раскладки цели прокрутки: элемент или родитель текста (его стиль).
fn styled<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if node.is_element() { Some(node) } else { crate::flat_tree::parent(cx, node).filter(|p| p.is_element()) }
}

/// Поля `scroll-margin` узла (Blink `ComputedStyle::ScrollMarginStrut` стиля объекта раскладки:
/// у текста — родителя); стиля нет — нули.
fn scroll_margin<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> BoxEdges {
    let Some(s) = styled(cx, node).and_then(|e| style::computed_style(cx, e)) else {
        return BoxEdges::default();
    };
    margin_of(s.style())
}

/// Поля `scroll-margin` вычисленного стиля (длины уже в px).
pub(crate) fn margin_of(s: &untra_style::ComputedStyle) -> BoxEdges {
    let side = |p| match s.get(p) {
        Some(Value::Numeric(n, Unit::Length("px"))) => LayoutUnit::from_f64(*n),
        _ => LayoutUnit::ZERO,
    };
    BoxEdges {
        top: side(PropertyId::ScrollMarginTop),
        right: side(PropertyId::ScrollMarginRight),
        bottom: side(PropertyId::ScrollMarginBottom),
        left: side(PropertyId::ScrollMarginLeft),
    }
}

/// Прокрутка к якорю фрагмента (Blink `ElementFragmentAnchor::Invoke` → `ScrollIntoViewNoVisualUpdate`
/// → `scroll_into_view_util`): как `scrollIntoView()` — `block: start`, `inline: nearest`, с
/// `scroll-margin` цели и прокруткой контейнеров цепочки, затем окна. Возврат — сдвинулась ли
/// какая-нибудь область.
pub(crate) fn scroll_anchor(l: &Layout, scroll: &mut ScrollState, el: u32, margin: BoxEdges) -> bool {
    let Some(r) = enclosing(&l.client_rects(scroll, el)).or_else(|| l.border_box(el).map(|_| l.bounding_client_rect(scroll, el))) else {
        return false;
    };
    let (x, y) = physical(Logical::Nearest, Logical::Start, true, false, false);
    !l.scroll_rect_into_view(scroll, Child::Element(el), r, margin, x, y).is_empty()
}

/// Прокрутка в область видимости узла `node` (элемента или текста): прямоугольник `rect`
/// (`None` — описанный целочисленный прямоугольник узла, Blink
/// `AbsoluteBoundingBoxRectForScrollIntoView`; `Some` — от его левого верхнего угла, CDP) по
/// выравниваниям `x`/`y` через [`Layout::scroll_rect_into_view`] (контейнеры прокрутки цепочки,
/// затем окно) с полями `scroll-margin` узла; `nearest` — только первая область прокрутки узла, сдвинется она или нет
/// ([`Layout::scroll_area`]; `container: "nearest"`, Blink `stop_at`). Затем `scroll`/`scrollend` у
/// прокрученных контейнеров и документа (окно) в следующем кадре. `NoLayout` — бокса нет.
fn reveal_node<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    rect: Option<NodeRect>,
    x: ScrollAlign,
    y: ScrollAlign,
    nearest: bool,
) -> Result<(), GeometryError> {
    let margin = scroll_margin(cx, node);
    reveal_area(cx, node, rect.map_or(Area::Node, Area::Within), margin, x, y, nearest).map(|_| ())
}

/// Что показать ([`reveal_area`]).
#[derive(Clone, Copy)]
enum Area {
    /// Описанный целочисленный прямоугольник узла.
    Node,
    /// Прямоугольник от его левого верхнего угла.
    Within(NodeRect),
    /// Прямоугольник в координатах окна узла.
    Window(PhysicalRect),
}

/// [`reveal_node`] с полями `margin`. Возврат — показанный прямоугольник после прокрутки в
/// координатах окна; `None` — дальше, в документ владельца кадра, прокрутка не идёт: узел внутри
/// `fixed` в окне (Blink `PerformBubblingScrollIntoViewWithResult`,
/// scroll_into_view_util.cc:434-463: `is_fixed_to_frame` с `make_visible_in_visual_viewport`).
fn reveal_area<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    area: Area,
    margin: BoxEdges,
    x: ScrollAlign,
    y: ScrollAlign,
    nearest: bool,
) -> Result<Option<PhysicalRect>, GeometryError> {
    let (done, shown) = style::scroll_layout(cx, node, |l, tree, scroll, n| {
        let bounds = |scroll: &ScrollState| match (enclosing(&rects(l, scroll, n)), n) {
            (Some(r), _) => Some(r),
            // Пустой строчный бокс: рамка без фрагментов.
            (None, LayoutNode::Element(i)) => l.border_box(i).map(|_| l.bounding_client_rect(scroll, i)),
            (None, LayoutNode::Text(_)) => None,
        };
        let before = bounds(scroll)?;
        let mut r = before;
        match area {
            Area::Node => {}
            Area::Within(s) => {
                let u = LayoutUnit::from_f64;
                r.offset.left += u(s.x);
                r.offset.top += u(s.y);
                r.size.width = u(s.width);
                r.size.height = u(s.height);
            }
            Area::Window(w) => r = w,
        }
        let child = match n {
            LayoutNode::Element(i) => Child::Element(i),
            LayoutNode::Text(i) => Child::Text(i),
        };
        if !nearest {
            let moved = l.scroll_rect_into_view(scroll, child, r, margin, x, y);
            let after = bounds(scroll).unwrap_or(before);
            r.offset = r.offset + (after.offset - before.offset);
            let mut cur = child;
            let up = loop {
                match l.scroll_area(cur) {
                    Some(ScrolledArea::Element(i)) => cur = Child::Element(i),
                    Some(ScrolledArea::Window) => break true,
                    None => break false,
                }
            };
            return Some((moved, up.then_some(r)));
        }
        // Первый шаг всплытия не зависит от следующих: полная прокрутка на копии, из неё — только
        // смещение первой области.
        let Some(first) = l.scroll_area(child) else { return Some((Vec::new(), None)) };
        let mut probe = scroll.clone();
        let moved = l.scroll_rect_into_view(&mut probe, child, r, margin, x, y);
        match first {
            ScrolledArea::Element(i) => {
                let o = l.scroll_offset(tree, &probe, i);
                l.set_scroll_offset(tree, scroll, i, Some(f64::from(o.x)), Some(f64::from(o.y)));
            }
            ScrolledArea::Window => {
                let o = l.window_scroll(&probe);
                l.scroll_window(scroll, Some(f64::from(o.x)), Some(f64::from(o.y)));
            }
        }
        Some((moved.into_iter().filter(|a| *a == first).collect(), None))
    })
    .flatten()
    .ok_or(GeometryError::NoLayout)?;
    let doc = Node::owner_document(node, cx);
    for area in done {
        let target = match (area, doc) {
            (ScrolledArea::Element(i), Some(d)) => style::style_element(cx, d, i),
            (ScrolledArea::Window, d) => d,
            _ => None,
        };
        if let Some(t) = target {
            scrolled(cx, t);
        }
    }
    Ok(shown)
}

/// Видимая в окне `w` часть прямоугольника `r`; не видна вовсе — сам `r` (Blink
/// `PaintLayerScrollableArea::ScrollIntoView`: дальше показывается пересечение с областью).
fn visible_part<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, r: PhysicalRect) -> PhysicalRect {
    let Some((vw, vh)) = Window::viewport_size(w, cx) else { return r };
    let u = |v: u32| LayoutUnit::from_int(i32::try_from(v).unwrap_or(i32::MAX));
    let (left, top) = (r.offset.left.max(LayoutUnit::ZERO), r.offset.top.max(LayoutUnit::ZERO));
    let right = (r.offset.left + r.size.width).min(u(vw));
    let bottom = (r.offset.top + r.size.height).min(u(vh));
    if right <= left || bottom <= top {
        return r;
    }
    PhysicalRect {
        offset: untra_layout::PhysicalOffset { left, top },
        size: untra_layout::PhysicalSize { width: right - left, height: bottom - top },
    }
}

/// Показ узла `node` во всех окнах до корневого кадра (Blink `GetScrollParent` и
/// `AdjustRectAndParamsForParentFrame`, scroll_into_view_util.cc:238-301): после прокрутки в своём
/// окне видимая часть прямоугольника показывается от владельца кадра в документе родителя, и так
/// до верхнего уровня. У владельца нет бокса — всплытие кончается.
fn reveal_in_frames<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, rect: Option<NodeRect>, align: ScrollAlign) -> Result<(), GeometryError> {
    let margin = scroll_margin(cx, node);
    let mut shown = reveal_area(cx, node, rect.map_or(Area::Node, Area::Within), margin, align, align, false)?;
    let mut window = Node::owner_document(node, cx).and_then(|d| node::window_of(cx, d));
    while let (Some(r), Some(w)) = (shown, window) {
        let (Some(owner), Some(parent)) = (crate::frame_geometry::owner(cx, w), w.parent_window(cx)) else { break };
        let r = visible_part(cx, w, r);
        let Some(r) = crate::frame_geometry::rect_to_parent(cx, owner, r) else { break };
        shown = reveal_area(cx, owner, Area::Window(r), margin, align, align, false).unwrap_or(None);
        window = Some(parent);
    }
    Ok(())
}

/// CDP `DOM.scrollIntoViewIfNeeded` (Blink `InspectorDOMAgent::scrollIntoViewIfNeeded`): описанный
/// прямоугольник узла (или `rect` от его левого верхнего угла) показывается по `CenterIfNeeded`
/// на обеих осях, мгновенно, с прокруткой контейнеров, окна и окон кадров-предков
/// ([`reveal_in_frames`]); у узла без бокса — его первый ребёнок с боксом.
pub fn scroll_into_view_if_needed<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    rect: Option<NodeRect>,
) -> Result<(), GeometryError> {
    if !connected(cx, node) {
        return Err(GeometryError::Detached);
    }
    let c = ScrollAlign::CENTER_IF_NEEDED;
    match reveal_in_frames(cx, node, rect, c) {
        Err(GeometryError::NoLayout) => {
            let Some(child) = node.first_child(cx) else { return Err(GeometryError::NoLayout) };
            reveal_in_frames(cx, child, rect, c)
        }
        r => r,
    }
}

/// `Element.scrollIntoView(arg)` (Blink `Element::scrollIntoView` → `scrollIntoViewWithOptions`):
/// `true` — `block: "start"`, `false` — `block: "end"`, оба с `inline: "nearest"`; `auto` у
/// `block` — `start`, у `inline` — `nearest`; оси — по `writing-mode`/`direction` цели
/// (`CreateScrollIntoViewParams(options, *GetComputedStyle())`). `behavior: "smooth"` —
/// мгновенно (долг SPEC). Промис `ScrollResult` исполняется задачей и без бокса
/// (`ScrollPromiseResolver`).
pub(crate) fn scroll_into_view<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    arg: BooleanOrScrollIntoViewOptions,
) -> Fallible<JsPromise<'s>> {
    let pos = |p: ScrollLogicalPosition, auto: Logical| match p {
        ScrollLogicalPosition::Start => Logical::Start,
        ScrollLogicalPosition::Center => Logical::Center,
        ScrollLogicalPosition::End => Logical::End,
        ScrollLogicalPosition::Nearest => Logical::Nearest,
        ScrollLogicalPosition::Auto => auto,
    };
    let (inline, block, nearest) = match arg {
        BooleanOrScrollIntoViewOptions::Boolean(top) => {
            (Logical::Nearest, if top { Logical::Start } else { Logical::End }, false)
        }
        BooleanOrScrollIntoViewOptions::ScrollIntoViewOptions(o) => (
            pos(o.inline, Logical::Nearest),
            pos(o.block, Logical::Start),
            o.container == ScrollContainer::Nearest,
        ),
    };
    let s = styled(cx, el).and_then(|e| style::computed_style(cx, e));
    let wm = s.as_ref().and_then(|s| s.value("writing-mode")).unwrap_or_default();
    let rtl = s.as_ref().and_then(|s| s.value("direction")).as_deref() == Some("rtl");
    let horizontal = !(wm.starts_with("vertical") || wm.starts_with("sideways"));
    // Инлайновая ось идёт справа (снизу) при `rtl`, у `sideways-lr` — снизу вверх при `ltr`;
    // блочная — справа налево у `vertical-rl`/`sideways-rl`.
    let inline_rev = if wm == "sideways-lr" { !rtl } else { rtl };
    let block_rev = wm == "vertical-rl" || wm == "sideways-rl";
    let (x, y) = physical(inline, block, horizontal, inline_rev, block_rev);
    // Без бокса или кадра — без прокрутки (`!GetLayoutObject() || !GetPage()`).
    let _ = reveal_node(cx, el, None, x, y, nearest);
    scroll_promise(cx)
}

/// `Element.scrollIntoViewIfNeeded(centerIfNeeded)`: `CenterIfNeeded` или `ToEdgeIfNeeded` на обеих
/// осях; без бокса — без действия.
pub(crate) fn scroll_into_view_if_needed_js<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, center: bool) {
    let a = if center { ScrollAlign::CENTER_IF_NEEDED } else { ScrollAlign::TO_EDGE_IF_NEEDED };
    let _ = reveal_node(cx, el, None, a, a, false);
}

/// Промис `ScrollResult` мгновенной программной прокрутки (Blink `ScrollPromiseResolver`,
/// `ProgrammaticScrollPromise` — stable): активных прокруток нет — `{interrupted: false}` задачей
/// `DOMManipulation`.
pub(crate) fn scroll_promise<'s>(cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let pending = Gc::new(cx, PendingScroll { promise: TracedPromise::empty() });
    pending.promise.set(cx, Some(promise));
    let pending = Root::new(pending);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let promise = pending.get(cx).promise.get(cx).expect("промис");
        let result = ScrollResult { interrupted: false }.to_object(cx);
        promise.resolve(cx, result.into())
    });
    Ok(promise)
}

/// Промис прокрутки до задачи, которая его исполнит.
#[derive(Trace)]
struct PendingScroll {
    promise: TracedPromise,
}

/// `document.scrollingElement` (CSSOM View §6, Blink `Document::scrollingElement` →
/// `ScrollingElementNoLayout`): в стандартном режиме — корень; в quirks — первый `body` корня
/// `html` (Blink `FirstBodyElement`), но `null`, если его бокс — контейнер прокрутки
/// ([`Layout::is_scroll_container`]; без раскладки или бокса — `body`).
pub(crate) fn scrolling_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let root = crate::document::document_element(cx, doc);
    if doc.quirks(cx) != crate::node::Quirks::Full {
        return root;
    }
    let root = root.filter(|r| r.is_html_element("html"))?;
    let mut c = root.first_child(cx);
    let body = loop {
        let n = c?;
        if n.is_html_element("body") {
            break n;
        }
        c = n.next_sibling(cx);
    };
    match style::element_layout(cx, body, |l, _, _, i| l.is_scroll_container(i)) {
        Some(true) => None,
        _ => Some(body),
    }
}

/// Документ области `scope` (документ или теневой корень).
fn scope_document<'s>(cx: &mut Scope<'s, '_>, scope: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if scope.is_document() { Some(scope) } else { Node::owner_document(scope, cx) }
}

/// `elementFromPoint` документа или теневого корня `scope` (Blink `TreeScope::ElementFromPoint`):
/// верхний элемент под точкой окна (CSS px), перенацеленный на `scope` (`ElementForHitTest`,
/// `TreeScope::Retarget`); точка в окне, но не над элементом, — корень документа
/// (`LayoutView::UpdateHitTestResult`); вне окна или без кадра — `None`.
pub(crate) fn element_from_point<'s>(cx: &mut Scope<'s, '_>, scope: Gc<'s, Node>, x: f64, y: f64) -> Option<Gc<'s, Node>> {
    let doc = scope_document(cx, scope)?;
    let hits = style::elements_at_point(cx, doc, x, y)?;
    let el = match hits.first() {
        Some(&i) => style::style_element(cx, doc, i),
        None => crate::document::document_element(cx, doc),
    }?;
    Some(crate::shadow::retarget(cx, el, scope))
}

/// `elementsFromPoint` документа или теневого корня `scope` (Blink `TreeScope::ElementsFromPoint`,
/// `ElementsFromHitTestResult`): элементы под точкой сверху вниз, перенацеленные на `scope`, без
/// повторов подряд; корень документа — последним (добавляется, если его нет в конце); вне окна
/// или без кадра — пусто. Элементы — `AnyGc` (последовательность привязок).
pub(crate) fn elements_from_point<'s>(cx: &mut Scope<'s, '_>, scope: Gc<'s, Node>, x: f64, y: f64) -> Vec<AnyGc<'s>> {
    let Some(doc) = scope_document(cx, scope) else {
        return Vec::new();
    };
    let Some(hits) = style::elements_at_point(cx, doc, x, y) else {
        return Vec::new();
    };
    let mut out: Vec<AnyGc<'s>> = Vec::new();
    let mut last: Option<Gc<'s, Node>> = None;
    for i in hits {
        let Some(el) = style::style_element(cx, doc, i) else { continue };
        let el = crate::shadow::retarget(cx, el, scope);
        if last.is_none_or(|l| !Gc::ptr_eq(l, el)) {
            out.push(AnyGc::from(el));
            last = Some(el);
        }
    }
    if let Some(root) = crate::document::document_element(cx, doc)
        && last.is_none_or(|l| !Gc::ptr_eq(l, root))
    {
        out.push(AnyGc::from(root));
    }
    out
}

/// Прокрутка окна `window` к смещению (`scrollTo` окна, мгновенно; `None` — ось без изменений).
/// Возврат — новое смещение (`scrollX`, `scrollY`); изменилось — `scroll` и `scrollend` у
/// документа в следующем кадре. Без раскладки — `(0, 0)`.
pub fn scroll_window_to<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, x: Option<f64>, y: Option<f64>) -> (i32, i32) {
    let r = style::window_layout(cx, window, |l, scroll| {
        let before = l.window_scroll(scroll);
        l.scroll_window(scroll, x, y);
        let after = l.window_scroll(scroll);
        (after != before, (after.x, after.y))
    });
    let Some((changed, at)) = r else { return (0, 0) };
    if changed {
        let doc = window.document(cx);
        scrolled(cx, doc);
    }
    at
}

impl Window {
    /// Смещение прокрутки окна `this` (`scrollX`, `scrollY`) без исполнения JS — только чтение
    /// ([`style::window_scroll`]: раскладка лишь при прокрутке или якоре фрагмента).
    pub fn scroll_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> (i32, i32) {
        style::window_scroll(cx, this)
    }
}

/// `scrollLeft =`/`scrollTop =` элемента `el` (Blink `Element::setScrollLeft`/`setScrollTop`,
/// мгновенно; `None` — ось без изменений): у элемента прокрутки окна — прокрутка окна, у
/// контейнера прокрутки — его смещение. Изменилось — `scroll` и `scrollend` в следующем кадре
/// (у окна — на документе, у контейнера — на элементе).
pub(crate) fn set_element_scroll<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, x: Option<f64>, y: Option<f64>) {
    scroll_element_by(cx, el, |_| (x, y));
}

/// `Element.scrollBy` (Blink `Element::ScrollFrameBy`/`ScrollLayoutBoxBy`, мгновенно): сдвиг на
/// `x`, `y` CSS px, незаданная или не конечная ось — 0 (`NormalizeNonFiniteScroll`); у элемента
/// прокрутки окна — окно, у контейнера прокрутки — его смещение, иначе без действия.
pub(crate) fn scroll_element_by_delta<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, x: Option<f64>, y: Option<f64>) {
    let d = |v: Option<f64>| v.filter(|v| v.is_finite()).unwrap_or(0.0);
    let (dx, dy) = (d(x), d(y));
    scroll_element_by(cx, el, |o| (Some(f64::from(o.x) + dx), Some(f64::from(o.y) + dy)));
}

/// `window.scrollBy` (Blink `LocalDOMWindow::scrollBy`, мгновенно): сдвиг окна на `x`, `y` CSS px,
/// незаданная или не конечная ось — 0.
pub(crate) fn scroll_window_by<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, x: Option<f64>, y: Option<f64>) {
    let d = |v: Option<f64>| v.filter(|v| v.is_finite()).unwrap_or(0.0);
    let (sx, sy) = style::window_scroll(cx, window);
    scroll_window_to(cx, window, Some(f64::from(sx) + d(x)), Some(f64::from(sy) + d(y)));
}

/// Пользовательская прокрутка элемента на `dx`, `dy` CSS px (Blink `ScrollableArea::
/// UserScroll` при прокрутке колесом); возврат — смещение изменилось.
pub(crate) fn user_scroll<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, dx: f64, dy: f64) -> bool {
    scroll_element_by(cx, el, |o| (Some(f64::from(o.x) + dx), Some(f64::from(o.y) + dy)))
}

/// Новое смещение по текущему (`None` — ось не меняется); при изменении — `scroll` и
/// `scrollend`. Возврат — смещение изменилось.
fn scroll_element_by<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    to: impl FnOnce(untra_layout::ScrollOffset) -> (Option<f64>, Option<f64>),
) -> bool {
    let r = style::element_scroll_layout(cx, el, |l, t, scroll, i| {
        let before = l.scroll_offset(t, scroll, i);
        let (x, y) = to(before);
        l.set_scroll_offset(t, scroll, i, x, y);
        (l.scroll_offset(t, scroll, i) != before, Some(i) == l.scrolling_element(t))
    });
    let Some((true, window)) = r else { return false };
    let target = if window { Node::owner_document(el, cx) } else { Some(el) };
    if let Some(t) = target {
        scrolled(cx, t);
    }
    true
}

/// Blink `ScrollableArea::ScrollOffsetChanged` → `EnqueueScrollEventForNode`, затем
/// `OnScrollFinished` → `scrollend` и метка поддельного движения мыши (scrollable_area.cc:
/// 1186-1211; прокрутка окна: цель — документ, контейнера — элемент). Вернулась к смещению до
/// прижатия, о котором странице ещё не сказано, — без `scroll`
/// (`PaintLayerScrollableArea::EnqueueScrollEventIfNeeded`).
pub(crate) fn scrolled<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) {
    if crate::rendering::scroll_moved(cx, target) {
        crate::rendering::enqueue_scroll_event(cx, target, false);
    }
    crate::rendering::enqueue_scroll_event(cx, target, true);
    crate::user_state::scroll_finished(cx, target);
}

/// CDP `DOM.describeNode` без детей: тип, имена, значение, атрибуты, число детей, подключён ли.
pub fn describe_node<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> NodeDescription {
    let local_name = match n.kind() {
        NodeKind::Element { .. } => n.qual_name().map(|q| q.local.to_string()).unwrap_or_default(),
        _ => String::new(),
    };
    let node_value = <Node as untra_bindings::NodeMethods<crate::Dom>>::node_value(n, cx).unwrap_or_default();
    let attributes = n.with_attrs(cx, |a| {
        a.iter().flat_map(|x| [node::qname(&x.name), x.value.clone()]).collect()
    });
    let mut count = 0u32;
    let mut c = n.first_child(cx);
    while let Some(ch) = c {
        count += 1;
        c = ch.next_sibling(cx);
    }
    NodeDescription {
        node_type: node::node_type(&n),
        node_name: node::node_name(cx, n),
        local_name,
        node_value,
        attributes,
        child_node_count: count,
        connected: connected(cx, n),
    }
}

/// Окно документа узла (у документа — его окно) и окно содержимого элемента-владельца кадра
/// (`iframe`, `frame`); нет — `None`.
pub fn node_windows<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> (Option<Gc<'s, Window>>, Option<Gc<'s, Window>>) {
    let doc = if n.is_document() { Some(n) } else { Node::owner_document(n, cx) };
    let owner = doc.and_then(|d| node::window_of(cx, d));
    let content = if n.is_document() {
        owner
    } else if n.is_html_element("iframe") || n.is_html_element("frame") {
        crate::frames::content_window(cx, n)
    } else {
        None
    };
    (owner, content)
}

/// Прямоугольники боксов элемента в окне (Blink `LayoutObject::AbsoluteQuads` для
/// `Range::GetBorderAndTextQuads`; те же, что у `Element.getClientRects`). Без бокса — пусто.
pub(crate) fn element_rects<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Vec<PhysicalRect> {
    style::node_layout(cx, el, |l, scroll, n| rects(l, scroll, n)).unwrap_or_default()
}

/// Позиция в отрезках текстового узла: номер отрезка и число символов отрезка до неё.
type RunPos = (usize, u32);

fn is_rtl_char(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

/// Позиции границ `start` и `end` (смещения UTF-16 данных узла) в отрезках `runs`. Символы
/// данных сопоставляются по порядку символам текста отрезков (пробельные — пробелу): схлопнутые
/// раскладкой пропускаются. Граница перед сопоставленным символом — перед ним; перед пропущенным —
/// после предыдущего сопоставленного (Blink `OffsetMapping::GetTextContentOffset`), у начала
/// данных — перед следующим. `None` — текст отрезков не сошёлся с данными.
fn run_positions(data: &str, runs: &[&untra_layout::PaintText<'_>], start: u32, end: u32) -> Option<(RunPos, RunPos)> {
    let flat: Vec<(char, RunPos)> = runs
        .iter()
        .enumerate()
        .flat_map(|(r, t)| t.text.chars().enumerate().map(move |(k, c)| (c, (r, k as u32))))
        .collect();
    if flat.iter().any(|(c, _)| is_rtl_char(*c)) {
        return None;
    }
    // Под `text-transform` данные сопоставляются преобразованными: длина может быть другой.
    let dom: Vec<(char, u32)> = match runs.first().and_then(|r| untra_layout::text_transform::kind(r.style)) {
        Some(tt) => {
            let (shown, source) = untra_layout::text_transform::mapped(data, tt, ' ');
            shown.chars().zip(source).collect()
        }
        None => data
            .chars()
            .scan(0u32, |off, c| {
                let at = *off;
                *off += c.len_utf16() as u32;
                Some((c, at))
            })
            .collect(),
    };
    let mut at: Vec<Option<usize>> = Vec::with_capacity(dom.len());
    let mut j = 0;
    for &(c, _) in &dom {
        let same = |a: char, b: char| a == b || (a.is_whitespace() && b == ' ') || a.to_lowercase().eq(b.to_lowercase()) || a.to_uppercase().eq(b.to_uppercase());
        if j < flat.len() && same(c, flat[j].0) {
            at.push(Some(j));
            j += 1;
        } else {
            at.push(None);
        }
    }
    if j != flat.len() {
        return None;
    }
    let after = |j: usize| (flat[j].1.0, flat[j].1.1 + 1);
    let pos = |p: u32| -> Option<RunPos> {
        let i = dom.iter().position(|&(_, o)| o >= p).unwrap_or(dom.len());
        if let Some(Some(j)) = at.get(i) {
            return Some(flat[*j].1);
        }
        if let Some(j) = at[..i].iter().rev().find_map(|a| *a) {
            return Some(after(j));
        }
        at[i..].iter().find_map(|a| *a).map(|j| flat[j].1)
    };
    Some((pos(start)?, pos(end)?))
}

/// Края части строки (`LayoutUnit::FromFloatEncompassRound`): левый — вниз, правый — вверх до 1/64.
/// Конец левее начала (отрицательный `letter-spacing`) — края меняются местами
/// (`FragmentItem::LineLeftAndRightForOffsets`).
fn encompass(start: f32, end: f32) -> (LayoutUnit, LayoutUnit) {
    (LayoutUnit::from_f32_floor(start.min(end)), LayoutUnit::from_f32_ceil(start.max(end)))
}

/// Прямоугольники части `start..end` (смещения UTF-16) текстового узла (Blink
/// `LayoutText::AbsoluteQuadsForRange`): по строкам, у частичной строки — края по позиции символа
/// в шрифте: начало округляется вниз, конец вверх до 1/64 (`FragmentItem::LineLeftAndRightForOffsets`,
/// `LayoutUnit::FromFloatEncompassRound`), поэтому края внутри строки дробные (19.984375 при
/// ширине знака чуть меньше 20). Схлопнутая часть — прямоугольник нулевой ширины в месте границы;
/// такие прямоугольники берутся, только если нет непустых. Правосторонний текст и текст, не
/// сошедшийся с раскладкой, — строки целиком.
pub(crate) fn text_part_rects<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, start: u32, end: u32) -> Vec<PhysicalRect> {
    let data = node.data(cx);
    let len = data.encode_utf16().count() as u32;
    let whole = start == 0 && end >= len;
    if whole && len > 0 {
        return style::node_layout(cx, node, |l, scroll, n| rects(l, scroll, n)).unwrap_or_default();
    }
    let Some(doc) = Node::owner_document(node, cx) else { return Vec::new() };
    let Some(window) = node::window_of(cx, doc) else { return Vec::new() };
    let Some(profile) = window.profile().cloned() else { return Vec::new() };
    let measure = style::text_measure(&profile);
    let fonts = crate::fonts::DocFonts::new(window);
    let text = measure.as_ref().as_ref().map(|g| g.with_selector(&fonts));
    style::scroll_layout(cx, node, |l, tree, scroll, n| {
        let LayoutNode::Text(id) = n else { return Vec::new() };
        let lines = l.text_rects(scroll, id);
        let items = l.paint(tree, scroll);
        let runs: Vec<&untra_layout::PaintText<'_>> = items
            .iter()
            .filter_map(|i| match i {
                untra_layout::PaintItem::Text(t) if t.node == Child::Text(id) => Some(t),
                _ => None,
            })
            .collect();
        let (Some(text), Some((s, e))) = (text.as_ref(), run_positions(&data, &runs, start, end.min(len))) else {
            return lines;
        };
        // Строки — подряд идущие отрезки с одной базовой линией; их столько же, сколько прямоугольников.
        let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
        for (k, r) in runs.iter().enumerate() {
            match groups.last_mut() {
                Some(g) if runs[g.start].baseline == r.baseline => g.end = k + 1,
                _ => groups.push(k..k + 1),
            }
        }
        if groups.len() != lines.len() {
            return lines;
        }
        let end_of = |g: &std::ops::Range<usize>| (g.end - 1, runs[g.end - 1].text.chars().count() as u32);
        // Позиция символа внутри строки от начала её первого отрезка: `float`.
        let local = |g: &std::ops::Range<usize>, p: RunPos| -> f32 {
            let r = runs[p.0];
            let prefix: String = r.text.chars().take(p.1 as usize).collect();
            (r.x - runs[g.start].x).to_f32() + if p.1 == 0 { 0.0 } else { text.text_width(&prefix, r.style) }
        };
        let (mut solid, mut collapsed) = (Vec::new(), Vec::new());
        for (g, line) in groups.iter().zip(&lines) {
            let (gs, ge) = ((g.start, 0), end_of(g));
            if s > ge || e < gs {
                continue;
            }
            let (cs, ce) = (s.max(gs), e.min(ge));
            // Равные края — оба вниз.
            let lo = if cs == gs { 0.0 } else { local(g, cs) };
            let (lo, hi) = if ce <= cs {
                let at = LayoutUnit::from_f32_floor(lo);
                (at, at)
            } else if ce == ge && line.size.width > LayoutUnit::ZERO {
                let (at, end) = (LayoutUnit::from_f32_floor(lo), line.size.width);
                (at.min(end), at.max(end))
            } else if (cs, ce) == (gs, ge) {
                (LayoutUnit::ZERO, line.size.width)
            } else {
                encompass(lo, local(g, ce))
            };
            let width = hi - lo;
            let rect = PhysicalRect {
                offset: untra_layout::PhysicalOffset { left: line.offset.left + lo, top: line.offset.top },
                size: untra_layout::PhysicalSize { width, height: line.size.height },
            };
            if cs >= ce { collapsed.push(rect) } else { solid.push(rect) }
        }
        if solid.is_empty() { collapsed } else { solid }
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_edges_swap_under_negative_spacing() {
        let px = |v: f32| LayoutUnit::from_f32(v);
        assert_eq!(encompass(1.01, 2.01), (px(1.0), px(2.015625)));
        assert_eq!(encompass(-10.0, -57.5), (px(-57.5), px(-10.0)));
    }

    /// Логические `inline`/`block` → физические оси (Blink `ResolveToPhysicalAlignment`).
    #[test]
    fn logical_to_physical_alignment() {
        use Logical::*;
        let (s, e, c, n) =
            (ScrollAlign::START_ALWAYS, ScrollAlign::END_ALWAYS, ScrollAlign::CENTER_ALWAYS, ScrollAlign::TO_EDGE_IF_NEEDED);
        // `horizontal-tb`, `ltr`: inline — x, block — y.
        assert_eq!(physical(Nearest, Start, true, false, false), (n, s));
        // `rtl`: начало инлайновой оси — справа.
        assert_eq!(physical(Start, End, true, true, false), (e, e));
        // `vertical-rl`: блочная ось — x справа налево, инлайновая — y.
        assert_eq!(physical(Center, Start, false, false, true), (e, c));
        assert_eq!(physical(End, End, false, false, false), (e, e));
    }
}
