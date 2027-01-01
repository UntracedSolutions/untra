#![forbid(unsafe_code)]
//! Подресурсы по `blob:`: скрипт, модуль, `import()`, таблица стилей, изображение, шрифт,
//! предзагрузка, `fetch()`; отзыв URL сразу после начала загрузки, до неё и микрозадачей.
//!
//! Ожидания — съёмка Chrome 157 (linux, headless).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const DOC: &str = "https://a.test/dir/page.html";
const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");

/// `/f.woff2` — шрифт, остальное — пустой ответ; журнал — адреса запросов.
#[derive(Default)]
struct Net(Mutex<Vec<String>>);

impl ResourceLoader for Net {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.url.to_string());
        let (mime, body) = match request.url.path() {
            "/f.woff2" => ("font/woff2", WOFF2.to_vec()),
            _ => ("text/plain", Vec::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), mime.into())],
            body,
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// `B` — URL записи с типом; `how` — действие `act` и отзыв `u`: `pre` — до него, `post` — сразу
/// после, `micro` — микрозадачей; `on` — `load`/`error` элемента в журнале, `pr` — исход промиса.
const PRELUDE: &str = r#"<script>
globalThis.log = [];
globalThis.B = (s, type = 'text/javascript') => URL.createObjectURL(new Blob([s], { type }));
globalThis.how = (u, h, act) => {
  if (h === 'pre') URL.revokeObjectURL(u);
  act();
  if (h === 'post') URL.revokeObjectURL(u);
  if (h === 'micro') queueMicrotask(() => URL.revokeObjectURL(u));
};
globalThis.on = (n, el, x = () => '') => {
  el.onload = () => log.push((n + ' load ' + x()).trim());
  el.onerror = () => log.push(n + ' error');
  return el;
};
globalThis.pr = (n, p, f = v => v) => p.then(async v => log.push(n + ' ' + await f(v)), e => log.push(n + ' ' + e.name));
globalThis.scr = (n, u, h, a = {}) => {
  const s = Object.assign(on(n, document.createElement('script')), a);
  s.src = u;
  how(u, h, () => document.body.append(s));
};
globalThis.link = (n, u, h, a, x) => {
  const l = Object.assign(on(n, document.createElement('link'), x), a);
  l.href = u;
  how(u, h, () => document.head.append(l));
};
globalThis.color = c => {
  const e = document.createElement('p');
  e.className = c;
  document.body.append(e);
  return getComputedStyle(e).color;
};
globalThis.SVG = '<svg xmlns="http://www.w3.org/2000/svg" width="3" height="2"/>';
</script>"#;

/// Страница профиля windows-x64: без профиля нет ни вычисленных стилей, ни шрифтов.
fn page(head: &str) -> (Page, Arc<Net>) {
    let net = Arc::new(Net::default());
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(net.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><meta charset=utf-8>{head}<body>{PRELUDE}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, net)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Журнал действия `act` по строкам, упорядоченный; запросов `blob:` у загрузчика нет.
fn run_in(head: &str, act: &str) -> Vec<String> {
    let (mut p, net) = page(head);
    p.evaluate(&format!("{act}; 0")).unwrap_or_else(|e| panic!("{act}: {e}"));
    idle(&mut p);
    let out = p.evaluate("log.slice().sort().join('\\n')").unwrap();
    assert!(!net.0.lock().unwrap().iter().any(|u| u.starts_with("blob:")), "blob: ушёл загрузчику");
    out.lines().map(str::to_owned).collect()
}

fn run(act: &str) -> Vec<String> {
    run_in("", act)
}

const EACH: &str = "for (const h of ['plain', 'post', 'pre', 'micro'])";

#[test]
fn classic_script() {
    assert_eq!(
        run(&format!("{EACH} scr(h, B(`log.push('run ${{h}}')`), h)")),
        ["micro load", "plain load", "post load", "pre error", "run micro", "run plain", "run post"]
    );
}

/// Классический скрипт исполняется при любом типе; фрагмент URL записи не меняет, запрос — меняет.
#[test]
fn classic_script_type_and_url() {
    assert_eq!(
        run("for (const t of ['', 'text/html', 'image/png', 'bogus']) scr('t' + t, B(`log.push('run ${t}')`, t), 'plain'); \
             scr('frag', B('0') + '#x', 'plain'); scr('query', B('0') + '?x', 'plain')"),
        [
            "frag load",
            "query error",
            "run ",
            "run bogus",
            "run image/png",
            "run text/html",
            "t load",
            "tbogus load",
            "timage/png load",
            "ttext/html load"
        ]
    );
}

#[test]
fn module_script() {
    assert_eq!(
        run(&format!("{EACH} scr(h, B(`log.push('run ${{h}}')`), h, {{ type: 'module' }})")),
        ["micro load", "plain load", "post load", "pre error", "run micro", "run plain", "run post"]
    );
}

#[test]
fn dynamic_import() {
    assert_eq!(
        run(&format!("{EACH} {{ const u = B(`export default '${{h}}'`); how(u, h, () => pr(h, import(u), m => m.default)) }}")),
        ["micro micro", "plain plain", "post post", "pre TypeError"]
    );
}

/// Тип модуля не JavaScript — отказ; относительный адрес внутри модуля `blob:` не
/// разбирается (база — сам `blob:` URL), полный `blob:` грузится.
#[test]
fn module_type_and_inner_import() {
    assert_eq!(
        run("scr('text', B('0', 'text/plain'), 'plain', { type: 'module' }); \
             scr('none', B('0', ''), 'plain', { type: 'module' }); \
             scr('rel', B('import \"./x.js\"'), 'plain', { type: 'module' }); \
             scr('abs', B(`import v from '${B('export default 7')}'; log.push('v ' + v)`), 'plain', { type: 'module' })"),
        ["abs load", "none error", "rel load", "text error", "v 7"]
    );
}

#[test]
fn stylesheet() {
    assert_eq!(
        run(&format!(
            "{EACH} link(h, B(`.${{h}} {{ color: rgb(1, 2, 3) }}`, 'text/css'), h, {{ rel: 'stylesheet' }}, () => color(h))"
        )),
        ["micro load rgb(1, 2, 3)", "plain load rgb(1, 2, 3)", "post load rgb(1, 2, 3)", "pre error"]
    );
}

/// Загрузка `img` начинается микрозадачей (Blink `ImageLoader::UpdateFromElement`), и
/// отзыв сразу после присвоения `src` её опережает; отзыв следующей микрозадачей — нет.
#[test]
fn image_load_starts_in_microtask() {
    assert_eq!(
        run(&format!(
            "{EACH} {{ const i = new Image(), u = B(SVG, 'image/svg+xml'); on(h, i, () => i.naturalWidth); how(u, h, () => {{ i.src = u }}) }}"
        )),
        ["micro load 3", "plain load 3", "post error", "pre error"]
    );
}

/// `FontFace.load()` начинает загрузку сразу.
#[test]
fn font_face() {
    assert_eq!(
        run(&format!(
            "fetch('/f.woff2').then(r => r.arrayBuffer()).then(b => {{ {EACH} {{ \
               const u = B(b, 'font/woff2'); \
               how(u, h, () => pr(h, new FontFace(h, `url(${{u}})`).load(), f => f.status)) }} }})"
        )),
        ["micro loaded", "plain loaded", "post loaded", "pre NetworkError"]
    );
}

#[test]
fn preload_links() {
    assert_eq!(
        run("for (const h of ['post', 'pre']) { \
               for (const as of ['script', 'style', 'fetch']) link(as + ' ' + h, B('', 'text/css'), h, { rel: 'preload', as }); \
               link('module ' + h, B('0'), h, { rel: 'modulepreload' }) }"),
        [
            "fetch post load",
            "fetch pre error",
            "module post load",
            "module pre error",
            "script post load",
            "script pre error",
            "style post load",
            "style pre error"
        ]
    );
}

#[test]
fn fetch_captures_entry() {
    assert_eq!(
        run(&format!("{EACH} {{ const u = B('body', 'text/plain'); how(u, h, () => pr(h, fetch(u), r => r.text())) }}")),
        ["micro body", "plain body", "post body", "pre TypeError"]
    );
}

/// Запись берёт конструктор `Request`; копия делит её.
#[test]
fn request_captures_entry() {
    assert_eq!(
        run("const t = r => r.text(); \
             const a = B('one', 'text/plain'), q = new Request(a); URL.revokeObjectURL(a); pr('revoked', fetch(q), t); \
             const b = B('two', 'text/plain'), c = new Request(b).clone(), d = new Request(new Request(b)); \
             URL.revokeObjectURL(b); pr('clone', fetch(c), t); pr('nested', fetch(d), t); pr('after', fetch(new Request(b)), t)"),
        ["after TypeError", "clone two", "nested two", "revoked one"]
    );
}

/// `revokeObjectURL` убирает скрипт из кэша памяти (Blink `RemoveURLFromMemoryCache`), и
/// повторный запрос того же URL — ошибка.
#[test]
fn revoked_script_leaves_memory_cache() {
    assert_eq!(run("const u = B('log.push(\"run\")'); scr('a', u, 'post'); scr('b', u, 'plain')"), ["a load", "b error", "run"]);
}

/// Неизвестный URL и чужое происхождение.
#[test]
fn unknown_and_foreign() {
    let id = "00000000-0000-4000-8000-000000000000";
    assert_eq!(
        run(&format!("scr('own', 'blob:https://a.test/{id}', 'plain'); scr('foreign', 'blob:https://b.test/{id}', 'plain')")),
        ["foreign error", "own error"]
    );
}

/// `*` не покрывает `blob:`, источник `blob:` — покрывает.
#[test]
fn csp_scheme_source() {
    let act = "addEventListener('securitypolicyviolation', e => log.push(e.effectiveDirective + ' ' + e.blockedURI)); \
               scr('s', B('log.push(\"run\")'), 'plain')";
    let csp = |v: &str| format!("<meta http-equiv=Content-Security-Policy content=\"script-src 'unsafe-inline' 'unsafe-eval' {v}\">");
    assert_eq!(run_in(&csp("*"), act), ["s error", "script-src-elem blob"]);
    assert_eq!(run_in(&csp("blob:"), act), ["run", "s load"]);
}

/// Запись медиа берётся позже присвоения `src`: отзыв сразу после него — ошибка. Открытый ресурс видно по `suspend`
/// без `error`: метаданные не разбираются (долг медиа в SPEC `untra-dom`).
#[test]
fn media() {
    let act = "for (const [n, t, d] of [['audio', 'audio/wav', 'RIFF\\0\\0\\0\\0WAVEfmt '], ['video', 'video/mp4', '\\0\\0\\0\\x18ftypisom']]) \
                 for (const h of ['plain', 'post', 'pre']) { \
                   const u = B(d, t), a = document.createElement(n); \
                   a.onsuspend = () => log.push(n + ' ' + h + ' suspend ' + a.error); \
                   a.onerror = () => log.push(n + ' ' + h + ' error ' + a.error.code + ' ' + a.error.message + ' ' + a.networkState); \
                   how(u, h, () => { a.src = u }) }";
    let error = |n: &str, h: &str| format!("{n} {h} error 4 MEDIA_ELEMENT_ERROR: Format error 3");
    let want = ["audio", "video"].map(|n| [format!("{n} plain suspend null"), error(n, "post"), error(n, "pre")]);
    assert_eq!(run(act), want.concat());
}

/// Готовый WAV: метаданные у `plain`, отзыв до и сразу после `src` — ошибка.
#[test]
#[ignore = "долг: метаданные медиа не разбираются (untra-dom)"]
fn audio() {
    let act = "const w = new Uint8Array(844), v = new DataView(w.buffer), S = (o, s) => [...s].forEach((c, i) => w[o + i] = c.charCodeAt(0)); \
               S(0, 'RIFF'); v.setUint32(4, 836, true); S(8, 'WAVEfmt '); v.setUint32(16, 16, true); v.setUint16(20, 1, true); \
               v.setUint16(22, 1, true); v.setUint32(24, 8000, true); v.setUint32(28, 8000, true); v.setUint16(32, 1, true); \
               v.setUint16(34, 8, true); S(36, 'data'); v.setUint32(40, 800, true); \
               for (const h of ['plain', 'post', 'pre']) { \
                 const u = B(w, 'audio/wav'), a = new Audio(); \
                 a.onloadedmetadata = () => log.push(h + ' ' + a.duration); \
                 a.onerror = () => log.push(h + ' error ' + a.error.code + ' ' + a.error.message); \
                 how(u, h, () => { a.src = u }) }";
    assert_eq!(
        run(act),
        ["plain 0.1", "post error 4 MEDIA_ELEMENT_ERROR: Format error", "pre error 4 MEDIA_ELEMENT_ERROR: Format error"]
    );
}

/// `XMLHttpRequest`: отзыв сразу после `send()` запросу не мешает (отзыв между `open()` и `send()` — долг).
#[test]
fn xhr_send_captures_entry() {
    assert_eq!(
        run("for (const h of ['plain', 'post', 'pre']) { \
               const u = B(h), x = new XMLHttpRequest(); \
               x.onload = () => log.push(h + ' ' + x.status + ' ' + x.responseText); \
               x.onerror = () => log.push(h + ' error'); \
               how(u, h, () => { x.open('GET', u); x.send() }) }"),
        ["plain 200 plain", "post 200 post", "pre error"]
    );
}

/// `srcset` и `<picture>` грузят `blob:` тем же путём, что `src`.
#[test]
fn image_candidates() {
    assert_eq!(
        run(&format!(
            "{EACH} {{ const i = new Image(), u = B(SVG, 'image/svg+xml'); on(h, i, () => i.naturalWidth + ' ' + (i.currentSrc === u)); \
               how(u, h, () => {{ i.srcset = u + ' 1x' }}) }} \
             const p = document.createElement('picture'), s = document.createElement('source'), i = new Image(); \
             s.srcset = B(SVG, 'image/svg+xml'); on('picture', i, () => i.currentSrc === s.srcset); \
             p.append(s, i); document.body.append(p);"
        )),
        ["micro load 3 true", "picture load true", "plain load 3 true", "post error", "pre error"]
    );
}

/// `<image>` SVG — `href` и `xlink:href`; негодное содержимое — `error`.
#[test]
#[ignore = "долг: <image> SVG не запрашивается и по http (untra-dom)"]
fn svg_image() {
    assert_eq!(
        run(&format!(
            "const S = 'http://www.w3.org/2000/svg', r = document.createElementNS(S, 'svg'); document.body.append(r); \
             const im = (n, u, h, ns, a) => {{ const e = on(n, document.createElementNS(S, 'image')); \
               how(u, h, () => {{ e.setAttributeNS(ns, a, u); r.append(e) }}) }}; \
             {EACH} im(h, B(SVG, 'image/svg+xml'), h, null, 'href'); \
             im('xlink', B(SVG, 'image/svg+xml'), 'plain', 'http://www.w3.org/1999/xlink', 'xlink:href'); \
             im('garbage', B('x', 'image/png'), 'plain', null, 'href')"
        )),
        ["garbage error", "micro load", "plain load", "post error", "pre error", "xlink load"]
    );
}

#[test]
#[ignore = "долг: <input type=image> не запрашивается и по http (untra-dom)"]
fn input_image() {
    assert_eq!(
        run("const n = on('input', document.createElement('input')); n.type = 'image'; n.src = B(SVG, 'image/svg+xml'); document.body.append(n)"),
        ["input load"]
    );
}

/// `@import` внутри `blob:`-таблицы и из `<style>`; неизвестный адрес — `error` у `<style>`, свои правила действуют;
/// тип не `text/css` — `load` без правил.
#[test]
fn css_import() {
    assert_eq!(
        run("const st = (n, u) => { const s = on(n, document.createElement('style'), () => color(n)); \
               s.textContent = `@import url(${u}); .${n}-own { background-color: rgb(4, 5, 6) }`; document.head.append(s); \
               const e = document.createElement('p'); e.className = n + '-own'; document.body.append(e); \
               setTimeout(() => log.push(n + ' own ' + getComputedStyle(e).backgroundColor), 50) }; \
             const rule = n => `.${n} { color: rgb(1, 2, 3) }`; \
             st('one', B(rule('one'), 'text/css')); \
             st('nested', B(`@import url(${B(rule('nested'), 'text/css')});`, 'text/css')); \
             st('plain', B(rule('plain'), 'text/plain')); \
             const u = B(rule('gone'), 'text/css'); URL.revokeObjectURL(u); st('gone', u)"),
        [
            "gone error",
            "gone own rgb(4, 5, 6)",
            "nested load rgb(1, 2, 3)",
            "nested own rgb(4, 5, 6)",
            "one load rgb(1, 2, 3)",
            "one own rgb(4, 5, 6)",
            "plain load rgb(0, 0, 0)",
            "plain own rgb(4, 5, 6)"
        ]
    );
}

/// `@font-face` таблицы документа и `blob:`-таблицы.
#[test]
fn css_font_face() {
    assert_eq!(
        run("fetch('/f.woff2').then(r => r.arrayBuffer()).then(b => { \
               const face = (n, u) => `@font-face { font-family: ${n}; src: url(${u}) }`; \
               const load = n => pr(n, document.fonts.load('10px ' + n), f => f.map(x => x.family + ' ' + x.status)); \
               for (const h of ['plain', 'post', 'pre']) { \
                 const u = B(b, 'font/woff2'), s = document.createElement('style'); \
                 s.textContent = face(h, u); document.head.append(s); how(u, h, () => load(h)) } \
               link('sheet', B(face('inner', B(b, 'font/woff2')), 'text/css'), 'plain', { rel: 'stylesheet' }, () => { load('inner'); return '' }) })"),
        ["inner inner loaded", "plain plain loaded", "post post loaded", "pre NetworkError", "sheet load"]
    );
}

/// Страница 40×100 из квадратов 20×20; `G` — URL зелёного квадрата SVG.
fn squares() -> Page {
    let (mut p, _) = page("<style>body { margin: 0 } div { width: 20px; height: 20px }</style>");
    let m = untra_page::DeviceMetrics { width: 40, height: 100, device_scale_factor: 1.0, ..Default::default() };
    p.set_device_metrics_override(m).expect("метрики");
    p.evaluate(
        "globalThis.G = () => B('<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\"><rect width=\"20\" height=\"20\" fill=\"lime\"/></svg>', 'image/svg+xml'); \
         globalThis.bg = h => { const d = document.createElement('div'), u = G(); document.body.append(d); \
           how(u, h, () => { d.style.backgroundImage = `url(${u})` }); getComputedStyle(d).backgroundImage }; 0",
    )
    .expect("сценарий");
    p
}

/// Первые `N` квадратов зелёные.
fn lime<const N: usize>(p: &mut Page) -> [bool; N] {
    idle(p);
    p.capture_screenshot_pixels(untra_page::ScreenshotParams::default()).expect("снимок");
    idle(p);
    let shot = p.capture_screenshot_pixels(untra_page::ScreenshotParams::default()).expect("снимок");
    std::array::from_fn(|row| shot.pixel(10, row as u32 * 20 + 10) == Some([0, 255, 0, 255]))
}

/// Фон из стиля элемента и из `blob:`-таблицы; отзыв до разрешения стиля — фона нет.
#[test]
fn background_image() {
    let mut p = squares();
    p.evaluate(
        "for (const h of ['plain', 'post', 'pre']) bg(h); \
         const d = document.createElement('div'); d.className = 'bg'; document.body.append(d); \
         link('sheet', B(`.bg { background-image: url(${G()}) }`, 'text/css'), 'plain', { rel: 'stylesheet' }); 0",
    )
    .expect("сценарий");
    assert_eq!(lime(&mut p), [true, false, false, true], "plain, post, pre, sheet");
}

/// Чтение стиля или геометрии начинает загрузку фона и шрифта сразу: отзыв после него их не отменяет.
#[test]
#[ignore = "долг: загрузки стиля начинает кадр, а не чтение стиля или геометрии (untra-dom)"]
fn forced_style_starts_loads() {
    let mut p = squares();
    p.evaluate("bg('micro'); 0").expect("сценарий");
    assert_eq!(lime(&mut p), [true]);
    assert_eq!(
        run("fetch('/f.woff2').then(r => r.arrayBuffer()).then(b => { \
               const u = B(b, 'font/woff2'), s = document.createElement('style'), e = document.createElement('span'); \
               s.textContent = `@font-face { font-family: F; src: url(${u}) }`; e.style.fontFamily = 'F'; e.textContent = 'a'; \
               document.head.append(s); document.body.append(e); e.offsetWidth; URL.revokeObjectURL(u); \
               pr('F', [...document.fonts][0].loaded, f => f.status) })"),
        ["F loaded"]
    );
}

/// Ссылка, `location` и `replace()` на `blob:` — запрос навигации хозяину с этим адресом.
#[test]
fn navigation_request() {
    for act in ["Object.assign(document.createElement('a'), { href: u }).click()", "location = u", "location.replace(u)"] {
        let (mut p, net) = page("");
        let u = p.evaluate(&format!("const u = B('<p>', 'text/html'); {act}; u")).expect("сценарий");
        idle(&mut p);
        assert_eq!(p.take_requested_navigation().map(|n| n.url.to_string()), Some(u), "{act}");
        assert!(!net.0.lock().unwrap().iter().any(|u| u.starts_with("blob:")), "{act}");
    }
}

/// `*` не покрывает `blob:` и у изображений, таблиц и медиа.
#[test]
fn csp_blocks_other_kinds() {
    let head = "<meta http-equiv=Content-Security-Policy content=\"default-src * 'unsafe-inline' 'unsafe-eval'\">";
    assert_eq!(
        run_in(
            head,
            "addEventListener('securitypolicyviolation', e => log.push(e.effectiveDirective + ' ' + e.blockedURI)); \
             on('img', new Image()).src = B(SVG, 'image/svg+xml'); \
             link('css', B('', 'text/css'), 'plain', { rel: 'stylesheet' }); \
             const a = new Audio(); a.onerror = () => log.push('audio error ' + a.error.code); a.src = B('RIFF\\0\\0\\0\\0WAVEfmt ', 'audio/wav')"
        ),
        ["audio error 4", "css error", "img error", "img-src blob", "media-src blob", "style-src-elem blob"]
    );
}

/// Ссылка `rel=icon` на `blob:`: `/favicon.ico` не запрашивается, событий у ссылки нет.
#[test]
fn favicon() {
    let (mut p, net) = page("<script>const l = document.createElement('link'); l.rel = 'icon'; \
        l.href = URL.createObjectURL(new Blob(['<svg xmlns=\"http://www.w3.org/2000/svg\"/>'], { type: 'image/svg+xml' })); \
        globalThis.seen = []; l.onload = l.onerror = e => seen.push(e.type); document.head.append(l)</script>");
    idle(&mut p);
    assert_eq!(p.evaluate("seen.join()").unwrap(), "");
    assert_eq!(*net.0.lock().unwrap(), Vec::<String>::new());
}
