#![forbid(unsafe_code)]
//! Инкапсуляция стилей теневых деревьев (CSS Scoping 1, Blink `StyleResolver::MatchAuthorRules`):
//! правила таблицы действуют только в своём дереве; хозяина достают `:host`, `:host()`,
//! `:host-context()` его тени, назначенные узлы — `::slotted()` теней их слотов; при равной
//! важности у обычных объявлений побеждает внешний контекст, у `!important` — внутренний
//! (`EncodeTreeOrder`, cascade_priority.h:33); слои — свои у каждого дерева. Ожидания — из WPT
//! `css/css-scoping/` и `shadow-dom/`. Высоты — `offsetHeight` блоков без полей
//! (`body { margin: 0 }`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

pub(crate) fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn run(body: &str, script: &str) -> String {
    let html = format!("<!DOCTYPE html><style>body {{ margin: 0 }}</style><body>{body}");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile())), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p.evaluate(script).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const PRE: &str = "const $ = id => document.getElementById(id); const H = e => e.offsetHeight; \
    const S = (h, id) => $(h).shadowRoot.getElementById(id); \
    const cs = (e, p) => getComputedStyle(e).getPropertyValue(p); \
    const open = (id, html) => { const r = $(id).attachShadow({mode:'open'}); r.innerHTML = html; return r; }; ";

fn script(s: &str) -> String {
    format!("(() => {{ {PRE}{s} }})()")
}

#[test]
fn document_rules_do_not_reach_shadow() {
    // Правило документа не действует на элемент тени с тем же классом; встроенный стиль в тени —
    // действует.
    let r = run(
        "<style>div.t { height: 50px }</style><div id=l class=t></div><div id=h></div>",
        &script(
            "open('h', '<div id=s class=t></div><div id=i style=\"height:7px\"></div>'); \
             return [H($('l')), H(S('h','s')), H(S('h','i')), H($('h'))].join()",
        ),
    );
    assert_eq!(r, "50,0,7,7");
}

#[test]
fn shadow_rules_do_not_leak() {
    // `<style>` в корне действует на содержимое тени и не выходит в документ; у закрытого корня — так же.
    let r = run(
        "<div id=l></div><div id=h></div><div id=c></div>",
        &script(
            "open('h', '<style>div { height: 9px }</style><div id=s></div>'); \
             const c = $('c').attachShadow({mode:'closed'}); \
             c.innerHTML = '<style>div { height: 4px }</style><div id=s></div>'; \
             return [H($('l')), H(S('h','s')), H($('h')), H(c.getElementById('s')), H($('c'))].join()",
        ),
    );
    assert_eq!(r, "0,9,9,4,4");
}

#[test]
fn inheritance_and_ua_rules_in_shadow() {
    // Наследование — от хозяина; UA-правила действуют в тени (`[hidden]`, поля `<p>`, слот —
    // `display: contents`).
    let r = run(
        "<div id=h style='color: rgb(1, 2, 3)'></div>",
        &script(
            "open('h', '<span id=s>x</span><div id=n hidden></div><p id=p>x</p><slot id=t></slot>'); \
             return [cs(S('h','s'),'color'), cs(S('h','n'),'display'), cs(S('h','p'),'margin-top'), \
             cs(S('h','t'),'display')].join()",
        ),
    );
    assert_eq!(r, "rgb(1, 2, 3),none,16px,contents");
}

#[test]
fn nested_shadow_is_isolated_from_outer_shadow() {
    // Правила внешней тени не действуют внутри вложенной; хозяина вложенной достают.
    let r = run(
        "<div id=h></div>",
        &script(
            "const o = open('h', '<style>div { height: 9px }</style><div id=i></div>'); \
             const n = o.getElementById('i').attachShadow({mode:'open'}); \
             n.innerHTML = '<div id=d></div>'; \
             return [H(o.getElementById('i')), H(n.getElementById('d'))].join()",
        ),
    );
    assert_eq!(r, "9,0");
}

#[test]
fn host_selectors() {
    // `:host` — хозяин; `:host(.a)` — по признакам хозяина; `:host-context()` — хозяин или его
    // предок по плоскому дереву; `:root`/`html` в тени не совпадают.
    let st = "<style>:host { display: block; height: 40px } :host(.a) { height: 10px } \
              :host-context(.x) { height: 20px } :host-context(body) { width: 50px } \
              html div, :root div { height: 5px }</style><div id=d></div>";
    let r = run(
        "<x-a id=p></x-a><x-a id=a class=a></x-a><section class=x><x-a id=c></x-a></section>",
        &script(&format!(
            "for (const id of ['p','a','c']) open(id, '{st}'); \
             return [H($('p')), H($('a')), H($('c')), $('p').offsetWidth, H(S('p','d'))].join()"
        )),
    );
    assert_eq!(r, "40,10,20,50,0");
}

#[test]
fn host_featureless_outside_of_host_function() {
    // Хозяин без признаков вне `:host()`: `:host.a` и `.a:host` не совпадают.
    let r = run(
        "<x-a id=h class=a></x-a>",
        &script(
            "open('h', '<style>:host { display: block } :host.a, .a:host { height: 30px }</style>'); \
             return H($('h'))",
        ),
    );
    assert_eq!(r, "0");
}

#[test]
fn outer_context_wins_normal_inner_wins_important() {
    // Документ `x-a { height: 10px }` против `:host { height: 40px }` — 10 (внешний контекст);
    // `!important` в тени — 40; `!important` документа против `!important` тени — тень (инверсия).
    let r = run(
        "<style>x-a { display: block; height: 10px } #i { height: 15px !important }</style>\
         <x-a id=n></x-a><x-a id=m></x-a><x-a id=i></x-a>",
        &script(
            "open('n', '<style>:host { height: 40px }</style>'); \
             open('m', '<style>:host { height: 40px !important }</style>'); \
             open('i', '<style>:host { height: 40px !important }</style>'); \
             return [H($('n')), H($('m')), H($('i'))].join()",
        ),
    );
    assert_eq!(r, "10,40,40");
}

#[test]
fn layers_are_per_tree() {
    // Порядок `@layer b, a` документа не влияет на слои тени; неслоёные правила тени — выше слоёв.
    let r = run(
        "<style>@layer b, a;</style><div id=h></div>",
        &script(
            "open('h', '<style>@layer a { div { height: 1px } } @layer b { div { height: 2px } } \
             @layer a { p { height: 3px; margin: 0 } } p { height: 4px }</style><div id=d></div><p id=p></p>'); \
             return [H(S('h','d')), H(S('h','p'))].join()",
        ),
    );
    assert_eq!(r, "2,4");
}

#[test]
fn slotted_rules() {
    // `::slotted(p)` — назначенному `p`, не его потомку и не слоту; `::slotted(.a)` — по признакам;
    // `slot::slotted(p)` специфичнее `::slotted(p)`.
    let r = run(
        "<div id=h><p id=p class=a></p><div id=q><p id=g></p></div></div>",
        &script(
            "open('h', '<style>::slotted(p) { height: 20px; margin: 0 } ::slotted(*) { margin: 0 } \
             slot::slotted(.a) { width: 30px } ::slotted(.a) { width: 60px } \
             slot::slotted(p) { height: 25px } ::slotted(p) { height: 21px }</style><slot id=s></slot>'); \
             return [H($('p')), $('p').offsetWidth, H($('g')), H(S('h','s'))].join()",
        ),
    );
    // Внук `g` — `p` без полей (`::slotted(*)` к нему не применяется): поля UA 16px схлопываются
    // через `q`, высота блока — 0.
    assert_eq!(r, "25,30,0,0");
}

#[test]
fn slotted_against_document_rules() {
    // Документное `p { height: 5px }` побеждает `::slotted(p)` (внешний контекст), а `!important`
    // в `::slotted` — документное обычное.
    let r = run(
        "<style>p { height: 5px; margin: 0 }</style><div id=h><p id=a></p><p id=b class=i></p></div>",
        &script(
            "open('h', '<style>::slotted(p) { height: 20px } ::slotted(.i) { height: 30px !important }</style><slot></slot>'); \
             return [H($('a')), H($('b'))].join()",
        ),
    );
    assert_eq!(r, "5,30");
}

#[test]
fn slotted_through_nested_slots() {
    // Слот в слоте: `p` назначен слоту тени `h`, тот — слоту тени `b`. Правила `::slotted` обеих
    // теней достают `p`; у обычных побеждает внешняя тень (`h`).
    let r = run(
        "<div id=h><p id=p></p></div>",
        &script(
            "const o = open('h', '<style>::slotted(p) { height: 7px; margin: 0 }</style><div id=b><slot></slot></div>'); \
             const n = o.getElementById('b').attachShadow({mode:'open'}); \
             n.innerHTML = '<style>::slotted(p) { height: 20px; width: 30px }</style><slot></slot>'; \
             return [H($('p')), $('p').offsetWidth].join()",
        ),
    );
    assert_eq!(r, "7,30");
}

const DOC: &str = "https://a.test/dir/page.html";

#[derive(Default)]
struct Server {
    seen: Mutex<Vec<Request>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.clone());
        let url = request.url.clone();
        let css = url.path().ends_with(".css");
        let (kind, body) = if css { ("text/css", "div { background-image: url(sheet.png) }") } else { ("image/png", "") };
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), kind.into())],
            body: body.as_bytes().to_vec(),
            url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

/// Адреса запросов страницы `body`, где у `div#h` — открытый теневой корень с разметкой `shadow`
/// (присоединяется скриптом при разборе).
fn requests(body: &str, shadow: &str) -> Vec<String> {
    let shadow = shadow.replace('\\', "\\\\").replace('`', "\\`");
    let body = format!("{body}<script>document.getElementById('h').attachShadow({{mode:'open'}}).innerHTML = `{shadow}`</script>");
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head></head><body>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    server.seen.lock().unwrap().iter().map(|r| r.url.to_string()).collect()
}

#[test]
fn shadow_style_images_are_requested() {
    // `url()` `<style>` тени — от базового адреса документа; `::before` тени; `mask-image` из
    // `:host` и `::slotted`; `display: none` в тени не грузится.
    let seen = requests(
        "<div id=h><p></p></div>",
        "<style>div { background-image: url(bg.png) } div::before { content: ''; background-image: url(/before.png) }\
         :host { mask-image: url(host.svg) } ::slotted(p) { mask-image: url(slot.svg) }\
         .n { display: none; background-image: url(none.png) }</style>\
         <div></div><div class=n></div><slot></slot>",
    );
    let n = |u: &str| seen.iter().filter(|s| s.as_str() == u).count();
    assert_eq!(n("https://a.test/dir/bg.png"), 1, "{seen:?}");
    assert_eq!(n("https://a.test/before.png"), 1, "{seen:?}");
    assert_eq!(n("https://a.test/dir/host.svg"), 1, "{seen:?}");
    assert_eq!(n("https://a.test/dir/slot.svg"), 1, "{seen:?}");
    assert_eq!(n("https://a.test/dir/none.png"), 0, "{seen:?}");
}

#[test]
fn document_rule_images_skip_shadow_elements() {
    // Правило документа не применимо к элементу тени — его `url()` не запрашивается.
    let seen = requests("<style>.s { background-image: url(doc.png) }</style><div id=h></div>", "<div class=s></div>");
    assert!(!seen.iter().any(|s| s.ends_with("/doc.png")), "{seen:?}");
}

#[test]
fn shadow_link_sheet_images_are_requested() {
    // `<link rel=stylesheet>` в корне: таблица грузится, её `url()` — от адреса таблицы и только
    // для элементов тени.
    let seen = requests("<div id=h></div><p></p>", "<link rel=stylesheet href=css/s.css><div></div>");
    let n = |u: &str| seen.iter().filter(|s| s.as_str() == u).count();
    assert_eq!(n("https://a.test/dir/css/s.css"), 1, "{seen:?}");
    assert_eq!(n("https://a.test/dir/css/sheet.png"), 1, "{seen:?}");
}

#[test]
fn inherited_url_without_pseudo_rules_is_requested_once() {
    // `::before` без подошедших правил стиля не имеет (`HadNoMatchedProperties`): унаследованный
    // `list-style-image` — один запрос, от элемента.
    let seen = requests(
        "<style>.x::before { content: '' } .c { list-style-image: url(c.png) }</style>\
         <div class=c><span>t</span></div><div class=x></div><div id=h></div>",
        "",
    );
    assert_eq!(seen.iter().filter(|s| s.as_str() == "https://a.test/dir/c.png").count(), 1, "{seen:?}");
}
