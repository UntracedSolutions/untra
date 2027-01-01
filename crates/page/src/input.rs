//! Доверенный ввод по ссылкам снимка (ADR 015, ADR 016; SPEC `untra-input` «Интерфейс для
//! `page`/`mcp`»): расписание сырых событий строит `untra_input::Actor`, страница его исполняет —
//! событие с моментом `t_ms` доставляется после прогона цикла событий до этого момента, цепочку
//! DOM-событий (`isTrusted`) и действия по умолчанию даёт `untra-dom`. Видимая часть цели —
//! [`Page::visible_rect`] (четырёхугольники узла, обрезанные окном просмотра); перед решающим событием
//! (нажатием, концом подвода) — проверка попадания: замкнутый контур ADR 016 п. 5. JS страницы
//! вызывающим не исполняется.

use crate::frames::Frames;
use std::rc::Rc;
use std::time::Duration;
use crate::watch::PointerKind;
use crate::{FrameId, Page, Url};
use untra_bindings::{DocumentMethods, ElementMethods, HTMLLabelElementMethods};
use untra_dom::{
    ComputedStyleView, Dom, GeometryError, KeyAction, KeyInput, MouseAction, MouseButton, MouseInput, Node, NodeBoxModel,
    NodeRect, Quad, WheelInput, Window, flat_tree,
};
use untra_js::event_loop::{self, RunLimits, TaskSource};
use untra_js::{Gc, Scope};
use untra_js_core::glue;
use untra_input::{ActionError, Actor, Button, ClickKind, Point, RawKind, Rect, Schedule};

/// Исход действия ввода: клик может запросить навигацию своего окна (её доводит вызывающий) или сменить
/// URL документа (`pushState`, фрагмент). Запрос новой вкладки — не навигация страницы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputOutcome {
    pub navigated: bool,
    pub url: Url,
}

/// Итог прокрутки колесом ([`Page::scroll`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WheelOutcome {
    pub input: InputOutcome,
    /// Сдвинулось хоть что-то: окно или область под указателем.
    pub moved: bool,
    /// Последние тики по каждой запрошенной оси не сдвинули ничего.
    pub end: bool,
}

/// Сколько тиков подряд без сдвига прекращают серию, которая уже сдвигала страницу.
const EDGE_TICKS: u32 = 3;
/// То же для серии, которая ничего не сдвинула и не меняет DOM (страница может обрабатывать колесо сама).
const IDLE_TICKS: u32 = 10;
/// То же, когда колесо под указателем никто не слушает: ждать нечего. Не больше самой короткой очереди щелчков
/// (`Persona::wheel_burst`), чтобы не выдерживать паузу чтения там, где читать дальше нечего.
const DEAF_TICKS: u32 = 2;

/// Сколько раз цель может сдвинуться под указателем, прежде чем действие откажет.
const MAX_REPLANS: usize = 8;
/// Ячеек по стороне в сетке, которой ищется открытая часть перекрытой цели ([`Page::open_part`]).
const OPEN_CELLS: usize = 8;
/// Сколько серий колеса допускается, чтобы довести цель до окна (ADR 016 п. 4).
const MAX_SCROLLS: usize = 16;

/// Края прямоугольника: левый, верхний, правый, нижний.
type Edges = (f64, f64, f64, f64);

/// Цель прокрутки колесом: указатель ставят в `region` (видимая часть прокручиваемого
/// контейнера), содержимое ведут так, чтобы `goal` оказалась в центре `region`; `scroller` —
/// индекс контейнера в цепочке обрезки ([`clip_chain`]), `None` — окно.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Steer {
    region: Rect,
    goal: (f64, f64),
    scroller: Option<usize>,
}

/// Пересечение прямоугольников; пустое — `None`.
fn meet(a: Edges, b: Edges) -> Option<Edges> {
    let r = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (r.2 > r.0 && r.3 > r.1).then_some(r)
}

fn rect_of(r: Edges) -> Rect {
    Rect::new(r.0, r.1, r.2 - r.0, r.3 - r.1)
}

/// Края обрезки `c` в пределах `region`: ось без обрезки (±inf, например `overflow-x: clip` при
/// `overflow-y: visible`) не ограничивает, центр остаётся конечным.
fn finite_in(c: Edges, region: Edges) -> Edges {
    let fin = |v: f64, r: f64| if v.is_finite() { v } else { r };
    (fin(c.0, region.0), fin(c.1, region.1), fin(c.2, region.2), fin(c.3, region.3))
}

/// Куда вести колесо (колесо прокручивает ближайший прокручиваемый предок под указателем: cc
/// `InputHandler::ScrollBegin` → `HitTestScrollNode` → `FindNodeToLatch`). `clips` — обрезка
/// предков снаружи внутрь, `target` — центр цели, `window` — клиентская область окна. Цель,
/// лежащая вне видимой части очередного контейнера, ведётся им самим, а если сам контейнер вне
/// видимой части объемлющего — тем объемлющим к центру контейнера.
fn steer(clips: &[Clip], target: (f64, f64), window: (f64, f64)) -> Steer {
    let mut region = (0.0, 0.0, window.0, window.1);
    let mut owner = None;
    let inside = |r: Edges, p: (f64, f64)| p.0 >= r.0 && p.0 < r.2 && p.1 >= r.1 && p.1 < r.3;
    for (i, clip) in clips.iter().enumerate() {
        let c = finite_in(clip.edges, region);
        match meet(region, c) {
            Some(inner) => {
                if !inside(inner, target) {
                    // Вне по оси, которую контейнер не обрезает, цель вне объемлющей области:
                    // её ведёт объемлющий.
                    let e = clip.edges;
                    let out_x = target.0 < inner.0 || target.0 >= inner.2;
                    let out_y = target.1 < inner.1 || target.1 >= inner.3;
                    let open_x = !(e.0.is_finite() || e.2.is_finite());
                    let open_y = !(e.1.is_finite() || e.3.is_finite());
                    if (out_x && open_x) || (out_y && open_y) {
                        return Steer { region: rect_of(region), goal: target, scroller: owner };
                    }
                    return Steer { region: rect_of(inner), goal: target, scroller: Some(i) };
                }
                region = inner;
                owner = Some(i);
            }
            None => {
                return Steer { region: rect_of(region), goal: ((c.0 + c.2) / 2.0, (c.1 + c.3) / 2.0), scroller: owner };
            }
        }
    }
    Steer { region: rect_of(region), goal: target, scroller: owner }
}

/// Видимая часть контейнера `scroller` (`None` — окно): окно ∩ обрезка его и объемлющих.
fn scroll_region(clips: &[Clip], scroller: Option<usize>, window: (f64, f64)) -> Option<Rect> {
    let mut region = (0.0, 0.0, window.0, window.1);
    if let Some(j) = scroller {
        for c in &clips[..=j] {
            region = meet(region, finite_in(c.edges, region))?;
        }
    }
    Some(rect_of(region))
}

/// Наибольшая из оболочек четырёхугольников, обрезанных окном `w×h`; пересечения шире пикселя
/// нет — `None`.
fn visible_part(quads: &[Quad], w: f64, h: f64) -> Option<Rect> {
    quads
        .iter()
        .filter_map(|q| {
            let (l, t, r, b) = hull(q);
            let (l, t, r, b) = (l.max(0.0), t.max(0.0), r.min(w), b.min(h));
            (r - l >= 1.0 && b - t >= 1.0).then(|| Rect::new(l, t, r - l, b - t))
        })
        .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
}

/// Четырёхугольники, обрезанные обрезкой предков (оболочки ∩ края каждого).
fn clipped(quads: &[Quad], clips: &[Clip]) -> Vec<Quad> {
    let mut out = quads.to_vec();
    for c in clips {
        out = out.iter().filter_map(|q| meet(hull(q), c.edges)).map(|(l, t, r, b)| [l, t, r, t, r, b, l, b]).collect();
    }
    out
}

/// Оболочка четырёхугольника: левый, верхний, правый, нижний края.
fn hull(q: &Quad) -> Edges {
    let xs = [q[0], q[2], q[4], q[6]];
    let ys = [q[1], q[3], q[5], q[7]];
    (
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    )
}

/// Клиентская область окна главного кадра, CSS px: окно без полос прокрутки (Blink
/// `VisibleContentRect(kExcludeScrollbars)`, `PointInFrameContentIfVisible` — там же проверка
/// попадания): `clientWidth`/`clientHeight` элемента, задающего окно (корень, в режиме quirks —
/// `body`). Нет профиля — `None`.
fn client_size<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<(f64, f64)> {
    let (vw, vh) = untra_dom::viewport_size(cx, w)?;
    let doc = w.document(cx);
    let quirks = <Node as DocumentMethods<Dom>>::compat_mode(doc, cx) == "BackCompat";
    let view = if quirks {
        <Node as DocumentMethods<Dom>>::body(doc, cx)
    } else {
        <Node as DocumentMethods<Dom>>::document_element(doc, cx)
    };
    Some(match view {
        Some(e) => (
            f64::from(<Node as ElementMethods<Dom>>::client_width(e, cx)),
            f64::from(<Node as ElementMethods<Dom>>::client_height(e, cx)),
        ),
        None => (f64::from(vw), f64::from(vh)),
    })
}

/// Обрезка предка: элемент (`up` шагов вверх по плоскому дереву от узла цепочки, [`ancestor`]),
/// края его поля отступа (ось без обрезки — ±inf) и оси, которые пользователь прокручивает
/// колесом (`overflow: auto | scroll`; Blink `ScrollableArea::UserInputScrollable`).
struct Clip {
    up: usize,
    edges: Edges,
    scroll: (bool, bool),
}

/// Вынесенный из потока бокс, чей содержащий блок ещё не найден.
#[derive(Clone, Copy, PartialEq)]
enum Escape {
    Absolute,
    Fixed,
}

/// Слова `will-change` (вычисленное значение — список через запятую).
fn will_change(s: &ComputedStyleView) -> Vec<String> {
    s.value("will-change")
        .unwrap_or_default()
        .split(',')
        .map(|w| w.trim().to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Blink `LayoutObject::ComputeIsFixedContainer` по вычисленному стилю (тот же перенос, что
/// `claims` в `untra-layout` positioned.rs): `filter`/`backdrop-filter` (не у корня); у бокса, не
/// строчного, — свойства преобразования (`HasTransformRelatedProperty`: `transform`, `translate`,
/// `rotate`, `scale`, `offset-path`/`offset-position`, `perspective`, `transform-style:
/// preserve-3d`) и, кроме частей таблицы, сдерживание раскладки или отрисовки
/// (`EffectiveContainment`: `contain` с `layout`/`paint`/`strict`/`content`, `content-visibility`
/// не `visible`); то же в `will-change`.
fn fixed_container(s: &ComputedStyleView, root: bool) -> bool {
    let v = |n: &str| s.value(n).unwrap_or_default();
    let set = |n: &str| !matches!(v(n).as_str(), "" | "none");
    let will = will_change(s);
    let wants = |names: &[&str]| will.iter().any(|w| names.contains(&w.as_str()));
    if !root && (set("filter") || set("backdrop-filter") || wants(&["filter", "backdrop-filter"])) {
        return true;
    }
    let display = v("display");
    if display == "inline" {
        return false;
    }
    let transform = ["transform", "translate", "rotate", "scale", "offset-path", "perspective"].into_iter().any(set)
        || !matches!(v("offset-position").as_str(), "" | "auto" | "normal")
        || v("transform-style") == "preserve-3d"
        || wants(&[
            "transform",
            "perspective",
            "transform-style",
            "translate",
            "scale",
            "rotate",
            "offset",
            "offset-path",
            "offset-position",
        ]);
    if transform {
        return true;
    }
    let table_part = matches!(
        display.as_str(),
        "table-row" | "table-row-group" | "table-header-group" | "table-footer-group" | "table-column" | "table-column-group"
    );
    !table_part && (contains_paint_or_layout(s, &["layout", "paint", "strict", "content"]) || wants(&["contain"]))
}

/// `EffectiveContainment` по вычисленному стилю: `contain` со словом из `words` или
/// `content-visibility` не `visible` (сдерживание стиля, раскладки и отрисовки).
fn contains_paint_or_layout(s: &ComputedStyleView, words: &[&str]) -> bool {
    let contain = s.value("contain").unwrap_or_default();
    let hidden = !matches!(s.value("content-visibility").unwrap_or_default().as_str(), "" | "visible");
    hidden || contain.split_ascii_whitespace().any(|k| words.contains(&k))
}

/// Элемент, чей `overflow` уходит к окну (Blink `Document::ViewportDefiningElement`,
/// document.cc:4255): корень, если его `overflow` не `visible` по обеим осям; иначе первый
/// ребёнок-`body` корня `html` (`FirstBodyElement`) с боксом или `display: contents`; иначе
/// корень. Условие Blink «у корня и `body` нет сдерживания» (`ShouldApplyAnyContainment`) не
/// применяется: раскладка его не применяет (`untra-layout` `ViewportPropagation`), а куда уйдёт
/// колесо, решает она — предсказание обязано с ней совпадать (заявка в layout).
fn viewport_defining<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let rs = untra_dom::computed_style(cx, root)?;
    let shown = |s: &ComputedStyleView| s.value("display").is_none_or(|d| d != "none");
    if !shown(&rs) {
        return None;
    }
    let visible = |s: &ComputedStyleView, n: &str| s.value(n).is_none_or(|v| v == "visible");
    if !(visible(&rs, "overflow-x") && visible(&rs, "overflow-y")) || !root.is_html_element("html") {
        return Some(root);
    }
    let mut child = root.first_child(cx);
    let body = loop {
        match child {
            Some(c) if c.is_html_element("body") => break Some(c),
            Some(c) => child = c.next_sibling(cx),
            None => break None,
        }
    };
    let Some(body) = body else { return Some(root) };
    if untra_dom::computed_style(cx, body).filter(|s| shown(s)).is_none() {
        return Some(root);
    }
    Some(body)
}

/// Элемент, чей `overflow` относится к окну, а не к его боксу: корень (его `overflow` всегда у
/// окна или `visible`) и `body`, если он задаёт окно ([`viewport_defining`]); иначе `body` —
/// обычный контейнер.
fn viewport_level<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(root) = flat_tree::parent(cx, el).filter(|p| p.is_element()) else { return true };
    if flat_tree::parent(cx, root).is_some_and(|g| g.is_element()) || !el.is_html_element("body") {
        return false;
    }
    viewport_defining(cx, root).is_some_and(|d| Gc::ptr_eq(d, el))
}

/// Предки узла, которые его содержат (Blink `LayoutObject::Container`): по плоскому дереву
/// (раскладка идёт по нему, `FlatTreeTraversal::Parent`), у вынесенного из потока бокса — от его
/// содержащего блока (`absolute` — позиционированный предок или содержащий блок `fixed`, Blink
/// `ComputeIsAbsoluteContainer`; `fixed` — только [`fixed_container`], иначе окно). Корень и
/// `body`, задающий окно ([`viewport_level`]), не входят: их `overflow` — у окна. Изнутри
/// наружу; предок — числом шагов вверх по плоскому дереву от `node` ([`ancestor`]: узлы в
/// контейнере не держим).
fn containers<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Vec<usize> {
    let mut out = Vec::new();
    let mut escape = None;
    let mut cur = node;
    let mut up = 0;
    while let Some(parent) = flat_tree::parent(cx, cur) {
        up += 1;
        if escape.is_none() && cur.is_element() {
            let pos = untra_dom::computed_style(cx, cur).and_then(|s| s.value("position")).unwrap_or_default();
            escape = match pos.as_str() {
                "fixed" => Some(Escape::Fixed),
                "absolute" => Some(Escape::Absolute),
                _ => None,
            };
        }
        cur = parent;
        if !parent.is_element() {
            continue;
        }
        let Some(style) = untra_dom::computed_style(cx, parent) else { continue };
        if let Some(e) = escape {
            let root = flat_tree::parent(cx, parent).is_none_or(|p| !p.is_element());
            let positioned = style.value("position").is_some_and(|p| p != "static")
                || will_change(&style).iter().any(|w| w == "position");
            if !(fixed_container(&style, root) || (e == Escape::Absolute && positioned)) {
                continue;
            }
            escape = None;
        }
        if !viewport_level(cx, parent) {
            out.push(up);
        }
    }
    out
}

/// Предок `node` на `up` шагов вверх по плоскому дереву.
fn ancestor<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, up: usize) -> Option<Gc<'s, Node>> {
    let mut cur = node;
    for _ in 0..up {
        cur = flat_tree::parent(cx, cur)?;
    }
    Some(cur)
}

/// Обрезка предков узла снаружи внутрь (Blink `PaintLayerScrollableArea` / `OverflowClip`):
/// поле отступа содержащих его контейнеров ([`containers`]) с `overflow` не `visible` по оси
/// обрезки или со сдерживанием отрисовки (`contain: paint`, обрезка по обеим осям без прокрутки).
fn clip_chain<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Vec<Clip> {
    let clips = |v: &str| matches!(v, "hidden" | "clip" | "scroll" | "auto");
    let user = |v: &str| matches!(v, "scroll" | "auto");
    let mut out = Vec::new();
    for up in containers(cx, node) {
        let Some(el) = ancestor(cx, node, up) else { continue };
        let Some(style) = untra_dom::computed_style(cx, el) else { continue };
        let (ox, oy) = (style.value("overflow-x").unwrap_or_default(), style.value("overflow-y").unwrap_or_default());
        let paint = style.value("display").is_some_and(|d| d != "inline")
            && contains_paint_or_layout(&style, &["paint", "strict", "content"]);
        let (cx_axis, cy_axis) = (paint || clips(&ox), paint || clips(&oy));
        if !(cx_axis || cy_axis) {
            continue;
        }
        let Ok(m) = untra_dom::box_model(cx, el) else { continue };
        let (l, t, r, b) = hull(&m.padding);
        let edges = (
            if cx_axis { l } else { f64::NEG_INFINITY },
            if cy_axis { t } else { f64::NEG_INFINITY },
            if cx_axis { r } else { f64::INFINITY },
            if cy_axis { b } else { f64::INFINITY },
        );
        out.push(Clip { up, edges, scroll: (user(&ox), user(&oy)) });
    }
    out.reverse();
    out
}

/// Оси окна, прокручиваемые пользователем: `overflow` окна (Blink
/// `StyleResolver::PropagateStyleToViewport`, style_resolver.cc:3736) — элемента, задающего окно
/// ([`viewport_defining`]), но `body` без бокса (`display: contents`) свой `overflow` не отдаёт
/// (`ShouldStopBodyPropagation`, :3610), тогда — корня; `hidden`/`clip` ось запирают.
fn viewport_scrollable<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> (bool, bool) {
    let root = <Node as DocumentMethods<Dom>>::document_element(doc, cx);
    let source = root.and_then(|r| viewport_defining(cx, r)).map(|e| {
        let boxless = untra_dom::computed_style(cx, e).and_then(|s| s.value("display")).is_some_and(|d| d == "contents");
        if boxless && e.is_html_element("body") { root.unwrap_or(e) } else { e }
    });
    let s = source.and_then(|e| untra_dom::computed_style(cx, e));
    let open = |n: &str| !s.as_ref().and_then(|s| s.value(n)).is_some_and(|v| matches!(v.as_str(), "hidden" | "clip"));
    (open("overflow-x"), open("overflow-y"))
}

/// Blink `HTMLElement::IsInteractiveContent` с переопределениями: `a`/`area` со ссылкой
/// (`IsLink`), `input` кроме `hidden`, `img` с `usemap`, `audio`/`video` с `controls`,
/// `button`, `details`, `embed`, `iframe`, `label`, `select`, `textarea`.
fn interactive_content<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.is_html_element("a") || el.is_html_element("area") {
        return el.attribute(cx, "href").is_some();
    }
    if el.is_html_element("input") {
        return !el.attribute(cx, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
    }
    if el.is_html_element("img") {
        return el.attribute(cx, "usemap").is_some();
    }
    if el.is_html_element("audio") || el.is_html_element("video") {
        return el.attribute(cx, "controls").is_some();
    }
    ["button", "details", "embed", "iframe", "label", "select", "textarea"].iter().any(|t| el.is_html_element(t))
}

/// Самый глубокий элемент под точкой `at` окна `w` (спуск в кадры) и область окна `w`, в которой
/// виден его документ. `None` — вне окна или кадр масштабирован/повёрнут (точку не перевести).
fn press_hit<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, at: (f64, f64)) -> Option<(Gc<'s, Node>, Edges)> {
    let (vw, vh) = client_size(cx, w)?;
    let mut clip = (0.0, 0.0, vw, vh);
    let (mut window, mut origin) = (w, (0.0, 0.0));
    loop {
        let top = untra_dom::hit_test(cx, window, at.0 - origin.0, at.1 - origin.1)?;
        let Some(child) = untra_dom::node_windows(cx, top).1 else { return Some((top, clip)) };
        let m = untra_dom::box_model(cx, top).ok()?;
        let content = hull(&m.content);
        // Без преобразований: рамка на экране того же размера, что в раскладке.
        let border = hull(&m.border);
        if (border.2 - border.0 - f64::from(m.width)).abs() > 1.0 || (border.3 - border.1 - f64::from(m.height)).abs() > 1.0 {
            return None;
        }
        // Рамка и отступ кадра — сам элемент кадра.
        if !((content.0..content.2).contains(&at.0) && (content.1..content.3).contains(&at.1)) {
            return Some((top, clip));
        }
        clip = meet(clip, content)?;
        (window, origin) = (child, (content.0, content.1));
    }
}

/// Нажатие в любую точку элемента значит то же самое. Не так у `html`/`body` (пустое место), холста,
/// карты изображений, кадра без доступного содержимого, редактируемого текста (каретка), ползунка,
/// списка и органов управления медиа.
fn press_shiftable<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> bool {
    let Some(doc) = untra_dom::node_windows(cx, node).0.map(|w| w.document(cx)) else { return false };
    if <Node as DocumentMethods<Dom>>::design_mode(doc, cx) == "on" || node.is_html_element("body") {
        return false;
    }
    if node.parent(cx).is_none_or(|p| p.is_document()) {
        return false;
    }
    let mut cur = Some(node);
    while let Some(el) = cur {
        if el.is_element() {
            if ["canvas", "textarea", "map", "area", "embed", "object", "iframe", "frame"].iter().any(|t| el.is_html_element(t)) {
                return false;
            }
            if el.is_html_element("input")
                && !el.attribute(cx, "type").is_some_and(|t| {
                    ["button", "submit", "reset", "checkbox", "radio", "file", "color"].iter().any(|k| t.eq_ignore_ascii_case(k))
                })
            {
                return false;
            }
            if (el.is_html_element("img") && (el.attribute(cx, "usemap").is_some() || el.attribute(cx, "ismap").is_some()))
                || (el.is_html_element("select") && (el.attribute(cx, "multiple").is_some() || el.attribute(cx, "size").is_some()))
                || ((el.is_html_element("audio") || el.is_html_element("video")) && el.attribute(cx, "controls").is_some())
                || el.attribute(cx, "contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false"))
                || el.attribute(cx, "role").is_some_and(|v| v.eq_ignore_ascii_case("slider"))
            {
                return false;
            }
        }
        cur = flat_tree::parent(cx, el);
    }
    true
}

/// Роли ARIA, чей элемент нажимают целиком, как кнопку.
const PRESS_ROLES: [&str; 10] =
    ["button", "link", "checkbox", "radio", "switch", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "option"];

/// События нажатия мышью: слушатель одного из них делает узел отдельной целью ([`press_boundary`]).
const PRESS_EVENTS: [&str; 8] =
    ["click", "mousedown", "mouseup", "pointerdown", "pointerup", "auxclick", "dblclick", "contextmenu"];

/// Наибольшее удаление точки клиента от центра области, при котором он целился в центр, CSS px
/// (тот же допуск у `cdp`: `HumanInput::shifted_point`).
const PRESS_CENTER_PX: f64 = 1.5;

/// Элемент управления: интерактивное содержимое ([`interactive_content`]) кроме `details` (его раскрытое
/// содержимое — не кнопка), любая `a`, `summary` у `details`, явная роль ([`PRESS_ROLES`]).
fn press_control<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !el.is_element() {
        return false;
    }
    if el.is_html_element("a") || (el.is_html_element("summary") && el.parent(cx).is_some_and(|p| p.is_html_element("details"))) {
        return true;
    }
    (!el.is_html_element("details") && interactive_content(cx, el))
        || el.attribute(cx, "role").is_some_and(|v| {
            v.split_ascii_whitespace().next().is_some_and(|r| PRESS_ROLES.iter().any(|k| r.eq_ignore_ascii_case(k)))
        })
}

/// Элемент управления, до которого поднимается цель вложенного узла: `button`, `a[href]`, роль ровно
/// `button` или `link`. Шире нельзя: клиент, выбравший текст внутри вкладки или подписи, проверяет попадание
/// в сам текст и счёл бы его перекрытым (Playwright `InjectedScript.retarget`, `button-link`; `expectHitTarget`).
fn press_raises<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("button")
        || (el.is_html_element("a") && el.attribute(cx, "href").is_some())
        || (el.is_element() && el.attribute(cx, "role").is_some_and(|v| v == "button" || v == "link"))
}

/// Нажатие на узел значит другое, чем рядом с ним: свой слушатель ([`PRESS_EVENTS`]) у него или у теневого
/// корня, чей он ребёнок (плоское дерево корень пропускает), или свой фокус (`tabindex`).
fn press_boundary<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let listens = |cx: &mut Scope<'s, '_>, n| PRESS_EVENTS.iter().any(|t| untra_dom::node_has_listener(cx, n, t, false));
    if (el.is_element() && el.attribute(cx, "tabindex").is_some()) || listens(cx, el) {
        return true;
    }
    let Some(root) = flat_tree::parent(cx, el).and_then(|h| untra_dom::inspector::shadow_root(cx, h)) else { return false };
    el.parent(cx).is_some_and(|p| Gc::ptr_eq(p, root)) && listens(cx, root)
}

/// `a` — предок `n` в его дереве (без выхода из тени, как `Element.closest`) или сам `n`.
fn tree_ancestor_or_self<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, a) {
            return true;
        }
        cur = c.parent(cx);
    }
    false
}

/// Цель нажатия на `node`: ближайший по плоскому дереву элемент управления, если до него поднимаются
/// ([`press_raises`]) и он в дереве узла, но не выше границы ([`press_boundary`]). Иначе — сам `node`.
fn press_target<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut own = None;
    let mut cur = Some(node);
    while let Some(c) = cur {
        if press_raises(cx, c) {
            return if tree_ancestor_or_self(cx, c, node) { own.unwrap_or(c) } else { node };
        }
        if press_control(cx, c) {
            return node;
        }
        if own.is_none() && press_boundary(cx, c) {
            own = Some(c);
        }
        cur = flat_tree::parent(cx, c);
    }
    node
}

/// `other` — `node` или его предок по плоскому дереву до `target` включительно.
fn press_on_path<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, target: Gc<'s, Node>, other: Gc<'s, Node>) -> bool {
    flat_ancestor_or_self(cx, other, node) && flat_ancestor_or_self(cx, target, other)
}

/// Видимая часть бокса `el` окна `w` в пределах `clip`: четырёхугольник с точкой `at` (строка
/// многострочной ссылки), иначе наибольший.
fn press_box<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>, at: (f64, f64), clip: Edges) -> Option<Rect> {
    let quads = untra_dom::content_quads(cx, el).ok()?;
    let (vw, vh) = client_size(cx, w)?;
    let with_point = quads.iter().find(|q| {
        let (l, t, r, b) = hull(q);
        (l..r).contains(&at.0) && (t..b).contains(&at.1)
    });
    let part = match with_point {
        Some(q) => visible_part(std::slice::from_ref(q), vw, vh),
        None => visible_part(&quads, vw, vh),
    }?;
    meet((part.x, part.y, part.x + part.w, part.y + part.h), clip).map(rect_of)
}

/// Область сдвига для точки `at` на `node`: бокс самого внешнего элемента от `node` до цели `target`,
/// в чей центр попадает точка (клиент целился в него: в кнопку, а не в её иконку, или наоборот); ни в чей —
/// бокс `node`.
fn press_part<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    (node, target): (Gc<'s, Node>, Gc<'s, Node>),
    at: (f64, f64),
    clip: Edges,
) -> Option<Rect> {
    let own = press_box(cx, w, node, at, clip);
    let mut best = own;
    let mut cur = node;
    while !Gc::ptr_eq(cur, target) {
        cur = flat_tree::parent(cx, cur)?;
        let centred = |r: &Rect| {
            let c = r.center();
            (at.0 - c.x).abs() <= PRESS_CENTER_PX && (at.1 - c.y).abs() <= PRESS_CENTER_PX
        };
        best = press_box(cx, w, cur, at, clip).filter(centred).or(best);
    }
    best
}

/// Верхний элемент в точке относительно цели.
enum Hit {
    /// Цель, её потомок по плоскому дереву (ретаргет к хозяину тени, Blink `TreeScope::Retarget`)
    /// или подпись, чей элемент управления — цель.
    Clear,
    /// Перекрыта: описание верхнего элемента и рамка закреплённого (`fixed`/`sticky`) предка, если
    /// перекрывший внутри такого.
    Over { what: String, pinned: Option<Edges> },
}

/// Проверка попадания в точке `at` окна верхнего кадра `w`: на каждом уровне от него до документа
/// цели верхним должен быть кадр, в котором она лежит, в её документе — сама цель ([`level_verdict`]).
/// Перекрытие кадра слоем внешнего документа — перекрытие цели. Закреплённый перекрывший — только
/// в верхнем документе: окно кадра колесом цели не доводится.
fn hit_verdict<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, node: Gc<'s, Node>, at: (f64, f64)) -> Hit {
    let (mut window, mut local) = (w, at);
    loop {
        let Some(here) = holder(cx, window, node) else {
            return Hit::Over { what: "target is not in the page".to_string(), pinned: None };
        };
        match level_verdict(cx, window, here, local) {
            Hit::Clear if Gc::ptr_eq(here, node) => return Hit::Clear,
            Hit::Clear => {}
            Hit::Over { what, pinned } => return Hit::Over { what, pinned: pinned.filter(|_| Gc::ptr_eq(window, w)) },
        }
        // Рамка и отступ владельца — он сам (Blink `LayoutEmbeddedContent::NodeAtPoint`).
        let (Some(child), Some(p)) = (untra_dom::node_windows(cx, here).1, untra_dom::inspector::frame_point(cx, here, local)) else {
            return Hit::Over { what: describe(cx, here), pinned: None };
        };
        (window, local) = (child, p);
    }
}

/// Узел документа окна `window`, в котором лежит `node`: он сам или владелец кадра на пути к нему.
fn holder<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, node: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = node;
    loop {
        let own = untra_dom::node_windows(cx, cur).0?;
        if Gc::ptr_eq(own, window) {
            return Some(cur);
        }
        let doc = own.document(cx);
        cur = untra_dom::inspector::parent(cx, doc)?;
    }
}

/// Проверка попадания в точке `at` окна документа цели (Playwright `expectHitTarget`: верхний
/// элемент — цель или её потомок, подъём через хозяев теней; клик по `<label>` активирует его элемент
/// управления — Blink `HTMLLabelElement::DefaultEventHandlerInternal`: ближайшая подпись по пути
/// события, если между ней и точкой нет интерактивного содержимого, `IsInInteractiveContent`).
fn level_verdict<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, node: Gc<'s, Node>, at: (f64, f64)) -> Hit {
    let Some(top) = untra_dom::hit_test(cx, w, at.0, at.1) else {
        return Hit::Over { what: "point is outside the viewport".to_string(), pinned: None };
    };
    let mut label_open = true;
    let mut cur = Some(top);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, node) {
            return Hit::Clear;
        }
        if label_open && c.is_html_element("label") {
            if <Node as HTMLLabelElementMethods<Dom>>::control(c, cx).is_some_and(|ctl| Gc::ptr_eq(ctl, node)) {
                return Hit::Clear;
            }
            label_open = false;
        } else if label_open && c.is_element() && interactive_content(cx, c) {
            label_open = false;
        }
        cur = flat_tree::parent(cx, c);
    }
    let mut pinned = None;
    let mut cur = Some(top);
    while let Some(c) = cur {
        if c.is_element() {
            let pos = untra_dom::computed_style(cx, c).and_then(|s| s.value("position")).unwrap_or_default();
            if pos == "fixed" || pos == "sticky" {
                // Цель внутри того же закреплённого элемента сдвигается вместе с перекрывшим:
                // колесом их не развести.
                if !flat_ancestor_or_self(cx, c, node) {
                    pinned = untra_dom::box_model(cx, c).ok().map(|m| hull(&m.border));
                }
                break;
            }
        }
        cur = flat_tree::parent(cx, c);
    }
    Hit::Over { what: describe(cx, top), pinned }
}

/// `a` — предок `n` по плоскому дереву или сам `n`.
fn flat_ancestor_or_self<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, a) {
            return true;
        }
        cur = flat_tree::parent(cx, c);
    }
    false
}

/// Цель закреплена относительно окна: она или предок — `position: fixed` без содержащего блока
/// среди предков ([`fixed_container`]), т. е. прокрутка окна её не сдвигает (Blink
/// `LayoutObject::Container` для `fixed` — `LayoutView`).
fn viewport_fixed<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> bool {
    // Внутри `fixed`-бокса, чей содержащий блок ещё не найден.
    let mut escaped = false;
    let mut cur = Some(node);
    while let Some(c) = cur {
        let up = flat_tree::parent(cx, c);
        if c.is_element()
            && let Some(s) = untra_dom::computed_style(cx, c)
        {
            if escaped && fixed_container(&s, up.is_none_or(|p| !p.is_element())) {
                escaped = false;
            }
            if s.value("position").as_deref() == Some("fixed") {
                escaped = true;
            }
        }
        cur = up;
    }
    escaped
}

/// Причина, по которой цель не видна при любой прокрутке (Playwright `isElementVisible`:
/// `checkVisibility` — у предка `content-visibility: hidden`; вычисленная `visibility` не
/// `visible`).
fn invisible<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Option<String> {
    let mut el = Some(node);
    while let Some(e) = el.filter(|e| !e.is_element()) {
        el = flat_tree::parent(cx, e);
    }
    let el = el?;
    let vis = untra_dom::computed_style(cx, el).and_then(|s| s.value("visibility")).unwrap_or_default();
    if !vis.is_empty() && vis != "visible" {
        return Some(format!("visibility: {vis}"));
    }
    let mut cur = flat_tree::parent(cx, el);
    while let Some(a) = cur {
        if a.is_element()
            && untra_dom::computed_style(cx, a).and_then(|s| s.value("content-visibility")).as_deref() == Some("hidden")
        {
            return Some(format!("content-visibility: hidden on {}", describe(cx, a)));
        }
        cur = flat_tree::parent(cx, a);
    }
    None
}

/// Контейнер `el` забирает колесо по оси (`horizontal`) в сторону `sign` (cc
/// `InputHandler::FindNodeToLatch` / `untra_dom::dispatch_wheel`): он контейнер прокрутки и либо
/// сдвинется (ось прокручивается пользователем и смещение не у края), либо `overscroll-behavior`
/// по оси не пускает сдвиг дальше (`CanPropagate`).
fn captures<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, horizontal: bool, sign: f64) -> bool {
    let Some(s) = untra_dom::computed_style(cx, el) else { return false };
    let v = |n: &str| s.value(n).unwrap_or_default();
    let container = |o: &str| matches!(o, "hidden" | "scroll" | "auto");
    let (ox, oy) = (v("overflow-x"), v("overflow-y"));
    if !(container(&ox) || container(&oy)) {
        return false;
    }
    let (axis, behavior) = if horizontal { (ox, v("overscroll-behavior-x")) } else { (oy, v("overscroll-behavior-y")) };
    if matches!(axis.as_str(), "auto" | "scroll") {
        let (pos, client, size) = if horizontal {
            (
                <Node as ElementMethods<Dom>>::scroll_left(el, cx),
                f64::from(<Node as ElementMethods<Dom>>::client_width(el, cx)),
                f64::from(<Node as ElementMethods<Dom>>::scroll_width(el, cx)),
            )
        } else {
            (
                <Node as ElementMethods<Dom>>::scroll_top(el, cx),
                f64::from(<Node as ElementMethods<Dom>>::client_height(el, cx)),
                f64::from(<Node as ElementMethods<Dom>>::scroll_height(el, cx)),
            )
        };
        // Смещение от начала: справа налево `scrollLeft` от 0 уходит в минус.
        let rtl = horizontal && v("direction") == "rtl";
        let from_start = if rtl { -pos } else { pos };
        let forward = if rtl { sign < 0.0 } else { sign > 0.0 };
        let room = (size - client).max(0.0);
        let moves = if forward { from_start + 0.5 < room } else { from_start > 0.0 };
        if moves {
            return true;
        }
    }
    !matches!(behavior.as_str(), "" | "auto" | "chain")
}

/// Колесо в точке `p` достанется контейнеру `intended` (`None` — окну): верхний элемент в
/// точке, затем его содержащие контейнеры ([`containers`]) до `intended`, и ни один посторонний
/// по пути колесо не забирает.
fn wheel_reaches<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    p: Point,
    intended: Option<Gc<'s, Node>>,
    horizontal: bool,
    sign: f64,
) -> bool {
    let Some(top) = untra_dom::hit_test(cx, w, p.x, p.y) else { return false };
    let mut chain = if top.is_element() && !viewport_level(cx, top) { vec![0] } else { Vec::new() };
    chain.extend(containers(cx, top));
    for up in chain {
        let Some(el) = ancestor(cx, top, up) else { continue };
        if intended.is_some_and(|i| Gc::ptr_eq(i, el)) {
            return true;
        }
        if captures(cx, el, horizontal, sign) {
            return false;
        }
    }
    intended.is_none()
}

/// Точка колеса в `region`: указатель, если он там, иначе центр, затем узлы сетки 3×3 по
/// четвертям — первая, где колесо достаётся `intended` ([`wheel_reaches`]); такой нет — первая
/// по порядку.
fn wheel_point<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, Window>,
    region: Rect,
    intended: Option<Gc<'s, Node>>,
    horizontal: bool,
    sign: f64,
    pointer: Point,
) -> Point {
    let mut cands = Vec::new();
    if region.contains(pointer) {
        cands.push(pointer);
    }
    for (fx, fy) in [
        (0.5, 0.5),
        (0.25, 0.25),
        (0.75, 0.25),
        (0.25, 0.75),
        (0.75, 0.75),
        (0.5, 0.25),
        (0.5, 0.75),
        (0.25, 0.5),
        (0.75, 0.5),
    ] {
        cands.push(Point::new((region.x + region.w * fx).floor(), (region.y + region.h * fy).floor()));
    }
    let first = cands[0];
    cands.into_iter().find(|p| wheel_reaches(cx, w, *p, intended, horizontal, sign)).unwrap_or(first)
}

/// Шаг доводки цели до окна ([`Page::reveal`]).
enum Step {
    /// Видимая часть цели: в её середине верхний элемент — цель ([`Hit::Clear`]) или перекрывший,
    /// которого колесом не убрать (дальше решает проверка попадания контура).
    Ready(Rect),
    /// Серия колеса в точке `at` на `delta` px по оси; `center` — центр цели до серии; `pinned` —
    /// видимая часть цели, перекрытая закреплённым элементом (серия уводит её из-под него).
    Wheel { at: Point, delta: f64, horizontal: bool, center: (f64, f64), pinned: Option<Rect> },
    /// Довести нельзя: ошибка без событий.
    Fail(String),
}

/// Внутренний контейнер прокрутки по оси, начиная с `from` (`None` — окно, затем контейнеры
/// снаружи внутрь), и его видимая часть.
fn scroller_on_axis(
    clips: &[Clip],
    from: Option<usize>,
    window_open: (bool, bool),
    window: (f64, f64),
    horizontal: bool,
) -> Option<(Option<usize>, Rect)> {
    let open = |s: (bool, bool)| if horizontal { s.0 } else { s.1 };
    if from.is_none() && open(window_open) {
        return Some((None, rect_of((0.0, 0.0, window.0, window.1))));
    }
    let start = from.unwrap_or(0);
    (start..clips.len())
        .filter(|&j| open(clips[j].scroll))
        .find_map(|j| scroll_region(clips, Some(j), window).map(|r| (Some(j), r)))
}

/// Исход исполнения расписания под замкнутым контуром.
#[derive(Debug, PartialEq)]
enum Run {
    Done,
    /// Цель сдвинулась так, что решающая точка вне её: новая видимая часть.
    Moved(Rect),
    /// Цель пропала из окна или из документа.
    Lost(String),
    /// В решающей точке верхний элемент — не цель ([`Hit::Over`]): чем перекрыта. Нажатие не
    /// доставлено; у наведения последнее движение исполнено.
    Occluded(String),
}

/// Наибольший по площади прямоугольник из ячеек сетки с узлами `xs` × `ys`, все узлы которого
/// открыты (`clear` — по строкам).
fn largest_open(xs: &[f64], ys: &[f64], clear: &[bool]) -> Option<Rect> {
    let mut best: Option<Rect> = None;
    for top in 0..ys.len() {
        for left in 0..xs.len() {
            let mut right = xs.len();
            for bottom in top..ys.len() {
                let row = &clear[bottom * xs.len()..][..xs.len()];
                right = (left..right).find(|&x| !row[x]).unwrap_or(right);
                if right < left + 2 {
                    break;
                }
                let part = rect_of((xs[left], ys[top], xs[right - 1], ys[bottom]));
                if part.w >= 1.0 && part.h >= 1.0 && best.is_none_or(|b| part.w * part.h > b.w * b.h) {
                    best = Some(part);
                }
            }
        }
    }
    best
}

/// Цель расписания: узел ссылки, видимая часть при планировании, индекс решающего события и
/// указатель до расписания (план переносит указатель сессии в свой конец).
struct Aim {
    ref_id: u32,
    rect: Rect,
    decisive: usize,
    from: Point,
}

/// Нажатые к текущему событию модификаторы (биты `untra_dom::MOD_*`) и кнопки мыши.
#[derive(Default)]
struct Held {
    mods: u16,
    buttons: u16,
    /// Серия колеса до края; `None` — расписание исполняется целиком.
    edge: Option<Edge>,
}

/// Ход серии колеса: у края человек перестаёт крутить.
struct Edge {
    moved: bool,
    /// Тики подряд без сдвига.
    still: u32,
    /// [`Page::dom_version`] после прошлого тика.
    dom: u64,
}

impl Edge {
    /// Тик колеса: сдвинул ли он что-нибудь, счётчик DOM после него. Возврат — пора остановиться.
    fn tick(&mut self, moved: bool, dom: u64) -> bool {
        let handled = !self.moved && dom != self.dom;
        self.dom = dom;
        self.moved |= moved;
        self.still = if moved || handled { 0 } else { self.still + 1 };
        self.still >= if self.moved { EDGE_TICKS } else { IDLE_TICKS }
    }
}

/// Клавиши сочетания `name`: модификаторы и главная.
fn chord_keys(name: &str) -> Vec<&str> {
    if name.chars().count() == 1 {
        return vec![name];
    }
    let (mods, main) = match name.strip_suffix("++") {
        Some(mods) => (mods, "+"),
        None => name.rsplit_once('+').unwrap_or(("", name)),
    };
    mods.split('+').filter(|m| !m.is_empty()).chain([main]).collect()
}

fn dom_mods(m: u8) -> u16 {
    let mut out = 0;
    for (bit, dom) in [
        (untra_input::MOD_ALT, untra_dom::MOD_ALT),
        (untra_input::MOD_CTRL, untra_dom::MOD_CTRL),
        (untra_input::MOD_META, untra_dom::MOD_META),
        (untra_input::MOD_SHIFT, untra_dom::MOD_SHIFT),
    ] {
        if m & bit != 0 {
            out |= dom;
        }
    }
    out
}

fn dom_button(b: Button) -> MouseButton {
    match b {
        Button::Left => MouseButton::Left,
        Button::Middle => MouseButton::Middle,
        Button::Right => MouseButton::Right,
    }
}

/// Кнопка движения при нажатых `buttons` (Blink `WebMouseEvent::button` при перетаскивании):
/// левая, затем средняя, затем правая; ничего не нажато — `None`.
fn move_button(buttons: u16) -> MouseButton {
    [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
        .into_iter()
        .find(|b| buttons & b.bit() != 0)
        .unwrap_or(MouseButton::None)
}

/// Маска `buttons` сырого движения (1 — левая, 2 — правая, 4 — средняя) в биты `MouseButton`.
fn dom_buttons(mask: u8) -> u16 {
    let mut out = 0;
    for b in [Button::Left, Button::Middle, Button::Right] {
        if mask & untra_input::button_mask(b) != 0 {
            out |= dom_button(b).bit();
        }
    }
    out
}

/// `keyCode` клавиши по физическому коду для раскладки US (Chromium
/// `ui/events/keycodes/keyboard_code_conversion.cc`, `DomCodeToUsLayoutKeyboardCode`):
/// клавиши, которые выдаёт `untra_input` (раскладка US и именованные клавиши). Неизвестный — 0.
fn us_key_code(code: &str) -> u32 {
    if let Some(c) = code.strip_prefix("Key").filter(|c| c.len() == 1) {
        return u32::from(c.as_bytes()[0]);
    }
    if let Some(d) = code.strip_prefix("Digit").filter(|d| d.len() == 1) {
        return u32::from(d.as_bytes()[0]);
    }
    if let Some(d) = code.strip_prefix("Numpad").and_then(|d| d.parse::<u32>().ok()) {
        return 0x60 + d;
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return 0x6F + n;
    }
    match code {
        "Backspace" => 0x08,
        "Tab" => 0x09,
        "Enter" | "NumpadEnter" => 0x0D,
        "ShiftLeft" | "ShiftRight" => 0x10,
        "ControlLeft" | "ControlRight" => 0x11,
        "AltLeft" | "AltRight" => 0x12,
        "Pause" => 0x13,
        "CapsLock" => 0x14,
        "Escape" => 0x1B,
        "Space" => 0x20,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "End" => 0x23,
        "Home" => 0x24,
        "ArrowLeft" => 0x25,
        "ArrowUp" => 0x26,
        "ArrowRight" => 0x27,
        "ArrowDown" => 0x28,
        "Insert" => 0x2D,
        "Delete" => 0x2E,
        "MetaLeft" => 0x5B,
        "MetaRight" => 0x5C,
        "ContextMenu" => 0x5D,
        "NumpadMultiply" => 0x6A,
        "NumpadAdd" => 0x6B,
        "NumpadSubtract" => 0x6D,
        "NumpadDecimal" => 0x6E,
        "NumpadDivide" => 0x6F,
        "NumLock" => 0x90,
        "ScrollLock" => 0x91,
        "Semicolon" => 0xBA,
        "Equal" => 0xBB,
        "Comma" => 0xBC,
        "Minus" => 0xBD,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        "Backquote" => 0xC0,
        "BracketLeft" => 0xDB,
        "Backslash" => 0xDC,
        "BracketRight" => 0xDD,
        "Quote" => 0xDE,
        "IntlBackslash" => 0xE2,
        _ => 0,
    }
}

/// Текст нажатия (`WebKeyboardEvent::text`): символ клавиши или `\r` у Enter; с Ctrl, Alt или
/// Meta текста нет (команда, не ввод).
fn key_text(key: &str, mods: u8) -> String {
    if mods & (untra_input::MOD_CTRL | untra_input::MOD_ALT | untra_input::MOD_META) != 0 {
        return String::new();
    }
    if key == "Enter" {
        return "\r".into();
    }
    let mut cs = key.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) if !c.is_control() => key.into(),
        _ => String::new(),
    }
}

/// Сырое событие клавиши в [`KeyInput`]: `keyDown` при тексте (за ним `keypress`), иначе
/// `rawKeyDown`.
fn key_input(kind: &RawKind) -> Option<KeyInput> {
    let (action, key, code, location, modifiers, repeat, text) = match kind {
        RawKind::KeyDown { key, code, location, modifiers, repeat } => {
            let text = key_text(key, *modifiers);
            let action = if text.is_empty() { KeyAction::RawKeyDown } else { KeyAction::KeyDown };
            (action, key, code, *location, *modifiers, *repeat, text)
        }
        RawKind::KeyUp { key, code, location, modifiers } => {
            (KeyAction::KeyUp, key, code, *location, *modifiers, false, String::new())
        }
        _ => return None,
    };
    Some(KeyInput {
        action,
        key: key.clone(),
        code: code.clone(),
        key_code: us_key_code(code),
        text,
        location: u32::from(location),
        repeat,
        modifiers: dom_mods(modifiers),
        commands: Vec::new(),
    })
}

/// Точка решающего события.
fn point_of(kind: &RawKind) -> Option<(i32, i32)> {
    match *kind {
        RawKind::MouseMove { x, y, .. }
        | RawKind::MouseDown { x, y, .. }
        | RawKind::MouseUp { x, y, .. }
        | RawKind::Wheel { x, y, .. } => Some((x, y)),
        _ => None,
    }
}

impl Page {
    /// Время часов цикла событий страницы.
    fn loop_now(&mut self) -> Duration {
        self.runtime.scope(event_loop::now)
    }

    /// Прогон цикла событий до момента `at` его часов: пустая отложенная задача — метка срока,
    /// затем `run_until_idle` с пределом до неё (часы хоста ждут, `VirtualClock` переходит).
    fn run_until(&mut self, at: Duration) {
        let now = self.loop_now();
        let Some(delay) = at.checked_sub(now).filter(|d| !d.is_zero()) else {
            return;
        };
        self.with_scope(|scope, _| {
            event_loop::post_delayed_task(glue::cx(scope), TaskSource::UserInteraction, delay, move |_| Ok(()));
        });
        self.run_until_idle(RunLimits { max_tasks: usize::MAX, max_time: delay });
    }

    /// Сырое событие расписания в `untra-dom`; `wheel_step` — пикселей на тик колеса. Возврат — колесо сдвинуло страницу.
    fn dispatch_raw(&mut self, kind: &RawKind, held: &mut Held, wheel_step: f64) -> bool {
        match *kind {
            RawKind::MouseMove { x, y, buttons } => {
                held.buttons = dom_buttons(buttons);
                self.dispatch_mouse(&MouseInput {
                    action: MouseAction::Move,
                    x: f64::from(x),
                    y: f64::from(y),
                    button: move_button(held.buttons),
                    buttons: held.buttons,
                    click_count: 0,
                    modifiers: held.mods,
                    force: None,
                });
            }
            RawKind::MouseDown { x, y, button, click_count } | RawKind::MouseUp { x, y, button, click_count } => {
                let down = matches!(kind, RawKind::MouseDown { .. });
                let b = dom_button(button);
                if down {
                    held.buttons |= b.bit();
                } else {
                    held.buttons &= !b.bit();
                }
                self.dispatch_mouse(&MouseInput {
                    action: if down { MouseAction::Down } else { MouseAction::Up },
                    x: f64::from(x),
                    y: f64::from(y),
                    button: b,
                    buttons: held.buttons,
                    click_count: i32::try_from(click_count).unwrap_or(i32::MAX),
                    modifiers: held.mods,
                    force: None,
                });
            }
            RawKind::Wheel { x, y, dx, dy } => {
                // Blink `wheel_ticks_*`: влево и вверх — больше нуля (знак, обратный сдвигу).
                let ticks = |d: f64| if wheel_step > 0.0 { -d / wheel_step } else { 0.0 };
                return self.dispatch_wheel(&WheelInput {
                    x: f64::from(x),
                    y: f64::from(y),
                    delta_x: dx,
                    delta_y: dy,
                    ticks_x: ticks(dx),
                    ticks_y: ticks(dy),
                    modifiers: held.mods,
                    buttons: held.buttons,
                });
            }
            RawKind::KeyDown { .. } | RawKind::KeyUp { .. } => {
                if let Some(k) = key_input(kind) {
                    held.mods = k.modifiers;
                    self.dispatch_key(&k);
                }
            }
        }
        false
    }

    /// Исполняет расписание `s` от текущего момента часов цикла. С целью `aim` — замкнутый
    /// контур (ADR 016 п. 5): до решающего события каждое событие предваряет замер цели; сдвиг,
    /// уводящий решающую точку из цели, — `Run::Moved`. Перед решающим событием и перед каждым
    /// следующим нажатием — ещё и проверка попадания ([`Self::check_aim`]): нажатие, которое досталось
    /// бы не цели, не доставляется. Остановка до конца переносит указатель `actor` в последнюю
    /// доставленную точку (движений не было — туда, где он был до расписания), его часы и счёт нажатий — к доставленному ([`Actor::interrupted`]).
    fn run_schedule(&mut self, actor: &mut Actor, s: &Schedule, aim: Option<&Aim>) -> Result<Run, String> {
        self.run_schedule_held(actor, s, aim, &mut 0)
    }

    /// [`Self::run_schedule`] с модификаторами `mods` (биты `untra_dom::MOD_*`), нажатыми до
    /// расписания; по исходу — нажатые после него.
    fn run_schedule_held(&mut self, actor: &mut Actor, s: &Schedule, aim: Option<&Aim>, mods: &mut u16) -> Result<Run, String> {
        let mut held = Held { mods: *mods, ..Held::default() };
        let run = self.run_events(actor, s, aim, &mut held);
        *mods = held.mods;
        run
    }

    /// То же с полным состоянием `held`; серия колеса до края ([`Held::edge`]) у края прекращается.
    fn run_events(&mut self, actor: &mut Actor, s: &Schedule, aim: Option<&Aim>, held: &mut Held) -> Result<Run, String> {
        let start = self.loop_now();
        let step = actor.persona().env.wheel_step_px;
        let mut last: Option<(i32, i32)> = None;
        let mut occluded = None;
        let at_px = |(x, y): (i32, i32)| Point::new(f64::from(x), f64::from(y));
        for (i, e) in s.events.iter().enumerate() {
            self.run_until(start + Duration::from_secs_f64(e.t_ms.max(0.0) / 1000.0));
            let press = matches!(e.kind, RawKind::MouseDown { .. });
            if let Some(aim) = aim.filter(|a| i <= a.decisive || press) {
                let at = point_of(&s.events[i.max(aim.decisive)].kind).unwrap_or_default();
                match self.check_aim(aim, at, i >= aim.decisive) {
                    Ok(Run::Done) => {}
                    Ok(Run::Occluded(over)) if !press => occluded = Some(over),
                    stopped => {
                        actor.set_pointer(last.map_or(aim.from, at_px));
                        let delivered = &s.events[..i];
                        actor.interrupted(self.loop_now().saturating_sub(start).as_secs_f64() * 1000.0, delivered);
                        let clicks = delivered.iter().filter(|e| matches!(e.kind, RawKind::MouseDown { .. })).count();
                        return if clicks == 0 { stopped } else { Ok(after_clicks(aim.ref_id, clicks, stopped)) };
                    }
                }
            }
            let moved = self.dispatch_raw(&e.kind, held, step);
            if let Some(p) = point_of(&e.kind) {
                last = Some(p);
            }
            if let (RawKind::Wheel { x, y, .. }, Some(edge)) = (&e.kind, held.edge.as_mut()) {
                let done = edge.tick(moved, self.dom_version());
                if done || (!edge.moved && edge.still == DEAF_TICKS && !self.wheel_heard(f64::from(*x), f64::from(*y))) {
                    if let Some(p) = last {
                        actor.set_pointer(at_px(p));
                    }
                    break;
                }
            }
        }
        // Длину расписания часы сессии уже учли; сверх неё — время, на которое исполнение задержала страница.
        let took = self.loop_now().saturating_sub(start);
        actor.elapse(took.as_secs_f64() * 1000.0 - s.duration_ms());
        Ok(occluded.map_or(Run::Done, Run::Occluded))
    }

    /// Замер цели перед событием: `Run::Done` — точка `at` решающего события по-прежнему в ней, с `hit`
    /// — и верхний элемент там годится ([`hit_verdict`]).
    fn check_aim(&mut self, aim: &Aim, at: (i32, i32), hit: bool) -> Result<Run, String> {
        let Some(now) = self.probe(aim.ref_id)? else {
            return Ok(Run::Lost(format!("node {}: target left the viewport", aim.ref_id)));
        };
        if now != aim.rect && !now.contains(Point::new(f64::from(at.0), f64::from(at.1))) {
            return Ok(Run::Moved(now));
        }
        let over = if hit { self.occluder(aim.ref_id, at)? } else { None };
        Ok(over.map_or(Run::Done, Run::Occluded))
    }

    /// Наибольший прямоугольник видимой части `whole` узла ссылки `ref_id`, где цель не перекрыта:
    /// проверка попадания ([`hit_verdict`]) в узлах сетки [`OPEN_CELLS`]. Открытого нет — `None`.
    fn open_part(&mut self, ref_id: u32, whole: Rect) -> Result<Option<Rect>, String> {
        // Узлы — целые точки внутри видимой части, как у событий мыши.
        let nodes = |from: f64, size: f64| {
            let (lo, hi) = (from.ceil(), (from + size).ceil() - 1.0);
            let mut v: Vec<f64> = (0..=OPEN_CELLS).map(|k| (lo + (hi - lo) * k as f64 / OPEN_CELLS as f64).round()).collect();
            v.dedup();
            v
        };
        let (xs, ys) = (nodes(whole.x, whole.w), nodes(whole.y, whole.h));
        let mut clear = Vec::with_capacity(xs.len() * ys.len());
        for &y in &ys {
            for &x in &xs {
                clear.push(self.occluder(ref_id, (x as i32, y as i32))?.is_none());
            }
        }
        Ok(largest_open(&xs, &ys, &clear))
    }

    /// Видимая часть узла ссылки `ref_id`: четырёхугольники, обрезанные содержащими его
    /// контейнерами ([`clip_chain`]) и клиентской областью окна ([`client_size`]); у разорванного
    /// по строкам — наибольший кусок. Не видна — `None`.
    fn probe(&mut self, ref_id: u32) -> Result<Option<Rect>, String> {
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let doc = w.document(cx);
            let node = refs.node(cx, doc, ref_id).ok_or_else(|| format!("node {ref_id} is not in the document"))?;
            let (vw, vh) = client_size(cx, w).ok_or("viewport is unknown: no profile")?;
            let quads = untra_dom::content_quads(cx, node).map_err(|_| format!("node {ref_id}: no box"))?;
            let clips = clip_chain(cx, node);
            Ok(visible_part(&clipped(&quads, &clips), vw, vh))
        });
        self.refs = refs;
        r
    }

    /// Видимая часть узла ссылки `ref_id` в координатах окна (четырёхугольники, обрезанные
    /// содержащими контейнерами и клиентской областью окна без полос прокрутки; у разорванного
    /// по строкам — наибольший кусок). Не видна — `None`.
    pub fn visible_rect(&mut self, ref_id: u32) -> Result<Option<Rect>, String> {
        self.probe(ref_id)
    }

    /// Видимая часть верхнего элемента в точке окна `(x, y)` (та же проверка попадания, что у
    /// доверенного ввода; четырёхугольники ∩ клиентская область окна, у разорванного по строкам —
    /// кусок с точкой, иначе наибольший). Для сдвига точки нажатия в пределах того же элемента
    /// (ADR 016 п. 7). Вне окна или без бокса — `None`.
    pub fn hit_rect(&mut self, x: f64, y: f64) -> Option<Rect> {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let (vw, vh) = client_size(cx, w)?;
            let top = untra_dom::hit_test(cx, w, x, y)?;
            let quads = untra_dom::content_quads(cx, top).ok()?;
            let with_point = quads.iter().find(|q| {
                let (l, t, r, b) = hull(q);
                (l..r).contains(&x) && (t..b).contains(&y)
            });
            match with_point {
                Some(q) => visible_part(std::slice::from_ref(q), vw, vh),
                None => visible_part(&quads, vw, vh),
            }
        })
    }

    /// Видимая часть элемента в точке окна `(x, y)`, внутри которой точку нажатия можно сдвинуть
    /// без смены цели (ADR 016 п. 7), в координатах главного кадра. Цель — элемент управления над
    /// самым глубоким элементом в точке, со спуском в кадры ([`press_target`]); область — [`press_part`].
    /// `None` — сдвигать нельзя: точка задаёт смысл действия ([`press_shiftable`]), содержимое кадра
    /// недоступно, вне окна, нет бокса или с `at` в той точке другая цель.
    ///
    /// С `at` вопрос сначала про цель: в обеих точках она одна (или в обеих узла нет), а сдвигать
    /// нельзя (запрет в одной из точек или в `at` не исходный узел и не его предок до цели) — пустая
    /// область (`w = h = 0`), не `None`.
    pub fn press_area(&mut self, x: f64, y: f64, at: Option<(f64, f64)>) -> Option<Rect> {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let hit = press_hit(cx, w, (x, y)).map(|(node, clip)| (node, press_target(cx, node), clip));
            let mut open = true;
            if let Some(p) = at {
                match (hit, press_hit(cx, w, p)) {
                    (Some((node, a, _)), Some((other, _))) => {
                        if !Gc::ptr_eq(a, press_target(cx, other)) {
                            return None;
                        }
                        // Сосед или потомок внутри цели может значить своё (крестик под делегированным
                        // слушателем): цель та же, но сдвигать туда нельзя.
                        open = press_on_path(cx, node, a, other) && press_shiftable(cx, other);
                    }
                    (None, None) => {}
                    _ => return None,
                }
            }
            let area = hit
                .filter(|(node, ..)| open && press_shiftable(cx, *node))
                .and_then(|(node, target, clip)| press_part(cx, w, (node, target), (x, y), clip));
            area.or_else(|| at.map(|_| rect_of((0.0, 0.0, 0.0, 0.0))))
        })
    }

    /// Проверка попадания в точке `at` ([`hit_verdict`]): не перекрыта — `None`, иначе описание
    /// верхнего элемента (`тег#id.класс`).
    fn occluder(&mut self, ref_id: u32, at: (i32, i32)) -> Result<Option<String>, String> {
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let doc = w.document(cx);
            let node = refs.node(cx, doc, ref_id).ok_or_else(|| format!("node {ref_id} is not in the document"))?;
            Ok(match hit_verdict(cx, w, node, (f64::from(at.0), f64::from(at.1))) {
                Hit::Clear => None,
                Hit::Over { what, .. } => Some(what),
            })
        });
        self.refs = refs;
        r
    }

    /// Окно для траекторий `actor` (`Actor::set_window`: движения не выходят за окно, указатель
    /// снаружи входит в окно с края) — клиентская область без полос прокрутки.
    fn prepare(&mut self, actor: &mut Actor) -> Result<(f64, f64), String> {
        let (w, h) = self.prepare_size()?;
        actor.set_window(w as i32, h as i32);
        Ok((w, h))
    }

    /// Клиентская область окна главного кадра ([`client_size`]), CSS px.
    fn prepare_size(&mut self) -> Result<(f64, f64), String> {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            client_size(cx, w)
        })
        .ok_or_else(|| "viewport is unknown: no profile".to_string())
    }

    /// Шаг доводки цели `ref_id` до окна ([`Step`]); `pointer` — указатель.
    fn reveal_step(&mut self, ref_id: u32, pointer: Point) -> Result<Step, String> {
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let doc = w.document(cx);
            let node = refs.node(cx, doc, ref_id).ok_or_else(|| format!("node {ref_id} is not in the document"))?;
            let win = client_size(cx, w).ok_or("viewport is unknown: no profile")?;
            let quads = untra_dom::content_quads(cx, node).map_err(|_| format!("node {ref_id}: no box"))?;
            if let Some(why) = invisible(cx, node) {
                return Ok(Step::Fail(format!("node {ref_id}: target is not visible ({why})")));
            }
            let (l, t, r, b) = quads.iter().map(hull).fold(
                (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
                |a, q| (a.0.min(q.0), a.1.min(q.1), a.2.max(q.2), a.3.max(q.3)),
            );
            // Playwright `isElementVisible`: пустой прямоугольник — не видна.
            if quads.is_empty() || !(r - l > 0.0 && b - t > 0.0) {
                return Ok(Step::Fail(format!("node {ref_id}: target is not visible (empty box)")));
            }
            let center = ((l + r) / 2.0, (t + b) / 2.0);
            let clips = clip_chain(cx, node);
            let open = viewport_scrollable(cx, doc);
            if let Some(vis) = visible_part(&clipped(&quads, &clips), win.0, win.1) {
                let mid = vis.center();
                let Hit::Over { pinned: Some(o), .. } = hit_verdict(cx, w, node, (mid.x, mid.y)) else {
                    return Ok(Step::Ready(vis));
                };
                // Перекрыта закреплённым элементом: серия по вертикали, ведущая центр цели к
                // середине большей свободной от него части области контейнера, который её
                // прокручивает (внутренний прокручиваемый по вертикали или окно).
                let Some((scroller, reg)) = (0..clips.len())
                    .rev()
                    .find(|&j| clips[j].scroll.1)
                    .map(Some)
                    .or(open.1.then_some(None))
                    .and_then(|s| scroll_region(&clips, s, win).map(|r| (s, r)))
                else {
                    return Ok(Step::Ready(vis));
                };
                // Окно не сдвигает цель, закреплённую относительно него: серия бесполезна.
                if scroller.is_none() && viewport_fixed(cx, node) {
                    return Ok(Step::Ready(vis));
                }
                let (top, bottom) = (reg.y, reg.y + reg.h);
                let above = (top, o.1.min(bottom));
                let below = (o.3.max(top), bottom);
                let (lo, hi) = if above.1 - above.0 >= below.1 - below.0 { above } else { below };
                let delta = center.1 - (lo + hi) / 2.0;
                if hi - lo < 1.0 || delta.is_nan() || delta.abs() < 1.0 {
                    return Ok(Step::Ready(vis));
                }
                let intended = scroller.and_then(|j| ancestor(cx, node, clips[j].up));
                let at = wheel_point(cx, w, reg, intended, false, delta.signum(), pointer);
                return Ok(Step::Wheel { at, delta, horizontal: false, center, pinned: Some(vis) });
            }
            let st = steer(&clips, center, win);
            let reg = st.region;
            let mut need_y = st.goal.1 < reg.y || st.goal.1 >= reg.y + reg.h;
            let mut need_x = st.goal.0 < reg.x || st.goal.0 >= reg.x + reg.w;
            if !need_y && !need_x {
                (need_x, need_y) = (true, true);
            }
            let mut blocked = None;
            for horizontal in [false, true] {
                if !(if horizontal { need_x } else { need_y }) {
                    continue;
                }
                let Some((scroller, region)) = scroller_on_axis(&clips, st.scroller, open, win, horizontal) else {
                    blocked.get_or_insert(match st.scroller {
                        Some(i) => {
                            let el = ancestor(cx, node, clips[i].up);
                            let what = el.map(|e| describe(cx, e)).unwrap_or_default();
                            format!("node {ref_id}: target is not visible (clipped by {what})")
                        }
                        None => format!("node {ref_id}: target is outside the viewport and the viewport does not scroll"),
                    });
                    continue;
                };
                let delta = if horizontal { st.goal.0 - region.center().x } else { st.goal.1 - region.center().y };
                if delta.is_nan() || delta.abs() < 1.0 {
                    continue;
                }
                if scroller.is_none() && viewport_fixed(cx, node) {
                    blocked.get_or_insert(format!("node {ref_id}: target is outside the viewport and fixed to it (position: fixed)"));
                    continue;
                }
                let intended = scroller.and_then(|j| ancestor(cx, node, clips[j].up));
                let at = wheel_point(cx, w, region, intended, horizontal, delta.signum(), pointer);
                return Ok(Step::Wheel { at, delta, horizontal, center, pinned: None });
            }
            Ok(Step::Fail(blocked.unwrap_or_else(|| format!("node {ref_id}: target is outside the viewport; wheel scrolling did not reveal it"))))
        });
        self.refs = refs;
        r
    }

    /// Серия колеса на `delta` px в точке `at`: по вертикали — колесо, по горизонтали — Shift и
    /// колесо (Windows/Linux: `WebMouseWheelEvent` с Shift без сдвига по x прокручивает по
    /// горизонтали, `kScrollHorizontal`; клавиша нажимается и отпускается, как у [`Actor::key`]).
    /// С `edge` серия прекращается у края; возврат — её ход.
    fn wheel_series(&mut self, actor: &mut Actor, at: Point, delta: f64, horizontal: bool, edge: Option<Edge>) -> Result<Option<Edge>, String> {
        let mut held = Held::default();
        let mut up = None;
        if horizontal {
            let mut key = actor.key("Shift").map_err(|e| format!("key Shift: {e:?}"))?;
            up = Some(Schedule { events: key.events.split_off(1) });
            self.run_events(actor, &key, None, &mut held)?;
        }
        held.edge = edge;
        let s = actor.wheel(at, delta);
        let run = self.run_events(actor, &s, None, &mut held);
        let edge = held.edge.take();
        if let Some(up) = up {
            self.run_events(actor, &up, None, &mut held)?;
        }
        run.map(|_| edge)
    }

    /// Доводит цель до окна колесом (ADR 016 п. 4: вводом, не `scrollIntoView`), шагами
    /// [`Self::reveal_step`]: цель видна и в середине видимой части не перекрыта (или перекрыта
    /// тем, что колесом не убрать) — её видимая часть. Не больше [`MAX_SCROLLS`] серий; две серии
    /// подряд не сдвинули цель — отказ. Перекрытая закреплённым элементом и не освобождённая —
    /// видимая часть (перекрытие назовёт проверка попадания контура).
    fn reveal(&mut self, actor: &mut Actor, ref_id: u32) -> Result<Rect, String> {
        let mut last = None;
        let mut still = 0;
        for n in 0..=MAX_SCROLLS {
            let (at, delta, horizontal, center, pinned) = match self.reveal_step(ref_id, actor.pointer())? {
                Step::Ready(r) => return Ok(r),
                Step::Fail(e) => return Err(e),
                Step::Wheel { at, delta, horizontal, center, pinned } => (at, delta, horizontal, center, pinned),
            };
            still = if last == Some(center) { still + 1 } else { 0 };
            last = Some(center);
            if n == MAX_SCROLLS || still >= 2 {
                return pinned.ok_or_else(|| format!("node {ref_id}: target is outside the viewport; wheel scrolling did not reveal it"));
            }
            self.wheel_series(actor, at, delta, horizontal, None)?;
        }
        Err(format!("node {ref_id}: target is outside the viewport; wheel scrolling did not reveal it"))
    }

    /// Расписание к цели под замкнутым контуром: `plan` строит его по видимой части, решающее
    /// событие — первое нажатие (или последнее событие, если нажатий нет).
    fn act_on(
        &mut self,
        actor: &mut Actor,
        ref_id: u32,
        plan: impl FnMut(&mut Actor, Rect) -> Result<Schedule, ActionError>,
    ) -> Result<InputOutcome, String> {
        self.act_on_held(actor, ref_id, None, plan)
    }

    /// [`Self::act_on`] с клавишей-модификатором `modifier`, нажатой после доводки цели до окна
    /// и отпущенной после расписания (время удержания — как у клавиши [`Actor::key`]).
    fn act_on_held(
        &mut self,
        actor: &mut Actor,
        ref_id: u32,
        modifier: Option<&str>,
        mut plan: impl FnMut(&mut Actor, Rect) -> Result<Schedule, ActionError>,
    ) -> Result<InputOutcome, String> {
        if !self.node_exists(ref_id) {
            return Err(format!("node {ref_id} is not in the document"));
        }
        let url = self.document_url();
        self.prepare(actor)?;
        let mut rect = self.reveal(actor, ref_id)?;
        let mut mods = 0;
        let mut release = None;
        if let Some(m) = modifier {
            let mut key = actor.key(m).map_err(|e| format!("key {m}: {e:?}"))?;
            let up = key.events.split_off(1);
            self.run_schedule_held(actor, &key, None, &mut mods)?;
            release = Some(Schedule { events: up });
        }
        let run = self.aim_loop(actor, ref_id, &mut rect, &mut mods, &mut plan);
        if let Some(up) = release {
            self.run_schedule_held(actor, &up, None, &mut mods)?;
        }
        run?;
        Ok(self.outcome(&url))
    }

    /// Цикл перестроения расписания к цели ([`Self::act_on`]).
    fn aim_loop(
        &mut self,
        actor: &mut Actor,
        ref_id: u32,
        rect: &mut Rect,
        mods: &mut u16,
        plan: &mut impl FnMut(&mut Actor, Rect) -> Result<Schedule, ActionError>,
    ) -> Result<(), String> {
        let mut part = None;
        let mut over = None;
        for _ in 0..=MAX_REPLANS {
            let (rect_now, from) = (*rect, actor.pointer());
            let s = plan(actor, part.take().unwrap_or(rect_now)).map_err(|e| format!("node {ref_id}: {e:?}"))?;
            let decisive = s
                .events
                .iter()
                .position(|e| matches!(e.kind, RawKind::MouseDown { .. }))
                .unwrap_or(s.events.len().saturating_sub(1));
            if s.events.is_empty() {
                return Ok(());
            }
            let aim = Aim { ref_id, rect: rect_now, decisive, from };
            match self.run_schedule_held(actor, &s, Some(&aim), mods)? {
                Run::Done => return Ok(()),
                Run::Moved(r) => (*rect, over) = (r, None),
                Run::Lost(why) => return Err(why),
                // Точка закрыта, а рядом цель открыта — указатель идёт туда; наведение уже доведено.
                Run::Occluded(what) => {
                    let covered = covered(ref_id, &what);
                    if !matches!(s.events[decisive].kind, RawKind::MouseDown { .. }) {
                        return Err(covered);
                    }
                    let Some(now) = self.probe(ref_id)? else { return Err(covered) };
                    part = self.open_part(ref_id, now)?;
                    if part.is_none() {
                        return Err(covered);
                    }
                    (*rect, over) = (now, Some(covered));
                }
            }
        }
        Err(over.unwrap_or_else(|| format!("node {ref_id}: target does not stay under the pointer")))
    }

    pub(crate) fn outcome(&mut self, before: &Url) -> InputOutcome {
        let url = self.document_url();
        InputOutcome { navigated: self.leaves() || url != *before, url }
    }

    /// Клик по элементу ссылки `ref_id` из [`Page::snapshot_refs`] (ADR 016 п. 6): цель вне окна
    /// — прокрутка колесом, затем траектория, пауза, нажатие и отпускание в точке видимой части
    /// по расписанию `actor` (режим — `actor.mode`). Цель сдвинулась — расписание перестраивается
    /// от текущей точки; перекрыта в точке нажатия — указатель идёт к открытой части; перекрыта вся,
    /// пропала или заменена другим узлом — ошибка (с перекрывшим элементом) без нажатия; узла нет
    /// или нет бокса — ошибка без событий. Часть щелчков кратного уже доставлена — ошибка называет их число.
    pub fn click(
        &mut self,
        actor: &mut Actor,
        ref_id: u32,
        button: Button,
        kind: ClickKind,
    ) -> Result<InputOutcome, String> {
        self.act_on(actor, ref_id, |a, r| a.click_rect(r, button, kind))
    }

    /// Левый клик по элементу ссылки `ref_id`, как [`Self::click`], с удержанной клавишей-
    /// модификатором `modifier` (`Control`, `Meta`, `Shift`, `Alt`): нажатие после доводки цели
    /// до окна, отпускание после клика.
    pub fn click_with_modifier(&mut self, actor: &mut Actor, ref_id: u32, modifier: &str) -> Result<InputOutcome, String> {
        if !matches!(modifier, "Control" | "Meta" | "Shift" | "Alt") {
            return Err(format!("key {modifier}: not a modifier"));
        }
        self.act_on_held(actor, ref_id, Some(modifier), |a, r| a.click_rect(r, Button::Left, ClickKind::Single))
    }

    /// Наведение на элемент ссылки `ref_id`: прокрутка колесом при необходимости, подвод к точке
    /// видимой части; перед последним движением — проверка попадания (перекрыта — движение
    /// доводится, вызывающему — ошибка).
    pub fn hover(&mut self, actor: &mut Actor, ref_id: u32) -> Result<InputOutcome, String> {
        self.act_on(actor, ref_id, |a, r| a.hover_rect(r))
    }

    /// Посимвольный набор `text` в элемент в фокусе (раскладка US, ADR 016 п. 3).
    pub fn type_text(&mut self, actor: &mut Actor, text: &str) -> Result<InputOutcome, String> {
        let url = self.document_url();
        self.prepare(actor)?;
        let s = actor.type_text(text, false);
        self.run_schedule(actor, &s, None)?;
        Ok(self.outcome(&url))
    }

    /// Клавиша по имени DOM `key` или символ ([`Actor::key`]) либо сочетание через `+` ([`Actor::chord`]): `Control+a`;
    /// `+` сам по себе и в конце (`Control++`) — клавиша. Имя неизвестно или символа нет в раскладке — ошибка без ввода.
    pub fn press_key(&mut self, actor: &mut Actor, name: &str) -> Result<InputOutcome, String> {
        let url = self.document_url();
        self.prepare(actor)?;
        let keys = chord_keys(name);
        let s = if let [key] = keys[..] { actor.key(key) } else { actor.chord(&keys) }
            .ok()
            .filter(|s| !s.events.iter().any(|e| matches!(&e.kind, RawKind::KeyDown { code, .. } if code.is_empty())))
            .ok_or_else(|| format!("unknown key {name:?}"))?;
        self.run_schedule(actor, &s, None)?;
        Ok(self.outcome(&url))
    }

    /// Заполнение поля ссылки `ref_id` (ADR 016 п. 6): фокус щелчком, «выделить всё» сочетанием
    /// Control+A, затем вставка текста (`beforeinput`/`input`; `paste` и `insertFromPaste` — долг `untra-dom`, SPEC).
    /// Не текстовое поле, `disabled` или `readonly` — ошибка без ввода.
    pub fn fill(&mut self, actor: &mut Actor, ref_id: u32, text: &str) -> Result<InputOutcome, String> {
        let url = self.document_url();
        self.check_fillable(ref_id)?;
        self.click(actor, ref_id, Button::Left, ClickKind::Single)?;
        let s = actor.chord(&["Control", "a"]).map_err(|e| format!("select all: {e:?}"))?;
        self.run_schedule(actor, &s, None)?;
        self.insert_text(text);
        Ok(self.outcome(&url))
    }

    /// Прокрутка колесом на `dx` (вправо — положительно, колесо с Shift), затем на `dy` px (вниз — положительно) в точке
    /// указателя (вне окна — центр). У края серия прекращается: после сдвига — через `EDGE_TICKS` тиков без него,
    /// без единого сдвига — через `IDLE_TICKS`, а если колесо под указателем никто не слушает — через `DEAF_TICKS`.
    pub fn scroll(&mut self, actor: &mut Actor, dx: f64, dy: f64) -> Result<WheelOutcome, String> {
        let url = self.document_url();
        let (w, h) = self.prepare(actor)?;
        let p = actor.pointer();
        let inside = p.x >= 0.0 && p.y >= 0.0 && p.x < w && p.y < h;
        let at = if inside { p } else { Point::new((w / 2.0).floor(), (h / 2.0).floor()) };
        let (mut moved, mut end) = (false, true);
        for (delta, horizontal) in [(dx, true), (dy, false)] {
            if delta != 0.0 {
                let edge = Edge { moved: false, still: 0, dom: self.dom_version() };
                let edge = self.wheel_series(actor, at, delta, horizontal, Some(edge))?;
                moved |= edge.as_ref().is_some_and(|e| e.moved);
                end &= edge.is_some_and(|e| e.still > 0);
            }
        }
        Ok(WheelOutcome { input: self.outcome(&url), moved, end })
    }

    fn wheel_heard(&mut self, x: f64, y: f64) -> bool {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::wheel_heard(cx, w, x, y)
        })
    }

    /// Сессия ввода по профилю страницы ([`Actor::from_profile`], шум — из зерна `seed`):
    /// указатель начинается над верхним краем окна, по центру, и входит в окно первым подводом.
    pub fn actor(&mut self, seed: u64) -> Result<Actor, String> {
        let profile = self.profile.clone().ok_or("no profile: persona and viewport are unknown")?;
        let (w, _) = self.prepare_size()?;
        let mut actor = Actor::from_profile(seed, &profile, Point::new((w / 2.0).floor(), -1.0));
        self.prepare(&mut actor)?;
        Ok(actor)
    }
}

/// Ошибка действия: цель перекрыта элементом `over`.
fn covered(ref_id: u32, over: &str) -> String {
    format!("node {ref_id} is covered: {over}")
}

/// Кратный щелчок остановлен (`stopped`) после `clicks` доставленных: расписание заново не строится,
/// причина вызывающему — с их числом сразу за номером узла.
fn after_clicks(ref_id: u32, clicks: usize, stopped: Result<Run, String>) -> Run {
    let node = format!("node {ref_id}");
    let why = match stopped {
        Ok(Run::Occluded(over)) => covered(ref_id, &over),
        Ok(Run::Lost(why)) | Err(why) => why,
        Ok(Run::Moved(_) | Run::Done) => format!("{node}: target moved"),
    };
    let rest = why.strip_prefix(&node).unwrap_or(&why);
    Run::Lost(format!("{node} (clicks already delivered: {clicks}){rest}"))
}

/// `тег#id.класс` элемента (у прочих узлов — имя узла).
fn describe<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> String {
    let d = untra_dom::describe_node(cx, n);
    if d.local_name.is_empty() {
        return d.node_name;
    }
    let mut out = d.local_name;
    for pair in d.attributes.chunks(2) {
        match pair {
            [k, v] if k == "id" && !v.is_empty() => out = format!("{out}#{v}"),
            [k, v] if k == "class" => {
                for c in v.split_ascii_whitespace() {
                    out = format!("{out}.{c}");
                }
            }
            _ => {}
        }
    }
    out
}

/// Узел по CDP `backendNodeId` и описание (`DOM.describeNode`): поля [`untra_dom::NodeDescription`],
/// кадр содержимого элемента-владельца (у документа — его кадр) и кадр документа узла.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeInfo {
    pub description: untra_dom::NodeDescription,
    /// CDP `Node.frameId`: у `iframe`/`frame` — кадр содержимого, у документа — его кадр.
    pub frame_id: Option<FrameId>,
    /// Кадр документа-владельца узла (`None` — документ без окна).
    pub owner_frame_id: Option<FrameId>,
}

/// Chrome `InspectorDOMAgent::AssertNode` с `backendNodeId`.
const NO_BACKEND_NODE: &str = "No node found for given backend id";

impl Page {
    /// Сырое событие мыши в окно главного кадра (ADR 015 п. 1; CDP `Input.dispatchMouseEvent`):
    /// цель, цепочка и действия по умолчанию — [`untra_dom::dispatch_mouse`], затем контрольная
    /// точка микрозадач. Точки и моменты рассчитывает вызывающий (расписание `untra-input`,
    /// ADR 016); здесь событие доставляется сразу.
    pub fn dispatch_mouse(&mut self, input: &MouseInput) {
        if let Some(at) = &self.watch {
            let kind = match input.action {
                MouseAction::Move => PointerKind::Move,
                MouseAction::Down => PointerKind::Down(input.button),
                MouseAction::Up => PointerKind::Up(input.button),
            };
            at.watch().pointer(input.x, input.y, input.buttons, kind);
        }
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::Window::return_page_focus(w, cx);
            untra_dom::dispatch_mouse(cx, w, input);
            glue::microtask_checkpoint(scope);
        });
    }

    /// Сырое событие касания в окно главного кадра (ADR 015 п. 1; CDP `Input.dispatchTouchEvent`):
    /// указатели, `TouchEvent` и жесты — [`untra_dom::dispatch_touch`], затем контрольная точка
    /// микрозадач. `action` — нажатие, движение или отпускание точек, `None` — отмена касания.
    /// `points` — только изменённые точки: номер у источника; `x`, `y` (CSS px окна), `radiusX`,
    /// `radiusY`, `rotationAngle`, `force`, `tangentialPressure`; `tiltX`, `tiltY`, `twist`.
    pub fn dispatch_touch(&mut self, action: Option<MouseAction>, points: &[(i32, [f32; 7], [i32; 3])], modifiers: u16) {
        use untra_dom::{TouchAction, TouchInput, TouchPoint};
        let action = match action {
            Some(MouseAction::Down) => TouchAction::Start,
            Some(MouseAction::Move) => TouchAction::Move,
            Some(MouseAction::Up) => TouchAction::End,
            None => TouchAction::Cancel,
        };
        let points = points
            .iter()
            .map(|&(id, [x, y, radius_x, radius_y, rotation_angle, force, tangential_pressure], [tilt_x, tilt_y, twist])| {
                TouchPoint { id, x, y, radius_x, radius_y, rotation_angle, force, tangential_pressure, tilt_x, tilt_y, twist }
            })
            .collect();
        let input = TouchInput { action, points, modifiers };
        if let (Some(at), Some(p)) = (&self.watch, input.points.first()) {
            let (buttons, kind) = match action {
                TouchAction::Start => (1, PointerKind::Down(MouseButton::Left)),
                TouchAction::Move => (1, PointerKind::Move),
                TouchAction::End | TouchAction::Cancel => (0, PointerKind::Up(MouseButton::Left)),
            };
            at.watch().pointer(f64::from(p.x), f64::from(p.y), buttons, kind);
        }
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::Window::return_page_focus(w, cx);
            untra_dom::dispatch_touch(cx, w, &input);
            glue::microtask_checkpoint(scope);
        });
    }

    /// Сырое событие колеса в окно главного кадра (ADR 015 п. 1; CDP `Input.dispatchMouseEvent`
    /// `mouseWheel`): `wheel` и прокрутка окна — [`untra_dom::dispatch_wheel`], затем контрольная
    /// точка микрозадач. Возврат — сдвинулось ли окно.
    pub fn dispatch_wheel(&mut self, input: &WheelInput) -> bool {
        if let Some(at) = &self.watch {
            at.watch().scroll(input.delta_x, input.delta_y);
        }
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::Window::return_page_focus(w, cx);
            let moved = untra_dom::dispatch_wheel(cx, w, input);
            glue::microtask_checkpoint(scope);
            moved
        })
    }

    /// Сырое событие клавиши в окно главного кадра (ADR 015 п. 1; CDP `Input.dispatchKeyEvent`):
    /// цель (элемент в фокусе или `body`), `keydown`/`keypress`/`keyup` и действия по умолчанию —
    /// [`untra_dom::dispatch_key`], затем контрольная точка микрозадач. Моменты и шум — у
    /// вызывающего (ADR 016). Результат — `keydown` не поглощён страницей (событие уходит браузеру).
    pub fn dispatch_key(&mut self, input: &KeyInput) -> bool {
        let watch = self.watch.as_ref().map(crate::watch::Guard::attached);
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::Window::return_page_focus(w, cx);
            let before = watch.as_ref().map(|at| at.target(cx, w));
            let passed = untra_dom::dispatch_key(cx, w, input);
            if let (Some(at), Some(before)) = (&watch, before) {
                at.typed(input, before, at.target(cx, w));
            }
            glue::microtask_checkpoint(scope);
            passed
        })
    }

    /// Вставка текста без клавиш в элемент в фокусе (CDP `Input.insertText`):
    /// [`untra_dom::insert_text`] (`beforeinput`/`input` с `insertText`), затем контрольная точка
    /// микрозадач.
    pub fn insert_text(&mut self, text: &str) {
        let watch = self.watch.as_ref().map(crate::watch::Guard::attached);
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::Window::return_page_focus(w, cx);
            let before = watch.as_ref().map(|at| at.target(cx, w));
            untra_dom::insert_text(cx, w, text);
            if let (Some(at), Some(before)) = (&watch, before) {
                at.inserted(text, before, at.target(cx, w));
            }
            glue::microtask_checkpoint(scope);
        });
    }

    /// Узел `backend_id` и `f` над ним (код страницы не исполняется; дескриптор в мире страницы
    /// не создаётся). Узла нет — ошибка Chrome «No node found for given backend id».
    pub(crate) fn with_backend_node<R>(
        &mut self,
        backend_id: u32,
        f: impl for<'s> FnOnce(&mut Scope<'s, '_>, Gc<'s, Node>, &Rc<Frames>) -> R,
    ) -> Result<R, String> {
        let mut refs = std::mem::take(&mut self.refs);
        let frames = self.frames.clone();
        let r = self.with_scope(|scope, _| {
            let cx = glue::cx(scope);
            let node = refs.get(cx, backend_id).ok_or_else(|| NO_BACKEND_NODE.to_string())?;
            Ok(f(cx, node, &frames))
        });
        self.refs = refs;
        r
    }

    /// CDP `DOM.getContentQuads` по `backendNodeId`: четырёхугольники в координатах окна
    /// ([`untra_dom::content_quads`]; у текста — сам текст). Нет бокса или узел вне документа —
    /// «Could not compute content quads.».
    pub fn node_quads(&mut self, backend_id: u32) -> Result<Vec<Quad>, String> {
        self.with_backend_node(backend_id, |cx, n, _| untra_dom::content_quads(cx, n))?
            .map_err(|_| "Could not compute content quads.".to_string())
    }

    /// CDP `DOM.getBoxModel` по `backendNodeId` ([`untra_dom::box_model`]). Нет бокса или узел
    /// вне документа — «Could not compute box model.».
    pub fn node_box_model(&mut self, backend_id: u32) -> Result<NodeBoxModel, String> {
        self.with_backend_node(backend_id, |cx, n, _| untra_dom::box_model(cx, n))?
            .map_err(|_| "Could not compute box model.".to_string())
    }

    /// CDP `DOM.scrollIntoViewIfNeeded` по `backendNodeId`
    /// ([`untra_dom::scroll_into_view_if_needed`]): ошибки — «Node is detached from document»,
    /// «Node does not have a layout object».
    pub fn scroll_into_view(&mut self, backend_id: u32, rect: Option<NodeRect>) -> Result<(), String> {
        self.with_backend_node(backend_id, |cx, n, _| untra_dom::scroll_into_view_if_needed(cx, n, rect))?
            .map_err(|e| match e {
                GeometryError::Detached => "Node is detached from document".to_string(),
                GeometryError::NoLayout => "Node does not have a layout object".to_string(),
            })
    }

    /// Прокрутка окна главного кадра к смещению ([`untra_dom::scroll_window_to`]; `None` — ось
    /// без изменений). Возврат — новые `scrollX`, `scrollY`.
    pub fn scroll_window_to(&mut self, x: Option<f64>, y: Option<f64>) -> (i32, i32) {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::scroll_window_to(cx, w, x, y)
        })
    }

    /// Прокрутка окна главного кадра (`scrollX`, `scrollY`) без исполнения JS, только чтение
    /// ([`untra_dom::Window::scroll_offset`]).
    pub fn window_scroll(&mut self) -> (i32, i32) {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            untra_dom::Window::scroll_offset(w, cx)
        })
    }

    /// CDP `DOM.describeNode` по `backendNodeId` без исполнения JS ([`NodeInfo`]).
    pub fn describe_backend_node(&mut self, backend_id: u32) -> Result<NodeInfo, String> {
        self.with_backend_node(backend_id, |cx, n, frames| {
            let description = untra_dom::describe_node(cx, n);
            let (owner, content) = untra_dom::node_windows(cx, n);
            let owner_frame_id = owner.map(|w| frames.frame_of(cx, w));
            let frame_id = content.map(|w| frames.frame_of(cx, w));
            NodeInfo { description, frame_id, owner_frame_id }
        })
    }
}
