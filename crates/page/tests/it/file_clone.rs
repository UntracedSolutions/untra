//! Клон выбранного файла (`structuredClone`, порт, воркер) держит ссылку на файл, а не байты: Blink
//! `SerializedScriptValue::BlobDataHandles`. Ожидания — съёмка Chrome 157; IndexedDB хранит содержимое.
#![forbid(unsafe_code)]

use super::file_input::{Dir, ev, idle, load, set};
use untra_page::Page;

/// Клоны всеми путями до смены файла.
const CLONES: &str = "{ const g = f.files[0], mix = new Blob(['<', g, new Uint8Array([33])]), R = globalThis.R = {
        sc: structuredClone(g), scMix: structuredClone(mix), scSlice: structuredClone(g.slice(1, 3)), list: structuredClone(f.files)[0]};
    R.sc2 = structuredClone(R.sc); R.fromSc = new Blob(['-', R.sc]);
    const c = new MessageChannel; c.port2.onmessage = e => R.port = e.data; c.port1.postMessage(mix);
    onmessage = e => R.win = e.data.file; postMessage({file: g}, '*');
    globalThis.wk = new Worker(URL.createObjectURL(new Blob([`let f; onmessage = e => {
        if (e.data.f) { f = e.data.f; postMessage(f); } else f.text().then(t => postMessage(t), x => postMessage(x.name)); }`])));
    wk.onmessage = e => R.back = e.data; wk.postMessage({f: mix}); } 0";
const READ: &str = "globalThis.out = {}; for (const k in R) R[k].text().then(t => out[k] = t, e => out[k] = e.name);
    wk.onmessage = e => out.worker = e.data; wk.postMessage({}); 0";
const SHOW: &str = "['sc', 'scMix', 'scSlice', 'list', 'sc2', 'fromSc', 'port', 'win', 'back', 'worker'].map(k => k + ':' + out[k]).join()";

/// Вид съёмки: значения в порядке `SHOW`.
fn shown(v: [&str; 10]) -> String {
    let names = ["sc", "scMix", "scSlice", "list", "sc2", "fromSc", "port", "win", "back", "worker"];
    names.iter().zip(v).map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(",")
}

/// Файл сменился между клоном и чтением; воркер держит свой клон и отдаёт обратно клон клона.
#[test]
fn clone_reads_file_at_read_time() {
    let d = Dir::new("clone-read");
    let a = d.file("a.txt", b"orig");
    let mut p = load("<input type=file id=f>");
    let mut read = |change: &dyn Fn()| {
        d.file("a.txt", b"orig");
        set(&mut p, "f", &[&a]);
        ev(&mut p, CLONES);
        idle(&mut p);
        change();
        ev(&mut p, READ);
        idle(&mut p);
        ev(&mut p, SHOW)
    };
    let ok = ["ORIG", "<ORIG!", "RI", "ORIG", "ORIG", "-ORIG", "<ORIG!", "ORIG", "<ORIG!", "<ORIG!"];
    assert_eq!(read(&|| drop(d.file("a.txt", b"ORIG"))), shown(ok));
    assert_eq!(read(&|| std::fs::write(&a, b"ORIG").expect("файл теста")), shown(["NotReadableError"; 10]));
    assert_eq!(read(&|| std::fs::remove_file(&a).expect("файл теста")), shown(["NotFoundError"; 10]));
}

/// Файла при выборе не было: клон не запоминает ни времени, ни размера, а части с ним пусты.
#[test]
fn clone_of_absent_file() {
    let d = Dir::new("clone-absent");
    let a = d.0.join("a.txt");
    let mut p = load("<input type=file id=f>");
    for appears in [false, true] {
        set(&mut p, "f", &[&a]);
        ev(&mut p, CLONES);
        idle(&mut p);
        if appears {
            d.file("a.txt", b"ORIG");
        }
        ev(&mut p, READ);
        idle(&mut p);
        let file = if appears { "ORIG" } else { "NotFoundError" };
        assert_eq!(ev(&mut p, SHOW), shown([file, "<!", "", file, file, "-", "<!", file, "<!", "<!"]), "{appears}");
    }
}

/// Свойства клона: размер и время — снимок источника, имя и тип прежние; один объект в клоне — один и тот же.
#[test]
fn clone_properties() {
    let d = Dir::new("clone-props");
    let (a, b) = (d.file("a.txt", b"first"), d.file("b.html", b"<b>"));
    let mut p = load("<input type=file id=f multiple>");
    set(&mut p, "f", &[&a, &b]);
    let src = "{ const [x, y] = f.files, c = structuredClone({x, y, again: x, deep: [new Blob([y, x])],
        get inner() { return structuredClone([y, x]).map(v => v.name).join('+'); }, tail: y});
        globalThis.c = c; [info(c.x), info(c.y), c.x === c.again, c.y === c.tail, c.x === x, c.inner, c.deep[0].size].join(); }";
    let want = "a.txt,5,text/plain,,1700000000123,true,b.html,3,text/html,,1700000000123,true,true,true,false,b.html+a.txt,8";
    assert_eq!(ev(&mut p, src), want);
    ev(&mut p, "globalThis.out = []; for (const [i, v] of [c.x, c.y, c.deep[0], c.tail].entries()) v.text().then(t => out[i] = t); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out.join()"), "first,<b>,<b>first,<b>");
    // Пути нет ни в одном свойстве клона.
    let own = "Object.getOwnPropertyNames(c.x).length + JSON.stringify(c) + Object.keys(Object.getPrototypeOf(c.x)).join()";
    assert!(!ev(&mut p, own).contains("untra-file-input"));
}

fn store(p: &mut Page, mode: &str, body: &str) {
    ev(p, &format!("{{ const open = indexedDB.open('keep', 1); open.onupgradeneeded = () => open.result.createObjectStore('s');
        open.onsuccess = () => {{ const t = open.result.transaction('s', '{mode}'), s = t.objectStore('s'); t.oncomplete = () => open.result.close(); {body} }}; }} 0"));
    idle(p);
}

/// Записанное в IndexedDB — содержимое на момент записи: смена и удаление файла его не трогают, путь и номер
/// вложения туда не попадают.
#[test]
fn indexed_db_keeps_contents() {
    let d = Dir::new("clone-idb");
    let a = d.file("a.txt", b"orig");
    let mut p = load("<input type=file id=f>");
    set(&mut p, "f", &[&a]);
    store(&mut p, "readwrite", "const g = f.files[0]; s.put(g, 'file'); s.put(new Blob(['<', g, '>']), 'mix'); s.put(structuredClone(g), 'sc'); s.put(g.slice(1, 3), 'slice');");
    for gone in [false, true] {
        if gone {
            std::fs::remove_file(&a).expect("файл теста");
        } else {
            std::fs::write(&a, b"other content").expect("файл теста");
        }
        store(&mut p, "readonly", "globalThis.out = {}; for (const k of ['file', 'mix', 'sc', 'slice'])
            s.get(k).onsuccess = e => { const v = e.target.result; v.text().then(t => out[k] = [v.constructor.name, v.size, t].join(':'), x => out[k] = x.name); };");
        assert_eq!(ev(&mut p, "['file', 'mix', 'sc', 'slice'].map(k => out[k]).join()"), "File:4:orig,Blob:6:<orig>,File:4:orig,Blob:2:ri", "{gone}");
    }
}

/// `MessageEvent.data` с файлом, прочитанное из другого мира: значение доступно и после чтения в первом, ссылка та же.
#[test]
fn message_data_in_other_world() {
    let d = Dir::new("clone-world");
    let a = d.file("a.txt", b"orig");
    let mut p = load("<input type=file id=f>");
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    let recv = "addEventListener('message', e => globalThis.got = e.data.file); 0";
    ev(&mut p, recv);
    p.evaluate_in_world(w, recv).expect("мир");
    for (changed, want) in [(false, "a.txt:4:orig"), (true, "a.txt:4:NotReadableError")] {
        d.file("a.txt", b"orig");
        set(&mut p, "f", &[&a]);
        ev(&mut p, "postMessage({file: f.files[0]}, '*'); 0");
        idle(&mut p);
        if changed {
            std::fs::write(&a, b"next").expect("файл теста");
        }
        let read = "globalThis.out = ''; got.text().then(t => t, e => e.name).then(t => out = [got.name, got.size, t].join(':')); 0";
        ev(&mut p, read);
        p.evaluate_in_world(w, read).expect("мир");
        idle(&mut p);
        assert_eq!(ev(&mut p, "out"), want, "{changed}");
        assert_eq!(p.evaluate_in_world(w, "out").expect("мир"), want, "{changed}");
    }
}

/// Поток и `Response`, созданные до смены файла, читают его при чтении (Blink `BlobBytesConsumer`), кусками
/// не больше 64 КиБ; тип содержимого — как у `Blob` из памяти. Ожидания — съёмка Chrome 157 (`cap-lazy`):
/// целый файл, укороченный при прежнем времени, читается, а смесь с ним — нет.
#[test]
fn streams_read_file_late() {
    const EARLY: &str = "{ const g = f.files[0], mix = new Blob(['<', g, '>']), r = new Response(g), own = new Response(g, {headers: {'content-type': 'q/w'}});
        globalThis.S = {stream: g.stream(), mix: mix.stream(), clone: structuredClone(g).stream(), body: new Response(g).body};
        globalThis.Q = {text: r, mixText: new Response(mix), copy: new Response(g).clone()};
        globalThis.types = [r.headers.get('content-type'), Q.mixText.headers.get('content-type'), own.headers.get('content-type'), r.bodyUsed].join(); } 0";
    const READ: &str = "globalThis.out = {}; { const all = async s => { const r = s.getReader(), n = []; let first = '';
            try { for (;;) { const {done, value} = await r.read(); if (done) return first + n.join('+'); first ||= String.fromCharCode(value.at(-1)); n.push(value.length); } }
            catch (e) { return n.join('+') + e.name + ': ' + e.message; } };
        for (const k in S) all(S[k]).then(t => out[k] = t);
        for (const k in Q) Q[k].text().then(t => out[k] = t.at(-1) + t.length, e => out[k] = e.name); } 0";
    const SHOW: &str = "[...Object.keys(S), ...Object.keys(Q)].map(k => out[k]).join()";
    let d = Dir::new("stream-late");
    let a = d.file("a.txt", &[b'o'; 150_000]);
    let mut p = load("<input type=file id=f>");
    let mut read = |change: &dyn Fn()| {
        d.file("a.txt", &[b'o'; 150_000]);
        set(&mut p, "f", &[&a]);
        ev(&mut p, EARLY);
        assert_eq!(ev(&mut p, "types"), "text/plain,,q/w,false");
        idle(&mut p);
        change();
        ev(&mut p, READ);
        idle(&mut p);
        ev(&mut p, SHOW)
    };
    let whole = "N65536+65536+18928";
    let same = format!("{whole},N65536+65536+18930,{whole},{whole},N150000,>150002,N150000");
    assert_eq!(read(&|| drop(d.file("a.txt", &[b'N'; 150_000]))), same);
    let failed = format!("{},TypeError,TypeError,TypeError", ["TypeError: network error"; 4].join(","));
    assert_eq!(read(&|| std::fs::write(&a, [b'N'; 150_000]).expect("файл теста")), failed);
    let short = "N1,TypeError: network error,N1,N1,N1,TypeError,N1";
    assert_eq!(read(&|| drop(d.file("a.txt", b"N"))), short);
    assert_eq!(read(&|| std::fs::remove_file(&a).expect("файл теста")), failed);
}

/// Файл сменился, когда первый кусок потока уже прочитан: время больше не сверяется, укороченный дочитывается до
/// нового конца без ошибки. Ожидания — съёмка Chrome 157 (`cap-lazy`, `middle`).
#[test]
fn started_stream_survives_change() {
    let d = Dir::new("stream-middle");
    let a = d.file("a.txt", &[b'o'; 200_000]);
    let mut p = load("<input type=file id=f>");
    let mut read = |change: &dyn Fn()| {
        d.file("a.txt", &[b'o'; 200_000]);
        set(&mut p, "f", &[&a]);
        ev(&mut p, "globalThis.out = globalThis.n = 0; globalThis.rd = f.files[0].stream().getReader(); rd.read().then(r => n = r.value.length); 0");
        idle(&mut p);
        assert_eq!(ev(&mut p, "n"), "65536");
        change();
        ev(&mut p, "(async () => { for (;;) { const {done, value} = await rd.read(); if (done) return 'ok ' + n; n += value.length; } })().then(t => out = t, e => out = e.name + ' ' + n); 0");
        idle(&mut p);
        ev(&mut p, "out")
    };
    let truncate = || std::fs::OpenOptions::new().write(true).open(&a).and_then(|f| f.set_len(100_000)).expect("файл теста");
    assert_eq!(read(&truncate), "ok 100000");
    let touch = || std::fs::OpenOptions::new().append(true).open(&a).and_then(|mut f| std::io::Write::write_all(&mut f, b"+")).expect("файл теста");
    assert_eq!(read(&touch), "ok 200000");
    #[cfg(unix)]
    assert_eq!(read(&|| std::fs::remove_file(&a).expect("файл теста")), "ok 200000");
}
