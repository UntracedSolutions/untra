#![forbid(unsafe_code)]
//! Скрипты и модули по `data:` URL (Blink `ResourceFetcher::CreateResourceForStaticData`: ответ
//! без сети, статус 200, тип — из URL). Загрузчик в памяти ведёт себя как сетевой: `data:` ему
//! не принадлежит (`UnsupportedScheme`), поэтому любой запрос `data:` до него — дефект.
//! Ожидания сверены с Chrome for Testing 157 на тех же страницах (`--dump-dom`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, RunLimits, RunOutcome, Url};

const DOC: &str = "https://a.test/dir/page.html";

#[derive(Default)]
struct Loader {
    seen: Mutex<Vec<String>>,
}

impl ResourceLoader for Loader {
    fn start(&self, request: Request, reply: Reply) {
        self.seen.lock().unwrap().push(request.url.to_string());
        reply.send(Err(untra_page::LoadError(format!("unsupported scheme: {}", request.url.scheme()))));
    }
}

/// Журнал `log`; `load`/`error` элементов (захват на документе) и сообщения ошибок окна.
const PRELUDE: &str = "<script>globalThis.log = [];\
    document.addEventListener('load', e => log.push('load ' + e.target.id), true);\
    document.addEventListener('error', e => log.push('error ' + e.target.id), true);\
    addEventListener('error', e => { if (e.message) log.push('onerror ' + e.message); });</script>";

fn run(head: &str, body: &str) -> (Page, Arc<Loader>) {
    let loader = Arc::new(Loader::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html>{head}<body>{PRELUDE}{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    (p, loader)
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join(' | ')").unwrap()
}

fn no_network(l: &Loader) {
    let seen = l.seen.lock().unwrap();
    assert!(!seen.iter().any(|u| u.starts_with("data:")), "data: дошёл до сети: {seen:?}");
}

const CLASSIC: &str = r##"
<script id=a src="data:text/javascript;base64,bG9nLnB1c2goJ0EgY3M9JyArIGRvY3VtZW50LmN1cnJlbnRTY3JpcHQuaWQp"></script>
<script id=b src="data:application/x-javascript; charset=utf-8,log.push('B')"></script>
<script id=c defer src="data:,log.push('C')"></script>
<script id=d src="data:text/plain,log.push('D')"></script>
<script id=e src="data:text/javascript;base64,!!!"></script>
<script id=f src="data:text/javascript"></script>
<script id=g src="data:text/javascript,log.push('G%20pct')"></script>
<script id=h src="data:image/png,log.push('H')"></script>
<script>log.push('inline')</script>
"##;

/// Классический `<script src=data:>`: исполняется по порядку документа вместе с обычными,
/// `load` после исполнения, `currentScript` — элемент; неверный base64 и отсутствие запятой —
/// `error`; тип не проверяется (`text/plain`, `image/png`, пустой — исполняются); `defer` —
/// после разбора; пробел перед `charset` в типе безвреден; до сети `data:` не доходит.
#[test]
fn classic_in_order() {
    let (mut p, l) = run("", CLASSIC);
    assert_eq!(
        log(&mut p),
        "A cs=a | load a | B | load b | D | load d | error e | error f | G pct | load g | H | load h | inline | C | load c"
    );
    no_network(&l);
}

/// `async` по `data:` — после разбора и без блокировки; `load` ровно один.
#[test]
fn classic_async() {
    let (mut p, l) = run(
        "",
        "<script id=x async src=\"data:text/javascript,log.push('X')\"></script><script>log.push('S')</script>",
    );
    assert_eq!(log(&mut p), "S | X | load x");
    no_network(&l);
}

const MODULES: &str = r##"
<script id=i type=module src="data:text/javascript,log.push('I')"></script>
<script id=j type=module src="data:text/plain,log.push('J')"></script>
<script id=k type=module src="data:,log.push('K')"></script>
<script id=m type=module src="data:text/javascript;base64,!!"></script>
<script id=n type=module src="data:application/javascript;charset=utf-8,log.push('N')"></script>
<script id=o type=module src="data:text/javascript;base64,bG9nLnB1c2goJ08nKQ=="></script>
"##;

/// `<script type=module src=data:>`: тип MIME модуля проверяется (`text/plain` и пустой тип —
/// `error`), неверный base64 — `error`, остальное исполняется по порядку.
#[test]
fn module_elements() {
    let (mut p, l) = run("", MODULES);
    assert_eq!(log(&mut p), "I | load i | error j | error k | error m | N | load n | O | load o");
    no_network(&l);
}

/// Относительный импорт внутри `data:`-модуля отвергается (у `data:` нет иерархии): ошибка
/// окна с текстом Chrome, а `load` элемента всё же приходит.
#[test]
fn module_relative_import_rejected() {
    let (mut p, l) = run(
        "",
        "<script id=l type=module src=\"data:text/javascript,import './x.js'; log.push('L')\"></script>",
    );
    assert_eq!(
        log(&mut p),
        "onerror Uncaught TypeError: Failed to resolve module specifier \"./x.js\". Invalid relative url or base scheme isn't hierarchical. | load l"
    );
    no_network(&l);
}

const DYNAMIC: &str = r##"
<script type=module>
const t = async (n, u) => {
  try {
    const m = await import(u);
    log.push(n + ' ok ' + JSON.stringify(Object.keys(m)) + (m.default !== undefined ? ' d=' + m.default : ''));
    return m;
  } catch (e) { log.push(n + ' rej ' + e.constructor.name + ': ' + e.message); }
};
const m1 = await t('p', 'data:text/javascript,export default 5; export const q=1');
const m2 = await t('p2', 'data:text/javascript,export default 5; export const q=1');
log.push('same ' + (m1 === m2));
await t('q', 'data:text/javascript;base64,ZXhwb3J0IGRlZmF1bHQgNw==');
await t('r', 'data:text/plain,export default 1');
await t('s', 'data:,export default 1');
await t('t', 'data:text/javascript;base64,%%%');
await t('u', 'data:text/javascript');
await t('v', 'data:text/javascript,import "./x.js"');
await t('w', 'data:text/javascript,export default 1%0Aexport const z = 2');
</script>
"##;

/// `import()` по `data:`: percent- и base64-тело, `default` и именованный экспорт, повторный
/// импорт — тот же модуль, `text/plain`/пустой тип/плохой base64/без запятой — отказ.
#[test]
fn dynamic_import() {
    let (mut p, l) = run("", DYNAMIC);
    let u = |s: &str| format!("TypeError: Failed to fetch dynamically imported module: {s}");
    let want = [
        "p ok [\"default\",\"q\"] d=5".to_string(),
        "p2 ok [\"default\",\"q\"] d=5".into(),
        "same true".into(),
        "q ok [\"default\"] d=7".into(),
        format!("r rej {}", u("data:text/plain,export default 1")),
        format!("s rej {}", u("data:,export default 1")),
        format!("t rej {}", u("data:text/javascript;base64,%%%")),
        format!("u rej {}", u("data:text/javascript")),
        "v rej TypeError: Failed to resolve module specifier \"./x.js\". Invalid relative url or base scheme isn't hierarchical.".into(),
        "w ok [\"default\",\"z\"] d=1".into(),
    ];
    assert_eq!(log(&mut p), want.join(" | "));
    no_network(&l);
}

/// CSP `script-src` без `data:` блокирует и классические, и модульные, и `import()` до
/// всякого разбора URL.
#[test]
fn csp_blocks() {
    let head = "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'unsafe-inline'\">";
    let (mut p, l) = run(head, &format!("{CLASSIC}{MODULES}{DYNAMIC}"));
    let got = log(&mut p);
    assert!(!got.contains("load "), "{got}");
    for id in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "m", "n", "o"] {
        assert!(got.contains(&format!("error {id}")), "{id}: {got}");
    }
    assert!(!got.contains(" ok "), "{got}");
    assert!(got.contains("p rej TypeError: Failed to fetch dynamically imported module"), "{got}");
    no_network(&l);
}

/// `script-src data:` разрешает.
#[test]
fn csp_allows_data() {
    let head = "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'unsafe-inline' data:\">";
    let (mut p, _) = run(head, "<script id=a src=\"data:,log.push('A')\"></script>");
    assert_eq!(log(&mut p), "A | load a");
}
