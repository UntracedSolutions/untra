#![forbid(unsafe_code)]
//! Внешние таблицы стилей как в Chrome 157 (Blink `LinkStyle`, `StyleSheetContents`,
//! `StyleRuleImport`): таблица `<link rel=stylesheet>` в каскаде в порядке дерева, когда загружены
//! она и все `@import`; `media`, `disabled`, `title`/`alternate`; `load` у `link` — после импортов;
//! адреса `@import` и `url()` — от адреса таблицы, реферер импорта — адрес таблицы.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const DOC: &str = "https://a.test/page.html";

/// Ответы по пути; `/held*` — ответ за тестом. Запросы — в журнал (адрес и реферер).
#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
    seen: Mutex<Vec<(String, Option<String>)>>,
}

fn respond(request: Request, reply: Reply) {
    let (ty, body): (&str, &str) = match request.url.path() {
        "/p7.css" | "/held-p7.css" => ("text/css", "p { margin-top: 7px }"),
        "/p9.css" => ("text/css", "p { margin-top: 9px }"),
        "/css/main.css" => ("text/css", "@import 'sub.css'; p { padding-top: 3px }"),
        "/css/sub.css" => ("text/css", "p { margin-top: 5px; background-image: url(img/a.png) }"),
        "/held-import.css" => ("text/css", "@import '/held-p7.css';"),
        "/cycle.css" => ("text/css", "@import '/cycle.css'; p { margin-top: 4px }"),
        "/mutual-a.css" => ("text/css", "@import '/mutual-b.css'; p { margin-top: 4px }"),
        "/mutual-b.css" => ("text/css", "@import '/mutual-a.css'; p { padding-top: 3px }"),
        "/mutual-c.css" => ("text/css", "@import '/mutual-d.css'; p { margin-top: 4px }"),
        "/mutual-d.css" => ("text/css", "@import url('/mutual-c.css' cross-origin(anonymous)); p { padding-top: 3px }"),
        "/plain.css" => ("text/plain", "p { margin-top: 6px }"),
        "/bg.css" | "/rp-bg.css" => ("text/css", "p { background-image: url(/bg.png) }"),
        "/imp-bg.css" => ("text/css", "@import 'https://b.test/bg.css';"),
        "/imp9.css" | "/rp-none.css" | "/rp-two.css" => ("text/css", "@import '/p9.css';"),
        "/self.css" => ("text/css", "@import '/self.css#x'; p { margin-top: 4px }"),
        _ => ("image/png", ""),
    };
    let body = body.as_bytes().to_vec();
    let mut headers = vec![("content-type".into(), ty.into())];
    if matches!(request.url.path(), "/rp-none.css" | "/rp-bg.css") {
        // Последнее известное значение; устаревшее `never` не принимается.
        headers.push(("referrer-policy".into(), "no-referrer, never".into()));
    }
    if request.url.path() == "/rp-two.css" {
        headers.push(("referrer-policy".into(), "unsafe-url".into()));
        headers.push(("Referrer-Policy".into(), "no-referrer".into()));
    }
    reply.send(Ok(Response {
        nav: None,
        status: 200,
        headers,
        body,
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push((request.url.to_string(), request.referrer.clone()));
        if request.url.path().starts_with("/held") {
            self.held.lock().unwrap().push((request, reply));
        } else {
            respond(request, reply);
        }
    }
}

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn page(head: &str, body: &str) -> (Page, Arc<Server>) {
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head><script>var log = [];</script>{head}</head><body>{body}");
    let p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    (p, server)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).unwrap()
}

fn margin(p: &mut Page) -> String {
    eval(p, "getComputedStyle(document.querySelector('p')).marginTop")
}

/// Таблица `link` в каскаде; позже по дереву побеждает; `<style>` и `link` — в общем порядке.
#[test]
fn link_sheet_in_cascade_order() {
    let (mut p, _) = page("<link rel=stylesheet href=/p7.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
    drop(p);
    let (mut p, _) = page("<link rel=stylesheet href=/p7.css><style>p { margin-top: 2px }</style>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "2px");
    drop(p);
    let (mut p, _) = page("<style>p { margin-top: 2px }</style><link rel=stylesheet href=/p7.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
    // Удаление `link` снимает таблицу.
    eval(&mut p, "document.querySelector('link').remove()");
    assert_eq!(margin(&mut p), "2px");
}

/// `@import` — от адреса таблицы, реферер — адрес таблицы; `url()` — от адреса своей таблицы.
#[test]
fn import_relative_to_sheet() {
    let (mut p, server) = page("<link rel=stylesheet href=/css/main.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "5px");
    assert_eq!(eval(&mut p, "getComputedStyle(document.querySelector('p')).paddingTop"), "3px");
    assert_eq!(
        eval(&mut p, "getComputedStyle(document.querySelector('p')).backgroundImage"),
        "url(\"https://a.test/css/img/a.png\")"
    );
    let seen = server.seen.lock().unwrap().clone();
    let sub = seen.iter().find(|(u, _)| u == "https://a.test/css/sub.css").expect("запрос @import");
    assert_eq!(sub.1.as_deref(), Some("https://a.test/css/main.css"));
}

/// Импорт самого себя — цикл: обход не зацикливается, правила таблицы действуют.
#[test]
fn import_cycle() {
    let (mut p, _) = page("<link rel=stylesheet href=/cycle.css onload=\"log.push('load')\">", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "4px");
    assert_eq!(eval(&mut p, "log.join()"), "load");
}

/// `load` у `link` и в каскаде — только когда загружены все импорты.
#[test]
fn load_waits_for_imports() {
    let (mut p, server) = page("<link rel=stylesheet href=/held-import.css onload=\"log.push('load')\">", "<p>x</p>");
    let wait = RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) };
    p.run_until_idle(wait);
    let (request, reply) = server.held.lock().unwrap().pop().expect("запрос таблицы");
    respond(request, reply);
    p.run_until_idle(wait);
    assert_eq!(eval(&mut p, "log.join()"), "");
    assert_eq!(margin(&mut p), "16px");
    let (request, reply) = server.held.lock().unwrap().pop().expect("запрос импорта");
    assert_eq!(request.url.path(), "/held-p7.css");
    respond(request, reply);
    idle(&mut p);
    assert_eq!(eval(&mut p, "log.join()"), "load");
    assert_eq!(margin(&mut p), "7px");
}

/// `media` — условие таблицы; таблица грузится и при несовпадении; смена `media` — без загрузки.
#[test]
fn media_attribute() {
    let (mut p, server) = page("<link rel=stylesheet media=print href=/p7.css onload=\"log.push('load')\">", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "16px");
    assert_eq!(eval(&mut p, "log.join()"), "load");
    eval(&mut p, "document.querySelector('link').media = 'screen'");
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
    // Таблица — один раз (смена `media` без загрузки); значок вкладки — после `load` (ADR 102).
    let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    assert_eq!(seen, ["https://a.test/p7.css", "https://a.test/favicon.ico"]);
    assert_eq!(eval(&mut p, "log.join()"), "load");
}

/// `disabled` — без загрузки; снятие атрибута загружает и включает таблицу; установка снимает.
#[test]
fn disabled_attribute() {
    let (mut p, server) = page("<link rel=stylesheet disabled href=/p7.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "16px");
    // Таблица не запрашивается; единственный запрос — значок вкладки после `load` (ADR 102).
    let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    assert_eq!(seen, ["https://a.test/favicon.ico"]);
    eval(&mut p, "document.querySelector('link').disabled = false");
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
    eval(&mut p, "document.querySelector('link').disabled = true");
    assert_eq!(margin(&mut p), "16px");
}

/// Набор таблиц: первый `title` без `alternate` — предпочитаемый; другие наборы и `alternate` не
/// действуют, таблицы без `title` — всегда.
#[test]
fn preferred_set() {
    let (mut p, _) = page(
        "<link rel=stylesheet title=a href=/p7.css><link rel=stylesheet title=b href=/p9.css>",
        "<p>x</p>",
    );
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
    drop(p);
    let (mut p, _) = page("<link rel='alternate stylesheet' title=b href=/p9.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "16px");
    drop(p);
    let (mut p, _) = page("<link rel='alternate stylesheet' href=/p9.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "16px");
}

/// Тип не `text/css` в режиме стандартов — пустая таблица (`load`, правила не действуют).
#[test]
fn mime_type_check() {
    let (mut p, _) = page("<link rel=stylesheet href=/plain.css onload=\"log.push('load')\">", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "16px");
    assert_eq!(eval(&mut p, "log.join()"), "load");
}

/// Изображения стилей грузятся только у отрисовываемых элементов (не `display: none` и не внутри
/// него), один раз на адрес; `url()` `<style>` и атрибута `style` — от базы документа; `load`
/// окна ждёт их.
#[test]
fn style_images_of_rendered_elements() {
    let (mut p, server) = page(
        "<style>.a { background-image: url(img/a.png) } .n { display: none; background-image: url(n.png) }\
         .h { background-image: url(h.png) }</style>\
         <link rel=stylesheet href=/css/main.css>",
        "<div class=a></div><div class=a></div><div class=n><p class=h>x</p></div>\
         <span style='background-image: url(s.png)'></span>\
         <script>addEventListener('load', () => log.push('load'))</script>",
    );
    idle(&mut p);
    let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    let images: Vec<&String> = seen.iter().filter(|u| u.ends_with(".png")).collect();
    assert_eq!(images.iter().filter(|u| u.as_str() == "https://a.test/img/a.png").count(), 1, "{seen:?}");
    assert!(seen.contains(&"https://a.test/s.png".to_owned()), "{seen:?}");
    // `p` из `/css/sub.css` — внутри `display: none`: его фон не грузится.
    assert!(!seen.iter().any(|u| u.ends_with("/n.png") || u.ends_with("/h.png") || u.ends_with("/css/img/a.png")), "{seen:?}");
    assert_eq!(eval(&mut p, "log.join()"), "load");
}

/// Изображения частей своих полос (`::-webkit-scrollbar-*`) грузятся, когда полоса есть: `scroll` —
/// всегда, `auto` — при переполнении; часть с `display: none` и лишнее правило запроса не дают.
/// Ожидания не сняты с Chrome: набор и порядок выведены из кода Blink (`CustomScrollbar::UpdateScrollbarPart`).
#[test]
fn style_images_of_own_scrollbars() {
    let (mut p, server) = page(
        "<style>.b{width:90px;height:60px}.b::-webkit-scrollbar{width:12px;height:12px}\
         .s{overflow:scroll}.s::-webkit-scrollbar-button{background:url(button.png)}\
         .s::-webkit-scrollbar-track{background:url(none.png);display:none}\
         .s::-webkit-scrollbar-thumb:vertical{background:url(thumb.png)}\
         .a{overflow:auto}.f::-webkit-scrollbar-thumb{background:url(full.png)}\
         .e::-webkit-scrollbar-thumb{background:url(empty.png)}\
         .v::-webkit-scrollbar-thumb{background:url(visible.png)}</style>",
        "<div class='b s'></div><div class='b a f'><p style='height:300px'></div>\
         <div class='b a e'></div><div class='b v'></div>",
    );
    idle(&mut p);
    let images = |s: &Server| -> Vec<String> {
        let seen = s.seen.lock().unwrap();
        seen.iter().filter_map(|(u, _)| Some(u.strip_prefix("https://a.test/")?.strip_suffix(".png")?.to_owned())).collect()
    };
    assert_eq!(images(&server), ["button", "thumb", "full"]);
    eval(&mut p, "document.querySelector('.e').innerHTML = '<p style=height:300px>'");
    idle(&mut p);
    assert_eq!(images(&server), ["button", "thumb", "full", "empty"]);
}

/// Изображения потомков контейнера запросов — после его раскладки: правило выбрано по размеру,
/// лишних запросов нет, порядок — вне контейнеров, затем по контейнерам (и без `@container`).
/// Снято в Chrome for Testing 157.0.8103.78 linux64, `Network.requestWillBeSent`.
#[test]
fn style_images_in_containers() {
    const STYLE: &str = "<style>#c{container-type:inline-size;width:300px}.i{height:10px;background-image:url(a.png)}\
        @container (min-width:200px){.i{background-image:url(b.png)}}#z{background-image:url(z.png);height:5px}\
        #y{background-image:url(y.png);height:5px}</style>";
    const PLAIN: &str = "<style>.c{container-type:inline-size;width:99px}</style>";
    for (head, body, want) in [
        (STYLE, "<div id=y></div><div id=c><div class=i></div></div><div id=z></div>", "y z b"),
        (
            STYLE,
            "<div id=c style='background:url(c.png)'><div class=i></div>\
             <div style='container-type:inline-size;width:100px;background:url(c2.png)'>\
             <div class=i></div></div><p style='background:url(p.png)'>p</div><div id=z></div>",
            "c z b c2 p a",
        ),
        (STYLE, "<div id=c style='display:none'><div class=i></div></div><div id=z></div>", "z"),
        (
            PLAIN,
            "<div class=c><div style='background:url(a.png)'></div><div class=c><b style='background:url(b.png)'></b></div></div>\
             <div class=c><b style='background:url(d.png)'></b></div><div style='background:url(z.png)'></div>",
            "z a b d",
        ),
    ] {
        let (mut p, server) = page(head, body);
        idle(&mut p);
        let seen = server.seen.lock().unwrap().clone();
        let names: Vec<&str> = seen.iter().filter_map(|(u, _)| u.rsplit('/').next()?.strip_suffix(".png")).collect();
        assert_eq!(names.join(" "), want);
    }
}

/// `list-style-image` запрашивается раньше `background-image` того же элемента (снято там же):
/// порядок ячеек `HashSet<CSSPropertyID>`.
#[test]
fn list_style_image_requested() {
    let (mut p, server) = page(
        "<style>.i { height: 10px; background-image: url(a.png) }</style>",
        "<div class=i style='list-style-image:url(q.png)'></div>",
    );
    idle(&mut p);
    let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    // Последним — значок вкладки после `load` (ADR 102).
    assert_eq!(seen, ["https://a.test/q.png", "https://a.test/a.png", "https://a.test/favicon.ico"]);
}

/// Три свойства одного элемента (снято там же): `content`, `list-style-image`, `background-image`.
#[test]
fn three_style_images_order() {
    let (mut p, server) = page(
        "<style>.i { background-image: url(bg.png); content: url(ct.png); list-style-image: url(li.png) }</style>",
        "<div class=i></div>",
    );
    idle(&mut p);
    let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    // Последним — значок вкладки после `load` (ADR 102).
    assert_eq!(seen, ["https://a.test/ct.png", "https://a.test/li.png", "https://a.test/bg.png", "https://a.test/favicon.ico"]);
}

/// `@import` в `<style>` — от базы документа, реферер — документ; правила импорта действуют.
#[test]
fn inline_import() {
    let (mut p, server) = page("<style>@import 'p7.css';</style>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
    let seen = server.seen.lock().unwrap().clone();
    let imp = seen.iter().find(|(u, _)| u == "https://a.test/p7.css").expect("запрос @import");
    assert_eq!(imp.1.as_deref(), Some(DOC));
}

/// Реферер запроса `url` в журнале сервера (ровно один запрос).
fn referrer_of(server: &Server, url: &str) -> Option<String> {
    let seen = server.seen.lock().unwrap();
    let hits: Vec<_> = seen.iter().filter(|(u, _)| u == url).collect();
    assert_eq!(hits.len(), 1, "{url}: {seen:?}");
    hits[0].1.clone()
}

/// `referrerpolicy` у `link` — только для самой таблицы: импорт идёт с адресом таблицы.
#[test]
fn link_referrer_policy_not_inherited_by_import() {
    let (mut p, server) = page("<link rel=stylesheet referrerpolicy=no-referrer href=/imp9.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "9px");
    assert_eq!(referrer_of(&server, "https://a.test/imp9.css"), None);
    assert_eq!(referrer_of(&server, "https://a.test/p9.css").as_deref(), Some("https://a.test/imp9.css"));
}

/// Политика импортов — из заголовка `Referrer-Policy` ответа таблицы.
#[test]
fn import_referrer_policy_from_sheet_header() {
    let (mut p, server) = page("<link rel=stylesheet href=/rp-none.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "9px");
    assert_eq!(referrer_of(&server, "https://a.test/rp-none.css").as_deref(), Some(DOC));
    assert_eq!(referrer_of(&server, "https://a.test/p9.css"), None);
}

/// Несколько полей `Referrer-Policy` — один список: действует последнее известное слово.
#[test]
fn sheet_referrer_policy_from_all_header_fields() {
    let (mut p, server) = page("<link rel=stylesheet href=/rp-two.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "9px");
    assert_eq!(referrer_of(&server, "https://a.test/p9.css"), None);
}

/// `<meta name=referrer>` — политика запросов документа без своей политики: таблицы, `@import` без
/// `Referrer-Policy` родителя, изображения, предзагрузки; у `url()` таблицы ресурса — политика
/// таблицы.
#[test]
fn document_referrer_policy_from_meta() {
    let (mut p, server) = page("<meta name=Referrer content=never>", "<p>x</p>");
    let add = |p: &mut Page, tag: &str, attrs: &str| {
        eval(p, &format!("document.head.append(Object.assign(document.createElement('{tag}'), {{{attrs}}}))"));
        idle(p);
    };
    add(&mut p, "link", "rel: 'stylesheet', href: '/imp9.css'");
    assert_eq!(referrer_of(&server, "https://a.test/imp9.css"), None);
    assert_eq!(referrer_of(&server, "https://a.test/p9.css"), None);
    add(&mut p, "link", "rel: 'stylesheet', href: '/bg.css'");
    assert_eq!(referrer_of(&server, "https://a.test/bg.css"), None);
    assert_eq!(referrer_of(&server, "https://a.test/bg.png").as_deref(), Some("https://a.test/bg.css"));
    add(&mut p, "img", "src: '/i1.png'");
    assert_eq!(referrer_of(&server, "https://a.test/i1.png"), None);
    add(&mut p, "link", "rel: 'preload', as: 'script', href: '/s1.js'");
    assert_eq!(referrer_of(&server, "https://a.test/s1.js"), None);
    add(&mut p, "video", "src: '/v1.mp4'");
    assert_eq!(referrer_of(&server, "https://a.test/v1.mp4"), None);
    // Своя политика важнее.
    add(&mut p, "img", "referrerPolicy: 'origin', src: '/i2.png'");
    assert_eq!(referrer_of(&server, "https://a.test/i2.png").as_deref(), Some("https://a.test/"));
    // Смена `content`; недопустимое значение, удаление `meta` и `meta` вне документа — без перемен.
    eval(&mut p, "var m = document.querySelector('meta'); m.content = 'origin'; m.content = 'origin, no-referrer'");
    eval(&mut p, "m.remove(); m.content = 'no-referrer'");
    add(&mut p, "img", "src: '/i3.png'");
    assert_eq!(referrer_of(&server, "https://a.test/i3.png").as_deref(), Some("https://a.test/"));
    // Вставка снова — действует; устаревшее `always` — полный адрес и на другое происхождение.
    eval(&mut p, "m.content = 'always'; document.body.append(m)");
    add(&mut p, "img", "src: 'https://b.test/i4.png'");
    assert_eq!(referrer_of(&server, "https://b.test/i4.png").as_deref(), Some(DOC));
}

/// Импорт адреса самой таблицы (без фрагмента и режима CORS) — цикл: не запрашивается.
#[test]
fn import_cycle_ignores_cors_mode_and_fragment() {
    let (mut p, server) = page("<link rel=stylesheet crossorigin href=/self.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(margin(&mut p), "4px");
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|(u, _)| u.starts_with("https://a.test/self.css")).count(), 1, "{seen:?}");
}

/// Взаимный импорт: цикл — по предкам экземпляра, не ресурса. Таблица, пришедшая импортом, у
/// своего `link` импортирует прежнего родителя.
#[test]
fn mutual_import_per_instance() {
    let a = "<link rel=stylesheet href=/mutual-a.css onload=\"log.push('a')\">";
    let b = "<link rel=stylesheet href=/mutual-b.css onload=\"log.push('b')\">";
    let style = "<style>p { margin-top: 1px; padding-top: 1px }</style>";
    let padding = |p: &mut Page| eval(p, "getComputedStyle(document.querySelector('p')).paddingTop");
    let (ua, ub, icon) = ("https://a.test/mutual-a.css", "https://a.test/mutual-b.css", "https://a.test/favicon.ico");
    for (head, want) in [(format!("{a}{style}{b}"), [ua, ub, icon]), (format!("{b}{style}{a}"), [ub, ua, icon])] {
        let (mut p, server) = page(&head, "<p>x</p>");
        idle(&mut p);
        assert_eq!((margin(&mut p), padding(&mut p)), ("4px".into(), "3px".into()), "{head}");
        assert_eq!(eval(&mut p, "log.sort().join()"), "a,b");
        // Каждая таблица — один раз, затем значок вкладки после `load` (ADR 102).
        let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
        assert_eq!(seen, want, "{head}");
    }
    // `link` вставлен, когда оба ресурса загружены.
    let (mut p, server) = page(&format!("{a}{style}"), "<p>x</p>");
    idle(&mut p);
    assert_eq!((margin(&mut p), padding(&mut p)), ("1px".into(), "1px".into()));
    eval(
        &mut p,
        "var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/mutual-b.css'; \
         l.onload = () => log.push('b'); document.head.append(l)",
    );
    idle(&mut p);
    assert_eq!((margin(&mut p), padding(&mut p)), ("4px".into(), "3px".into()));
    assert_eq!(eval(&mut p, "log.join()"), "a,b");
    // `b` — импортом `a` до `load`, вставленный `link` нового запроса не делает; значок — после `load`.
    let seen: Vec<String> = server.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
    assert_eq!(seen, [ua, ub, icon]);
}

/// Импорт, бывший циклом у одного экземпляра (адрес предка с другим режимом CORS), запрашивается у
/// другого.
#[test]
fn mutual_import_other_cors_mode() {
    let count = |s: &Server| s.seen.lock().unwrap().iter().filter(|(u, _)| u == "https://a.test/mutual-c.css").count();
    let (mut p, server) = page("<link rel=stylesheet href=/mutual-c.css>", "<p>x</p>");
    idle(&mut p);
    assert_eq!(count(&server), 1);
    eval(
        &mut p,
        "document.querySelector('link').remove(); var l = document.createElement('link'); \
         l.rel = 'stylesheet'; l.href = '/mutual-d.css'; l.onload = () => log.push('d'); document.head.append(l)",
    );
    idle(&mut p);
    assert_eq!(count(&server), 2);
    assert_eq!(margin(&mut p), "4px");
    assert_eq!(eval(&mut p, "log.join()"), "d");
}

/// `@import` у `<style>` запрашивается при создании таблицы — при `</style>`, вставке скриптом и
/// смене текста, — в том числе у `<style>` вне предпочитаемого набора и пока грузится `link`.
#[test]
fn inline_imports_requested_on_sheet_creation() {
    let (mut p, server) = page(
        "<link rel=stylesheet title=a href=/held-p7.css><style title=other>@import '/p9.css';</style>",
        "<p>x</p>",
    );
    let paths = |s: &Server| -> Vec<String> { s.seen.lock().unwrap().iter().map(|(u, _)| u.clone()).collect() };
    assert_eq!(paths(&server), ["https://a.test/held-p7.css", "https://a.test/p9.css"]);
    eval(
        &mut p,
        "var s = document.createElement('style'); s.textContent = \"@import '/imp9.css';\"; document.head.append(s)",
    );
    assert_eq!(paths(&server)[2], "https://a.test/imp9.css");
    eval(&mut p, "s.firstChild.data = \"@import '/p7.css';\"");
    assert_eq!(paths(&server)[3], "https://a.test/p7.css");
    let wait = RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) };
    p.run_until_idle(wait);
    let (request, reply) = server.held.lock().unwrap().pop().expect("запрос таблицы");
    respond(request, reply);
    idle(&mut p);
    assert_eq!(margin(&mut p), "7px");
}

/// Реферер `url()` — адрес своей таблицы ресурса с политикой её заголовка; у `<style>` и атрибута
/// `style` — документ.
#[test]
fn style_image_referrer() {
    let case = |head: &str, body: &str, url: &str| {
        let (mut p, server) = page(head, body);
        idle(&mut p);
        referrer_of(&server, url)
    };
    let a = "https://a.test/bg.png";
    let link = "<link rel=stylesheet href=/bg.css>";
    assert_eq!(case(link, "<p>x</p>", a).as_deref(), Some("https://a.test/bg.css"));
    // `referrerpolicy` у `link` — только для самой таблицы.
    let link = "<link rel=stylesheet referrerpolicy=no-referrer href=/bg.css>";
    assert_eq!(case(link, "<p>x</p>", a).as_deref(), Some("https://a.test/bg.css"));
    assert_eq!(case("<link rel=stylesheet href=/rp-bg.css>", "<p>x</p>", a), None);
    // Импорт с другого происхождения: реферер — импорт, не корневая таблица.
    let imported = case("<link rel=stylesheet href=/imp-bg.css>", "<p>x</p>", "https://b.test/bg.png");
    assert_eq!(imported.as_deref(), Some("https://b.test/bg.css"));
    assert_eq!(case("<style>p { background-image: url(/bg.png) }</style>", "<p>x</p>", a).as_deref(), Some(DOC));
    assert_eq!(case("", "<p style='background-image: url(/bg.png)'>x</p>", a).as_deref(), Some(DOC));
}

/// Режим CORS — часть ключа повтора: тот же адрес без CORS и с CORS `anonymous` — два запроса,
/// повтор с тем же режимом — один. Изображения с CORS (`mask-image`) здесь не
/// проверяются.
#[test]
fn same_url_with_other_cors_mode_is_requested_again() {
    let (mut p, server) = page(
        "<link rel=stylesheet href=/p7.css><link rel=stylesheet href=/p7.css><link rel=stylesheet crossorigin href=/p7.css>",
        "<p>x</p>",
    );
    idle(&mut p);
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|(u, _)| u == "https://a.test/p7.css").count(), 2, "{seen:?}");
}
