#![forbid(unsafe_code)]
//! Запасное содержимое изображения (Blink `HTMLImageFallbackHelper`): сломанный `img` с `alt`
//! и без, размеры хозяина, `input type=image`. Шрифт задан явно (`16px/20px`), ожидания — из
//! `TreatImageAsReplaced`, `AdjustHostStyle`, `ImageRepresentsNothing` (html_image_fallback_helper.cc);
//! ширина текста — по эталонному `span` с тем же текстом.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// Не декодируется: `AAAA` — не растр (ошибка загрузки, `Content::Error`).
const BAD: &str = "data:image/png;base64,AAAA";

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    // Микрозадача загрузки `img` выполняется на контрольной точке скрипта: после неё — раскладка с итогом.
    p.evaluate("0").expect("контрольная точка");
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn doc(body: &str) -> Page {
    load(&format!(
        "<!DOCTYPE html><style>body {{ margin: 0; font: 16px/20px sans-serif }} div {{ margin: 0 }}</style><body>{body}"
    ))
}

/// Ширина и высота `getBoundingClientRect` элемента `id`.
fn size(p: &mut Page, id: &str) -> (f64, f64) {
    let s = p
        .evaluate(&format!("(() => {{ let r = {id}.getBoundingClientRect(); return r.width + ',' + r.height }})()"))
        .expect("размер");
    let (w, h) = s.split_once(',').expect("w,h");
    (w.parse().expect("w"), h.parse().expect("h"))
}

/// Блок: не замещаемый хозяин — `inline-block` ширины «значок 16 + текст», высоты строки 20.
/// `width`/`height` атрибутов сброшены (`AdjustHostStyle`: `alt` непуст — не `TreatImageAsReplaced`).
#[test]
fn broken_image_with_alt_is_text_box_in_standards_mode() {
    let mut p = doc(&format!(
        "<div><img id=i alt='broken alt' src='{BAD}' width=80 height=30></div><span id=t>broken alt</span>"
    ));
    let (tw, _) = size(&mut p, "t");
    // Плавающий значок 16 и строка текста: ширина по содержимому, высота — строка 20 (значок 16 ниже).
    assert_eq!(size(&mut p, "i"), (16.0 + tw, 20.0));
}

/// Пустой `alt` и заданные `width`/`height`: `has_no_alt_attribute` — `TreatImageAsReplaced`, хозяин
/// сохраняет 80×30 (контейнер `flow-root` с рамкой и значком внутри, `ShowAsReplaced`).
#[test]
fn empty_alt_with_dimensions_is_replaced_box() {
    let mut p = doc(&format!("<div><img id=i alt='' src='{BAD}' width=80 height=30></div>"));
    assert_eq!(size(&mut p, "i"), (80.0, 30.0));
}

#[test]
fn empty_alt_without_dimensions_collapses() {
    let mut p = doc(&format!("<div><img id=i alt='' src='{BAD}'></div>"));
    assert_eq!(size(&mut p, "i"), (0.0, 0.0));
}

/// Нет `alt` и `title`, `src` есть, размеров нет: значок показан (`ImageRepresentsNothing` ложно),
/// текста нет — только плавающий значок 16×16 в хозяине (контекст форматирования включает плавающие).
#[test]
fn no_alt_shows_icon_only() {
    let mut p = doc(&format!("<div><img id=i src='{BAD}'></div>"));
    assert_eq!(size(&mut p, "i"), (16.0, 16.0));
}

/// `title` заменяет `alt` (`HTMLImageElement::AltText`).
#[test]
fn title_is_alt_text() {
    let mut p = doc(&format!("<div><img id=i title='ttl' src='{BAD}'></div><span id=t>ttl</span>"));
    let (tw, _) = size(&mut p, "t");
    assert_eq!(size(&mut p, "i"), (16.0 + tw, 20.0));
}

/// Размеры меньше 18 — значок скрыт, рамки нет (`ImageSmallerThanAltImage`): 10×10 при пустом
/// `alt` — замещаемый ящик 10×10.
#[test]
fn small_replaced_fallback_keeps_size() {
    let mut p = doc(&format!("<div><img id=i alt='' src='{BAD}' width=10 height=10></div>"));
    assert_eq!(size(&mut p, "i"), (10.0, 10.0));
}

/// `display: block`: ширина — вся доступная (окно профиля, 929), высота — строка текста 20 (хозяин не сбрасывается
/// в `inline-block`, `AdjustHostStyle` трогает только `display: inline`).
#[test]
fn block_fallback_fills_width() {
    let mut p = doc(&format!("<div><img id=i style='display:block' alt='x' src='{BAD}'></div>"));
    assert_eq!(size(&mut p, "i"), (929.0, 20.0));
}

/// Нет источника и непустой `alt` — запасное содержимое (`NoImageResourceToLoad`); пустой `alt` или
/// его отсутствие — основное содержимое 0×0.
#[test]
fn image_without_src() {
    let mut p = doc("<div><img id=a alt='no src'><img id=b alt=''><img id=c></div><span id=t>no src</span>");
    let (tw, _) = size(&mut p, "t");
    assert_eq!(size(&mut p, "a"), (16.0 + tw, 20.0));
    assert_eq!(size(&mut p, "b"), (0.0, 0.0));
    assert_eq!(size(&mut p, "c"), (0.0, 0.0));
}

/// Квирки: одна сторона задаёт обе (`AdjustHostStyle`), и с размерами хозяин замещаемый независимо
/// от `alt` (`TreatImageAsReplaced`): `width=40` → 40×40, а в строгом режиме тот же `img` — текст.
#[test]
fn quirks_symmetric_dimensions_replaced() {
    let mut p = load(&format!("<body style='margin:0;font:16px/20px sans-serif'><img id=i alt='alt' src='{BAD}' width=40>"));
    assert_eq!(size(&mut p, "i"), (40.0, 40.0));
}

/// `input type=image` без `src`: `AltText()` — «Submit» (`IDS_FORM_INPUT_ALT`); `inline-block`
/// ширины «значок 16 + текст», рамки и отступы сброшены (`html.css`).
#[test]
fn input_image_without_src() {
    let mut p = doc(
        "<div><input id=i type=image style='font:16px/20px sans-serif'></div><span id=t>Submit</span>",
    );
    let (tw, _) = size(&mut p, "t");
    assert_eq!(size(&mut p, "i"), (16.0 + tw, 20.0));
}

/// Пустой `alt` у `input type=image` — `AltText()` пуст, запасного содержимого нет: замещаемый 0×0.
#[test]
fn input_image_empty_alt() {
    let mut p = doc("<div><input id=i type=image alt='' style='font:16px/20px sans-serif'></div>");
    assert_eq!(size(&mut p, "i"), (0.0, 0.0));
}

/// Дети запасного содержимого странице не видны.
#[test]
fn shadow_content_is_not_in_dom() {
    let mut p = doc(&format!("<div><img id=i alt='x' src='{BAD}'></div>"));
    assert_eq!(
        p.evaluate("[i.childNodes.length, i.children.length, document.querySelectorAll('#alttext, #alttext-container').length].join()").expect("dom"),
        "0,0,0"
    );
}

/// Итератор XPath и кэш коллекции переживают смену состояния картинки: загрузка не меняет DOM,
/// версия дерева не двигается (`iterateNext` не бросает `InvalidStateError`).
#[test]
fn image_state_change_keeps_dom_iterators() {
    let mut p = doc("");
    // Итератор и коллекция заведены после вставки, до микрозадачи загрузки (она сменит состояние).
    p.evaluate(&format!(
        "(() => {{ let i = new Image(); i.alt = 'x'; i.src = '{BAD}'; document.body.appendChild(i); window.i = i; \
         window.it = document.evaluate('//img', document, null, 4); window.col = document.getElementsByTagName('img'); window.c0 = col[0] }})()"
    ))
    .expect("вставка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    assert_eq!(
        p.evaluate("(() => { try { return String(it.iterateNext() === i) + (col[0] === c0) } catch (e) { return e.name } })()").expect("итератор"),
        "truetrue"
    );
}

/// Обновление изображения ещё в микрозадаче (`pending_task_`, `image_still_loading`): основное
/// содержимое (0×0), не запасное; замер сразу после `src` и вставки — без контрольной точки.
#[test]
fn pending_update_is_main_content() {
    let mut p = doc("");
    let w = p
        .evaluate(&format!("(() => {{ let i = new Image(); i.alt = 'alt text'; i.src = '{BAD}'; document.body.appendChild(i); return i.offsetWidth + ',' + i.offsetHeight }})()"))
        .expect("замер");
    assert_eq!(w, "0,0");
}
