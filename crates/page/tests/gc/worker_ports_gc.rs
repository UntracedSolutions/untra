//! Порты, перенесённые в воркер: после завершения воркера, закрытия порта и потери
//! ссылок порты окна собираются, корни не переживают `Runtime`.

use std::time::{Duration, Instant};
use untra_js::testing::leaked_runtimes;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions { url: Some(Url::parse("https://a.test/").expect("URL")), ..LoadOptions::DEFAULT };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Крутит цикл, пока выражение не станет истинным.
fn until(p: &mut Page, cond: &str) {
    let t = Instant::now();
    while ev(p, cond) != "true" {
        assert!(t.elapsed() < Duration::from_secs(10), "не дождались: {cond}: {:?}", p.errors().messages);
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
    }
}

/// Сколько портов окна из `refs` живо после сборки (счётчик `live_of` общий на процесс и
/// считал бы порты воркеров, поэтому — `WeakRef` окна).
fn alive(p: &mut Page) -> usize {
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    ev(p, "refs.filter(r => r.deref()).length").parse().expect("число")
}

/// Собирает мусор, пока живых портов окна не станет `want`: разрыв от воркера приходит задачей.
fn ports_drop_to(p: &mut Page, want: usize, what: &str) {
    let t = Instant::now();
    loop {
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
        let live = alive(p);
        if live <= want {
            return;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{what}: живо портов {live}, ждали {want}");
    }
}

const WORKER: &str = "const W = src => new Worker(URL.createObjectURL(new Blob([src], {type: 'text/javascript'})));
    window.n = 0; window.refs = [];
    window.ports = (w, f) => { for (let i = 0; i < 4; i++) { const c = new MessageChannel(); c.port1.onmessage = f; refs.push(new WeakRef(c.port1)); w.postMessage(0, [c.port2]); } }; 0";

/// Включённый порт окна, пара которого в воркере: жив без ссылок, пока сцеплён, и собирается
/// после `terminate()`, `close()` пары и отказа от непринятого сообщения с портом.
#[test]
fn window_ports_are_freed() {
    let _serial = crate::serial();
    let leaked = leaked_runtimes();
    {
        let mut p = load();
        ev(&mut p, WORKER);

        ev(
            &mut p,
            "window.w = W(`onmessage = e => { const p = e.ports[0]; p.onmessage = m => p.postMessage(m.data); p.postMessage('ready'); }`);
             ports(w, () => n++); 0",
        );
        until(&mut p, "n === 4");
        assert_eq!(alive(&mut p), 4, "сцеплённые включённые порты живы без ссылок");
        ev(&mut p, "w.terminate(); w = null; 0");
        ports_drop_to(&mut p, 0, "после terminate()");

        ev(
            &mut p,
            "n = 0; window.w = W(`onmessage = e => { const p = e.ports[0]; p.postMessage(1); p.close(); }`);
             ports(w, () => n++); 0",
        );
        until(&mut p, "n === 4");
        ports_drop_to(&mut p, 0, "после close() пары в воркере");

        ev(&mut p, "refs = []; (() => { const x = W(''); ports(x, () => {}); x.terminate(); })(); 0");
        ports_drop_to(&mut p, 0, "сообщения не приняты воркером");

        // Парный порт в списке переноса своего порта: сообщение уничтожено, а не держит себя в
        // собственной очереди.
        ev(
            &mut p,
            "refs = []; for (let i = 0; i < 4; i++) { const c = new MessageChannel(); c.port1.onmessage = () => {};
             refs.push(new WeakRef(c.port1)); c.port1.postMessage(0, [c.port2]); } 0",
        );
        ports_drop_to(&mut p, 0, "порт, посланный в собственную пару");

        // Страница уничтожается с живыми портами и работающим воркером.
        ev(&mut p, "refs = []; ports(w, () => n++); 0");
    }
    assert_eq!(leaked_runtimes(), leaked, "корень порта пережил Runtime");
}
