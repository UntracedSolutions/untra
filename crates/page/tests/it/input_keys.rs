#![forbid(unsafe_code)]
//! Доверенный ввод с клавиатуры (ADR 015; `Page::dispatch_key`, `Page::insert_text`): порядок и
//! поля `keydown`/`keypress`/`beforeinput`/`input`/`keyup`, отмена на каждом шаге, правка
//! значения и выделения, Backspace/Delete, Enter с неявной отправкой формы, Tab, `change` при
//! потере фокуса, `readonly`/`disabled`/`maxlength`, активация пробелом и Enter. Профиль
//! windows-x64. Журнал событий страницы читается
//! `evaluate` теста; клавиши — как их шлёт Playwright (`crInput.js`, `usKeyboardLayout.js`).

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MOD_CTRL, MOD_SHIFT};
use untra_page::{KeyAction, KeyInput, LoadOptions, Page, RunLimits, RunOutcome};

const LOG: &str = "<script>var log = []; function rec(e) { let s = e.type + '@' + (e.target.id || e.target.nodeName);\
    if (e instanceof KeyboardEvent) s += ' ' + e.key + '/' + e.code + '/' + e.keyCode + '/' + e.charCode + '/' + e.which + '/' + e.location + '/' + e.repeat;\
    if (e instanceof InputEvent) s += ' ' + e.inputType + '/' + e.data + '/' + e.cancelable;\
    if (!e.isTrusted) s += ' untrusted'; log.push(s); }\
    for (const t of ['keydown','keypress','keyup','beforeinput','input','change','submit','click','focus','blur','focusin','focusout'])\
    addEventListener(t, rec, true);</script>";

fn profile() -> untra_profile::Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load(html: &str) -> Page {
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile())), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html>{LOG}{html}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn take_log(p: &mut Page) -> String {
    ev(p, "(() => { const s = log.join(' | '); log = []; return s; })()")
}

fn key(action: KeyAction, key: &str, code: &str, key_code: u32, text: &str, modifiers: u16) -> KeyInput {
    KeyInput {
        action,
        key: key.into(),
        code: code.into(),
        key_code,
        text: text.into(),
        location: 0,
        repeat: false,
        modifiers,
        commands: Vec::new(),
    }
}

/// Playwright `keyboard.press`: `keyDown` (с текстом) или `rawKeyDown`, затем `keyUp`.
fn press_mod(p: &mut Page, k: &str, code: &str, key_code: u32, text: &str, modifiers: u16) {
    let action = if text.is_empty() { KeyAction::RawKeyDown } else { KeyAction::KeyDown };
    p.dispatch_key(&key(action, k, code, key_code, text, modifiers));
    p.dispatch_key(&key(KeyAction::KeyUp, k, code, key_code, "", modifiers));
}

fn press(p: &mut Page, k: &str, code: &str, key_code: u32, text: &str) {
    press_mod(p, k, code, key_code, text, 0);
}

/// Буква латиницы нижнего регистра (раскладка US).
fn letter(p: &mut Page, c: char) {
    let up = c.to_ascii_uppercase();
    press(p, &c.to_string(), &format!("Key{up}"), u32::from(up), &c.to_string());
}

fn type_str(p: &mut Page, s: &str) {
    for c in s.chars() {
        letter(p, c);
    }
}

fn enter(p: &mut Page) {
    press(p, "Enter", "Enter", 13, "\r");
}

fn backspace(p: &mut Page) {
    press(p, "Backspace", "Backspace", 8, "");
}

fn tab(p: &mut Page, shift: bool) {
    press_mod(p, "Tab", "Tab", 9, "", if shift { MOD_SHIFT } else { 0 });
}

/// Символ в поле: полная цепочка, поля `KeyboardEvent` как у Blink (`charCode` только у
/// `keypress`, `keyCode` у него — код символа), `beforeinput`/`input` с `insertText`.
#[test]
fn char_chain_and_fields() {
    let mut p = load("<input id=t>");
    ev(&mut p, "t.focus(); log = []");
    letter(&mut p, 'a');
    assert_eq!(
        take_log(&mut p),
        "keydown@t a/KeyA/65/0/65/0/false | keypress@t a/KeyA/97/97/97/0/false | beforeinput@t insertText/a/true | \
         input@t insertText/a/false | keyup@t a/KeyA/65/0/65/0/false"
    );
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart + ' ' + t.selectionEnd"), "a 1 1");
    // Цель без фокуса — `body`; правки нет.
    ev(&mut p, "t.blur(); log = []");
    letter(&mut p, 'b');
    assert_eq!(
        take_log(&mut p),
        "keydown@BODY b/KeyB/66/0/66/0/false | keypress@BODY b/KeyB/98/98/98/0/false | keyup@BODY b/KeyB/66/0/66/0/false"
    );
    assert_eq!(ev(&mut p, "t.value"), "a");
    // Автоповтор и положение.
    ev(&mut p, "t.focus(); log = []");
    let mut k = key(KeyAction::KeyDown, "1", "Numpad1", 97, "1", 0);
    k.location = 3;
    k.repeat = true;
    p.dispatch_key(&k);
    assert_eq!(
        take_log(&mut p),
        "keydown@t 1/Numpad1/97/0/97/3/true | keypress@t 1/Numpad1/49/49/49/3/true | beforeinput@t insertText/1/true | \
         input@t insertText/1/false"
    );
}

/// Отмена `keydown` — нет `keypress` и правки; отмена `keypress` — нет `beforeinput`; отмена
/// `beforeinput` — нет `input` и значение прежнее.
#[test]
fn cancel_each_step() {
    let mut p = load("<input id=t>");
    for (ty, expect) in [
        ("keydown", "keydown@t a/KeyA/65/0/65/0/false | keyup@t a/KeyA/65/0/65/0/false"),
        (
            "keypress",
            "keydown@t a/KeyA/65/0/65/0/false | keypress@t a/KeyA/97/97/97/0/false | keyup@t a/KeyA/65/0/65/0/false",
        ),
        (
            "beforeinput",
            "keydown@t a/KeyA/65/0/65/0/false | keypress@t a/KeyA/97/97/97/0/false | beforeinput@t insertText/a/true | \
             keyup@t a/KeyA/65/0/65/0/false",
        ),
    ] {
        ev(&mut p, &format!("t.value = ''; t.focus(); window.h = e => e.preventDefault(); t.addEventListener('{ty}', h); log = []"));
        letter(&mut p, 'a');
        assert_eq!(take_log(&mut p), expect, "{ty}");
        assert_eq!(ev(&mut p, &format!("t.removeEventListener('{ty}', h); t.value")), "", "{ty}");
    }
}

/// Вставка в середину и поверх выделения; `insert_text` без клавиш заменяет выделение.
#[test]
fn insert_into_middle_and_selection() {
    let mut p = load("<input id=t value=ac><textarea id=a></textarea>");
    ev(&mut p, "t.focus(); t.setSelectionRange(1, 1)");
    letter(&mut p, 'b');
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart"), "abc 2");
    ev(&mut p, "t.value = 'hello'; t.setSelectionRange(1, 4)");
    letter(&mut p, 'x');
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart + ' ' + t.selectionEnd"), "hxo 2 2");
    // Playwright `fill`: выделить всё, затем `Input.insertText`.
    ev(&mut p, "t.select(); log = []");
    p.insert_text("новое 😀");
    assert_eq!(take_log(&mut p), "beforeinput@t insertText/новое 😀/true | input@t insertText/новое 😀/false");
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart"), "новое 😀 8");
    // Переводы строк в однострочном поле — пробелы, хвостовые — отброшены.
    ev(&mut p, "t.value = ''");
    p.insert_text("a\nb\r\n");
    assert_eq!(ev(&mut p, "JSON.stringify(t.value)"), "\"a b\"");
    // В `textarea` — переводы строк как есть (CRLF → LF).
    ev(&mut p, "a.focus()");
    p.insert_text("x\r\ny");
    assert_eq!(ev(&mut p, "JSON.stringify(a.value)"), "\"x\\ny\"");
    // Без правимого элемента в фокусе — ничего.
    ev(&mut p, "a.blur(); log = []");
    p.insert_text("z");
    assert_eq!(take_log(&mut p), "");
}

/// Backspace и Delete: `beforeinput` есть всегда, `input` — только при удалении; выделение
/// удаляется целиком; суррогатная пара — одна единица.
#[test]
fn backspace_and_delete() {
    let mut p = load("<input id=t value='ab😀'>");
    ev(&mut p, "t.focus(); t.setSelectionRange(4, 4); log = []");
    backspace(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@t Backspace/Backspace/8/0/8/0/false | beforeinput@t deleteContentBackward/null/true | \
         input@t deleteContentBackward/null/false | keyup@t Backspace/Backspace/8/0/8/0/false"
    );
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart"), "ab 2");
    ev(&mut p, "t.setSelectionRange(0, 0); log = []");
    backspace(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@t Backspace/Backspace/8/0/8/0/false | beforeinput@t deleteContentBackward/null/true | \
         keyup@t Backspace/Backspace/8/0/8/0/false"
    );
    press(&mut p, "Delete", "Delete", 46, "");
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart"), "b 0");
    ev(&mut p, "t.value = 'hello'; t.setSelectionRange(1, 4)");
    backspace(&mut p);
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart"), "ho 1");
    // Отменённый `beforeinput` — значение прежнее.
    ev(&mut p, "t.addEventListener('beforeinput', e => e.preventDefault())");
    backspace(&mut p);
    assert_eq!(ev(&mut p, "t.value"), "ho");
}

/// Enter в поле: `beforeinput` `insertLineBreak`, `change` правки, затем неявная отправка
/// (`submit` при одном поле без кнопки; при кнопке отправки — доверенный `click` по ней).
#[test]
fn enter_submits_form() {
    let mut p = load(
        "<form id=f onsubmit='event.preventDefault()'><input id=t></form>\
         <form id=g onsubmit='event.preventDefault()'><input id=u><input id=v><button id=b>OK</button></form>\
         <form id=h onsubmit='event.preventDefault()'><input id=w><input id=x></form>",
    );
    ev(&mut p, "t.focus()");
    letter(&mut p, 'q');
    ev(&mut p, "log = []");
    enter(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@t Enter/Enter/13/0/13/0/false | keypress@t Enter/Enter/13/13/13/0/false | \
         beforeinput@t insertLineBreak/null/true | change@t | submit@f | keyup@t Enter/Enter/13/0/13/0/false"
    );
    assert_eq!(ev(&mut p, "t.value"), "q");
    // Кнопка отправки: щелчок по ней (доверенный, `pointerId` −1), затем `submit`.
    ev(&mut p, "u.focus(); b.addEventListener('click', e => log.push('pid=' + e.pointerId + ',' + JSON.stringify(e.pointerType))); log = []");
    enter(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@u Enter/Enter/13/0/13/0/false | keypress@u Enter/Enter/13/13/13/0/false | \
         beforeinput@u insertLineBreak/null/true | click@b | pid=-1,\"\" | submit@g | keyup@u Enter/Enter/13/0/13/0/false"
    );
    // Два поля без кнопки — неявной отправки нет.
    ev(&mut p, "w.focus(); log = []");
    enter(&mut p);
    assert!(!take_log(&mut p).contains("submit"));
    // Отменённый `beforeinput` — отправки нет.
    ev(&mut p, "t.focus(); t.addEventListener('beforeinput', e => e.preventDefault()); log = []");
    enter(&mut p);
    assert!(!take_log(&mut p).contains("submit"));
}

/// Enter в `textarea` — перевод строки; Enter и пробел на кнопке и флажке — активация.
#[test]
fn enter_in_textarea_and_activation() {
    let mut p = load("<textarea id=a>x</textarea><button id=b>B</button><input type=checkbox id=c><a id=l href='#frag'>L</a>");
    ev(&mut p, "a.focus(); a.setSelectionRange(1, 1); log = []");
    enter(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@a Enter/Enter/13/0/13/0/false | keypress@a Enter/Enter/13/13/13/0/false | \
         beforeinput@a insertLineBreak/null/true | input@a insertLineBreak/null/false | keyup@a Enter/Enter/13/0/13/0/false"
    );
    assert_eq!(ev(&mut p, "JSON.stringify(a.value)"), "\"x\\n\"");
    ev(&mut p, "b.focus(); log = []");
    enter(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@b Enter/Enter/13/0/13/0/false | keypress@b Enter/Enter/13/13/13/0/false | click@b | \
         keyup@b Enter/Enter/13/0/13/0/false"
    );
    // Пробел: щелчок по отпусканию.
    ev(&mut p, "log = []");
    press(&mut p, " ", "Space", 32, " ");
    assert_eq!(
        take_log(&mut p),
        "keydown@b  /Space/32/0/32/0/false | keypress@b  /Space/32/32/32/0/false | keyup@b  /Space/32/0/32/0/false | click@b"
    );
    ev(&mut p, "c.focus()");
    press(&mut p, " ", "Space", 32, " ");
    assert_eq!(ev(&mut p, "c.checked"), "true");
    // Enter на ссылке — щелчок по `keydown`, `keypress` нет.
    ev(&mut p, "l.tabIndex = 0; l.focus(); log = []");
    enter(&mut p);
    assert_eq!(take_log(&mut p), "keydown@l Enter/Enter/13/0/13/0/false | click@l | keyup@l Enter/Enter/13/0/13/0/false");
}

/// Tab и Shift+Tab: порядок табуляции (положительный `tabindex`, затем порядок дерева,
/// `tabindex=-1` пропускается), события фокуса, выделение всего значения поля.
#[test]
fn tab_navigation() {
    let mut p = load("<input id=a><input id=n tabindex=-1><input id=c value=xyz><button id=d>D</button><input id=e tabindex=2>");
    ev(&mut p, "a.focus(); log = []");
    tab(&mut p, false);
    assert_eq!(
        take_log(&mut p),
        "keydown@a Tab/Tab/9/0/9/0/false | blur@a | focusout@a | focus@c | focusin@c | keyup@c Tab/Tab/9/0/9/0/false"
    );
    assert_eq!(ev(&mut p, "c.selectionStart + ' ' + c.selectionEnd"), "0 3");
    tab(&mut p, false);
    assert_eq!(ev(&mut p, "document.activeElement.id"), "d");
    tab(&mut p, true);
    tab(&mut p, true);
    assert_eq!(ev(&mut p, "document.activeElement.id"), "a");
    tab(&mut p, true);
    assert_eq!(ev(&mut p, "document.activeElement.id"), "e");
    // Последний в порядке — фокус уходит со страницы.
    ev(&mut p, "d.focus()");
    tab(&mut p, false);
    assert_eq!(ev(&mut p, "document.activeElement.id"), "");
    // Отменённый `keydown` — фокус на месте.
    ev(&mut p, "a.focus(); a.onkeydown = e => e.preventDefault()");
    tab(&mut p, false);
    assert_eq!(ev(&mut p, "document.activeElement.id"), "a");
}

/// `change` при потере фокуса — только если значение изменено пользователем и не вернулось к
/// исходному; до `blur`.
#[test]
fn change_on_blur() {
    let mut p = load("<input id=a value=x><input id=b>");
    ev(&mut p, "a.focus(); a.setSelectionRange(1, 1)");
    letter(&mut p, 'y');
    ev(&mut p, "log = []");
    ev(&mut p, "b.focus()");
    assert_eq!(take_log(&mut p), "change@a | blur@a | focusout@a | focus@b | focusin@b");
    // Правка вернулась к исходному значению — `change` нет.
    ev(&mut p, "a.focus(); a.setSelectionRange(2, 2)");
    letter(&mut p, 'z');
    backspace(&mut p);
    ev(&mut p, "log = []; a.blur()");
    assert_eq!(take_log(&mut p), "blur@a | focusout@a");
    // Программная запись значения — не правка пользователя.
    ev(&mut p, "a.focus(); a.value = 'q'; log = []; a.blur()");
    assert_eq!(take_log(&mut p), "blur@a | focusout@a");
}

/// `readonly` — события клавиш есть, правки и `beforeinput` нет; `disabled` — фокуса нет,
/// цель — `body`; `maxlength` — лишний символ не вставляется (`beforeinput` есть, `input` нет).
#[test]
fn readonly_disabled_maxlength() {
    let mut p = load("<input id=r readonly value=ro><input id=d disabled><input id=m maxlength=3><textarea id=ta maxlength=2></textarea>");
    ev(&mut p, "r.focus(); r.setSelectionRange(2, 2); log = []");
    letter(&mut p, 'a');
    backspace(&mut p);
    let log = take_log(&mut p);
    assert!(!log.contains("input@"), "{log}");
    assert_eq!(ev(&mut p, "r.value"), "ro");
    ev(&mut p, "r.blur(); d.focus(); log = []");
    letter(&mut p, 'a');
    assert!(take_log(&mut p).starts_with("keydown@BODY"));
    assert_eq!(ev(&mut p, "d.value"), "");
    ev(&mut p, "m.focus()");
    type_str(&mut p, "abc");
    ev(&mut p, "log = []");
    letter(&mut p, 'd');
    assert_eq!(
        take_log(&mut p),
        "keydown@m d/KeyD/68/0/68/0/false | keypress@m d/KeyD/100/100/100/0/false | beforeinput@m insertText/d/true | \
         keyup@m d/KeyD/68/0/68/0/false"
    );
    assert_eq!(ev(&mut p, "m.value"), "abc");
    // Поверх выделения длина считается без него.
    ev(&mut p, "m.setSelectionRange(0, 2)");
    p.insert_text("wxyz");
    assert_eq!(ev(&mut p, "m.value"), "wxc");
    ev(&mut p, "ta.focus()");
    p.insert_text("123");
    assert_eq!(ev(&mut p, "ta.value"), "12");
}

/// Стрелки, Home/End, Shift — каретка и выделение; «выделить всё» — Ctrl+A (Blink
/// `EditingBehavior`) и команда встраивающего (`commands` события, без модификаторов).
#[test]
fn caret_movement_and_select_all() {
    let mut p = load("<input id=t value=hello>");
    ev(&mut p, "t.focus(); t.setSelectionRange(5, 5)");
    press(&mut p, "ArrowLeft", "ArrowLeft", 37, "");
    press(&mut p, "ArrowLeft", "ArrowLeft", 37, "");
    assert_eq!(ev(&mut p, "t.selectionStart + ' ' + t.selectionEnd"), "3 3");
    press_mod(&mut p, "ArrowLeft", "ArrowLeft", 37, "", MOD_SHIFT);
    assert_eq!(ev(&mut p, "t.selectionStart + ' ' + t.selectionEnd + ' ' + t.selectionDirection"), "2 3 backward");
    press(&mut p, "ArrowRight", "ArrowRight", 39, "");
    assert_eq!(ev(&mut p, "t.selectionStart + ' ' + t.selectionEnd"), "3 3");
    press(&mut p, "Home", "Home", 36, "");
    assert_eq!(ev(&mut p, "t.selectionStart"), "0");
    press(&mut p, "End", "End", 35, "");
    assert_eq!(ev(&mut p, "t.selectionStart"), "5");
    press_mod(&mut p, "a", "KeyA", 65, "", MOD_CTRL);
    assert_eq!(ev(&mut p, "t.selectionStart + ' ' + t.selectionEnd"), "0 5");
    press(&mut p, "ArrowRight", "ArrowRight", 39, "");
    assert_eq!(ev(&mut p, "t.selectionStart + ' ' + t.selectionEnd"), "5 5");
    let mut down = key(KeyAction::RawKeyDown, "a", "KeyA", 65, "", 0);
    down.commands = vec!["selectAll".into()];
    p.dispatch_key(&down);
    p.dispatch_key(&key(KeyAction::KeyUp, "a", "KeyA", 65, "", 0));
    assert_eq!(ev(&mut p, "t.selectionStart + ' ' + t.selectionEnd"), "0 5");
    letter(&mut p, 'z');
    assert_eq!(ev(&mut p, "t.value"), "z");
}

/// `contenteditable`: фокус ставит каретку в первую позицию; символ — та же цепочка, `input` на
/// корне правки с `data`; пробелы перебалансируются (в конце абзаца — `&nbsp;`); Backspace;
/// Enter — новый абзац `div`, Backspace в его начале — слияние; Shift+Enter — `br` (в конце
/// абзаца — два, второй снимается при вводе).
#[test]
fn contenteditable_typing() {
    let mut p = load("<div id=e contenteditable></div><div id=f contenteditable>ab</div>");
    ev(&mut p, "f.focus(); log = []");
    assert_eq!(ev(&mut p, "getSelection().anchorNode.nodeName + ' ' + getSelection().anchorOffset"), "#text 0");
    letter(&mut p, 'x');
    assert_eq!(
        take_log(&mut p),
        "keydown@f x/KeyX/88/0/88/0/false | keypress@f x/KeyX/120/120/120/0/false | beforeinput@f insertText/x/true | \
         input@f insertText/x/false | keyup@f x/KeyX/88/0/88/0/false"
    );
    assert_eq!(ev(&mut p, "f.innerHTML + ' ' + getSelection().anchorOffset"), "xab 1");
    ev(&mut p, "e.focus()");
    press(&mut p, "a", "KeyA", 65, "a");
    press(&mut p, " ", "Space", 32, " ");
    press(&mut p, "b", "KeyB", 66, "b");
    press(&mut p, " ", "Space", 32, " ");
    assert_eq!(ev(&mut p, "e.innerHTML"), "a b&nbsp;");
    backspace(&mut p);
    assert_eq!(ev(&mut p, "e.innerHTML"), "a b");
    ev(&mut p, "log = []");
    enter(&mut p);
    assert_eq!(
        take_log(&mut p),
        "keydown@e Enter/Enter/13/0/13/0/false | keypress@e Enter/Enter/13/13/13/0/false | \
         beforeinput@e insertParagraph/null/true | input@e insertParagraph/null/false | keyup@e Enter/Enter/13/0/13/0/false"
    );
    assert_eq!(ev(&mut p, "e.innerHTML"), "a b<div><br></div>");
    letter(&mut p, 'c');
    assert_eq!(ev(&mut p, "e.innerHTML"), "a b<div>c</div>");
    ev(&mut p, "getSelection().collapse(e.lastChild.firstChild, 0)");
    backspace(&mut p);
    assert_eq!(ev(&mut p, "e.innerHTML"), "a bc");
    ev(&mut p, "getSelection().collapse(e, e.childNodes.length); log = []");
    press_mod(&mut p, "Enter", "Enter", 13, "\r", MOD_SHIFT);
    assert!(take_log(&mut p).contains("beforeinput@e insertLineBreak/null/true | input@e insertLineBreak/null/false"));
    assert_eq!(ev(&mut p, "e.innerHTML"), "a bc<br><br>");
    letter(&mut p, 'd');
    assert_eq!(ev(&mut p, "e.innerHTML"), "a bc<br>d");
    // Отменённый `beforeinput` — правки нет.
    ev(&mut p, "e.onbeforeinput = ev => ev.preventDefault()");
    letter(&mut p, 'z');
    assert_eq!(ev(&mut p, "e.innerHTML"), "a bc<br>d");
}

/// Playwright `fill` для `contenteditable`: выделить содержимое (`selectNodeContents`), затем
/// `Input.insertText` заменяет его; Enter в абзаце `p` делит его.
#[test]
fn contenteditable_fill_and_split() {
    let mut p = load("<div id=g contenteditable>old <b>bold</b></div><div id=h contenteditable><p>abcd</p></div>");
    ev(&mut p, "const r = document.createRange(); r.selectNodeContents(g); getSelection().removeAllRanges(); getSelection().addRange(r); g.focus(); log = []");
    p.insert_text("new");
    assert_eq!(take_log(&mut p), "beforeinput@g insertText/new/true | input@g insertText/new/false");
    assert_eq!(ev(&mut p, "g.innerHTML"), "new");
    ev(&mut p, "h.focus(); getSelection().collapse(h.firstChild.firstChild, 2)");
    enter(&mut p);
    assert_eq!(ev(&mut p, "h.innerHTML"), "<p>ab</p><p>cd</p>");
    assert_eq!(ev(&mut p, "getSelection().anchorNode.data + ' ' + getSelection().anchorOffset"), "cd 0");
    // Без выделения внутри корня — правки нет.
    ev(&mut p, "getSelection().removeAllRanges(); log = []");
    p.insert_text("q");
    assert_eq!(take_log(&mut p), "");
    assert_eq!(ev(&mut p, "h.innerHTML"), "<p>ab</p><p>cd</p>");
}

/// Удаление по слову (Ctrl): без выделения — `deleteWordBackward`, при непустом выделении —
/// `deleteContentBackward`/`deleteContentForward` (Blink `get_deletion_input_type`).
#[test]
fn delete_word_with_selection_is_content() {
    let mut p = load("<input id=t value='one two'>");
    ev(&mut p, "t.focus(); t.setSelectionRange(7, 7); log = []");
    press_mod(&mut p, "Backspace", "Backspace", 8, "", MOD_CTRL);
    assert_eq!(
        take_log(&mut p),
        "keydown@t Backspace/Backspace/8/0/8/0/false | beforeinput@t deleteWordBackward/null/true | \
         input@t deleteWordBackward/null/false | keyup@t Backspace/Backspace/8/0/8/0/false"
    );
    assert_eq!(ev(&mut p, "t.value"), "one ");
    ev(&mut p, "t.value = 'one two'; t.setSelectionRange(1, 5); log = []");
    press_mod(&mut p, "Backspace", "Backspace", 8, "", MOD_CTRL);
    assert_eq!(
        take_log(&mut p),
        "keydown@t Backspace/Backspace/8/0/8/0/false | beforeinput@t deleteContentBackward/null/true | \
         input@t deleteContentBackward/null/false | keyup@t Backspace/Backspace/8/0/8/0/false"
    );
    assert_eq!(ev(&mut p, "t.value + ' ' + t.selectionStart"), "owo 1");
    ev(&mut p, "t.value = 'one two'; t.setSelectionRange(0, 4); log = []");
    press_mod(&mut p, "Delete", "Delete", 46, "", MOD_CTRL);
    assert!(take_log(&mut p).contains("beforeinput@t deleteContentForward/null/true | input@t deleteContentForward/null/false"));
    assert_eq!(ev(&mut p, "t.value"), "two");
}

/// Команда `insertTab` встраивающего в `textarea`: `\t` без `beforeinput` (Blink
/// `ExecuteInsertTab` — `HandleTextInputEvent`, у команды нет типа ввода), `input` с `data`.
#[test]
fn insert_tab_command_has_no_beforeinput() {
    let mut p = load("<textarea id=t>ab</textarea>");
    ev(&mut p, "t.focus(); t.setSelectionRange(1, 1); log = []");
    let mut down = key(KeyAction::RawKeyDown, "Tab", "Tab", 9, "", 0);
    down.commands = vec!["insertTab".into()];
    p.dispatch_key(&down);
    assert_eq!(take_log(&mut p), "keydown@t Tab/Tab/9/0/9/0/false | input@t insertText/\t/false");
    assert_eq!(ev(&mut p, "JSON.stringify(t.value) + ' ' + t.selectionStart"), "\"a\\tb\" 2");
}

/// Blink `suppress_next_keypress_event_`: после отменённого `rawKeyDown` следующий `char` не
/// даёт `keypress`; без отмены — даёт; любое другое событие клавиши подавление снимает.
#[test]
fn char_after_handled_raw_keydown_is_suppressed() {
    let mut p = load("<input id=t>");
    ev(&mut p, "t.focus(); log = []");
    let down = key(KeyAction::RawKeyDown, "a", "KeyA", 65, "", 0);
    let ch = key(KeyAction::Char, "a", "KeyA", 65, "a", 0);
    let up = key(KeyAction::KeyUp, "a", "KeyA", 65, "", 0);
    p.dispatch_key(&down);
    p.dispatch_key(&ch);
    p.dispatch_key(&up);
    assert_eq!(
        take_log(&mut p),
        "keydown@t a/KeyA/65/0/65/0/false | keypress@t a/KeyA/97/97/97/0/false | beforeinput@t insertText/a/true | \
         input@t insertText/a/false | keyup@t a/KeyA/65/0/65/0/false"
    );
    ev(&mut p, "t.onkeydown = e => e.preventDefault(); log = []");
    p.dispatch_key(&down);
    p.dispatch_key(&ch);
    p.dispatch_key(&up);
    assert_eq!(take_log(&mut p), "keydown@t a/KeyA/65/0/65/0/false | keyup@t a/KeyA/65/0/65/0/false");
    assert_eq!(ev(&mut p, "t.value"), "a");
    // Подавление — только для ближайшего `char`; `keyUp` между ними его снимает.
    p.dispatch_key(&down);
    p.dispatch_key(&up);
    ev(&mut p, "log = []");
    p.dispatch_key(&ch);
    assert_eq!(
        take_log(&mut p),
        "keypress@t a/KeyA/97/97/97/0/false | beforeinput@t insertText/a/true | input@t insertText/a/false"
    );
}
