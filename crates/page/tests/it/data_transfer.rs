//! `DataTransfer` (Blink `core/clipboard/data_transfer*.cc`, Chrome 157): объект страницы, присваивание `input.files`
//! и режимы доступа объекта, созданного движком для события.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_bindings::{ContextInfo, Platform};
use untra_dom::{DataTransfer, DataTransferAccess as Access, DataTransferEntry, DataTransferKind as Kind};
use untra_js::{Gc, Runtime, to_js};
use untra_js_core::glue;
use untra_js_core::v8::{self, PinScope};
use untra_page::{LoadOptions, Page, RunLimits};
use untra_web::Blob;
use url::Url;

fn load(html: &str) -> Page {
    let mut p = Page::load_with(
        format!("<!DOCTYPE html><body>{html}<script>
            const file = new File(['abc'], 'a.txt', {{type: 'text/plain'}});
            function err(f) {{ try {{ return String(f()); }} catch (e) {{ return e.name + ': ' + e.message; }} }}</script>").as_bytes(),
        LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT },
    )
    .expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn created_by_page() {
    let mut p = load("");
    assert_eq!(
        ev(&mut p, "var d = new DataTransfer(); [d, d.items, d.files, d.types.length, d.items.length, d.files.length].join()"),
        "[object DataTransfer],[object DataTransferItemList],[object FileList],0,0,0"
    );
    assert_eq!(ev(&mut p, "[d.files === d.files, d.types === d.types, Object.isFrozen(d.types)].join()"), "true,true,true");
    // Не перетаскивание: действия не меняются.
    assert_eq!(ev(&mut p, "d.effectAllowed = 'copy'; d.dropEffect = 'copy'; [d.effectAllowed, d.dropEffect].join()"), "none,none");
    assert_eq!(ev(&mut p, "d.setDragImage(document.body, 0, 0)"), "undefined");
    for c in ["DataTransferItem", "DataTransferItemList"] {
        assert_eq!(ev(&mut p, &format!("err(() => new {c})")), format!("TypeError: Failed to construct '{c}': Illegal constructor"));
    }
}

#[test]
fn strings() {
    let mut p = load("");
    ev(&mut p, r"var d = new DataTransfer(), t = d.types; d.setData(' TEXT ', 'one'); d.setData('Text/Plain;charset=x', 'two');
        d.setData('URL', '# c\r\n\r\n http://h.test/x \r\nhttp://z.test/'); d.setData('text/HTML', '<b>'); 0");
    assert_eq!(ev(&mut p, "[t === d.types, d.types.join('|')].join()"), "false,text/plain|text/uri-list|text/html");
    assert_eq!(ev(&mut p, "[d.getData('text'), d.getData('url'), d.getData('text/html'), d.getData('no') === ''].join()"), "two,http://h.test/x,<b>,true");
    assert_eq!(ev(&mut p, "d.getData('text/uri-list').length"), "40");
    // Запись того же типа уходит в конец.
    assert_eq!(ev(&mut p, "d.setData('text', 'three'); d.types.join('|')"), "text/uri-list|text/html|text/plain");
    assert_eq!(ev(&mut p, "d.clearData('URL'); d.clearData('no'); d.types.join('|')"), "text/html|text/plain");
    // `items.add` тип не приводит.
    assert_eq!(
        ev(&mut p, "err(() => d.items.add('x', 'text/plain'))"),
        "NotSupportedError: Failed to execute 'add' on 'DataTransferItemList': An item already exists for type 'text/plain'."
    );
    assert_eq!(ev(&mut p, "d.items.add('x', 'TEXT').type + d.types.length"), "TEXT3");
    assert_eq!(ev(&mut p, "d.items.add(file); d.clearData(); d.types.join('|') + d.items.length"), "Files1");
}

#[test]
fn item_list() {
    let mut p = load("");
    ev(&mut p, "var d = new DataTransfer(), l = d.items, i = l.add(file), s = l.add('str', 'a/b'); 0");
    assert_eq!(ev(&mut p, "[i.kind, i.type, i.getAsFile() === file, s.kind, s.type, s.getAsFile()].join()"), "file,text/plain,true,string,a/b,");
    assert_eq!(ev(&mut p, "[l.length, 1 in l, 2 in l, l[2], [...l].map(x => x.kind).join('+'), d.types.join('|')].join()"), "2,true,false,,file+string,a/b|Files");
    assert_eq!(ev(&mut p, "l.remove(9); l.remove(0); [l.length, l[0].type, d.files.length, i.kind].join()"), "1,a/b,0,file");
    assert_eq!(ev(&mut p, "l.clear(); [l.length, d.types.length].join()"), "0,0");
    // Строка взята при вызове, колбэк — задачей.
    ev(&mut p, "var out = []; s.getAsString(function (v) { out.push(v + arguments.length); }); s.getAsString(null); i.getAsString(() => out.push('file'));
        Promise.resolve().then(() => out.push('micro')); out.push('sync'); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out.join()"), "sync,micro,str1");
}

/// Так файлы ставят Playwright и страницы: `items.add(File)`, затем `input.files = dt.files`.
#[test]
fn input_files() {
    let mut p = load("<form id=fm><input type=file id=f name=up multiple></form>");
    ev(&mut p, "var log = []; for (const t of ['input', 'change']) f.addEventListener(t, e => log.push(t));
        var d = new DataTransfer(), files = d.files; d.items.add(file); f.files = d.files; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[f.files === files, f.files.length, f.files[0] === file, f.value, log.length].join()"), r"true,1,true,C:\fakepath\a.txt,0");
    assert_eq!(ev(&mut p, "new FormData(fm).get('up') === file"), "true");
    // Список поля — тот же объект: новые записи видны и в поле.
    assert_eq!(ev(&mut p, "d.items.add(new File([], 'b')); [...f.files].map(x => x.name).join()"), "a.txt,b");
    // `value = ''` чистит список, записи `DataTransfer` остаются и возвращаются со следующей (съёмка Chrome 157).
    assert_eq!(ev(&mut p, "f.value = ''; [f.files === files, files.length, d.items.length].join()"), "true,0,2");
    assert_eq!(ev(&mut p, "d.items.add(new File([], 'c')); [...f.files].map(x => x.name).join()"), "a.txt,b,c");
    assert_eq!(ev(&mut p, "d.items.clear(); [f.files.length, files.length, f.value === ''].join()"), "0,0,true");
}

const PROBE: &str = "globalThis.probe = () => {
    const held = files.length;
    return [d.types.join('|'), d.types === d.types, d.items.length, items.length, items[0], text.kind + '/' + text.type, d.getData('text'),
        file.getAsFile() && file.getAsFile().name, held, d.files.length, files.length].map(String).join(); };
  globalThis.write = () => {
    const err = f => { try { return String(f()); } catch (e) { return e.name; } };
    d.setData('a', 'b'); d.clearData('text/plain'); d.clearData(); items.clear();
    return [err(() => items.add('v', 'x')), err(() => items.add(new File([], 'n'))), err(() => items.remove(0)), err(() => items.remove(99))].join(); };";

/// Окно с привязками и `d` — объектом движка; `text` и `file` — его записи, `items` и `files` взяты заранее.
fn with_transfer(kind: Kind, access: Access, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>, Gc<'s, DataTransfer>)) {
    untra_page::init(untra_page::InitOptions::default());
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let template = untra_glue::install(hs, Platform::host(), untra_bindings::GlobalKind::Window).expect("новый изолят");
        let context = glue::new_context(hs, Some(template));
        let s = &mut v8::ContextScope::new(hs, context);
        let global = context.global(s);
        untra_bindings::glue::expose(s, global, ContextInfo { secure: true });
        let document = untra_dom::new_document(glue::cx(s));
        let window = untra_dom::new_window(glue::cx(s), document, Url::parse("https://a.test/").expect("URL"), None);
        glue::bind_global(s, context, window);
        untra_page::cache_document(s, context, window);
        let cx = glue::cx(s);
        let d = DataTransfer::create(cx, kind, Access::Readable);
        DataTransfer::put_text(d, cx, "text/plain", "old");
        DataTransfer::put_text(d, cx, "text/plain", "T");
        let blob = Blob::new_file(cx, b"abc".to_vec(), "text/css", "a.css", Some(0));
        DataTransfer::put_file(d, cx, blob);
        let v = glue::value_local(to_js(cx, d).into());
        let k = v8::String::new(s, "d").expect("строка");
        global.set(s, k.into(), v);
        run(s, "globalThis.items = d.items; globalThis.files = d.files; globalThis.text = items[0]; globalThis.file = items[1]; 0");
        run(s, PROBE);
        d.set_access(access);
        f(s, d);
    });
}

fn run(s: &mut PinScope<'_, '_>, src: &str) -> String {
    let code = v8::String::new(s, src).expect("строка");
    let script = v8::Script::compile(s, code, None).expect("разбор");
    script.run(s).expect("сценарий").to_rust_string_lossy(s)
}

const OPEN: &str = "text/plain|Files,true,2,2,[object DataTransferItem],string/text/plain,T,a.css,1,1,1";
/// Список файлов, выданный раньше, пустеет при следующем чтении `files`, а не при закрытии.
const CLOSED: &str = ",false,0,0,undefined,/,,null,1,0,0";
const REFUSED: &str = "null,null,InvalidStateError,InvalidStateError";

#[test]
fn paste_reads_then_closed() {
    with_transfer(Kind::CopyAndPaste, Access::Readable, |s, d| {
        assert_eq!(run(s, "[d.effectAllowed, d.dropEffect].join()"), "uninitialized,none");
        assert_eq!(run(s, "probe()"), OPEN);
        assert_eq!(run(s, "write()"), REFUSED);
        assert_eq!(run(s, "probe()"), OPEN);
        d.set_access(Access::Numb);
        assert_eq!(run(s, "probe()"), CLOSED);
        assert_eq!(run(s, "write()"), REFUSED);
        // Закрытый не открывается; записи для движка целы.
        d.set_access(Access::Writable);
        assert_eq!(d.access(), Access::Numb);
        assert_eq!(DataTransfer::entries(d, glue::cx(s)).len(), 2);
    });
}

#[test]
fn copy_writes_then_closed() {
    with_transfer(Kind::CopyAndPaste, Access::Writable, |s, d| {
        assert_eq!(run(s, "probe()"), OPEN);
        assert_eq!(run(s, "write()"), "[object DataTransferItem],[object DataTransferItem],undefined,undefined");
        assert_eq!(run(s, "d.setData('text', 'copied'); d.types.join('|')"), "text/plain|Files");
        d.set_access(Access::Numb);
        assert_eq!(run(s, "d.setData('text', 'late'); [d.getData('text') === '', d.types.length, items.length].join()"), "true,0,0");
        let cx = glue::cx(s);
        let out: Vec<String> = DataTransfer::entries(d, cx)
            .into_iter()
            .map(|e| match e {
                DataTransferEntry::Text { ty, data } => format!("{ty}={data}"),
                DataTransferEntry::File(f) => f.get(cx).file_name().unwrap_or_default().to_string(),
            })
            .collect();
        assert_eq!(out, ["n", "text/plain=copied"]);
    });
}

#[test]
fn drag_modes() {
    with_transfer(Kind::DragAndDrop, Access::TypesReadable, |s, d| {
        // Виды и типы видны, содержимое — нет.
        assert_eq!(run(s, "probe()"), "text/plain|Files,true,2,2,[object DataTransferItem],string/text/plain,,null,1,0,0");
        assert_eq!(run(s, "write()"), REFUSED);
        // `dropEffect` меняется всегда, `effectAllowed` — только при записи.
        let set = "d.dropEffect = 'copy'; d.dropEffect = 'bad'; d.effectAllowed = 'link'; d.effectAllowed = 'bad'; [d.dropEffect, d.effectAllowed].join()";
        assert_eq!(run(s, set), "copy,uninitialized");
        d.set_access(Access::Writable);
        assert_eq!(run(s, set), "copy,link");
    });
}
