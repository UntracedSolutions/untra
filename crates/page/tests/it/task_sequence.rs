#![forbid(unsafe_code)]
//! Место задачи в общем порядке: таймер без задержки и сообщение — по постановке, ответ сети — по
//! приходу, таймер с задержкой — по созреванию (Chrome `task_queue_impl.cc`
//! `PostImmediateTaskImpl`, `MoveReadyDelayedTasksToWorkQueue`). Порядок снят в Chrome 157; пары,
//! которые у него мигают, не проверяются.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

/// Функция `busy()` пишет порядок в `log`. Ответы приходят, пока она занята: синхронный запрос
/// `/go/ИМЯ` возвращается, когда ответы `/held/ИМЯ` и `/held/xИМЯ` уже отданы другим потоком.
const BUSY: &str = "
    var log = [];
    const note = s => log.push(s);
    const net = n => {
        fetch('/held/' + n).then(() => note(n));
        const x = new XMLHttpRequest();
        x.open('GET', '/held/x' + n);
        x.onload = () => note('x' + n);
        x.send();
    };
    const go = n => {
        const x = new XMLHttpRequest();
        x.open('GET', '/go/' + n, false);
        x.send();
    };
    const step = n => {
        setTimeout(() => note(n + '1'), 1);
        setTimeout(() => note(n + '0'), 0);
        post('w' + n);
    };
    function busy() {
        net('early');
        net('late');
        setTimeout(() => clearTimeout(gone), 0);
        const gone = setTimeout(() => note('gone'), 0);
        step('a');
        go('early');
        step('b');
        go('late');
        step('c');
    }";

/// Окно: `busy()` — из задачи сообщения.
const WINDOW: &str = "
    const post = s => postMessage(s, '*');
    addEventListener('message', e => e.data === 'go' ? busy() : note(e.data));
    post('go');";

const WORKER: &str = "
    const post = () => {};
    onmessage = () => { busy(); setTimeout(() => postMessage(log.join(' ')), 50) };";

const IN_WINDOW: &str = "a0 wa early xearly b0 wb late xlate c0 wc a1 b1 c1";
const IN_WORKER: &str = "a0 early xearly b0 late xlate c0 a1 b1 c1";

#[derive(Default)]
struct Server {
    held: Mutex<Vec<(Request, Reply)>>,
}

fn answer(request: Request, reply: Reply, kind: &str, body: String) {
    reply.send(Ok(Response {
        nav: None,
        status: 200,
        headers: vec![("content-type".into(), kind.into())],
        body: body.into_bytes(),
        url: request.url,
        redirects: vec![],
        status_text: String::new(),
        tainting: Tainting::Basic,
    }));
}

impl Server {
    /// Отдаёт ответ на `path` с другого потока и ждёт, пока он дойдёт до цикла.
    fn release(&self, path: &str) {
        let (request, reply) = {
            let mut held = self.held.lock().unwrap();
            let at = held.iter().position(|(r, _)| r.url.path() == path).expect("запрос придержан");
            held.remove(at)
        };
        std::thread::spawn(move || answer(request, reply, "text/plain", "x".into())).join().expect("ответ");
    }
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        if path.starts_with("/held/") {
            self.held.lock().unwrap().push((request, reply));
            return;
        }
        if let Some(name) = path.strip_prefix("/go/") {
            self.release(&format!("/held/{name}"));
            self.release(&format!("/held/x{name}"));
        }
        let (kind, body) = match path.as_str() {
            "/frame.html" => ("text/html", format!("<!DOCTYPE html><script>{BUSY}{WINDOW}</script>")),
            "/worker.js" => ("text/javascript", format!("{BUSY}{WORKER}")),
            _ => ("text/plain", String::new()),
        };
        answer(request, reply, kind, body);
    }
}

fn load(body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(Arc::new(Server::default())),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html><body>{body}").as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

#[test]
fn responses_keep_arrival_order_in_window() {
    let mut p = load(&format!("<script>{BUSY}{WINDOW}</script>"));
    assert_eq!(p.evaluate("log.join(' ')").unwrap(), IN_WINDOW);
}

#[test]
fn responses_keep_arrival_order_in_frame() {
    let mut p = load("<iframe src=/frame.html></iframe>");
    assert_eq!(p.evaluate("frames[0].log.join(' ')").unwrap(), IN_WINDOW);
}

#[test]
fn responses_keep_arrival_order_in_worker() {
    let mut p = load(
        "<script>var got = 'нет ответа'; const w = new Worker('/worker.js');\
         w.onmessage = e => got = e.data; w.postMessage('go')</script>",
    );
    assert_eq!(p.evaluate("got").unwrap(), IN_WORKER);
}

/// Следующий таймер без задержки стоит раньше сообщения порта, отправленного после него; с зажимом
/// 4 мс (седьмой `setTimeout`, шестое срабатывание `setInterval` из таймера) — позже.
#[test]
fn nested_zero_timers_and_port_messages() {
    let mut p = load(
        "<script>var log = [];
         const { port1, port2 } = new MessageChannel();
         port1.onmessage = e => log.push('p' + e.data);
         const nest = k => setTimeout(() => {
             log.push('n' + k);
             if (k < 7) nest(k + 1);
             port2.postMessage('n' + k);
         }, 0);
         nest(1);
         setTimeout(() => {
             let i = 0;
             const id = setInterval(() => {
                 log.push('i' + ++i);
                 port2.postMessage('i' + i);
                 if (i === 6) clearInterval(id);
             }, 0);
         }, 100);
         setTimeout(() => port1.close(), 300);</script>",
    );
    let log = p.evaluate("log.join(' ')").unwrap();
    let at = |w: &str| log.split(' ').position(|x| x == w).unwrap_or_else(|| panic!("нет {w}: {log}"));
    for (kind, clamped) in [('n', 7), ('i', 6)] {
        for k in 1..clamped - 1 {
            assert!(at(&format!("{kind}{}", k + 1)) < at(&format!("p{kind}{k}")), "{kind}{k}: {log}");
        }
        assert!(at(&format!("p{kind}{}", clamped - 1)) < at(&format!("{kind}{clamped}")), "{kind}: {log}");
    }
}
