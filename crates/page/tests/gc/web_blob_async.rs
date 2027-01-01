//! `Blob`: промисы чтения исполняются задачей (порядок — Chrome 157, `./x chrome`:
//! после микрозадач и таймера 0 мс, до таймера 1 мс) и сборка мусора. Идёт под
//! `serial()`: счётчик живых объектов общий на процесс.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn read_promises_run_as_tasks() {
    let mut p = load();
    ev(
        &mut p,
        "globalThis.l = []; const b = new Blob();
         b.text().then(v => l.push('text' + JSON.stringify(v)));
         b.arrayBuffer().then(v => l.push('ab' + (v instanceof ArrayBuffer) + v.byteLength));
         b.bytes().then(v => l.push('bytes' + (v instanceof Uint8Array) + v.length));
         setTimeout(() => l.push('t0'), 0); setTimeout(() => l.push('t1'), 1);
         Promise.resolve().then(() => l.push('micro')); 0",
    );
    assert_eq!(ev(&mut p, "l.join()"), "micro", "до задач — только микрозадача");
    idle(&mut p);
    // Chrome 157: micro,t0,text"",abtrue0,bytestrue0,t1 (промисы — между таймерами 0 и 1 мс).
    assert_eq!(ev(&mut p, "l.join()"), r#"micro,t0,text"",abtrue0,bytestrue0,t1"#);
}

/// Содержимое частей, срезов и файлов (Chrome 157: `./x chrome`).
fn contents() {
    let mut p = load();
    ev(
        &mut p,
        "globalThis.c = [];
         const b = new Blob(['ab', new Uint8Array([99, 100]), new Blob(['é']), new Uint16Array([0x6766]).buffer]);
         b.text().then(v => c.push(v));
         b.slice(1, -2).text().then(v => c.push(v));
         b.slice(-2).slice(1).text().then(v => c.push(v));
         new File(['x', b.slice(0, 1)], 'n').text().then(v => c.push(v));
         const f = new FormData(); f.append('k', b.slice(2, 4), 'f.txt'); f.get('k').text().then(v => c.push(f.get('k').name + ':' + v));
         0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "c.join('|')"), "abcdéfg|bcdé|g|xa|f.txt:cd");
}

fn blobs_follow_gc() {
    let mut p = load();
    p.collect_garbage_precise();
    for n in ["Blob", "FormData"] {
        assert_eq!(live_of(n).0, 0, "пустая страница не создаёт {n}");
    }
    // Объект с ожидающим чтением живёт до исполнения промиса.
    ev(&mut p, "globalThis.r = []; new Blob().text().then(v => r.push('ok')); new FormData().append('a', 'b'); 0");
    p.collect_garbage_precise();
    assert!(live_of("Blob").0 <= 1);
    idle(&mut p);
    assert_eq!(ev(&mut p, "r.join()"), "ok");
    ev(&mut p, "globalThis.keep = [new Blob(), new FormData()]; history.replaceState(keep[0], ''); 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(ev(&mut p, "[keep[0] instanceof Blob, history.state instanceof Blob, history.state !== keep[0]].join()"), "true,true,true");
    ev(&mut p, "globalThis.keep = null; history.replaceState(null, ''); for (let i = 0; i < 200; i++) { new Blob(); new FormData().append('k', String(i)); } 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live_of("Blob").0, live_of("FormData").0), (0, 0));
    // Запись-файл держит `File`, `File` — только запись; срез делит байты без объекта-владельца.
    ev(&mut p, "globalThis.fd = new FormData(); fd.append('f', new Blob(['x'])); fd.set('g', new File(['y'], 'n'), 'm'); fd.append('s', 't'); 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(live_of("Blob").0, 2, "файлы записей живы");
    assert_eq!(ev(&mut p, "[...fd].map(([k, v]) => k + '=' + (typeof v === 'string' ? v : v.name)).join()"), "f=blob,g=m,s=t");
    ev(&mut p, "fd.delete('f'); 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!(live_of("Blob").0, 1, "удалённая запись отпустила файл");
    ev(&mut p, "globalThis.fd = null; 0");
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    assert_eq!((live_of("Blob").0, live_of("FormData").0, live_of("Entry").0), (0, 0, 0));
}

/// Один тест: счётчик живых объектов общий на процесс.
#[test]
fn blob_tasks_and_gc() {
    let _serial = crate::serial();
    read_promises_run_as_tasks();
    contents();
    blobs_follow_gc();
}
