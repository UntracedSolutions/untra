#![forbid(unsafe_code)]
//! Загрузка веб-шрифтов как в Chrome 157 (Blink `FontFaceCache`, `CSSFontFace::Load`,
//! `CSSSegmentedFontFace::WillUseFontData`, `LayoutText::StyleDidChange`): шрифт грани грузится,
//! только когда текст с боксом использует её семейство первым в `font-family` и первый символ
//! текста попадает в `unicode-range`; из `src` — первый поддерживаемый формат, при ошибке —
//! следующий; адрес — от таблицы, как записан; повтор ключа — один запрос; `load` окна ждёт шрифт.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{CredentialsMode, Destination, LoadOptions, RequestMode, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const DOC: &str = "https://a.test/page.html";
const WOFF: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff");
const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");

/// Ответы по пути; `/held*` — ответ за тестом. Запросы — в журнал (адрес и реферер).
#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
    seen: Mutex<Vec<Request>>,
}

fn respond(request: Request, reply: Reply) {
    let path = request.url.path().to_owned();
    let (status, ty, body): (u16, &str, Vec<u8>) = match path.as_str() {
        "/css/fa.css" => (
            200,
            "text/css",
            b"@font-face { font-family: FontAwesome;\
              src: url('../font/fa.eot?#iefix&v=3.2.1') format('embedded-opentype'),\
              url('../font/fontawesome-webfont.woff%3Fv=3.2.1') format('woff'),\
              url('../font/fa.ttf?v=3.2.1') format('truetype'),\
              url('../font/fa.svg#fontawesomeregular?v=3.2.1') format('svg') }"
                .to_vec(),
        ),
        "/missing.woff2" => (404, "text/html", b"no".to_vec()),
        "/bad.woff2" => (200, "font/woff2", b"not a font".to_vec()),
        p if p.ends_with(".woff2") => (200, "font/woff2", WOFF2.to_vec()),
        p if p.ends_with(".woff") || p.contains(".woff%3F") => (200, "font/woff", WOFF.to_vec()),
        _ => (404, "text/plain", Vec::new()),
    };
    reply.send(Ok(Response {
        nav: None,
        status,
        headers: vec![("content-type".into(), ty.into())],
        body,
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
    }));
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.clone());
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
    load(&format!("<!DOCTYPE html><html><head><script>var log = [];</script>{head}</head><body>{body}"), profile())
}

fn load(html: &str, profile: Profile) -> (Page, Arc<Server>) {
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    (p, server)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Запросы шрифтов (назначение `font`) по порядку.
fn fonts(server: &Server) -> Vec<String> {
    font_requests(server).iter().map(|r| r.url.to_string()).collect()
}

fn font_requests(server: &Server) -> Vec<Request> {
    server.seen.lock().unwrap().iter().filter(|r| r.destination == Destination::Font).cloned().collect()
}

/// FontAwesome 3.2.1 (books.toscrape.com): `eot` и `svg` не поддержаны, грузится первый
/// поддержанный — `woff`; `%3F` в адресе остаётся как есть; реферер — таблица.
#[test]
fn first_supported_format_only() {
    let (mut p, server) = page("<link rel=stylesheet href=/css/fa.css>", "<i style='font-family: FontAwesome'>\u{f005}</i>");
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/font/fontawesome-webfont.woff%3Fv=3.2.1"]);
    let font = font_requests(&server).pop().unwrap();
    assert_eq!(font.referrer.as_deref(), Some("https://a.test/css/fa.css"));
}

/// Грань без использования семейства не грузится; запасное семейство (не первое), до которого
/// не доходит ни первичный шрифт, ни шейпинг, — тоже. Первое семейство — загруженная грань
/// документа: родовое `serif` зависело бы от шрифтов хоста (нет его — первичным стало бы `A`).
/// `L, A` здесь — после загрузки `L`; пока `L` грузится — [`fallback_family_not_loaded_while_first_loads`].
#[test]
fn unused_family_not_loaded() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: L; src: url(l.woff2) } @font-face { font-family: A; src: url(a.woff2) }\
         @font-face { font-family: B; src: url(b.woff2) }</style>",
        "<p style='font-family: L'>x</p><p style='font-family: B'> \n </p>",
    );
    idle(&mut p);
    p.evaluate("document.body.insertAdjacentHTML('beforeend', `<p style='font-family: L, A'>x</p>`)").unwrap();
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/l.woff2"]);
}

/// Ответить на задержанные запросы: `ok` — шрифтом, иначе 404.
fn release(server: &Server, ok: bool) {
    let held: Vec<_> = server.held.lock().unwrap().drain(..).collect();
    for (r, reply) in held {
        if ok {
            respond(r, reply);
        } else {
            reply.send(Ok(Response {
                nav: None,
                status: 404,
                headers: vec![("content-type".into(), "text/html".into())],
                body: b"no".to_vec(),
                url: r.url,
                redirects: vec![],
                status_text: String::new(),
                tainting: Tainting::Basic,
            }));
        }
    }
}

/// Пока `L` грузится, запасное `A` не грузится: первичный шрифт начинает загрузку только у первого
/// семейства документа и ни у кого, если оно уже грузится (font_fallback_list.cc:135-142), а
/// шейпинг не берёт `A` для символов, которые уже грузит грань `L` (`AlreadyLoadingRangeForHintChar`,
/// font_fallback_iterator.cc:35-56, 220-223). Пришла `L` и покрывает текст — `A` не нужна; `L` с
/// ошибкой — семейство выпадает из списка (`CSSSegmentedFontFace::GetFontData` пуст), `A`
/// становится первым семейством и грузится.
/// Перераскладку после прихода грани делает кадр — у профиля есть частота кадров.
#[test]
fn fallback_family_not_loaded_while_first_loads() {
    let mut framed = profile();
    framed.screen.refresh_rate = Some(60.0);
    for ok in [true, false] {
        let (mut p, server) = load(
            "<!DOCTYPE html><style>@font-face { font-family: L; src: url(held-l.woff2) } @font-face { font-family: A; src: url(a.woff2) }</style>\
             <p style='font-family: L, A'>x</p>",
            framed.clone(),
        );
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
        assert_eq!(fonts(&server), ["https://a.test/held-l.woff2"], "{ok}");
        release(&server, ok);
        idle(&mut p);
        let want: &[&str] = if ok { &["https://a.test/held-l.woff2"] } else { &["https://a.test/held-l.woff2", "https://a.test/a.woff2"] };
        assert_eq!(fonts(&server), want, "{ok}");
    }
}

/// Шейпинг берёт запасное семейство только для символов, которых не грузит грань `L`
/// (`unicode-range`): `a` — у грузящейся `L`, `x` — нет, и грань `A` с ним грузится.
#[test]
fn fallback_family_loaded_for_chars_outside_loading_range() {
    for (text, want_a) in [("a", false), ("ax", true)] {
        let (mut p, server) = page(
            "<style>@font-face { font-family: L; src: url(held-l.woff2); unicode-range: U+61 }\
             @font-face { font-family: A; src: url(a.woff2); unicode-range: U+61-7A }</style>",
            &format!("<p style='font-family: L, A'>{text}</p>"),
        );
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
        let mut want = vec!["https://a.test/held-l.woff2"];
        if want_a {
            want.push("https://a.test/a.woff2");
        }
        assert_eq!(fonts(&server), want, "{text}");
    }
}

/// Пустой строчный бокс влияет на высоту строки: его метрики — первичный шрифт
/// (`LogicalLineBuilder::HandleOpenTag` → `InlineBoxState::ComputeTextMetrics` → `PrimaryFont`,
/// logical_line_builder.cc:368-375, inline_box_state.cc:120), и грань начинает загрузку.
#[test]
fn empty_inline_loads_font_in_no_quirks() {
    let (mut p, server) = page("<style>@font-face { font-family: A; src: url(a.woff2) }</style>", "<p>x<i style='font-family: A'></i></p>");
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/a.woff2"]);
}

/// Текст внутри `display: none` не грузит шрифт.
#[test]
fn display_none_not_loaded() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(a.woff2) } .n { display: none } i { font-family: A }</style>",
        "<div class=n><p style='font-family: A'>x</p></div>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), Vec::<String>::new());
}

/// Сегменты `unicode-range`: грузится только тот, что содержит первый символ текста.
#[test]
fn unicode_range_of_first_char() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: R; src: url(cyr.woff2); unicode-range: U+0400-045F }\
         @font-face { font-family: R; src: url(lat.woff2); unicode-range: U+0000-00FF }\
         body { font-family: R }</style>",
        "<p>latin</p><p>latin again</p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/lat.woff2"]);
}

/// Одна грань в двух местах и вторая грань с тем же адресом — один запрос.
#[test]
fn same_url_requested_once() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(a.woff2) } @font-face { font-family: B; src: url(a.woff2) }</style>",
        "<p style='font-family: A'>x</p><p style='font-family: A'>y</p><p style='font-family: B'>z</p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/a.woff2"]);
}

/// Ошибка источника (статус, негодное тело) — грузится следующий.
#[test]
fn next_source_after_error() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(missing.woff2), url(bad.woff2), url(ok.woff2), url(never.woff2) }</style>",
        "<p style='font-family: A'>x</p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/missing.woff2", "https://a.test/bad.woff2", "https://a.test/ok.woff2"]);
}

/// Подбор начертания: из граней семейства грузится ближайшая к стилю текста.
#[test]
fn matching_face_by_weight() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: W; src: url(w400.woff2); font-weight: 400 }\
         @font-face { font-family: W; src: url(w700.woff2); font-weight: 700 }</style>",
        "<b style='font-family: W'>bold</b>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/w700.woff2"]);
}

/// `load` окна ждёт загрузку шрифта.
#[test]
fn load_waits_for_font() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(held.woff2) }</style>",
        "<p style='font-family: A'>x</p><script>addEventListener('load', () => log.push('load'))</script>",
    );
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
    assert_eq!(fonts(&server), ["https://a.test/held.woff2"]);
    assert_eq!(p.evaluate("log.join()").unwrap(), "");
    let held: Vec<_> = server.held.lock().unwrap().drain(..).collect();
    for (r, reply) in held {
        respond(r, reply);
    }
    idle(&mut p);
    assert_eq!(p.evaluate("log.join()").unwrap(), "load");
}

/// `content` у `::before` пустого элемента — текст со шрифтом псевдоэлемента (иконочные шрифты).
#[test]
fn pseudo_content_loads_font() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: Icons; src: url(icons.woff2) } i::before { content: '\\f000'; font-family: Icons }</style>",
        "<i></i>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/icons.woff2"]);
}

/// `content: none`, `display: none` у псевдоэлемента и у элемента — бокса нет, шрифт не нужен.
#[test]
fn pseudo_without_box_not_loaded() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: Icons; src: url(icons.woff2) } i::before { content: none; font-family: Icons }\
         b::after { content: 'x'; display: none; font-family: Icons } u { display: none } u::before { content: 'x'; font-family: Icons }</style>",
        "<i></i><b></b><u></u>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), Vec::<String>::new());
}

/// Символ `content` вне `unicode-range` грани — шрифт не грузится.
#[test]
fn pseudo_content_outside_unicode_range() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: Icons; src: url(icons.woff2); unicode-range: U+F100-F1FF } i::before { content: '\\f000'; font-family: Icons }</style>",
        "<i></i>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), Vec::<String>::new());
}

/// Шрифт с другого происхождения (Blink `CSSFontFaceSrcValue::Fetch`): `font`, режим `cors`, учётные
/// данные только того же происхождения; `Origin` и `Sec-Fetch-*` ставит сеть из `initiator`.
#[test]
fn cross_origin_font_request() {
    let (mut p, server) = page(
        "<style>@font-face { font-family: A; src: url(https://cdn.test/a.woff2) } p { font-family: A }</style>",
        "<p>x</p>",
    );
    idle(&mut p);
    let r = font_requests(&server).pop().expect("запрос шрифта");
    assert_eq!(r.url.as_str(), "https://cdn.test/a.woff2");
    assert_eq!(r.destination, Destination::Font);
    assert_eq!(r.mode, RequestMode::Cors);
    assert_eq!(r.credentials, CredentialsMode::SameOrigin);
    assert_eq!(r.initiator.as_deref(), Some("https://a.test"));
}

const FA: &str = "<style>@font-face { font-family: FA; src: url(a.woff2) }</style>";

/// Пустой атомарный `inline-block` шрифт не запрашивает (`PlaceAtomicInline`, метрики — только
/// `HandleOpenTag` и текст): fontawesome `<i class=fa>` на python.org.
#[test]
fn empty_atomic_inline_requests_no_font() {
    let (mut p, server) = page(FA, "<p>x <i style='display:inline-block;font:14px/1 FA'></i></p>");
    idle(&mut p);
    assert_eq!(fonts(&server), Vec::<String>::new());
}

/// `display: none` с `:before { content }` шрифт не грузит.
#[test]
fn display_none_before_content_requests_no_font() {
    let (mut p, server) = page(
        &format!("{FA}<style>i {{ font: 14px FA }} i:before {{ content: '\\f08c' }}</style>"),
        "<p>x <i style='display:none'></i></p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), Vec::<String>::new());
}

/// То же, когда `display: none` приходит классом на `html` скриптом после первого стиля.
#[test]
fn display_none_class_on_html_after_first_style_requests_no_font() {
    let (mut p, server) = page(
        &format!("{FA}<style>.off {{ display: none }} i {{ font: 14px FA }} i:before {{ content: '\\f08c' }}</style>"),
        "<p>x <i></i></p><script>document.documentElement.className = 'off'</script>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), Vec::<String>::new());
}

/// Видимый `<i>` с `:before { content }` грузит шрифт ровно один раз.
#[test]
fn visible_inline_with_generated_text_requests_font_once() {
    let (mut p, server) = page(
        &format!("{FA}<style>i {{ font: 14px FA }} i:before {{ content: '\\f08c' }}</style>"),
        "<p>x <i></i></p>",
    );
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/a.woff2"]);
}

/// Видимый `<i>` с текстом грузит шрифт ровно один раз.
#[test]
fn visible_inline_with_text_requests_font_once() {
    let (mut p, server) = page(FA, "<p>x <i style='font:14px FA'>\u{f08c}</i></p>");
    idle(&mut p);
    assert_eq!(fonts(&server), ["https://a.test/a.woff2"]);
}
