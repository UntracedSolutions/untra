//! Clearance (CSS 2.2 9.5.2) рядом с float внутри самого блока с `clear` и с float, примыкающими к
//! ещё не найденному полю контейнера. Blink (block_layout_algorithm.cc): clearance принудительный,
//! только пока BFC-смещение контейнера неизвестно (`!BfcBlockOffset()`, :2355), по флагам
//! примыкающих float контейнера до раскладки ребёнка (`HasClearancePastAdjoiningFloats`, :162);
//! ребёнок раскладывается сразу на смещении clearance (`forced_bfc_block_offset`, :2379) и флагов
//! не получает (:3637). Все ожидания сняты с Chrome 157.0.8103.78 (Linux) на тех же телах страниц;
//! у тестов `wpt_` тело — из WPT css/CSS2/floats-clear (файл указан у теста).

use super::forms::{parse, stable, user_agent};
use super::*;
use std::sync::Arc;
use untra_css::parse_stylesheet;
use untra_style::{Origin, StyleSheet};

/// Прямоугольники `[x, y, ширина, высота]` по `id`; `body` без полей, строка текста — 20 px.
fn rects(head: &str, body: &str, ids: &[&str]) -> Vec<[f32; 4]> {
    let html = format!(
        "<html><head><style>body {{ margin: 0 }} {head}</style></head><body>{body}</body></html>"
    );
    let (t, css) = parse(&html);
    let author = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(&css, &CTX)));
    let mut styles = Styles::new(
        vec![user_agent(), author],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    styles.set_features(stable);
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(
        &t,
        &mut styles,
        viewport,
        &NoTextShaping {
            line_height: px(20.0),
        },
    );
    ids.iter()
        .map(|name| {
            let el = (0..t.nodes.len() as u32)
                .find(|&i| t.attribute(i, "id") == Some(name))
                .unwrap_or_else(|| panic!("нет #{name}"));
            let r = l.bounding_client_rect_f(&ScrollState::default(), el);
            [r.x, r.y, r.width, r.height]
        })
        .collect()
}

fn tops(head: &str, body: &str, ids: &[&str]) -> Vec<f32> {
    rects(head, body, ids).into_iter().map(|r| r[1]).collect()
}

const PYTHON: &str = "ul { margin: 0; padding: 0; list-style: none } \
     .m:after { content: \"\"; display: table; clear: both } \
     nav { display: block; border-top: 1px solid; border-bottom: 1px solid; margin-bottom: 1px } \
     .li { float: left; width: 50%; height: 20px } \
     .f { float: left; width: 100%; margin-right: -100%; height: 30px }";

/// Меню из float с clearfix (`nav` 1 + 20 + 1, поле снизу 1), затем блок с `clear: both`: его
/// предполагаемое положение 23 ниже float (21), clearance нет. Float внутри самого блока
/// (`li.f`) примыкает к его верхнему полю, но в флагах контейнера до блока его нет — блок на 23
/// и с ним, и без него (CSS 2.2 9.5.2).
#[test]
fn own_float_does_not_force_clearance() {
    let body = "<div id=\"c1\" style=\"width: 400px; display: flow-root\"><nav><ul class=\"m\">\
         <li class=\"li\"></li><li class=\"li\"></li></ul></nav>\
         <div id=\"b1\" style=\"clear: both\"><ul><li id=\"f1\" class=\"f\"></li></ul></div></div>\
         <div id=\"c2\" style=\"width: 400px; display: flow-root\"><nav><ul class=\"m\">\
         <li class=\"li\"></li><li class=\"li\"></li></ul></nav>\
         <div id=\"b2\" style=\"clear: both\"><ul><li style=\"height: 30px\"></li></ul></div></div>";
    let r = rects(PYTHON, body, &["c1", "b1", "f1", "c2", "b2"]);
    assert_eq!((r[1][1] - r[0][1], r[2][1] - r[0][1]), (23.0, 23.0));
    assert_eq!(r[4][1] - r[3][1], 23.0);
}

/// Float 50, блок 100 (строка закрыта — float уже не примыкает), блок с `clear` и float внутри:
/// предполагаемое положение 100 ниже float, clearance нет ни для одной стороны; float внутри —
/// на 100. `clear` по противоположной стороне float не задевает вовсе.
#[test]
fn own_float_after_committed_block_for_each_side() {
    for (float, clear) in [
        ("left", "left"),
        ("left", "both"),
        ("right", "right"),
        ("right", "both"),
        ("left", "right"),
        ("right", "left"),
    ] {
        let body = format!(
            "<div style=\"width: 400px; display: flow-root\">\
             <div style=\"float: left; width: 10px; height: 50px\"></div>\
             <div style=\"height: 100px\"></div>\
             <div id=\"b\" style=\"clear: {clear}\">\
             <div id=\"f\" style=\"float: {float}; width: 10px; height: 10px\"></div></div></div>"
        );
        let t = tops("", &body, &["b", "f"]);
        assert_eq!(t, [100.0, 100.0], "float: {float}; clear: {clear}");
    }
}

/// Float 50 в пустом блоке, затем блок с `clear` и полем 80. Контейнер — корень BFC, его смещение
/// известно: clearance по предполагаемому положению, 80 ниже float — блок на 80. Тот же ряд в
/// блоке без своего BFC: float примыкает к полю контейнера, `clear` по его стороне — принудительный
/// clearance, блок у низа float (50), контейнер на 0; по другой стороне поле 80 уводит и контейнер.
#[test]
fn adjoining_float_forces_clearance_only_in_unresolved_container() {
    for (clear, unresolved) in [
        ("left", [0.0, 50.0]),
        ("both", [0.0, 50.0]),
        ("right", [80.0, 80.0]),
    ] {
        let row = format!(
            "<div><div style=\"float: left; width: 10px; height: 50px\"></div></div>\
             <div id=\"b\" style=\"clear: {clear}; margin-top: 80px; height: 10px\"></div>"
        );
        let known = format!("<div style=\"width: 400px; display: flow-root\">{row}</div>");
        assert_eq!(
            tops("", &known, &["b"]),
            [80.0],
            "корень BFC, clear: {clear}"
        );
        let nested = format!(
            "<div style=\"width: 400px; display: flow-root\"><div id=\"p\">{row}</div></div>"
        );
        assert_eq!(
            tops("", &nested, &["p", "b"]),
            unresolved,
            "без BFC, clear: {clear}"
        );
    }
}

/// Float внутри блока с `clear: left` и полем 100, рядом правый float до 80. Контейнер без своего
/// BFC: принудительный clearance, граница блока — у низа левого float (50), и float внутри
/// раскладывается на том же смещении (`forced_bfc_block_offset`), а не на 100: ширины 80 рядом с
/// правым float нет, он уходит на 80. Контейнер — корень BFC: clearance нет, оба на 100.
#[test]
fn forced_clearance_lays_out_own_float_at_clearance_offset() {
    let row = "<div style=\"float: right; width: 50px; height: 80px\"></div>\
         <div><div style=\"float: left; width: 10px; height: 50px\"></div></div>\
         <div id=\"b\" style=\"clear: left; margin-top: 100px\">\
         <div id=\"f\" style=\"float: left; width: 80px; height: 10px\"></div></div>";
    let nested = format!("<div style=\"width: 100px; display: flow-root\"><div>{row}</div></div>");
    assert_eq!(tops("", &nested, &["b", "f"]), [50.0, 80.0]);
    let known = format!("<div style=\"width: 100px; display: flow-root\">{row}</div>");
    assert_eq!(tops("", &known, &["b", "f"]), [100.0, 100.0]);
}

/// Блок с `clear` после float, в нём пустой блок с полем 20 и ещё один `clear`: внешний блок уже
/// отодвинут за float, внутрь примыкающие float не передаются — оба на 50, и когда контейнер —
/// корень BFC, и когда его смещение ещё неизвестно.
#[test]
fn cleared_block_does_not_pass_adjoining_floats_to_children() {
    let row = "<div style=\"float: left; width: 50px; height: 50px\"></div>\
         <div id=\"b\" style=\"clear: left\"><div style=\"margin-top: 20px\"></div>\
         <div id=\"c\" style=\"clear: left; height: 10px\"></div></div>";
    let known = format!("<div id=\"r\" style=\"display: flow-root\">{row}</div>");
    let nested = format!("<div id=\"r\" style=\"display: flow-root\"><div>{row}</div></div>");
    for body in [known, nested] {
        let r = rects("", &body, &["r", "b", "c"]);
        assert_eq!((r[0][3], r[1][1], r[2][1]), (60.0, 50.0, 50.0));
    }
}

/// Поля перед float и между float и блоком с `clear` в контейнере без своего BFC сдвигают контейнер
/// вместе с float: блок — у низа уже сдвинутого float. Тройка — верх контейнера, float и блока.
#[test]
fn margins_before_clearance_move_adjoining_float() {
    const FLOAT: &str = "<div id=\"f\" style=\"float: left; width: 50px; height: 50px\"></div>";
    const CLEAR: &str = "<div id=\"c\" style=\"clear: left; height: 10px\"></div>";
    let before = "<div style=\"margin-bottom: 30px\"></div>";
    for (row, top) in [
        (format!("{before}{FLOAT}{CLEAR}"), [30.0, 30.0, 80.0]),
        (
            format!("{before}{FLOAT}<div style=\"margin-top: 50px\"></div>{CLEAR}"),
            [50.0, 50.0, 100.0],
        ),
        (
            format!("{before}{FLOAT}<div style=\"margin-top: -20px\"></div>{CLEAR}"),
            [10.0, 10.0, 60.0],
        ),
        (
            format!("{FLOAT}<div>{before}{CLEAR}</div>"),
            [30.0, 30.0, 80.0],
        ),
        (
            format!(
                "<div style=\"margin-bottom: 10px\"></div>{FLOAT}\
                 <div style=\"margin-top: 20px\">{before}{CLEAR}</div>"
            ),
            [30.0, 30.0, 80.0],
        ),
    ] {
        let body = format!("<div style=\"display: flow-root\"><div id=\"p\">{row}</div></div>");
        assert_eq!(tops("", &body, &["p", "f", "c"]), top, "{row}");
    }
}

/// `clear: both`: левый float примыкает к полю контейнера (30–80), правый стоит до контейнера и с
/// ним не двигается — блок у низа нижнего из них.
#[test]
fn clearance_past_adjoining_and_resolved_floats() {
    for (height, top) in [(60, 80.0), (100, 100.0)] {
        let body = format!(
            "<div style=\"width: 200px; display: flow-root\">\
             <div style=\"float: right; width: 50px; height: {height}px\"></div>\
             <div id=\"p\"><div style=\"margin-bottom: 30px\"></div>\
             <div style=\"float: left; width: 50px; height: 50px\"></div>\
             <div id=\"c\" style=\"clear: both; height: 10px\"></div></div></div>"
        );
        assert_eq!(
            tops("", &body, &["p", "c"]),
            [30.0, top],
            "правый float {height}"
        );
    }
}

/// Float внутри блока с принудительным clearance стоит на смещении clearance и в контексте BFC:
/// следующий `clear` — под ним, на 100.
#[test]
fn own_float_of_cleared_block_clears_following_block() {
    let body = "<div style=\"width: 200px; display: flow-root\"><div>\
         <div style=\"margin-bottom: 30px\"></div>\
         <div style=\"float: left; width: 50px; height: 50px\"></div>\
         <div id=\"c\" style=\"clear: left; height: 10px\">\
         <div id=\"g\" style=\"float: left; width: 50px; height: 20px\"></div></div></div>\
         <div id=\"z\" style=\"clear: left; height: 10px\"></div></div>";
    assert_eq!(tops("", body, &["c", "g", "z"]), [80.0, 80.0, 100.0]);
}

/// WPT adjoining-float-before-clearance.html: каким бы большим ни было поле (400), блок с `clear`
/// встаёт сразу под float, примыкающим к полю контейнера.
#[test]
fn wpt_adjoining_float_before_clearance() {
    let body = "<div id=\"o\" style=\"width: 100px\"><div>\
         <div id=\"g1\" style=\"float: left; width: 100px; height: 50px\"></div></div>\
         <div id=\"g2\" style=\"margin-top: 400px; clear: left; height: 50px\"></div></div>";
    let r = rects("", body, &["o", "g1", "g2"]);
    assert_eq!((r[0][1], r[0][3]), (0.0, 100.0));
    assert_eq!((r[1][1], r[2][1]), (0.0, 50.0));
}

/// WPT adjoining-float-nested-forced-clearance.html: зелёный квадрат 100×100 — float 0–50,
/// второй зелёный блок 50–100 (поле 100 схлопнуто с полем блока с clearance над его границей).
#[test]
fn wpt_adjoining_float_nested_forced_clearance() {
    let body = "<div style=\"position: absolute; width: 100px\"><div>\
         <div id=\"g1\" style=\"float: left; width: 100px; height: 50px\"></div>\
         <div id=\"b\" style=\"clear: both\">\
         <div style=\"float: left; width: 10px; height: 10px\"></div>\
         <div id=\"g2\" style=\"margin-top: 100px; height: 50px\"></div></div></div></div>";
    let r = rects("", body, &["g1", "b", "g2"]);
    assert_eq!((r[0][1], r[0][3]), (0.0, 50.0));
    assert_eq!(r[1][1], 50.0);
    assert_eq!((r[2][1], r[2][3]), (50.0, 50.0));
}

/// WPT adjoining-float-nested-forced-clearance-003.html: блок с `clear` (поле 15 схлопнуто с −10
/// ребёнка, предполагаемое 45 < 50) — на 50, float внутри — на 50, контейнер — 100.
#[test]
fn wpt_adjoining_float_nested_forced_clearance_003() {
    let body = "<div id=\"o\" style=\"overflow: hidden; width: 100px; position: relative\">\
         <div style=\"float: left; height: 50px; width: 50px\"></div>\
         <div style=\"height: 40px\"></div>\
         <div id=\"b\" style=\"margin-top: 15px; clear: both\">\
         <div id=\"f\" style=\"width: 50px; height: 50px; float: left\"></div>\
         <div style=\"margin-top: -10px\"><span id=\"s\" style=\"display: inline-block; width: 50px; \
         height: 40px\"></span></div></div></div>";
    let r = rects("", body, &["o", "b", "f", "s"]);
    assert_eq!(r[0][3], 100.0);
    assert_eq!((r[1][1], r[2][1]), (50.0, 50.0));
    assert_eq!((r[3][0], r[3][1]), (50.0, 50.0));
}

/// WPT adjoining-float-nested-forced-clearance-002.html: внутри блока с принудительным clearance
/// поля {−20, 40, −30} и новый контекст форматирования, которому нет места рядом с float.
#[test]
fn wpt_adjoining_float_nested_forced_clearance_002() {
    let body = "<div id=\"o\" style=\"width: 100px\">\
         <div style=\"float: left; width: 25px; height: 10px\"></div>\
         <div style=\"float: right; width: 25px; height: 20px\"></div>\
         <div><div id=\"b\" style=\"clear: left\"><div>\
         <div style=\"margin-bottom: 40px; margin-top: -20px\"></div>\
         <div id=\"f\" style=\"float: left; width: 25px; height: 20px\"></div>\
         <div id=\"n\" style=\"overflow: hidden; width: 60px; height: 80px; margin-top: -30px\"></div>\
         </div></div></div></div>";
    let r = rects("", body, &["o", "b", "f", "n"]);
    assert_eq!(r[0], [0.0, 0.0, 100.0, 100.0]);
    assert_eq!(r[1], [0.0, 10.0, 100.0, 90.0]);
    assert_eq!(r[2], [0.0, 10.0, 25.0, 20.0]);
    assert_eq!(r[3], [25.0, 20.0, 60.0, 80.0]);
}

/// WPT adjoining-float-nested-forced-clearance-004.html: блок с `clear` внутри строчного `span`,
/// float в нём — в блоке высотой 10: всё на 50.
#[test]
fn wpt_adjoining_float_nested_forced_clearance_004() {
    let body = "<div style=\"overflow: hidden\"></div>\
         <div id=\"g1\" style=\"float: left; width: 100px; height: 50px\"></div>\
         <span><div id=\"b\" style=\"clear: both\"><div id=\"h\" style=\"height: 10px\">\
         <div id=\"g2\" style=\"float: left; width: 100px; height: 50px\"></div></div></div></span>";
    assert_eq!(
        tops("", body, &["g1", "b", "h", "g2"]),
        [0.0, 50.0, 50.0, 50.0]
    );
}

/// WPT clear-on-child-with-margins-2.html: поле 16 схлопывается через блоки, предполагаемое 16
/// выше низа правого float (20) — clearance, граница на 20; низ 100.
#[test]
fn wpt_clear_on_child_with_margins_2() {
    let body = "<div style=\"width: 100px; overflow: hidden\">\
         <div style=\"float: right; height: 20px; width: 50%\"></div>\
         <div><div style=\"float: left; height: 100px; width: 50%\"></div>\
         <div><div id=\"c\" style=\"clear: right; height: 80px; margin-top: 16px\"></div></div></div></div>";
    assert_eq!(tops("", body, &["c"]), [20.0]);
}

/// WPT clear-on-child-with-margins.html (без `top: -20px`): float 20–70, родитель на 20
/// (padding 1 + поле 19), ребёнок с `clear: left` и полем 25 — на низе float, 70.
#[test]
fn wpt_clear_on_child_with_margins() {
    let body = "<div style=\"position: relative\">\
         <div style=\"float: left; margin-top: 20px; width: 50px; height: 50px\"></div>\
         <div style=\"padding-top: 1px\"><div id=\"p\" style=\"margin-top: 19px; width: 100px\">\
         <div id=\"c\" style=\"clear: left; margin-top: 25px; width: 100px; height: 50px\"></div>\
         </div></div></div>";
    assert_eq!(tops("", body, &["p", "c"]), [20.0, 70.0]);
}

/// WPT no-clearance-due-to-large-margin.html: поле 150 уводит блок ниже float 100 — clearance
/// нет, блок с `clear` и его родитель на 151.
#[test]
fn wpt_no_clearance_due_to_large_margin() {
    let body = "<div style=\"float: left; width: 100px; height: 100px\"></div>\
         <div style=\"padding-top: 1px\"><div id=\"r\">\
         <div id=\"c\" style=\"clear: left; margin-top: 150px\"><br></div></div></div>";
    assert_eq!(tops("", body, &["r", "c"]), [151.0, 151.0]);
}

/// WPT negative-clearance-after-adjoining-float.html: пустой блок с `clear` и полем 200 после
/// примыкающего float — граница у низа float, контейнер 50, следующий блок на 50.
#[test]
fn wpt_negative_clearance_after_adjoining_float() {
    let body = "<div id=\"o\" style=\"width: 100px\">\
         <div style=\"float: left; width: 100px; height: 50px\"></div>\
         <div style=\"clear: left; margin-top: 200px\"></div></div>\
         <div id=\"n\" style=\"width: 100px; height: 50px\"></div>";
    let r = rects("", body, &["o", "n"]);
    assert_eq!((r[0][3], r[1][1]), (50.0, 50.0));
}

/// WPT clear-on-parent-with-margins-no-clearance.html (без `top: -51px`): поле 150 ребёнка
/// схлопнуто с полем 25 блока с `clear` — предполагаемое 151 ниже float (1–51), clearance нет.
#[test]
fn wpt_clear_on_parent_with_margins_no_clearance() {
    let body = "<div style=\"border-top: 1px solid white; position: relative; width: 100px\">\
         <div style=\"float: left; width: 100px; height: 50px\"></div>\
         <div id=\"b\" style=\"clear: left; margin-top: 25px\">\
         <div id=\"c\" style=\"height: 50px; margin-top: 150px\"></div></div></div>";
    assert_eq!(tops("", body, &["b", "c"]), [151.0, 151.0]);
}
