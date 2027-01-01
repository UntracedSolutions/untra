#![forbid(unsafe_code)]
//! `document.fonts` (CSS Font Loading, Blink `FontFaceSet`/`FontFaceSetDocument`): набор связан
//! с `@font-face` документа (`size`, перебор, `status`, `ready`), `check` — по граням набора.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ty, body): (u16, &str, Vec<u8>) = match request.url.path() {
            p if p.ends_with("missing.woff2") => (404, "text/html", b"no".to_vec()),
            p if p.ends_with(".woff2") => (200, "font/woff2", WOFF2.to_vec()),
            _ => (404, "text/plain", Vec::new()),
        };
        reply.send(Ok(Response {
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

fn options() -> LoadOptions {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile: Profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(Arc::new(Server) as Arc<dyn ResourceLoader>),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    }
}

fn page(head: &str, body: &str) -> Page {
    let html = format!("<!DOCTYPE html><html><head>{head}</head><body>{body}");
    Page::load_with(html.as_bytes(), options()).expect("загрузка")
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).unwrap()
}

/// Без `@font-face`: любое семейство проходит `check`, набор пуст, `ready` исполняется набором.
#[test]
fn no_faces() {
    let mut p = page("", "<p>x</p>");
    eval(&mut p, "var r = 'pending'; document.fonts.ready.then(s => r = s === document.fonts); 0");
    idle(&mut p);
    assert_eq!(eval(&mut p, "r"), "true");
    assert_eq!(eval(&mut p, "document.fonts.size"), "0");
    assert_eq!(eval(&mut p, "document.fonts.status"), "loaded");
    assert_eq!(eval(&mut p, "document.fonts === document.fonts"), "true");
    assert_eq!(eval(&mut p, "document.fonts.check('16px NoSuchFamily') && document.fonts.check('bold 12px serif, \"X Y\"', 'abc')"), "true");
}

/// Разбор `font` (Blink `ResolveFontStyle`): пусто, не шорткод, CSS-wide — `SyntaxError`.
#[test]
fn check_syntax_error() {
    let mut p = page("", "");
    for s in ["", "Arial", "inherit", "16px"] {
        let js = format!("try {{ document.fonts.check('{s}'); 'no' }} catch (e) {{ e.name + ': ' + e.message }}");
        assert_eq!(eval(&mut p, &js), format!("SyntaxError: Failed to execute 'check' on 'FontFaceSet': Could not resolve '{s}' as a font."));
    }
}

/// Грань `@font-face` набора: не загружена — `check` ложен (в своём `unicode-range`), после
/// загрузки — истинен; `size`, перебор, `has`, `status` грани, `loaded`.
#[test]
fn css_connected_faces() {
    let style = "<style>@font-face { font-family: A; src: url(a.woff2) } @font-face { font-family: A; src: url(b.woff2); unicode-range: U+30-39 }</style>";
    let mut p = page(style, "");
    idle(&mut p);
    assert_eq!(eval(&mut p, "document.fonts.size"), "2");
    assert_eq!(eval(&mut p, "[...document.fonts].map(f => f.status).join()"), "unloaded,unloaded");
    assert_eq!(eval(&mut p, "[...document.fonts][0] === [...document.fonts][0] && document.fonts.has([...document.fonts][1])"), "true");
    assert_eq!(eval(&mut p, "document.fonts.check('10px A')"), "false");
    assert_eq!(eval(&mut p, "document.fonts.check('10px A, NoSuch', '')"), "true");
    eval(&mut p, "var st; var f = [...document.fonts][0]; f.load().then(x => st = (x === f) + ' ' + document.fonts.status); 0");
    assert_eq!(eval(&mut p, "f.status + ' ' + document.fonts.status"), "loading loading");
    idle(&mut p);
    // Blink: `loaded` грани исполняется раньше задачи набора (`FireDoneEvent`).
    assert_eq!(eval(&mut p, "st + ' ' + document.fonts.status"), "true loading loaded");
    // Цифры — у второй грани (не загружена), латиница — у первой.
    assert_eq!(eval(&mut p, "document.fonts.check('10px A', 'abc') + ' ' + document.fonts.check('10px A', 'a1')"), "true false");
    assert_eq!(eval(&mut p, "[...document.fonts.entries()][0][0] === [...document.fonts.keys()][0]"), "true");
    assert_eq!(eval(&mut p, "document.fonts.delete([...document.fonts][0]) + ' ' + document.fonts.size"), "false 2");
}

/// Страница с несколькими `@font-face` и текстом (воспроизведение N, perf-webfont): загрузки,
/// затем `ready` исполняется, `status` — `loaded`, грани загружены.
#[test]
fn ready_after_webfonts() {
    let style = "<style>@font-face { font-family: A; src: url(a.woff2) } @font-face { font-family: B; src: url(b.woff2) } \
                 @font-face { font-family: C; src: url(missing.woff2) } @font-face { font-family: D; src: url(d.woff2) }</style>";
    let mut p = page(style, "<p style='font-family: A'>a</p><p style='font-family: B'>b</p><p style='font-family: C'>c</p>");
    eval(&mut p, "var r = 'pending'; document.fonts.ready.then(s => r = s.status + ' ' + s.size); 0");
    idle(&mut p);
    assert_eq!(eval(&mut p, "r"), "loaded 4");
    assert_eq!(eval(&mut p, "[...document.fonts].map(f => f.status).join()"), "loaded,loaded,error,unloaded");
    eval(&mut p, "var e; [...document.fonts][2].loaded.catch(x => e = x.name); 0");
    idle(&mut p);
    assert_eq!(eval(&mut p, "e"), "NetworkError");
}

/// `ready` у исполненного `ready_` сначала обновляет стиль (Blink `font_face_set_document.cc:127-136`):
/// вставленный после загрузки текст с веб-шрифтом начинает загрузку, и `ready` ждёт шрифт.
#[test]
fn ready_updates_style_first() {
    let style = "<style>@font-face { font-family: A; src: url(a.woff2) } @font-face { font-family: D; src: url(d.woff2) }</style>";
    let mut p = page(style, "<p style='font-family: A'>a</p>");
    idle(&mut p);
    assert_eq!(eval(&mut p, "document.fonts.status"), "loaded");
    eval(&mut p, "var r = 'pending'; document.body.insertAdjacentHTML('beforeend', \"<p style='font-family: D'>d</p>\"); document.fonts.ready.then(s => r = 'done ' + s.status); 0");
    assert_eq!(eval(&mut p, "r"), "pending");
    idle(&mut p);
    assert_eq!(eval(&mut p, "r"), "done loaded");
}

/// Текст с новым `@font-face`, вставленный в `load`: сигнал `ready` сначала обновляет стиль (Blink
/// `FontFaceSetDocument::FireDoneEventIfPossible`) и ждёт начатую им загрузку.
#[test]
fn ready_signal_updates_style_first() {
    let script = "<script>var r = 'pending'; onload = () => { document.body.insertAdjacentHTML('beforeend', `<style>@font-face { font-family: A; src: url(a.woff2) }</style>\
        <p style='font-family: A'>a</p>`); document.fonts.ready.then(s => r = [...s].map(f => f.status).join()); }</script>";
    let mut p = page(script, "<p>x</p>");
    idle(&mut p);
    assert_eq!(eval(&mut p, "r"), "loaded");
}

/// Байты WOFF2 как выражение `Uint8Array`.
fn woff2_js() -> String {
    let hex: String = WOFF2.iter().map(|b| format!("{b:02x}")).collect();
    format!("new Uint8Array('{hex}'.match(/../g).map(h => parseInt(h, 16)))")
}

/// Конструктор `FontFace` (Blink `FontFace::Create`): дескрипторы по умолчанию, заданные, неверный
/// дескриптор или `src` — грань в `error` с `SyntaxError`; сеттер с неверным значением бросает.
#[test]
fn constructor_and_descriptors() {
    let mut p = page("", "");
    let js = "var f = new FontFace('X Y', 'url(f.woff2)', {weight: 'bold', unicodeRange: 'U+0-7F'});
        [f.family, f.status, f.weight, f.style, f.stretch, f.unicodeRange, f.display, f.sizeAdjust, f.ascentOverride].join('|')";
    // `family` — `SerializeFontFamily` при `FontFamilyNeedsQuoting` (`font_face.cc:296`); «X Y» не идентификатор
    // (`CSSFontFamilySerialization` экспериментальный, `runtime_enabled_features.json5:1785`) → в кавычках.
    assert_eq!(eval(&mut p, js), "\"X Y\"|unloaded|bold|normal|normal|U+0-7F|auto|100%|normal");
    let js = "try { f.weight = 'heavy'; 'no' } catch (e) { e.name + ': ' + e.message }";
    assert_eq!(eval(&mut p, js), "SyntaxError: Failed to set the 'weight' property on 'FontFace': Failed to set 'heavy' as a property value.");
    assert_eq!(eval(&mut p, "f.weight = '300'; f.style = 'italic'; f.weight + f.style"), "300italic");
    let js = "var r = []; var bad = new FontFace('B', 'nonsense(1)'); var bd = new FontFace('C', 'url(f.woff2)', {style: '12px'});
        bad.loaded.catch(e => r.push(e.name + ': ' + e.message)); bd.loaded.catch(e => r.push(e.name + ': ' + e.message));
        bad.status + bd.status";
    assert_eq!(eval(&mut p, js), "errorerror");
    idle(&mut p);
    assert_eq!(
        eval(&mut p, "r.join('; ')"),
        "SyntaxError: The source provided ('nonsense(1)') could not be parsed as a value list.; SyntaxError: Failed to set '12px' as a property value."
    );
}

/// Двоичный источник (`BinaryDataFontFaceSource`): годные байты — `loaded` сразу, негодные —
/// `error` с `SyntaxError`.
#[test]
fn constructor_binary() {
    let mut p = page("", "");
    let js = format!("var f = new FontFace('Bin', {}); var g = new FontFace('Bad', new Uint8Array([1, 2, 3]).buffer); f.status + ' ' + g.status", woff2_js());
    assert_eq!(eval(&mut p, &js), "loaded error");
    eval(&mut p, "var r = []; f.loaded.then(x => r.push(x === f)); g.loaded.catch(e => r.push(e.message)); 0");
    idle(&mut p);
    assert_eq!(eval(&mut p, "r.join()"), "true,Invalid font data in ArrayBuffer.");
}

/// `add`/`delete`/`clear` грани страницы: набор и подбор шрифта раскладкой — ширина текста меняется
/// после `add` загруженной грани и возвращается после `delete`; CSS-связанную `delete` не удаляет.
#[test]
fn add_delete_changes_layout() {
    let head = "<style>@font-face { font-family: Css; src: url(c.woff2) } span { font: 20px Bin, monospace }</style>";
    let mut p = page(head, "<span>Hello world</span>");
    idle(&mut p);
    let width = "document.querySelector('span').getBoundingClientRect().width";
    let before = eval(&mut p, width);
    let js = format!("var f = new FontFace('Bin', {}); document.fonts.add(f) === document.fonts", woff2_js());
    assert_eq!(eval(&mut p, &js), "true");
    assert_eq!(eval(&mut p, "[document.fonts.size, document.fonts.has(f), [...document.fonts].indexOf(f)].join()"), "2,true,1");
    let added = eval(&mut p, width);
    assert_ne!(added, before);
    assert_eq!(eval(&mut p, "document.fonts.delete(f) + ' ' + document.fonts.delete(f) + ' ' + document.fonts.size"), "true false 1");
    assert_eq!(eval(&mut p, width), before);
    let css = "var c = [...document.fonts][0]; document.fonts.delete(c) + ' ' + document.fonts.has(c)";
    assert_eq!(eval(&mut p, css), "false true");
    eval(&mut p, "document.fonts.add(f); document.fonts.clear(); 0");
    assert_eq!(eval(&mut p, "document.fonts.size + ' ' + document.fonts.has(f)"), "1 false");
    assert_eq!(eval(&mut p, width), before);
}

/// `load()` грани страницы из `url()`: загрузка тем же путём, что у `@font-face`; промис `loaded`
/// исполняется задачей (Blink `FontFace::SetLoadStatus` → `PostTask`), а не в задаче прихода.
#[test]
fn page_face_load() {
    let mut p = page("", "");
    let js = "var f = new FontFace('U', 'url(f.woff2)'); var m = new FontFace('M', 'url(missing.woff2)');
        var r = []; var lp = f.load(); lp.then(x => r.push(x === f)); m.load().catch(e => r.push(e.name));
        [lp === f.loaded, f.status, m.status].join()";
    assert_eq!(eval(&mut p, js), "true,loading,loading");
    idle(&mut p);
    assert_eq!(eval(&mut p, "f.status + ' ' + m.status + ' ' + r.sort().join()"), "loaded error NetworkError,true");
    assert_eq!(eval(&mut p, "document.fonts.size"), "0");
}

/// Грань вне набора принадлежит только своей обёртке и собирается GC (Blink: `FontFace` вне
/// `FontFaceSet` — обычный объект кучи); добавленная в набор живёт до `delete`.
#[test]
fn faces_outside_set_are_collected() {
    let mut p = page("", "");
    idle(&mut p);
    p.collect_garbage_precise();
    let base = untra_dom::faces_for_testing();
    eval(&mut p, "for (let i = 0; i < 50; i++) new FontFace('F' + i, 'url(f.woff2)'); 0");
    p.collect_garbage_precise();
    assert_eq!(untra_dom::faces_for_testing(), base, "грани вне набора не собраны");
    eval(&mut p, "var kept = new FontFace('K', 'url(f.woff2)'); document.fonts.add(kept); 0");
    p.collect_garbage_precise();
    assert_eq!(untra_dom::faces_for_testing(), base + 1);
}


/// `FontFaceSet.load`, события `loading*` и `FontFaceSetLoadEvent` — сверка с Chrome 157 (CfT):
/// `data/font_set_load.html`, ответ `window.done` — `data/font_set_load.cft.json`.
#[test]
fn set_load_matches_chrome_157() {
    let html = include_str!("../data/font_set_load.html");
    let want = include_str!("../data/font_set_load.cft.json");
    let mut p = Page::load_with(html.as_bytes(), options()).expect("загрузка");
    for _ in 0..5 {
        idle(&mut p);
        if eval(&mut p, "typeof window.done") == "string" {
            break;
        }
    }
    let got = eval(&mut p, "window.done");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.trim_end().lines().collect());
    let diff: Vec<String> = (0..got.len().max(want.len()))
        .map(|i| (got.get(i).copied().unwrap_or("<нет>"), want.get(i).copied().unwrap_or("<нет>")))
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("получено {g}\n  Chrome {w}"))
        .collect();
    assert!(diff.is_empty(), "расхождения с Chrome 157:\n{}", diff.join("\n"));
}
