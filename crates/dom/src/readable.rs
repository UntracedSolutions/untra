//! Живые факты о видимости элемента для снимка страницы (`untra-readable`): политика — здесь,
//! `page` только записывает результат атрибутами. Геометрия зовётся лишь после отсева по
//! вычисленному стилю, чтобы не раскладывать документ ради каждого из сотен тысяч узлов.

use crate::intersection_observer::viewport_defining;
use crate::node::Node;
use crate::style::{self, ComputedStyleView};
use untra_js::{Gc, Scope};

/// Причина, по которой элемент отрисован, но человек его не видит; `None` — виден (или судить
/// нечем). Порядок проверок — от дешёвых по стилю к требующим раскладки:
/// `"opacity"` — вычисленная `opacity` равна 0; `"text"` — `font-size: 0` (не виден свой текст);
/// `"clip"` — `overflow` по обеим осям не `visible` и рамка не толще 1 по любой стороне
/// (приём `sr-only`), кроме корня и `body`, чей `overflow` уходит окну; `"offscreen"` — `position: absolute|fixed` и рамка целиком левее или выше
/// начала документа (отрицательные `left`/`top`, `text-indent` не в счёт).
pub fn unseen<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, style: &ComputedStyleView) -> Option<&'static str> {
    if number(style, "opacity") == Some(0.0) {
        return Some("opacity");
    }
    if number(style, "font-size") == Some(0.0) {
        return Some("text");
    }
    let clips = ["overflow-x", "overflow-y"].iter().all(|p| style.value(p).is_some_and(|v| v != "visible"))
        && !viewport_defining(cx, el);
    let out_of_flow = matches!(style.value("position").as_deref(), Some("absolute" | "fixed"));
    if !clips && !out_of_flow {
        return None;
    }
    // Рамка в координатах документа: прокрутка окна её не двигает.
    let (x, y, w, h) = border_box(cx, el)?;
    if clips && (w <= 1.0 || h <= 1.0) {
        return Some("clip");
    }
    (out_of_flow && (x + w <= 0.0 || y + h <= 0.0)).then_some("offscreen")
}

/// Размер `img`/`iframe` в пикселях: рамка бокса; у `img` без бокса — собственный размер
/// загруженного изображения. `None` — другой элемент, бокса и размера нет.
pub fn rendered_size<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(u32, u32)> {
    let img = el.is_html_element("img");
    if !img && !el.is_html_element("iframe") {
        return None;
    }
    if let Some((_, _, w, h)) = border_box(cx, el) {
        return Some((w.round() as u32, h.round() as u32));
    }
    if img { crate::image_size::natural_dimensions(cx, el, None) } else { None }
}

fn number(style: &ComputedStyleView, name: &str) -> Option<f64> {
    let v = style.value(name)?;
    v.trim_end_matches("px").parse().ok()
}

fn border_box<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(f64, f64, f64, f64)> {
    let r = style::element_layout(cx, el, |l, _, _, i| l.border_box(i)).flatten()?;
    Some((r.offset.left.to_f64(), r.offset.top.to_f64(), r.size.width.to_f64(), r.size.height.to_f64()))
}
