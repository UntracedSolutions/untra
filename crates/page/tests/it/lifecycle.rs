#![forbid(unsafe_code)]
//! Запрос навигации (активация пользователя, режим кэша) и журнал жизненного цикла
//! документов кадров: первый документ, `document.open()`/`write`/`close` (Playwright
//! `setContent` — из изолированного мира), `document.open()` из слушателя `load`, `load`,
//! отложенный загрузкой кадра.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    CacheMode, Destination, FrameId, Lifecycle, LoadOptions, Page, Reply, Request, RequestMode, ResourceLoader,
    Response, RunLimits, Url,
};

/// Загрузчик в памяти: отвечает HTML-маршрута по URL сразу, запросы запоминает.
struct Mem {
    routes: Vec<(&'static str, &'static str)>,
    seen: Mutex<Vec<Request>>,
}

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        let body = self.routes.iter().find(|(u, _)| *u == request.url.as_str()).map(|(_, b)| b.as_bytes().to_vec());
        let url = request.url.clone();
        let mime = match url.path().rsplit_once('.') {
            Some((_, "xhtml")) => "application/xhtml+xml",
            Some((_, "js")) => "text/javascript",
            _ => "text/html",
        };
        self.seen.lock().unwrap().push(request);
        match body {
            Some(body) => reply.send(Ok(Response {
                nav: None,
                status: if url.path().ends_with("204") { 204 } else { 200 },
                status_text: String::new(),
                headers: vec![("content-type".into(), mime.into())],
                body,
                url,
                redirects: vec![],
                tainting: Default::default(),
            })),
            None => drop(reply),
        }
    }
}

const URL: &str = "https://a.test/doc";

fn mem(routes: &[(&'static str, &'static str)]) -> Arc<Mem> {
    Arc::new(Mem { routes: routes.to_vec(), seen: Mutex::new(Vec::new()) })
}

fn opts(l: &Arc<Mem>) -> LoadOptions {
    LoadOptions { virtual_time: true, loader: Some(l.clone()), ..LoadOptions::DEFAULT }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// События документа без тишины сети: она идёт по настенным часам (окно 0,5 с) и наступает между
/// прогонами цикла в зависимости от скорости машины; её проверяют `idleness` и `cli` `cdp_lifecycle`.
fn names(p: &mut Page) -> Vec<(bool, &'static str)> {
    p.take_lifecycle_events()
        .into_iter()
        .filter(|e| !matches!(e.kind, Lifecycle::NetworkAlmostIdle | Lifecycle::NetworkIdle))
        .map(|e| (e.frame == FrameId::MAIN, e.kind.name()))
        .collect()
}

/// Уничтоженная страница отпускает загрузчик: на её потоке его больше ничто не держит. Иначе
/// загрузчик (у `cli` — с потоком сети) уничтожался бы деструкторами потока, а у главного
/// потока под Windows они идут после того, как `ExitProcess` оборвал прочие потоки.
#[test]
fn dropped_page_releases_loader() {
    let l = mem(&[(URL, "<!DOCTYPE html><p>ok")]);
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&l)).unwrap();
    idle(&mut p);
    drop(p);
    assert_eq!(Arc::strong_count(&l), 1);
}

/// Адресная строка (`load_url`) — с активацией пользователя; CDP `Page.navigate` —
/// `load_navigation` без неё; `Page.reload` — с проверкой кэша.
#[test]
fn navigation_request_activation_and_cache() {
    let l = mem(&[(URL, "<p>ok")]);
    let url = Url::parse(URL).unwrap();
    Page::load_url(url.clone(), opts(&l)).unwrap();
    Page::load_navigation(Request::navigation(url.clone()), opts(&l), Default::default()).unwrap();
    let reload = Request { cache: CacheMode::ValidateCache, ..Request::navigation(url.clone()) };
    Page::load_navigation(reload, opts(&l), Default::default()).unwrap();
    let seen: Vec<_> = l.seen.lock().unwrap().iter().filter(|r| r.destination == Destination::Document).map(|r| (r.user_activation, r.cache, r.destination, r.mode)).collect();
    let nav = |a, c| (a, c, Destination::Document, RequestMode::Navigate);
    assert_eq!(
        seen,
        [nav(true, CacheMode::Default), nav(false, CacheMode::Default), nav(false, CacheMode::ValidateCache)]
    );
    let before = l.seen.lock().unwrap().len();
    let sub = Request { destination: Destination::Script, mode: RequestMode::NoCors, ..Request::navigation(url) };
    assert!(Page::load_navigation(sub, opts(&l), Default::default()).is_err());
    assert_eq!(l.seen.lock().unwrap().len(), before, "не навигация — без запроса");
}

/// Первый документ: `DOMContentLoaded` и `load`; `document.open`/`write`/`close` из
/// изолированного мира (Playwright `setContent`) — «init», `DOMContentLoaded`, `load` заново
/// (Blink `DidExplicitOpen`, `FinishedParsing`, `DispatchLoadEvent`).
#[test]
fn document_open_write_close_from_world() {
    let mut p = Page::load(b"<p>a");
    idle(&mut p);
    assert_eq!(names(&mut p), [(true, "DOMContentLoaded"), (true, "load")]);
    assert!(names(&mut p).is_empty(), "журнал выдан");
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    let js = "document.open(); console.debug('tag'); document.write('<p id=x>b</p>'); document.close(); 1";
    assert_eq!(p.evaluate_in_world(w, js).unwrap(), "1");
    assert_eq!(names(&mut p), [(true, "init"), (true, "DOMContentLoaded"), (true, "load")]);
    assert_eq!(p.evaluate("document.readyState + document.getElementById('x').textContent").unwrap(), "completeb");
    assert_eq!(Lifecycle::Opened.name(), "init");
}

/// Разборщик `document.open` из слушателя `load`: его «the end» `load` не рассылает (Chrome
/// 157), `load` первого документа — после «init» и нового `DOMContentLoaded`.
#[test]
fn document_open_inside_load() {
    let html = b"<script>onload = () => { document.open(); document.write('<p>b'); document.close(); };</script>";
    let mut p = Page::load(html);
    idle(&mut p);
    assert_eq!(names(&mut p), [(true, "DOMContentLoaded"), (true, "init"), (true, "DOMContentLoaded"), (true, "load")]);
}

/// `load` главного документа ждёт `load` кадра (Blink `Document::ShouldComplete`): события
/// кадра — раньше.
#[test]
fn load_waits_for_frame() {
    let l = mem(&[(URL, "<iframe src=/f></iframe>"), ("https://a.test/f", "<p>f")]);
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&l)).unwrap();
    idle(&mut p);
    assert_eq!(
        names(&mut p),
        [(true, "DOMContentLoaded"), (false, "DOMContentLoaded"), (false, "load"), (true, "load")]
    );
}

/// Загрузчик, где ответы на `/slow…` ждут [`Slow::release`].
struct Slow {
    mem: Arc<Mem>,
    held: Mutex<Vec<(Request, Reply)>>,
}

impl ResourceLoader for Slow {
    fn start(&self, request: Request, reply: Reply) {
        if request.url.path().starts_with("/slow") {
            self.held.lock().unwrap().push((request, reply));
        } else {
            self.mem.start(request, reply);
        }
    }
}

impl Slow {
    fn release(&self) {
        let held = std::mem::take(&mut *self.held.lock().unwrap());
        assert!(!held.is_empty(), "медленный ответ не запрошен");
        for (request, reply) in held {
            self.mem.start(request, reply);
        }
    }
}

/// Страница с кадром `/b` (тело `b`), прогнанная до ожидания медленных ответов. Журнал — `log`.
fn with_late(b: &'static str) -> (Page, Arc<Slow>) {
    const TOP: &str = "<script>var log = []; onload = () => log.push('main ' + document.readyState);</script>\
        <iframe src=/b onload=\"log.push('b')\"></iframe>";
    let mem = mem(&[(URL, TOP), ("https://a.test/b", b), ("https://a.test/slow", "<p>c"), ("https://a.test/slow204", "")]);
    let l = Arc::new(Slow { mem, held: Mutex::new(Vec::new()) });
    let o = LoadOptions { virtual_time: true, loader: Some(l.clone()), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(URL).unwrap(), o).unwrap();
    idle(&mut p);
    (p, l)
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join() + ' / ' + document.readyState").unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// `load` кадра `/b` вставляет в него медленный кадр: окно, ещё не получившее `load`, ждёт и его
/// (Blink `AllDescendantsAreComplete`), а его конец доходит до окна через уже загруженный `/b`
/// (`FrameLoader::DidFinishNavigation` → `CheckCompleted` родителя). Chrome 157: `b,main`.
const LATE: &str = "<body><script>onload = () => { \
    window.f = document.createElement('iframe'); f.src = '/slow'; document.body.append(f); }</script>";

#[test]
fn load_waits_for_frame_added_to_loaded_frame() {
    let (mut p, l) = with_late(LATE);
    assert_eq!(log(&mut p), "b / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "b,main complete / complete");
}

/// Поздний кадр снят до конца загрузки — `remove()`, снятие поддерева, `innerHTML` (Chrome 157:
/// `load` окна сразу после снятия).
#[test]
fn removed_late_frame_releases_load() {
    for take in ["f.remove()", "document.body.innerHTML = ''", "document.body.remove()"] {
        let (mut p, _l) = with_late(LATE);
        assert_eq!(log(&mut p), "b / interactive", "{take}");
        p.evaluate(&format!("frames[0].eval(\"{take}\"); 1")).expect("снятие");
        idle(&mut p);
        assert_eq!(log(&mut p), "b,main complete / complete", "{take}");
    }
}

/// Снятие кадра, ждущего своего медленного потомка: загрузка потомка отменена, `load` снимаемого
/// и окна приходят до `pagehide` (Blink `LocalFrame::DetachImpl` → `StopAllLoaders`; Chrome 157).
#[test]
fn removal_stops_loaders_before_pagehide() {
    let (mut p, _l) = with_late("<script>onload = () => parent.log.push('b win'); onpagehide = () => parent.log.push('hide');</script>\
        <iframe src=/slow onload=\"parent.log.push('c')\"></iframe>");
    assert_eq!(log(&mut p), " / interactive");
    p.evaluate("document.querySelector('iframe').remove(); log.push('rm'); 1").expect("снятие");
    idle(&mut p);
    assert_eq!(log(&mut p), "b win,b,main complete,hide,rm / complete");
}

/// Навигация, начатая в `load` кадра, держит `load` окна до загрузки нового документа (Blink
/// `HasProvisionalNavigation`). Chrome 157: `b,b,main`.
#[test]
fn load_waits_for_navigation_started_in_frame_load() {
    let (mut p, l) = with_late("<script>onload = () => { location.href = '/slow'; }</script>");
    assert_eq!(log(&mut p), "b / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "b,b,main complete / complete");
}

/// Та же навигация кончилась ответом 204: окно ждёт её конца, документ кадра прежний.
/// Chrome 157: `b,main`.
#[test]
fn load_waits_for_navigation_without_document() {
    let (mut p, l) = with_late("<script>onload = () => { location.href = '/slow204'; }</script>");
    assert_eq!(log(&mut p), "b / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "b,main complete / complete");
}

/// `javascript:` без результата до `load` кадра, который ждёт изображение: окно ждёт `load`
/// кадра (Blink `SentDidFinishLoad`). Chrome 157: `b,main`.
#[test]
fn void_javascript_url_does_not_finish_loading_frame() {
    let (mut p, l) = with_late("<img src=/slow><script>location.href = 'javascript:void 0'</script>");
    assert_eq!(log(&mut p), " / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "b,main complete / complete");
}

/// Изображение, вставленное в загруженный кадр, `load` окна не держит, пока окно не ждёт кадр
/// внутри него (Chrome 157: `b,main` сразу).
#[test]
fn late_image_does_not_delay_ancestor_load() {
    let (mut p, _l) = with_late("<body><script>onload = () => { const i = document.createElement('img'); \
        i.src = '/slow'; document.body.append(i); }</script>");
    assert_eq!(log(&mut p), "b,main complete / complete");
}

/// `document.open()` в пустом кадре: медленный кадр внутри загрузился до `close()` — `load` окна
/// приходит с `close()` (Blink `Document::close` → `CheckCompleted`). Навигация из открытого
/// документа разбор прерывает (`Document::Abort`): окно ждёт её ответ 204, а не `close()`
/// (Chrome 157: `main`, затем `close`).
#[test]
fn close_of_opened_blank_frame_releases_load() {
    for (write, go, released) in [
        ("<iframe src=/slow></iframe>", "0", " / interactive"),
        ("<p>x", "frames[0].location.href = '/slow204'", "main complete / complete"),
    ] {
        const TOP: &str = "<script>var log = []; onload = () => log.push('main ' + document.readyState);</script>\
            <iframe></iframe><iframe src=/slow></iframe>";
        let mem = mem(&[(URL, TOP), ("https://a.test/slow", "<p>c"), ("https://a.test/slow204", "")]);
        let l = Arc::new(Slow { mem, held: Mutex::new(Vec::new()) });
        let o = LoadOptions { virtual_time: true, loader: Some(l.clone()), ..LoadOptions::DEFAULT };
        let mut p = Page::load_url(Url::parse(URL).unwrap(), o).unwrap();
        idle(&mut p);
        p.evaluate(&format!("var d = frames[0].document; d.open(); d.write(\"{write}\"); {go}; 1")).expect("открытие");
        idle(&mut p);
        assert_eq!(log(&mut p), " / interactive", "{write}");
        l.release();
        idle(&mut p);
        assert_eq!(log(&mut p), released, "{write}");
        p.evaluate("d.close(); 1").expect("закрытие");
        idle(&mut p);
        assert_eq!(log(&mut p), "main complete / complete", "{write}");
    }
}

/// Страница с пустым кадром `a` (его `load` — `a()`, по умолчанию запись `a`) и скриптом `script`
/// после него; `d` — документ кадра, `T` — запись в журнал. Прогнана до ожидания медленных ответов.
fn with_blank(script: &str) -> (Page, Arc<Slow>) {
    with_frame("", script)
}

/// То же с атрибутами `attrs` у кадра.
fn with_frame(attrs: &str, script: &str) -> (Page, Arc<Slow>) {
    let top = format!(
        "<!DOCTYPE html><script>var log = [], T = s => log.push(s), loaded = () => {{}}; onload = () => T('main');</script>\
         <iframe id=a {attrs} onload=\"T('a'); loaded()\"></iframe><script>const d = a.contentDocument; {script}</script>"
    );
    let mem = mem(&[
        (URL, top.leak()),
        ("https://a.test/slow", "<p>c"),
        ("https://a.test/slow.js", "parent.T('ext')"),
        ("https://a.test/slow204", ""),
        ("https://a.test/m.js", "export default 'm'"),
        ("https://a.test/w.js", "parent.T('ext mod ' + (window === parent.a.contentWindow))"),
    ]);
    let l = Arc::new(Slow { mem, held: Mutex::new(Vec::new()) });
    let o = LoadOptions { virtual_time: true, loader: Some(l.clone()), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(URL).unwrap(), o).unwrap();
    idle(&mut p);
    (p, l)
}

/// Слушатели открытого документа кадра: готовность, `DOMContentLoaded`, `load` окна.
const WATCH: &str = "a.contentWindow.addEventListener('load', () => T('aw')); \
    d.addEventListener('DOMContentLoaded', () => T('dcl')); \
    d.addEventListener('readystatechange', () => T(d.readyState));";

/// Документ, записанный в начальный пустой кадр: скрипт исполняется внутри `write`, `close()` —
/// «the end» с `DOMContentLoaded` и `load` (Chrome 157).
#[test]
fn written_blank_frame_runs_scripts_and_loads() {
    let (mut p, _l) = with_blank(&format!(
        "d.open(); {WATCH} d.write('<p>x<script>parent.T(\"s \" + (window === parent.a.contentWindow))<\\/script>'); \
         T('w'); d.close(); T('closed ' + d.readyState)"
    ));
    assert_eq!(log(&mut p), "a,s true,w,interactive,dcl,complete,aw,a,closed complete,main / complete");
}

/// Скрипт исполняется в окне своего документа, даже если `write` взят из окна родителя (Chrome 157).
#[test]
fn written_script_runs_in_its_own_window() {
    let (mut p, _l) = with_blank(
        "const P = Document.prototype; P.open.call(d); \
         P.write.call(d, '<script>parent.T(window === parent)<\\/script>'); P.close.call(d);",
    );
    assert_eq!(log(&mut p), "a,false,a,main / complete");
}

/// Модули и карта импорта тоже живут в окне своего документа, а не того, чей `write` вызван:
/// карта родителю не достаётся (Chrome 157).
#[test]
fn written_modules_run_in_their_own_window() {
    let (mut p, _l) = with_blank(
        "const P = Document.prototype; P.open.call(d); \
         P.write.call(d, '<script type=importmap>{\"imports\":{\"m\":\"/m.js\"}}<\\/script>\
             <script type=module>import v from \"m\"; parent.T(\"mod \" + v + (window === parent.a.contentWindow))<\\/script>\
             <script type=module src=/w.js><\\/script>'); \
         P.close.call(d); T('closed ' + d.readyState); \
         setTimeout(() => import('m').then(() => T('parent map'), e => T(e.name)), 100)",
    );
    assert_eq!(log(&mut p), "a,closed complete,mod mtrue,ext mod true,a,main,TypeError / complete");
}

/// Скрипты, вставленные через DOM в начальный пустой документ: встроенный исполняется сразу в окне
/// кадра, внешний `load` предка не держит (Chrome 157).
#[test]
fn scripts_inserted_into_blank_frame_run() {
    let (mut p, l) = with_blank(
        "let s = d.createElement('script'); s.text = 'parent.T(\"in \" + (window === parent) + document.readyState)'; \
         d.body.append(s); T('after'); s = d.createElement('script'); s.src = '/slow.js'; s.onload = () => T('sl'); \
         d.body.append(s); T('end')",
    );
    assert_eq!(log(&mut p), "a,in falsecomplete,after,end,main / complete");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "a,in falsecomplete,after,end,main,ext,sl / complete");
}

/// `async`-скрипт записанного документа: `close()` доводит разбор до `complete` сразу, а `load`
/// окна, владельца и предка ждёт скрипта (Chrome 157).
#[test]
fn async_script_in_written_document_delays_load() {
    let (mut p, l) = with_blank(&format!(
        "d.open(); {WATCH} d.write('<script async src=/slow.js><\\/script><p id=q>'); d.close(); \
         T('closed ' + d.readyState + ' ' + !!d.getElementById('q'))"
    ));
    assert_eq!(log(&mut p), "a,interactive,dcl,complete,closed complete true / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "a,interactive,dcl,complete,closed complete true,ext,aw,a,main / complete");
}

/// Открытый и не закрытый документ кадра держит `load` предка, пока не придёт `close()` (Chrome 157).
#[test]
fn unclosed_document_delays_ancestor_load() {
    let (mut p, _l) = with_blank("d.open(); d.write('<p>x');");
    assert_eq!(log(&mut p), "a / interactive");
    p.evaluate("d.close(); 1").expect("закрытие");
    idle(&mut p);
    assert_eq!(log(&mut p), "a,a,main / complete");
}

/// `javascript:` в открытом документе исполняется и не закрывает его: `load` идёт от `close()`
/// (Chrome 157).
#[test]
fn javascript_url_in_opened_document() {
    let (mut p, _l) = with_blank(
        "a.contentWindow.location = 'javascript:parent.T(\"j1\")'; setTimeout(() => { T('t1'); \
         const d = a.contentDocument; d.open(); d.write('<p>x'); a.contentWindow.location = 'javascript:parent.T(\"j2\")'; \
         setTimeout(() => { T('t2'); d.close(); T('closed'); a.contentWindow.location = 'javascript:parent.T(\"j3\")' }, 300) \
         }, 300)",
    );
    assert_eq!(log(&mut p), "a,j1,main,t1,j2,t2,a,closed,j3 / complete");
    drop(p);
    let (mut p, _l) = with_blank(
        "d.open(); d.write('<p>x'); a.contentWindow.location = 'javascript:parent.T(\"j2\")'; \
         setTimeout(() => { T('t2'); d.close(); T('closed') }, 500)",
    );
    assert_eq!(log(&mut p), "a,j2,t2,a,main,closed / complete");
}

/// Скрипт XML-документа снимает свой кадр: разбор прерван, остаток не строится и не исполняется
/// (Chrome 157).
#[test]
fn script_removes_frame_of_xml_document() {
    const TOP: &str = "<!DOCTYPE html><script>var log = [], D, T = s => { if (s == 'in') D = a.contentDocument; log.push(s) }; \
        onload = () => T('main');</script><iframe id=a src=/b.xhtml onload=\"T('a')\"></iframe>";
    const B: &str = "<html xmlns='http://www.w3.org/1999/xhtml'><body><p id='p'/><script>top.T('in'); top.a.remove()</script>\
        <p id='q'/><script>top.T('late')</script></body></html>";
    let l = mem(&[(URL, TOP), ("https://a.test/b.xhtml", B)]);
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&l)).unwrap();
    idle(&mut p);
    p.evaluate("T([D.contentType, D.readyState, D.scripts.length, !!D.getElementById('q')].join(' '))").expect("осмотр");
    assert_eq!(log(&mut p), "in,main,application/xhtml+xml complete 1 false / complete");
}

/// Кадр с `sandbox` без `allow-scripts`: скрипты начального пустого документа — записанные и
/// вставленные через DOM — не исполняются и не грузятся, но `DOMContentLoaded` и `load` документа
/// идут сразу; с `allow-scripts` — как без песочницы. Флаги — на момент создания кадра (Chrome 157).
#[test]
fn sandboxed_blank_frame_runs_no_scripts() {
    let write = format!(
        "d.open(); {WATCH} d.write('<script>parent.T(\"s\")<\\/script><script src=/slow.js><\\/script>\
         <script type=module>parent.T(\"mod\")<\\/script>'); T('w ' + d.scripts.length); d.close(); T('closed ' + d.readyState)"
    );
    let insert = "const add = p => { const s = d.createElement('script'); \
        s.onload = s.onerror = e => T(e.type); Object.assign(s, p); d.body.append(s); }; \
        add({ textContent: 'parent.T(\"in\")' }); T('after'); add({ src: '/slow.js' }); \
        add({ type: 'module', textContent: 'parent.T(\"mod\")' });";
    let late = "a.removeAttribute('sandbox'); d.open(); d.write('<script>parent.T(\"s\")<\\/script>'); d.close();";
    let closed = "a,w 3,interactive,dcl,complete,aw,a,closed complete,main / complete";
    for (flags, script, held, end) in [
        ("allow-same-origin", write.as_str(), closed, closed),
        ("allow-same-origin", insert, "a,after,main / complete", "a,after,main / complete"),
        ("allow-same-origin", late, "a,a,main / complete", "a,a,main / complete"),
        (
            "allow-same-origin allow-scripts",
            write.as_str(),
            "a,s,w 2,closed loading / interactive",
            "a,s,w 2,closed loading,ext,interactive,mod,dcl,complete,aw,a,main / complete",
        ),
        (
            "allow-same-origin allow-scripts",
            insert,
            "a,in,after,main,mod / complete",
            "a,in,after,main,mod,ext,load / complete",
        ),
    ] {
        let (mut p, l) = with_frame(&format!("sandbox='{flags}'"), script);
        assert_eq!(log(&mut p), held, "{flags}: {script}");
        if held == end {
            assert!(l.held.lock().unwrap().is_empty(), "внешний скрипт не грузится");
        } else {
            l.release();
            idle(&mut p);
            assert_eq!(log(&mut p), end, "{flags}: {script}");
        }
        drop(p);
    }
}

/// Загруженный документ в `sandbox` без `allow-scripts`: скрипты разметки, обработчики-атрибуты и
/// `javascript:` не исполняются, `noscript` — разметка; вложенный кадр запрет наследует, `load`
/// не ждёт непрошеных скриптов (Chrome 157).
#[test]
fn sandboxed_document_runs_no_scripts() {
    const TOP: &str = "<!DOCTYPE html><script>var log = [], T = s => log.push(s); onload = () => T('main');</script>\
        <iframe id=a sandbox='FLAGS' src=/b onload=\"T('a')\"></iframe>";
    const B: &str = "<!DOCTYPE html><script>top.T('s')</script><script defer src=/d.js></script>\
        <script type=module>top.T('mod')</script><body onload=\"top.T('body')\">\
        <p id=p onclick=\"top.T('click')\">x<noscript><b>n</b></noscript>\
        <iframe srcdoc=\"<script>top.nested = 1</script>\"></iframe>";
    const LOOK: &str = "var d = a.contentDocument, p = d.getElementById('p'); log.length = 0; p.click(); \
        T(!!window.nested); T(typeof p.onclick + ' ' + d.querySelector('noscript').childElementCount + ' ' + d.body.innerText.trim()); \
        p.innerHTML = '<noscript><i></i></noscript>'; T(p.firstChild.childElementCount); \
        a.contentWindow.location = 'javascript:parent.T(\"js\"),void 0'; 1";
    for (flags, loaded, look) in [
        ("allow-same-origin", "a,main / complete", "false,object 1 xn,1 / complete"),
        (
            "allow-same-origin allow-scripts",
            "s,defer,mod,body,a,main / complete",
            "click,true,function 0 x,0,js / complete",
        ),
    ] {
        let l = mem(&[
            (URL, TOP.replace("FLAGS", flags).leak()),
            ("https://a.test/b", B),
            ("https://a.test/d.js", "top.T('defer')"),
        ]);
        // Профиль — ради вычисленных стилей: без них у `innerText` нет боксов.
        let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json"));
        let o = LoadOptions { profile: Some(Arc::new(profile.expect("пример профиля"))), ..opts(&l) };
        let mut p = Page::load_url(Url::parse(URL).unwrap(), o).unwrap();
        idle(&mut p);
        assert_eq!(log(&mut p), loaded, "{flags}");
        p.evaluate(LOOK).expect("осмотр");
        idle(&mut p);
        assert_eq!(log(&mut p), look, "{flags}");
        drop(p);
    }
}

/// `document.open()` внутри рассылки `load` кадра `load` не повторяет, а кадры нового документа
/// `load` предка держат (Chrome 157).
#[test]
fn open_inside_owner_load_does_not_repeat_load() {
    // `load` синхронного `about:blank` приходит до скрипта: открывает второй кадр.
    let page = |write: &str| {
        with_blank(&format!(
            "loaded = () => {{ const e = b.contentDocument; e.open(); e.write('{write}'); e.close(); }}; \
             const b = document.createElement('iframe'); b.onload = () => {{ T('b'); loaded(); }}; document.body.append(b);"
        ))
    };
    let (mut p, _l) = page("<p>x");
    assert_eq!(log(&mut p), "a,b,main / complete");
    drop(p);
    let (mut p, l) = page("<iframe src=/slow></iframe>");
    assert_eq!(log(&mut p), "a,b / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "a,b,main / complete");
}

/// Внешний блокирующий скрипт записанного документа держит его разбор и `load` предка (Chrome 157).
#[test]
fn external_script_in_written_document_delays_ancestor_load() {
    let (mut p, l) = with_blank(&format!(
        "d.open(); {WATCH} d.write('<script src=/slow.js><\\/script><p id=q>'); d.close(); \
         T('closed ' + d.readyState + ' ' + !!d.getElementById('q'))"
    ));
    assert_eq!(log(&mut p), "a,closed loading false / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "a,closed loading false,ext,interactive,dcl,complete,aw,a,main / complete");
}

/// Записанный скрипт снимает свой кадр: разбор прерван, готовность «complete», дальнейшие
/// `write` и `close` без действия (Blink `Document::CancelParsing`; Chrome 157).
#[test]
fn written_script_removes_its_frame() {
    let (mut p, _l) = with_blank(
        "d.open(); d.write('<p id=p1>x<script>parent.T(\"s1\"); parent.a.remove(); parent.T(\"rm\")<\\/script>\
             <p id=p2><script>parent.T(\"s2\")<\\/script>'); \
         T('w ' + d.readyState + ' ' + !!d.getElementById('p1') + !!d.getElementById('p2')); \
         d.write('<p id=p3>'); d.close(); T('closed ' + !!d.getElementById('p3'))",
    );
    assert_eq!(log(&mut p), "a,s1,w complete truefalse,closed false,main / complete");
}

/// Навигация открытого документа прерывает его разбор сразу, `load` он не получает (Blink
/// `Document::Abort`; Chrome 157).
#[test]
fn navigation_aborts_opened_document() {
    let (mut p, l) = with_blank(
        "d.open(); d.addEventListener('readystatechange', () => T(d.readyState)); d.write('<p>x'); \
         a.contentWindow.location = '/slow'; T('nav ' + d.readyState); \
         d.write('<p id=q>'); d.close(); T('closed ' + !!d.getElementById('q'))",
    );
    assert_eq!(log(&mut p), "a,complete,nav complete,closed false / interactive");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "a,complete,nav complete,closed false,a,main / complete");
}

/// `readystatechange` прерванного навигацией документа снимает кадр — запроса нет; начинает свою
/// навигацию — её отменяет внешняя.
#[test]
fn handler_of_aborted_document_changes_navigation() {
    let page = |act: &str| {
        with_blank(&format!(
            "d.open(); d.write('<p>x'); d.addEventListener('readystatechange', () => {{ {act} }}, {{ once: true }}); \
             a.contentWindow.location = '/slow'; T('nav');"
        ))
    };
    let (mut p, l) = page("a.remove()");
    assert_eq!(log(&mut p), "a,nav,main / complete");
    assert!(l.held.lock().unwrap().is_empty(), "запрос снятого кадра");
    drop(p);
    let (mut p, l) = page("a.contentWindow.location = '/slow204'");
    l.release();
    idle(&mut p);
    assert_eq!(log(&mut p), "a,nav,a,main / complete");
    assert_eq!(p.evaluate("a.contentDocument.body.textContent").unwrap(), "c");
}

/// `document.open()` отменяет идущую навигацию кадра (Chrome 157).
#[test]
fn open_cancels_frame_navigation() {
    let (mut p, l) = with_blank(
        "const b = document.createElement('iframe'); b.src = '/slow'; b.onload = () => T('b'); document.body.append(b); \
         const e = b.contentDocument; e.open(); e.write('<p id=q>'); e.close(); T('closed ' + e.readyState)",
    );
    assert_eq!(log(&mut p), "a,b,closed complete,main / complete");
    l.release();
    idle(&mut p);
    p.evaluate("T(!!document.querySelectorAll('iframe')[1].contentDocument.getElementById('q'))").expect("проверка");
    assert_eq!(log(&mut p), "a,b,closed complete,main,true / complete");
}

/// `close()` из колбэка элемента внутри `write`: конец входа — после внешнего прогона (Chrome 157).
#[test]
fn close_inside_write_ends_after_outer_run() {
    let (mut p, _l) = with_blank(&format!(
        "d.open(); {WATCH} d.write('<script>customElements.define(\"x-a\", class extends HTMLElement {{ \
             connectedCallback() {{ document.close(); parent.T(\"cc \" + document.readyState) }} }})<\\/script>\
             <x-a></x-a><p id=q><script>parent.T(\"s \" + !!document.getElementById(\"q\"))<\\/script>'); \
         T('w ' + d.readyState)"
    ));
    assert_eq!(log(&mut p), "a,cc loading,s true,interactive,dcl,complete,aw,a,w complete,main / complete");
}

/// `Page::activity` растёт с каждой записью журналов (жизненный цикл, сеть, консоль, запрос навигации) и стоит,
/// пока их нет; чтение журналов её не меняет.
#[test]
fn activity_marks_new_log_entries() {
    let l = mem(&[(URL, "<script>setTimeout(() => console.log('t'), 10)</script>"), ("https://a.test/n", "<p>n")]);
    let mut p = Page::load_url(Url::parse(URL).unwrap(), opts(&l)).unwrap();
    let loaded = p.activity();
    assert!(loaded > 0, "запрос документа и DOMContentLoaded");
    idle(&mut p);
    let timer = p.activity();
    assert!(timer > loaded, "load и запись консоли из таймера");
    let _ = p.take_lifecycle_events();
    let _ = p.console_log();
    let _ = p.network_log();
    assert_eq!(p.activity(), timer, "чтение журналов — не новое");
    idle(&mut p);
    assert_eq!(p.activity(), timer, "работы нет — отметка стоит");
    p.evaluate("location.href = '/n'").unwrap();
    assert!(p.activity() > timer, "запрос навигации верхнего окна");
}
