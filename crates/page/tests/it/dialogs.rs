#![forbid(unsafe_code)]
//! Простые диалоги окна (`untra_page::dialog`): без обработчика — подавление как у Chrome без обработчиков
//! (`confirm` → `false`, `prompt` → `null`); с обработчиком — запрос (вид, текст, умолчание, URL) и ответ,
//! обрезка текста 10 КиБ (`TruncateDialogMessage`), цикл событий стоит, пока диалог открыт.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use untra_page::dialog::{DialogKind, DialogReply, DialogRequest, set_dialog_handler};
use untra_page::{LoadOptions, Page, Url};

const URL: &str = "https://a.test/dialogs";

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        url: Some(Url::parse(URL).expect("URL")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка")
}

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).expect("скрипт")
}

#[test]
fn dialogs_without_handler_are_suppressed() {
    set_dialog_handler(None);
    let mut p = load("");
    assert_eq!(eval(&mut p, "String(alert('x'))"), "undefined");
    assert_eq!(eval(&mut p, "String(alert())"), "undefined");
    assert_eq!(eval(&mut p, "String(confirm('q'))"), "false");
    assert_eq!(eval(&mut p, "String(prompt('q', 'd'))"), "null");
    // Нативные функции, не заглушки формы: длина по IDL.
    assert_eq!(eval(&mut p, "[alert.length, confirm.length, prompt.length].join()"), "0,0,0");
}

#[test]
fn handler_sees_request_and_answers() {
    let seen: Rc<RefCell<Vec<DialogRequest>>> = Rc::default();
    let log = seen.clone();
    set_dialog_handler(Some(Box::new(move |r: &DialogRequest| {
        log.borrow_mut().push(r.clone());
        Some(match r.kind {
            DialogKind::Alert => DialogReply::default(),
            DialogKind::Confirm => DialogReply { success: true, input: String::new() },
            DialogKind::Prompt => DialogReply { success: r.message != "no", input: format!("{}!", r.default_prompt) },
        })
    })));
    let mut p = load("");
    assert_eq!(eval(&mut p, "String(alert('a\\r\\nb'))"), "undefined");
    assert_eq!(eval(&mut p, "String(confirm())"), "true");
    assert_eq!(eval(&mut p, "prompt('name?', 'Bob')"), "Bob!");
    assert_eq!(eval(&mut p, "String(prompt('no'))"), "null");
    assert_eq!(eval(&mut p, "alert(1.5)"), "undefined");
    let reqs = seen.borrow().clone();
    let kinds: Vec<_> = reqs.iter().map(|r| (r.kind, r.message.as_str(), r.default_prompt.as_str())).collect();
    assert_eq!(
        kinds,
        [
            (DialogKind::Alert, "a\r\nb", ""),
            (DialogKind::Confirm, "", ""),
            (DialogKind::Prompt, "name?", "Bob"),
            (DialogKind::Prompt, "no", ""),
            (DialogKind::Alert, "1.5", ""),
        ]
    );
    assert_eq!(reqs[0].url.as_str(), URL);
    set_dialog_handler(None);
}

#[test]
fn message_is_truncated_to_10_kib() {
    let len: Rc<RefCell<usize>> = Rc::default();
    let l = len.clone();
    set_dialog_handler(Some(Box::new(move |r: &DialogRequest| {
        *l.borrow_mut() = r.message.encode_utf16().count();
        None
    })));
    let mut p = load("");
    eval(&mut p, "alert('x'.repeat(20000))");
    assert_eq!(*len.borrow(), 10 * 1024);
    eval(&mut p, "alert('y'.repeat(10240))");
    assert_eq!(*len.borrow(), 10 * 1024);
    set_dialog_handler(None);
}

#[test]
fn event_loop_stands_while_dialog_is_open() {
    // Обработчик видит состояние страницы в момент показа: таймер с нулевой задержкой, поставленный до
    // диалога, ещё не сработал (страница стоит внутри вызова).
    set_dialog_handler(Some(Box::new(|_: &DialogRequest| Some(DialogReply { success: true, input: String::new() }))));
    let mut p = load("");
    let r = eval(&mut p, "window.t = 0; setTimeout(() => window.t = 1, 0); String(confirm('wait')) + window.t");
    assert_eq!(r, "true0");
    set_dialog_handler(None);
}
