#![forbid(unsafe_code)]
//! `navigator.clipboard`, `ClipboardItem` (`untra-dom`, `clipboard.rs`). Ожидания сняты с Chrome for
//! Testing 157: отказы приходят промисом и задачей, запись
//! при `prompt` — только с транзитной активацией, чтение — только при выданном разрешении.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, Url};
use untra_profile::types::PermissionState;

fn load(html: &str, read: Option<PermissionState>) -> Page {
    let mut prof = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    if let Some(s) = read {
        prof.features.permissions.iter_mut().find(|e| e.name == "clipboard-read").expect("clipboard-read").state = s;
    }
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL")),
        profile: Some(Arc::new(prof)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn click(p: &mut Page) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        p.dispatch_mouse(&MouseInput { action, x: 10.0, y: 10.0, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None });
    }
}

/// Выполняет `src` (итог кладёт в `window.r`), ждёт задачи, читает `r`.
fn run(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("window.r = 'нет ответа'; {src}; 0")).unwrap_or_else(|e| panic!("{e}"));
    idle(p);
    p.evaluate("String(window.r)").expect("чтение")
}

const BTN: &str = "<button style='width:50px;height:50px'>b</button>";
const ERR: &str = ".then(v => r = 'ok:' + v, e => r = e.name + ': ' + e.message)";

#[test]
fn shape_matches_chrome() {
    let mut p = load("", None);
    let got = p.evaluate(
        "[Object.getOwnPropertyNames(Clipboard.prototype), Object.getOwnPropertyNames(ClipboardItem.prototype), \
         Object.getOwnPropertyNames(ClipboardItem), String(navigator.clipboard), navigator.clipboard === navigator.clipboard, \
         Object.getPrototypeOf(Clipboard.prototype) === EventTarget.prototype].join('|')",
    ).expect("форма");
    assert_eq!(
        got,
        "onclipboardchange,read,readText,write,writeText,constructor|types,getType,constructor|length,name,prototype,supports|[object Clipboard]|true|true"
    );
}

#[test]
fn supports_matches_chrome() {
    let mut p = load("", None);
    let got = p.evaluate("['text/plain','text/html','image/png','image/svg+xml','web text/foo','web foo','text/uri-list','','TEXT/PLAIN','image/jpeg'].map(t => ClipboardItem.supports(t)).join()").expect("supports");
    assert_eq!(got, "true,true,true,true,true,false,false,false,false,false");
}

#[test]
fn write_without_activation_is_denied_with_activation_resolves() {
    let mut p = load(BTN, None);
    assert_eq!(run(&mut p, &format!("navigator.clipboard.writeText('a'){ERR}")), "NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Write permission denied.");
    click(&mut p);
    assert_eq!(run(&mut p, &format!("navigator.clipboard.writeText('a'){ERR}")), "ok:undefined");
}

#[test]
fn answers_arrive_as_task_after_microtask() {
    let mut p = load(BTN, None);
    click(&mut p);
    let got = run(
        &mut p,
        "const log = []; navigator.clipboard.writeText('x').then(() => { log.push('w'); r = log.join() }); Promise.resolve().then(() => log.push('m')); \
         setTimeout(() => log.push('t'), 0)",
    );
    // Chrome 157: ответ разрешения приходит из браузера по mojo — после таймера 0 (m,t,w).
    assert_eq!(got, "m,t,w");
}

#[test]
fn read_needs_permission() {
    let mut p = load(BTN, None);
    click(&mut p);
    let want = "NotAllowedError: Failed to execute 'readText' on 'Clipboard': Read permission denied.";
    assert_eq!(run(&mut p, &format!("navigator.clipboard.readText(){ERR}")), want);
    let want = "NotAllowedError: Failed to execute 'read' on 'Clipboard': Read permission denied.";
    assert_eq!(run(&mut p, &format!("navigator.clipboard.read(){ERR}")), want);
}

#[test]
fn read_after_write_with_granted_permission() {
    let mut p = load(BTN, Some(PermissionState::Granted));
    click(&mut p);
    assert_eq!(run(&mut p, "navigator.clipboard.writeText('hello\\r\\nworld').then(() => navigator.clipboard.readText()).then(t => r = JSON.stringify(t))"), "\"hello\\r\\nworld\"");
    let got = run(
        &mut p,
        "navigator.clipboard.read().then(async l => { const i = l[0], b = await i.getType('text/plain'); \
         r = [l.length, i.types, Object.prototype.toString.call(i), b.type, b.size, await b.text()].join('|') })",
    );
    assert_eq!(got, "1|text/plain|[object ClipboardItem]|text/plain|12|hello\r\nworld");
}

#[test]
fn clipboard_item_errors_and_caching() {
    let mut p = load(BTN, Some(PermissionState::Granted));
    click(&mut p);
    run(&mut p, "navigator.clipboard.writeText('A')");
    let got = run(&mut p, "navigator.clipboard.read().then(l => { try { l[0].getType('text/html').catch(e => r = e.name + ': ' + e.message) } catch (e) { r = 'sync ' + e.name } })");
    assert_eq!(got, "NotFoundError: Failed to execute 'getType' on 'ClipboardItem': The type was not found");
    let got = run(&mut p, "navigator.clipboard.read().then(l => r = l[0].getType('text/plain') === l[0].getType('text/plain'))");
    assert_eq!(got, "true");
    // Данные сменились после read(): getType отклоняется.
    let got = run(&mut p, "navigator.clipboard.read().then(l => navigator.clipboard.writeText('B').then(() => l[0].getType('text/plain'))).then(b => r = 'ok', e => r = e.name + ': ' + e.message)");
    assert_eq!(got, "InvalidStateError: Failed to execute 'getType' on 'ClipboardItem': Clipboard data has changed");
    // Смена буфера проверяется первой: и для уже запрошенного, и для отсутствующего типа.
    let got = run(
        &mut p,
        "navigator.clipboard.read().then(l => { l[0].getType('text/plain'); return navigator.clipboard.writeText('C').then(() => Promise.allSettled([l[0].getType('text/plain'), l[0].getType('text/html')])) }).then(rs => r = rs.map(x => x.reason.name).join())",
    );
    assert_eq!(got, "InvalidStateError,InvalidStateError");
}

#[test]
fn empty_clipboard_reads_one_empty_item() {
    let mut p = load(BTN, Some(PermissionState::Granted));
    click(&mut p);
    run(&mut p, "navigator.clipboard.writeText('')");
    let got = run(&mut p, "navigator.clipboard.read().then(async l => r = [l.length, JSON.stringify(l.map(i => i.types)), JSON.stringify(await navigator.clipboard.readText())].join('|'))");
    assert_eq!(got, "1|[[]]|\"\"");
}

#[test]
fn clipboard_event_handler_and_write_args() {
    let mut p = load(BTN, Some(PermissionState::Granted));
    click(&mut p);
    assert_eq!(p.evaluate("const c = navigator.clipboard; c.onclipboardchange = () => {}; [typeof c.onclipboardchange, c instanceof EventTarget].join()").expect("h"), "function,true");
    assert_eq!(run(&mut p, &format!("navigator.clipboard.writeText(){ERR}")), "TypeError: Failed to execute 'writeText' on 'Clipboard': 1 argument required, but only 0 present.");
    assert_eq!(run(&mut p, &format!("navigator.clipboard.write([]){ERR}")), "ok:undefined");
    assert_eq!(run(&mut p, &format!("navigator.clipboard.write(1){ERR}")), "TypeError: Failed to execute 'write' on 'Clipboard': The provided value cannot be converted to a sequence.");
}

#[test]
fn unfocused_document_is_rejected_first() {
    let mut p = load("<iframe srcdoc='<body>'></iframe>", Some(PermissionState::Granted));
    let got = run(&mut p, &format!("const w = frames[0]; w.navigator.clipboard.readText(){ERR}"));
    // Фрейм без фокуса: «Document is not focused.» раньше разрешения.
    assert_eq!(got, "NotAllowedError: Failed to execute 'readText' on 'Clipboard': Document is not focused.");
}
