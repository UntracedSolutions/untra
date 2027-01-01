//! Вычисленные стили через `untra-dom` (ADR 040, задача 4): таблицы `<style>` по порядку
//! документа, атрибут `style`, инвалидация по мутациям (атрибуты, дерево, текст `<style>`,
//! цель `:target`), медиа-среда и шрифт по умолчанию из профиля, порядок `getComputedStyle`.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load_with(html: &str, profile: Option<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn load(html: &str) -> Page {
    load_with(html, Some(profile()))
}

fn ev(p: &mut Page, src: &str) {
    p.evaluate(src).expect("сценарий");
}

/// Значение свойства `prop` элемента `id`.
fn get(p: &mut Page, id: &str, prop: &str) -> String {
    let all = p.computed_style(id).expect("стиль");
    all.into_iter()
        .find(|(n, _)| n == prop)
        .and_then(|(_, v)| v)
        .unwrap_or_else(|| "<нет>".into())
}

#[test]
fn style_elements_in_document_order() {
    let mut p = load(
        "<!DOCTYPE html><style>#x { order: 1; flex-grow: 0.5 } p { order: 2 }</style>
         <p id=x>x</p><style>#x { order: 3 }</style><style type=text/plain>#x { flex-grow: 0.25 }</style>",
    );
    assert_eq!(get(&mut p, "x", "order"), "3");
    assert_eq!(get(&mut p, "x", "flex-grow"), "0.5");
}

#[test]
fn style_attribute_and_importance() {
    let mut p = load(
        "<!DOCTYPE html><style>#x { order: 1 } #y { order: 1 !important } #w { order: 1 !important }</style>
         <p id=x style='order: 2; flex-grow: 0.5 !important; flex-grow: 0.25'>x</p>
         <p id=y style='order: 5'>y</p><p id=z style='order: 4; order: nope; }'>z</p>
         <p id=w style='order: 6 !important'>w</p>",
    );
    assert_eq!(get(&mut p, "x", "order"), "2");
    // Важное объявление атрибута перекрывает обычный повтор после него.
    assert_eq!(get(&mut p, "x", "flex-grow"), "0.5");
    assert_eq!(get(&mut p, "y", "order"), "1");
    assert_eq!(get(&mut p, "z", "order"), "4");
    // Важное объявление атрибута перекрывает важное объявление автора.
    assert_eq!(get(&mut p, "w", "order"), "6");
}

#[test]
fn parser_adds_attributes_to_body() {
    let mut p = load("<!DOCTYPE html><p>x</p>");
    ev(&mut p, "document.open(); document.write('<p id=x>x</p>')");
    assert_eq!(get(&mut p, "x", "order"), "0");
    // Второй `<body>` добавляет атрибуты первому (HTML «in body», start tag `body`).
    ev(&mut p, "document.write('<body id=b style=\"order: 3\">')");
    assert_eq!(get(&mut p, "b", "order"), "3");
    ev(&mut p, "document.close()");
}

#[test]
fn invalidation_by_mutations() {
    let mut p = load(
        "<!DOCTYPE html><style id=s>.a { order: 1 }</style><div id=d><p id=x>x</p></div>",
    );
    assert_eq!(get(&mut p, "x", "order"), "0");
    // Атрибут `class`.
    ev(&mut p, "x.className = 'a'");
    assert_eq!(get(&mut p, "x", "order"), "1");
    // Текст `<style>`.
    ev(&mut p, "s.textContent = '.a { order: 2 }'");
    assert_eq!(get(&mut p, "x", "order"), "2");
    ev(&mut p, "s.firstChild.data = '.a { order: 3 }'");
    assert_eq!(get(&mut p, "x", "order"), "3");
    // Дерево: новая таблица и комбинатор по родителю.
    ev(&mut p, "const t = document.createElement('style'); t.id = 't'; t.textContent = '.b > p { order: 4 }'; document.head.append(t)");
    assert_eq!(get(&mut p, "x", "order"), "3");
    ev(&mut p, "d.className = 'b'");
    assert_eq!(get(&mut p, "x", "order"), "4");
    ev(&mut p, "t.remove()");
    assert_eq!(get(&mut p, "x", "order"), "3");
    // Атрибут `style` и его удаление.
    ev(&mut p, "x.setAttribute('style', 'order: 9')");
    assert_eq!(get(&mut p, "x", "order"), "9");
    ev(&mut p, "x.removeAttribute('style')");
    assert_eq!(get(&mut p, "x", "order"), "3");
    // Соседний комбинатор: вставка перед элементом.
    ev(&mut p, "s.textContent = 'i + p { order: 5 }'; d.prepend(document.createElement('i'))");
    assert_eq!(get(&mut p, "x", "order"), "5");
    // Элемент вне документа — стиля нет.
    ev(&mut p, "x.remove()");
    assert!(p.computed_style("x").is_none());
}

#[test]
fn inheritance_and_default_font_from_profile() {
    let mut p = load(
        "<!DOCTYPE html><style>#d { font-size: 2em } #x { font-size: 0.5em }</style>
         <div id=d><p id=x>x</p></div><p id=r>r</p>",
    );
    let standard = profile().fonts.default_sizes.standard;
    assert_eq!(get(&mut p, "r", "font-size"), format!("{standard}px"));
    assert_eq!(get(&mut p, "d", "font-size"), format!("{}px", standard * 2));
    assert_eq!(get(&mut p, "x", "font-size"), format!("{standard}px"));
}

#[test]
fn media_from_profile() {
    let pr = profile();
    let w = pr.screen.window.inner_width;
    let scheme = match pr.features.media_queries.prefers_color_scheme {
        untra_profile::types::ColorScheme::Light => "light",
        untra_profile::types::ColorScheme::Dark => "dark",
    };
    let html = format!(
        "<!DOCTYPE html><style>
           @media (min-width: {w}px) {{ #x {{ order: 1 }} }}
           @media (min-width: {}px) {{ #x {{ flex-grow: 0.5 }} }}
           @media (prefers-color-scheme: {scheme}) {{ #y {{ order: 2 }} }}
         </style><style media=print>#y {{ flex-grow: 0.5 }}</style>
         <style media='(max-width: {w}px)'>#z {{ order: 3 }}</style>
         <p id=x>x</p><p id=y>y</p><p id=z>z</p>",
        w + 1
    );
    let mut p = load(&html);
    assert_eq!(get(&mut p, "x", "order"), "1");
    assert_eq!(get(&mut p, "x", "flex-grow"), "0");
    assert_eq!(get(&mut p, "y", "order"), "2");
    assert_eq!(get(&mut p, "y", "flex-grow"), "0");
    assert_eq!(get(&mut p, "z", "order"), "3");
}

#[test]
fn pseudo_classes_from_state() {
    let mut p = load(
        "<!DOCTYPE html><style>:target { order: 7 } input:checked { order: 8 }</style>
         <p id=x>x</p><input id=c type=checkbox>",
    );
    assert_eq!(get(&mut p, "x", "order"), "0");
    ev(&mut p, "location.hash = 'x'");
    assert_eq!(get(&mut p, "x", "order"), "7");
    assert_eq!(get(&mut p, "c", "order"), "0");
    ev(&mut p, "c.checked = true");
    assert_eq!(get(&mut p, "c", "order"), "8");
}

#[test]
fn computed_order_and_custom_properties() {
    let mut p = load("<!DOCTYPE html><p id=x style='--b: 1; --a: 2'>x</p>");
    let names: Vec<String> = p.computed_style("x").expect("стиль").into_iter().map(|(n, _)| n).collect();
    // Порядок Blink: сначала свойства без префикса по имени, затем `-webkit-*`, затем `--*`.
    assert_eq!(names.first().map(String::as_str), Some("accent-color"));
    let first_prefixed = names.iter().position(|n| n.starts_with('-')).expect("префиксные");
    let customs: Vec<&str> = names.iter().filter(|n| n.starts_with("--")).map(String::as_str).collect();
    assert!(names[..first_prefixed].windows(2).all(|w| w[0] < w[1]));
    assert_eq!(customs.len(), 2);
    assert!(names[names.len() - 2..].iter().all(|n| n.starts_with("--")));
}

/// Имена `--*` — в порядке набора стиля (обход хеш-таблицы Blink), а не объявлений:
/// один набор, записанный в разном порядке и унаследованный, даёт одну последовательность.
#[test]
fn custom_property_order_independent_of_declarations() {
    let mut p = load(
        "<!DOCTYPE html><p id=x style='--b: 1; --a: 2; --c: 3; --d: 4'>x</p>
         <p id=y style='--d: 4; --c: 3; --a: 2; --b: 1'>y</p>
         <div style='--c: 3; --a: 2'><p id=z style='--d: 4; --b: 1'>z</p></div>",
    );
    let customs = |p: &mut Page, id: &str| -> Vec<(String, Option<String>)> {
        p.computed_style(id).expect("стиль").into_iter().filter(|(n, _)| n.starts_with("--")).collect()
    };
    let x = customs(&mut p, "x");
    assert_eq!(x.len(), 4);
    assert_eq!(customs(&mut p, "y"), x);
    assert_eq!(customs(&mut p, "z"), x);
    let mut sorted: Vec<&str> = x.iter().map(|(n, _)| n.as_str()).collect();
    sorted.sort_unstable();
    assert_eq!(sorted, ["--a", "--b", "--c", "--d"]);
    let a = x.iter().find(|(n, _)| n == "--a").and_then(|(_, v)| v.as_deref());
    assert_eq!(a, Some("2"));
}

#[test]
fn no_profile_no_style() {
    let mut p = load_with("<!DOCTYPE html><p id=x>x</p>", None);
    assert!(p.computed_style("x").is_none());
}

const ROOT_FAMILY_HTML: &str = "<!DOCTYPE html><details id=d><summary>s</summary>x</details>";
const ROOT_FAMILY_JS: &str = "[getComputedStyle(document.documentElement).fontFamily, \
    getComputedStyle(document.body).fontFamily, \
    getComputedStyle(document.getElementById('d')).fontFamily].join('|')";

/// Вычисленное `font-family` корня и унаследованное — настройка «стандартный шрифт» профиля
/// (`fonts.defaults.standard_setting`), а не нарисованная гарнитура `fonts.defaults.standard`.
#[test]
fn root_font_family_is_standard_setting_of_profile() {
    let linux: Profile = untra_profile::load(include_str!(
        "../../../profile/examples/linux-x64-cft157-ref.json"
    ))
    .expect("профиль linux");
    let setting = linux.fonts.defaults.standard_setting.clone().expect("настройка в эталоне");
    assert_ne!(setting, linux.fonts.defaults.standard, "настройка и гарнитура — разные понятия");
    let quoted = format!("\"{setting}\"");
    let mut p = load_with(ROOT_FAMILY_HTML, Some(linux));
    let got = p.evaluate(ROOT_FAMILY_JS).expect("сценарий");
    assert_eq!(got, format!("{quoted}|{quoted}|{quoted}"));
}

/// Без настройки (в профиле её может не быть) страница видит `fonts.defaults.standard`. Настройка
/// снята явно, а гарнитура — не та, что у неё была: видно, что значение взято из `standard`.
#[test]
fn root_font_family_without_setting_is_standard() {
    let mut prof = profile();
    let setting = prof.fonts.defaults.standard_setting.take().expect("настройка в эталоне");
    prof.fonts.defaults.standard = prof.fonts.defaults.sans_serif.clone();
    let name = prof.fonts.defaults.standard.clone();
    assert_ne!(name, setting);
    let mut p = load_with(ROOT_FAMILY_HTML, Some(prof));
    let got = p.evaluate(ROOT_FAMILY_JS).expect("сценарий");
    assert!(got.contains(&name), "{got}");
}

/// `lh`/`rlh` при `line-height: normal` (Blink `ComputedLineHeight`: `LineSpacing` первичного
/// шрифта, целое число px — `round(ascent)+round(descent)+round(line_gap)`): строка блока с текстом
/// при `normal` раскладывается по тем же метрикам, значит её высота и есть ожидаемая `1lh`.
/// Ожидания выведены из раскладки шрифта профиля, а не зашиты.
#[test]
fn lh_with_normal_line_height_is_line_spacing_of_font() {
    let linux: Profile =
        untra_profile::load(include_str!("../../../profile/examples/linux-x64-cft157-ref.json"))
            .expect("профиль linux");
    let mut p = load_with(
        "<style>html{font-size:20px} .t{width:300px} \
         #a{height:2lh} #b{font-size:40px;height:1lh} #c{font-size:40px;height:1rlh}</style>\
         <div class=t id=a></div><div class=t id=b></div><div class=t id=c></div>\
         <div class=t id=ra style='font-size:20px'>x</div>\
         <div class=t id=rb style='font-size:40px'>x</div>",
        Some(linux),
    );
    let px = |p: &mut Page, id: &str| -> f64 {
        let js = format!("document.getElementById('{id}').getBoundingClientRect().height");
        let v = p.evaluate(&js).expect("сценарий");
        v.parse().unwrap_or_else(|_| panic!("{id}: {v}"))
    };
    let line20 = px(&mut p, "ra");
    let line40 = px(&mut p, "rb");
    assert!(line20 > 0.0 && line40 > line20, "{line20} {line40}");
    assert_eq!(line20.fract(), 0.0, "LineSpacing — целое");
    assert_eq!(px(&mut p, "a"), 2.0 * line20);
    assert_eq!(px(&mut p, "b"), line40);
    // `rlh` — строка корня (20px), а не элемента.
    assert_eq!(px(&mut p, "c"), line20);
}

/// `quirks.css` (Blink `CSSDefaultStyleSheets::quirks_style_sheet_`): `table` сбрасывает
/// унаследованные свойства только в режиме quirks.
#[test]
fn quirks_css_table_resets_inherited() {
    let body = "<center id=c style='font-size:20px;line-height:30px;white-space:pre;font-weight:bold'>\
                <table id=t><tr><td id=d>x</td></tr></table></center>";
    let mut q = load(body);
    assert_eq!(get(&mut q, "c", "text-align"), "-webkit-center");
    assert_eq!(get(&mut q, "t", "text-align"), "start");
    assert_eq!(get(&mut q, "t", "font-size"), "16px");
    assert_eq!(get(&mut q, "t", "line-height"), "normal");
    assert_eq!(get(&mut q, "t", "white-space-collapse"), "collapse");
    assert_eq!(get(&mut q, "t", "text-wrap-mode"), "wrap");
    assert_eq!(get(&mut q, "t", "font-weight"), "400");
    assert_eq!(get(&mut q, "d", "text-align"), "start");
    drop(q);
    let mut s = load(&format!("<!DOCTYPE html>{body}"));
    assert_eq!(get(&mut s, "t", "text-align"), "-webkit-center");
    assert_eq!(get(&mut s, "t", "font-size"), "20px");
    assert_eq!(get(&mut s, "t", "line-height"), "30px");
    assert_eq!(get(&mut s, "t", "white-space-collapse"), "preserve");
    assert_eq!(get(&mut s, "t", "font-weight"), "700");
    drop(s);
    // limited quirks (transitional XHTML с системным идентификатором) лист не подключает.
    let mut l = load(&format!(
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">{body}"
    ));
    assert_eq!(get(&mut l, "t", "text-align"), "-webkit-center");
}

#[test]
fn quirks_css_img_align_margins() {
    let body = "<img id=l align=LEFT><img id=r align=right><img id=n>";
    let mut q = load(body);
    assert_eq!(get(&mut q, "l", "margin-right"), "3px");
    assert_eq!(get(&mut q, "l", "margin-left"), "0px");
    assert_eq!(get(&mut q, "r", "margin-left"), "3px");
    assert_eq!(get(&mut q, "r", "margin-right"), "0px");
    assert_eq!(get(&mut q, "n", "margin-right"), "0px");
    drop(q);
    let mut s = load(&format!("<!DOCTYPE html>{body}"));
    assert_eq!(get(&mut s, "l", "margin-right"), "0px");
    assert_eq!(get(&mut s, "r", "margin-left"), "0px");
}

#[test]
fn quirks_css_text_field_box_sizing() {
    let body = "<input id=a><input id=b type=image><textarea id=c></textarea>";
    let mut q = load(body);
    assert_eq!(get(&mut q, "a", "box-sizing"), "border-box");
    assert_eq!(get(&mut q, "b", "box-sizing"), "content-box");
    assert_eq!(get(&mut q, "c", "box-sizing"), "border-box");
    drop(q);
    let mut s = load(&format!("<!DOCTYPE html>{body}"));
    assert_eq!(get(&mut s, "a", "box-sizing"), "content-box");
    assert_eq!(get(&mut s, "c", "box-sizing"), "content-box");
}

#[test]
fn quirks_css_form_margin_block_end() {
    let body = "<form id=f style='font-size:20px'>a</form>";
    let mut q = load(body);
    assert_eq!(get(&mut q, "f", "margin-bottom"), "20px");
    assert_eq!(get(&mut q, "f", "margin-top"), "0px");
    drop(q);
    let mut s = load(&format!("<!DOCTYPE html>{body}"));
    assert_eq!(get(&mut s, "f", "margin-bottom"), "0px");
}

#[test]
fn quirks_css_list_style_position() {
    let body = "<div><li id=a>a</li></div><ul><li id=b>b</li></ul><li id=c>c<ul id=d><li id=e>e</li></ul></li>";
    let mut q = load(body);
    assert_eq!(get(&mut q, "a", "list-style-position"), "inside");
    assert_eq!(get(&mut q, "b", "list-style-position"), "outside");
    assert_eq!(get(&mut q, "c", "list-style-position"), "inside");
    assert_eq!(get(&mut q, "d", "list-style-position"), "outside");
    assert_eq!(get(&mut q, "e", "list-style-position"), "outside");
    drop(q);
    let mut s = load(&format!("<!DOCTYPE html>{body}"));
    assert_eq!(get(&mut s, "a", "list-style-position"), "outside");
}

/// Режим документа читается при каждой пересборке стилей: `document.write` без doctype в
/// открытом документе даёт quirks.
#[test]
fn quirks_css_follows_document_mode() {
    let mut p = load("<!DOCTYPE html><center><table id=t><tr><td>x</td></tr></table></center>");
    assert_eq!(get(&mut p, "t", "text-align"), "-webkit-center");
    ev(&mut p, "document.open(); document.write('<center><table id=t><tr><td>x</td></tr></table></center>'); document.close()");
    assert_eq!(get(&mut p, "t", "text-align"), "start");
}
