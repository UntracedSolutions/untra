#![forbid(unsafe_code)]
//! `CanvasRenderingContext2D.measureText`: `TextMetrics` отдаёт все значения `gfx::Font::measure_text`
//! (границы глифов, метрики шрифта, базовые линии), а не только `width`. Шрифт — DejaVu Sans
//! хоста из профиля linux-x64.

use std::sync::Arc;
use untra_page::{LoadOptions, Page};

fn eval(script: &str) -> String {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

#[test]
fn text_metrics_have_all_values() {
    let out = eval(
        r#"(()=>{
const x=document.createElement('canvas').getContext('2d');
x.font='16px "DejaVu Sans"';
const keys=['width','actualBoundingBoxLeft','actualBoundingBoxRight','fontBoundingBoxAscent','fontBoundingBoxDescent','actualBoundingBoxAscent','actualBoundingBoxDescent','hangingBaseline','alphabeticBaseline','ideographicBaseline'];
const m=x.measureText('Hxg');
const all=keys.every(k=>typeof m[k]==='number'&&Number.isFinite(m[k]));
x.textBaseline='top';
const t=x.measureText('Hxg');
x.textAlign='center';
const c=x.measureText('Hxg');
return JSON.stringify({all,w:m.width>0,ink:m.actualBoundingBoxRight>0&&m.actualBoundingBoxAscent>0&&m.actualBoundingBoxDescent>0,
 font:m.fontBoundingBoxAscent>0&&m.fontBoundingBoxDescent>0,
 alpha:Math.abs(m.alphabeticBaseline)===0,ideo:m.ideographicBaseline<0,hang:m.hangingBaseline>0,
 topShifts:t.fontBoundingBoxAscent<m.fontBoundingBoxAscent&&t.width===m.width,
 centerLeft:Math.abs(c.actualBoundingBoxLeft-(m.actualBoundingBoxLeft+m.width/2))<1e-9});
})()"#,
    );
    assert_eq!(
        out,
        r#"{"all":true,"w":true,"ink":true,"font":true,"alpha":true,"ideo":true,"hang":true,"topShifts":true,"centerLeft":true}"#
    );
}

/// Каждое поле `TextMetrics` равно полю прямого вызова `gfx::Font::measure_text` для того же шрифта
/// профиля (`emHeight*` — за флагом ExtendedTextMetrics, text_metrics.idl:53, у стабильного Chrome нет; шрифт, начертание, выравнивание и базовая линия по умолчанию).
#[test]
fn text_metrics_equal_direct_measure_text() {
    let out = eval(
        r#"(()=>{
const x=document.createElement('canvas').getContext('2d');
x.font='16px "DejaVu Sans"';
const m=x.measureText('Hxg');
return ['width','actualBoundingBoxLeft','actualBoundingBoxRight','fontBoundingBoxAscent','fontBoundingBoxDescent','actualBoundingBoxAscent','actualBoundingBoxDescent','hangingBaseline','alphabeticBaseline','ideographicBaseline'].map(k=>m[k]).join(' ');
})()"#,
    );
    let got: Vec<f64> = out.split(' ').map(|v| v.parse().expect("число")).collect();
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let fonts = untra_gfx::Fonts::new(&profile.fonts).expect("шрифты профиля");
    let query = untra_gfx::FontQuery { families: &["DejaVu Sans"], size_px: 16.0, weight: 400, italic: false };
    let m = fonts.font(&query).expect("DejaVu Sans").measure_text("Hxg", Default::default());
    let want = [
        m.width,
        m.actual_bounding_box_left,
        m.actual_bounding_box_right,
        m.font_bounding_box_ascent,
        m.font_bounding_box_descent,
        m.actual_bounding_box_ascent,
        m.actual_bounding_box_descent,
        m.hanging_baseline,
        m.alphabetic_baseline,
        m.ideographic_baseline,
    ];
    assert_eq!(got, want);
}
