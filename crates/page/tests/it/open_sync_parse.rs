#![forbid(unsafe_code)]
//! Продолжение разбора после внешнего блокирующего скрипта: у разборщика от `document.open()` —
//! сразу (Blink `kForceSynchronousParsing`), при обычной загрузке — отдельной задачей.
//! Снято в Chrome 157 (по 20 кругов): обычная загрузка; `document.open`/`write`/`close` из скрипта
//! страницы, из изолированного мира (код `setContent` клиентов) и в кадре, `write` без `close` — один скрипт
//! и цепочка из двух.
//! Известное расхождение: таймер 0 мс, `postMessage` и `MessageChannel` приходят у Chrome в этом
//! порядке, у нас таймер последним — порядок между ними не проверяется.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

/// Что видит каждый наблюдатель за скриптом (`<p>` стоит сразу после него).
const SCRIPT: &str = "globalThis.log = []; const see = who => log.push(who + ' ' + !!document.querySelector('p'));
    see('sync'); Promise.resolve().then(() => see('micro'));
    setTimeout(() => see('timer'), 0);
    onmessage = () => see('post'); postMessage(0, '*');
    const c = new MessageChannel; c.port1.onmessage = () => see('port'); c.port2.postMessage(0);
    document.addEventListener('DOMContentLoaded', () => log.push('dcl'));
    addEventListener('load', () => log.push('load'));";

/// Пишет ссылку на себя же, пока не исполнится [`REPEATS`] раз.
const AGAIN: &str = "globalThis.runs = (globalThis.runs ?? 0) + 1;
    if (runs < 2000) document.write('<script src=/again.js></' + 'script>');";
const REPEATS: &str = "2000";

struct Server(&'static str);

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (ty, body) = match request.url.path() {
            "/" => ("text/html", self.0),
            "/s.js" => ("text/javascript", SCRIPT),
            "/again.js" => ("text/javascript", AGAIN),
            "/second.js" => ("text/javascript", "log.push('second')"),
            _ => ("text/plain", ""),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".to_owned(), ty.to_owned())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

fn load(html: &'static str) -> Page {
    let opts = LoadOptions { virtual_time: true, loader: Some(Arc::new(Server(html))), ..LoadOptions::DEFAULT };
    Page::load_url(Url::parse("https://a.test/").unwrap(), opts).expect("загрузка")
}

fn log(html: &'static str) -> String {
    let mut p = load(html);
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.evaluate("log.join(' | ')").unwrap()
}

/// Таймер, `postMessage` и `MessageChannel` из скрипта видят разметку за ним, и разбор к ним уже
/// кончен вместе с `load`; сам скрипт и его микрозадача — не видят (Chrome 157: 20 из 20).
#[test]
fn opened_document_resumes_at_once() {
    let l = log(
        "<!DOCTYPE html><script>onload = () => setTimeout(() => {
            document.open();
            document.write('<script src=/s.js></' + 'script><p>set</p><script>log.push(\"inline\")</' + 'script>');
            document.close();
        }, 0)</script>",
    );
    let (before, after) = l.split_once(" | load | ").expect(&l);
    assert_eq!(before, "sync false | micro false | inline | dcl");
    let mut after: Vec<_> = after.split(" | ").collect();
    after.sort_unstable();
    assert_eq!(after, ["port true", "post true", "timer true"]);
}

/// Второй внешний скрипт того же документа: разбор встаёт и на нём и продолжается до конца.
#[test]
fn opened_document_runs_every_blocking_script() {
    let l = log(
        "<!DOCTYPE html><script>onload = () => setTimeout(() => {
            document.open();
            document.write('<script src=/s.js></' + 'script><p>set</p><script src=/second.js></' + 'script><script>log.push(\"inline\")</' + 'script>');
            document.close();
        }, 0)</script>",
    );
    assert!(l.contains("timer true"), "{l}");
    let own: Vec<_> = l.split(" | ").filter(|e| !e.contains(' ')).collect();
    assert_eq!(own, ["second", "inline", "dcl", "load"]);
}

/// Повтор того же адреса уже загружен, когда разбор до него доходит: исполняется и он, и всё за ним —
/// и в ходе продолжения, и когда встал сам `document.write`. Не съёмка: зелёный и у прежнего
/// продолжения задачей, сторожит, что разбор не остаётся стоять на загруженном скрипте.
#[test]
fn opened_document_passes_loaded_scripts() {
    let l = log(
        "<!DOCTYPE html><script>globalThis.log = []; onload = () => setTimeout(() => {
            const s = '<script src=/second.js></' + 'script>', inline = n => '<script>log.push(\"inline' + n + '\")</' + 'script>';
            document.open(); document.write(s + s + s + inline(1));
            setTimeout(() => { document.write(s + inline(2)); document.close(); }, 50);
        }, 0)</script>",
    );
    assert_eq!(l, "second | second | second | inline1 | second | inline2");
}

/// Скрипт, который без конца пишет сам себя, не держит цикл одной задачей: предел числа задач
/// срабатывает посреди повторов. Предел времени и отмена проверяются в том же месте цикла — это из кода,
/// тест их не проверяет.
#[test]
fn self_writing_script_stays_within_limits() {
    let mut p = load(
        "<!DOCTYPE html><script>onload = () => setTimeout(() => {
            document.open(); document.write('<script src=/again.js></' + 'script>'); document.close();
        }, 0)</script>",
    );
    let lim = |max_tasks| RunLimits { max_tasks, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim(100)), RunOutcome::TaskLimit);
    let runs: u32 = p.evaluate("String(globalThis.runs ?? 0)").unwrap().parse().unwrap();
    assert!((1..=200).contains(&runs), "исполнений за 100 задач: {runs}");
    assert_eq!(p.run_until_idle(lim(10_000)), RunOutcome::Idle);
    assert_eq!(p.evaluate("String(runs)").unwrap(), REPEATS);
}

/// Обычная загрузка: продолжение — отдельной задачей, её опережают все трое (Chrome 157: 20 из 20).
#[test]
fn loaded_document_resumes_by_task() {
    let l = log("<!DOCTYPE html><script src=/s.js></script><p>set</p><script>log.push('inline')</script>");
    let (before, after) = l.split_once(" | inline").expect(&l);
    for who in ["sync", "micro", "timer", "post", "port"] {
        assert!(before.contains(&format!("{who} false")), "{l}");
    }
    assert_eq!(after, " | dcl | load");
}
