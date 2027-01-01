#![forbid(unsafe_code)]
//! `attr()` в каскаде: любой атрибут живого узла (Blink `StyleCascade::ResolveAttrInto`,
//! style_cascade.cc; WPT `css/css-values/attr-*`). Ожидания выведены из кода Blink и файлов
//! `-expected.txt` Chrome, съёмки нет.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

/// Пути запросов картинок; ответ — пустая картинка.
#[derive(Default)]
struct Net(Mutex<Vec<String>>);

impl ResourceLoader for Net {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        if path.ends_with(".png") {
            self.0.lock().unwrap().push(path);
        }
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), "image/png".into())],
            body: Vec::new(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

/// `C` — `content` псевдоэлемента, `Q` — своё свойство элемента, `$` — элемент по селектору.
const PRELUDE: &str = "<!DOCTYPE html><meta charset=utf-8><script>
const $ = (s, r = document) => r.querySelector(s);
const C = (e, p = '::before') => getComputedStyle(e, p).content;
const Q = (e, n = '--q') => getComputedStyle(e).getPropertyValue(n);
</script>";

fn load(html: &str) -> Page {
    load_from(html, Arc::default())
}

fn load_from(html: &str, net: Arc<Net>) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        profile: Some(Arc::new(profile)),
        loader: Some(net),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("{PRELUDE}{html}").as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

/// `js` — список значений; сравнение через пробел.
fn check(p: &mut Page, js: &str, want: &str) {
    assert_eq!(p.evaluate(&format!("[{js}].join(' ')")).expect("сценарий"), want, "{js}");
}

/// Соседи с одними правилами и разными значениями: стиль первого второму не достаётся.
#[test]
fn neighbours_do_not_share() {
    let mut p = load(
        "<style>i::before{content:attr(data-a)} b{--q:attr(data-a)}</style>\
         <i data-a=1></i><i data-a=2></i><i></i><i data-a=1></i>\
         <b data-a=1></b><b data-a=2></b><b></b><b data-a=1></b>",
    );
    check(&mut p, "...[...document.querySelectorAll('i')].map(e => C(e))", r#""1" "2" "" "1""#);
    check(&mut p, "...[...document.querySelectorAll('b')].map(e => Q(e))", r#""1" "2" '' "1""#);
}

/// Смена и снятие атрибута: псевдоэлемент, сам элемент, потомок через `var()`; сосед прежний.
#[test]
fn attribute_changes_are_seen() {
    let mut p = load(
        "<style>i::before{content:attr(data-a)} b{--q:attr(data-a)} u::after{content:var(--q)}</style>\
         <i data-a=1></i><i data-a=2></i><b data-a=1><u></u></b><b data-a=2><u></u></b>",
    );
    let all = "C($('i')), C($('i+i')), Q($('b')), C($('b u'), '::after'), Q($('b+b'))";
    check(&mut p, all, r#""1" "2" "1" "1" "2""#);
    p.evaluate("for (const s of ['i', 'b']) $(s).setAttribute('data-a', '7')").unwrap();
    check(&mut p, all, r#""7" "2" "7" "7" "2""#);
    p.evaluate("for (const s of ['i', 'b']) $(s).removeAttribute('data-a')").unwrap();
    check(&mut p, "C($('i')), C($('i+i')), Q($('b')), Q($('b+b'))", r#""" "2" '' "2""#);
    p.evaluate("for (const s of ['i', 'b']) $(s).dataset.a = '8'").unwrap();
    check(&mut p, all, r#""8" "2" "8" "8" "2""#);
}

/// Смена таблиц между правками атрибута (WPT `attr-invalidation-after-stylesheet-change`).
#[test]
fn attribute_changes_after_sheet_change() {
    let mut p = load("<style>#t{--q:attr(data-a)}</style><p id=t data-a=1></p>");
    check(&mut p, "Q($('#t'))", r#""1""#);
    p.evaluate("const s = document.createElement('style'); s.textContent = '#no{color:red}'; document.head.append(s); getComputedStyle(document.body).color").unwrap();
    for v in ["2", "3"] {
        p.evaluate(&format!("$('#t').setAttribute('data-a', '{v}')")).unwrap();
        check(&mut p, "Q($('#t'))", &format!("\"{v}\""));
    }
}

/// Имена без особого смысла для стилей и атрибуты, у которых он есть; `style=""`, `::marker`.
#[test]
fn any_attribute_name() {
    let mut p = load(
        "<style>a{--t:attr(title);--c:attr(class);--h:attr(href);--i:attr(id)} li::marker{content:attr(icon, '* ')}</style>\
         <a id=x title=T class='k m' href='/p?q#r' style='--q:attr(data-a)' data-a=S></a><ul><li icon='$ '><li></ul>",
    );
    check(
        &mut p,
        "...['--t', '--c', '--h', '--i', '--q'].map(n => Q($('a'), n)), C($('li'), '::marker'), C($('li+li'), '::marker')",
        r#""T" "k m" "/p?q#r" "x" "S" "$ " "* ""#,
    );
    p.evaluate("$('a').className = 'z'; $('a').title = 'U'; $('li').setAttribute('icon', '@')").unwrap();
    check(&mut p, "Q($('a'), '--c'), Q($('a'), '--t'), C($('li'), '::marker')", r#""z" "U" "@""#);
}

/// `LowercaseIfNecessary` — только у HTML-элемента; пространства имён `attr()` не видит.
/// Документ XHTML — `xml_documents::attr_in_xhtml_keeps_case`.
#[test]
fn name_case_and_namespace() {
    let mut p = load(
        "<style>p,g{--a:attr(data-a);--b:attr(DATA-A);--c:attr(camelCase);--d:attr(href)}</style>\
         <p data-a=1></p><svg><g data-a=1></g></svg>",
    );
    p.evaluate(
        "for (const s of ['p', 'g']) { $(s).setAttributeNS(null, 'camelCase', '2'); \
         $(s).setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '3'); }",
    )
    .unwrap();
    let all = |s: &str| format!("...['--a', '--b', '--c', '--d'].map(n => Q($('{s}'), n))");
    check(&mut p, &all("p"), r#""1" "1" '' ''"#);
    check(&mut p, &all("g"), r#""1" '' "2" ''"#);
}

/// Пустой атрибут — пустая строка, а не отсутствие: запасное значение — только без атрибута.
#[test]
fn empty_attribute_and_fallback() {
    let mut p = load(
        "<style>i::before{content:attr(data-a, 'запас')} i{--q:attr(data-a, 'f');--w:attr(data-a)}</style>\
         <i data-a></i><i></i>",
    );
    let all = "C($('i')), Q($('i')), Q($('i'), '--w'), C($('i+i')), Q($('i+i')), Q($('i+i'), '--w')";
    // Вид кавычек запасного значения своего свойства — как в таблице.
    check(&mut p, all, r#""" "" "" "запас" 'f' ''"#);
    p.evaluate("$('i').removeAttribute('data-a'); $('i+i').setAttribute('data-a', '')").unwrap();
    check(&mut p, all, r#""запас" 'f' '' "" "" """#);
}

/// Тень: `:host` читает хозяина, `::slotted()` — вставленный элемент (Chrome,
/// `attr-pseudo-element-originating-expected.txt`). `::part()` — долг `style`, здесь не проверен.
#[test]
fn shadow_tree() {
    let mut p = load(
        "<div id=h data-a=H><u data-a=U></u></div><script>
         $('#h').attachShadow({mode: 'open'}).innerHTML = `<style>:host{--h:attr(data-a)} ::slotted(u){--q:attr(data-a)}
         s::before{content:attr(data-a)}</style><s data-a=S></s><slot data-a=L></slot>`;
         const R = $('#h').shadowRoot;</script>",
    );
    let all = "Q($('#h'), '--h'), Q($('u')), C($('s', R))";
    check(&mut p, all, r#""H" "U" "S""#);
    p.evaluate("for (const e of [$('#h'), $('u'), $('s', R)]) e.setAttribute('data-a', e.localName)").unwrap();
    check(&mut p, all, r#""div" "u" "s""#);
}

/// Документ кадра: свой узел, правка атрибута из родителя.
#[test]
fn frame_document() {
    let mut p = load(
        "<iframe srcdoc='<!DOCTYPE html><style>i::before{content:attr(data-a)}</style><i data-a=1></i><i data-a=2></i>'></iframe>",
    );
    let all = "...[...$('iframe').contentDocument.querySelectorAll('i')].map(e => $('iframe').contentWindow.getComputedStyle(e, '::before').content)";
    check(&mut p, all, r#""1" "2""#);
    p.evaluate("$('iframe').contentDocument.querySelector('i').setAttribute('data-a', '3')").unwrap();
    check(&mut p, all, r#""3" "2""#);
}

/// Значение кадра `@keyframes` берётся у анимируемого элемента.
#[test]
fn keyframes() {
    let mut p = load(
        "<style>@keyframes k{from,to{opacity:attr(data-a number)}} i{animation:k 10s paused}</style>\
         <i data-a=.5></i><i data-a=.25></i>",
    );
    check(&mut p, "...[...document.querySelectorAll('i')].map(e => getComputedStyle(e).opacity)", "0.5 0.25");
}

/// Раскладка: ширина `::before` — по тексту атрибута, на первом чтении и после правок. Стили до
/// раскладки не спрашиваются.
#[test]
fn layout_uses_the_text() {
    let mut p = load(
        "<style>i{display:inline-block} #a::before{content:attr(data-a)} #b::before{content:'some text'} #c::before{content:'longer some text'}</style>\
         <i id=a data-a='some text'></i><i id=b></i><i id=c></i>",
    );
    let same = |s: &str| format!("$('#a').offsetWidth > 0, $('#a').offsetWidth === $('{s}').offsetWidth");
    check(&mut p, &same("#b"), "true true");
    p.evaluate("$('#a').setAttribute('data-a', 'longer some text')").unwrap();
    check(&mut p, &same("#c"), "true true");
    p.evaluate("$('#a').removeAttribute('data-a')").unwrap();
    check(&mut p, "$('#a').offsetWidth", "0");
}

/// Элемент `<i>` с атрибутами `attrs` и объявлениями `css`: `background-image` и запросы картинок.
fn background(head: &str, attrs: &str, css: &str) -> (String, Vec<String>) {
    let net = Arc::new(Net::default());
    let mut p = load_from(&format!("<style>{head} i{{{css}}}</style><b><i {attrs}></i></b>"), net.clone());
    let image = p.evaluate("getComputedStyle($('i')).backgroundImage").expect("сценарий");
    let seen = net.0.lock().unwrap().clone();
    (image, seen)
}

/// Адрес из `attr()` делает объявление недействительным, запроса нет (css-values-5 `#attr-security`,
/// WPT `attr-security.html`, `attr-security-animation.html`): прямо, через `var()`, запасным
/// значением, у сокращения.
#[test]
fn tainted_address_is_not_requested() {
    let u = "data-u=/bad.png data-t=image/png";
    for (head, css) in [
        ("", "background-image:image-set(attr(data-u) 1x)"),
        ("", "background-image:-webkit-image-set(attr(data-u) 1x)"),
        ("", "background:image-set(attr(data-u) 1x)"),
        ("", "--u:attr(data-u);background-image:image-set(var(--u) 1x)"),
        ("", "--u:attr(data-u);--v:var(--u);background:image-set(var(--v) 1x)"),
        ("", "background-image:image-set(var(--no, attr(data-u)) 1x)"),
        // Запасное значение `attr()` помечено всегда, и записанное в таблице.
        ("", "background-image:image-set(attr(data-no, \"/bad.png\") 1x)"),
        ("", "background-image:attr(data-no, url(/bad.png))"),
        ("", "background-image:attr(data-no, url(\"/bad.png\"))"),
        // Метка `var()` — на всё значение свойства.
        ("", "--u:\"/bad.png\" type(attr(data-t));background-image:image-set(var(--u))"),
        ("@keyframes k{from,to{--u:attr(data-u)}}", "animation:k 10s paused;background-image:image-set(var(--u) 1x)"),
        ("", "background-image:url(/bad.png), image-set(attr(data-u) 1x)"),
    ] {
        assert_eq!(background(head, u, css), ("none".to_owned(), vec![]), "{head} {css}");
    }
    let (image, seen) = background("b{--u:attr(data-no, \"/bad.png\")}", "", "background-image:image-set(var(--u) 1x)");
    assert_eq!((&*image, seen), ("none", vec![]), "значение родителя");
}

/// То же у остальных свойств с картинкой и их сокращений; рядом — что обычный адрес они принимают.
/// Сокращения `border-image` разбор `css` пока не знает.
#[test]
fn tainted_address_in_other_properties() {
    for (prop, longhand, initial) in [
        ("mask-image", "mask-image", "none"),
        ("mask", "mask-image", "none"),
        ("border-image-source", "border-image-source", "none"),
        ("list-style-image", "list-style-image", "none"),
        ("list-style", "list-style-image", "none"),
        ("content", "content", "normal"),
    ] {
        let run = |source: &str| {
            let net = Arc::new(Net::default());
            let html = format!("<style>i{{{prop}:image-set({source} 1x)}}</style><i data-u=/bad.png></i>");
            let mut p = load_from(&html, net.clone());
            let value = p.evaluate(&format!("Q($('i'), '{longhand}')")).expect("сценарий");
            (value, net.0.lock().unwrap().clone())
        };
        let (value, _) = run("\"/ok.png\"");
        assert!(value.contains("https://a.test/ok.png"), "{prop}: {value}");
        assert_eq!(run("attr(data-u)"), (initial.to_owned(), vec![]), "{prop}");
    }
}

/// Помечена только подстановка, а не всё объявление: адрес рядом с ней действителен и
/// запрашивается. Запрос виден у `url()`: картинку `image-set()` движок пока не выбирает (долг `dom`).
#[test]
fn address_beside_attr_is_requested() {
    let ok = r#"image-set(url("https://a.test/ok.png") 1dppx)"#;
    for (css, want) in [
        ("background-image:image-set(\"/ok.png\" 1x)", ok),
        ("background-image:image-set(\"/ok.png\" attr(data-no, 1x))", ok),
        ("--r:attr(data-no, 1x);background-image:image-set(\"/ok.png\" var(--r))", ok),
        ("--u:\"/ok.png\";--t:attr(data-u);background-image:image-set(var(--u) 1x)", ok),
        ("background-image:url(/ok.png), attr(data-no, none)", r#"url("https://a.test/ok.png"), none"#),
        ("background:url(/ok.png) attr(data-no, red)", r#"url("https://a.test/ok.png")"#),
    ] {
        let (image, seen) = background("", "data-u=/bad.png", css);
        assert_eq!(image, want, "{css}");
        if css.contains("url(") {
            assert_eq!(seen, ["/ok.png"], "{css}");
        }
    }
    let (image, _) = background("", "data-t=image/png", "background-image:image-set(\"/ok.png\" type(attr(data-t)) 1x)");
    assert!(image.contains("https://a.test/ok.png"), "строка type() — не адрес: {image}");
}

/// Зарегистрированное свойство: синтаксису метка не передаётся (`CustomProperty::Parse`), значение
/// действительно, но подстановка его как адреса — нет (custom_property.cc:203-212).
#[test]
fn registered_property_keeps_the_mark() {
    let u = "data-u=/bad.png";
    for (syntax, initial, value, want) in [
        ("<string>", "\"\"", "attr(data-u)", r#""/bad.png""#),
        ("<url>", "url(https://a.test/init.png)", "attr(data-no, url(/bad.png))", r#"url("https://a.test/bad.png")"#),
    ] {
        let set = if syntax == "<string>" { "image-set(var(--r) 1x)" } else { "var(--r)" };
        let head = format!("@property --r{{syntax:\"{syntax}\";inherits:false;initial-value:{initial}}} @keyframes k{{from,to{{--r:{value}}}}}");
        for how in [format!("--r:{value}"), "animation:k 10s paused".to_owned()] {
            let css = format!("{how};background-image:{set}");
            assert_eq!(background(&head, u, &css), ("none".to_owned(), vec![]), "{syntax} {css}");
            let mut p = load(&format!("<style>{head} i{{{css}}}</style><i {u}></i>"));
            check(&mut p, "Q($('i'), '--r')", want);
        }
    }
}
