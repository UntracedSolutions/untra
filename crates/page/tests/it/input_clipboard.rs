#![forbid(unsafe_code)]
//! Ctrl+A/C/X/V/Z/Y в полях и `contenteditable`. Порядок и поля событий — запись Chrome 157
//! (без `copy`, `cut`, `paste`: `ClipboardEvent` нет в срезе привязок); буфер — сеанса.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MOD_CTRL, MOD_SHIFT};
use untra_page::{KeyAction, KeyInput, LoadOptions, Page, RunLimits, RunOutcome};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = format!(
        "<!DOCTYPE html>{html}<script>var log = [];\
         for (const t of ['beforeinput', 'input'])\
         addEventListener(t, e => log.push([t, e.inputType, e.data, e.cancelable].join(':')), true);</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn log(p: &mut Page) -> String {
    ev(p, "log.splice(0).join(' ')")
}

fn send(p: &mut Page, key: &str, text: &str, modifiers: u16) {
    let code = if key.len() == 1 { format!("Key{}", key.to_uppercase()) } else { key.to_string() };
    let key_code = match key {
        _ if key.len() == 1 => u32::from(key.to_uppercase().as_bytes()[0]),
        "ArrowRight" => 0x27,
        "Backspace" => 0x08,
        _ => 0,
    };
    let down = if text.is_empty() { KeyAction::RawKeyDown } else { KeyAction::KeyDown };
    for (action, text) in [(down, text), (KeyAction::KeyUp, "")] {
        p.dispatch_key(&KeyInput {
            action,
            key: key.into(),
            code: code.clone(),
            key_code,
            text: text.into(),
            location: 0,
            repeat: false,
            modifiers,
            commands: Vec::new(),
        });
    }
}

/// Сочетания с Ctrl подряд.
fn ctrl(p: &mut Page, keys: &str) {
    for k in keys.chars() {
        send(p, &k.to_string(), "", MOD_CTRL);
    }
}

fn typed(p: &mut Page, text: &str) {
    for c in text.chars() {
        send(p, &c.to_string(), &c.to_string(), 0);
    }
}

const PASTED: &str = "beforeinput:insertFromPaste:hello world:true input:insertFromPaste:hello world:false";

#[test]
fn field_copy_paste_cut() {
    let mut p = load("<input id=t value='hello world'>");
    ev(&mut p, "t.focus()");
    ctrl(&mut p, "ac");
    assert_eq!(log(&mut p), "");
    send(&mut p, "ArrowRight", "", 0);
    ctrl(&mut p, "v");
    assert_eq!(log(&mut p), PASTED);
    assert_eq!(ev(&mut p, "t.value + t.selectionStart"), "hello worldhello world22");
    ctrl(&mut p, "ax");
    assert_eq!(log(&mut p), "beforeinput:deleteByCut::true input:deleteByCut::false");
    assert_eq!(ev(&mut p, "t.value"), "");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.value"), "hello worldhello world");
}

/// `readonly` копируется, но не правится; пароль не копируется.
#[test]
fn field_limits() {
    let mut p = load("<input id=r value=fixed readonly><input id=s type=password value=secret><input id=t>");
    ev(&mut p, "r.focus()");
    ctrl(&mut p, "acxv");
    assert_eq!(ev(&mut p, "r.value"), "fixed");
    ev(&mut p, "s.focus()");
    ctrl(&mut p, "acx");
    assert_eq!(ev(&mut p, "s.value"), "secret");
    assert_eq!(log(&mut p), "");
    ev(&mut p, "t.focus()");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.value"), "fixed");
    ev(&mut p, "t.addEventListener('beforeinput', e => e.preventDefault())");
    ctrl(&mut p, "ax");
    assert_eq!(ev(&mut p, "t.value"), "fixed");
}

/// Запись Chrome 157: отмена набора в `textarea`.
#[test]
fn undo_typing() {
    let mut p = load("<textarea id=t></textarea>");
    ev(&mut p, "t.focus()");
    typed(&mut p, "a");
    log(&mut p);
    ctrl(&mut p, "z");
    assert_eq!(log(&mut p), "beforeinput:historyUndo::true input:historyUndo::false");
    assert_eq!(ev(&mut p, "t.value + t.selectionStart"), "0");
    ctrl(&mut p, "y");
    assert_eq!(log(&mut p), "beforeinput:historyRedo::true input:historyRedo::false");
    assert_eq!(ev(&mut p, "t.value + t.selectionStart"), "a1");
    ctrl(&mut p, "z");
    send(&mut p, "z", "", MOD_CTRL | MOD_SHIFT);
    assert_eq!(ev(&mut p, "t.value"), "a");
}

/// Набор подряд — один шаг, вставка из буфера — отдельный.
#[test]
fn undo_steps() {
    let mut p = load("<input id=t>");
    ev(&mut p, "t.focus()");
    typed(&mut p, "abc");
    ctrl(&mut p, "ac");
    send(&mut p, "ArrowRight", "", 0);
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.value"), "abcabc");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "t.value"), "abc");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "t.value"), "");
    log(&mut p);
    ctrl(&mut p, "z");
    assert_eq!(log(&mut p), "");
    // Новая правка снимает возврат.
    typed(&mut p, "x");
    log(&mut p);
    ctrl(&mut p, "y");
    assert_eq!((ev(&mut p, "t.value").as_str(), log(&mut p).as_str()), ("x", ""));
    ev(&mut p, "t.addEventListener('beforeinput', e => e.preventDefault())");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "t.value"), "x");
}

#[test]
fn rich_copy_paste_cut() {
    let mut p = load("<div id=t contenteditable>edit <b>me</b> now</div>");
    ev(&mut p, "t.focus()");
    ctrl(&mut p, "ac");
    ev(&mut p, "getSelection().collapseToEnd()");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.textContent"), "edit me nowedit me now");
    assert_eq!(ev(&mut p, "t.querySelectorAll('b').length"), "2");
    assert_eq!(log(&mut p), "beforeinput:insertFromPaste::true input:insertFromPaste::false");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "t.innerHTML"), "edit <b>me</b> now");
    log(&mut p);
    ctrl(&mut p, "ax");
    assert_eq!(ev(&mut p, "t.textContent"), "");
    assert_eq!(log(&mut p), "beforeinput:deleteByCut::true input:deleteByCut::false");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "t.innerHTML"), "edit <b>me</b> now");
}

/// Выделение страницы копируется в поле и в `plaintext-only` текстом. Переводы строк в
/// `plaintext-only` — в одном текстовом узле (Blink `serialization.cc:633`), стиль пробелов
/// обычный (`html_element.cc:405`), пробелы не перебалансируются (`composite_edit_command.cc:753`).
#[test]
fn page_to_field() {
    let mut p = load("<p id=q>one<br>two</p><input id=t><div id=h contenteditable=plaintext-only></div>");
    ev(&mut p, "getSelection().selectAllChildren(q)");
    ctrl(&mut p, "c");
    ev(&mut p, "t.focus()");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.value"), "one two");
    ev(&mut p, "h.focus()");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "JSON.stringify([h.textContent, h.childNodes.length])"), r#"["one\ntwo",1]"#);
    assert!(log(&mut p).ends_with("input:insertFromPaste:one\ntwo:false"));
}

/// Пробелы вставки в богатую правку: внутри вставленного и у его непробельных краёв — прежние
/// (Blink `replace_selection_command.cc:2225`, `:2424`), пробел у точки вставки разметки —
/// неразрывный (`:1595`). В `plaintext-only` набранный пробел обычный (`composite_edit_command.cc:753`).
#[test]
fn spaces() {
    let mut p = load("<p id=q>x <b>y</b> z</p><div id=t contenteditable>a b</div><div id=h contenteditable=plaintext-only>a</div>");
    ev(&mut p, "getSelection().selectAllChildren(q)");
    ctrl(&mut p, "c");
    ev(&mut p, "t.focus(); getSelection().collapse(t.firstChild, 1)");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.innerHTML"), "ax <b>y</b> z&nbsp;b");
    ev(&mut p, "h.focus(); getSelection().collapse(h.firstChild, 1)");
    typed(&mut p, " ");
    assert_eq!(ev(&mut p, "h.innerHTML"), "a ");
}

/// Вставка без скриптов и плагинов (Blink `kDisallowScriptingAndPluginContent`): SVG `script`,
/// содержимое `template`, `values` анимации — тоже; от `object` остаётся содержимое
/// (`html_construction_site.cc:1047`, `html_tree_builder.cc:1026`).
#[test]
fn paste_strips_scripting() {
    let mut p = load("<p id=q></p><div id=t contenteditable></div>");
    ev(
        &mut p,
        "q.innerHTML = `a<template><img src=x onerror=hit()><script>hit()<\\/script></template><svg><script>hit()<\\/script>\
         <a><animate attributeName=href values='#;javascript:hit()'></animate></a></svg>\
         <object data=x>keep <b onclick=hit()>me</b><embed src=x></object>`;\
         getSelection().selectAllChildren(q)",
    );
    ctrl(&mut p, "c");
    ev(&mut p, "t.focus()");
    ctrl(&mut p, "v");
    assert_eq!(
        ev(&mut p, "t.innerHTML"),
        "a<template><img src=\"x\"></template><svg><a><animate attributeName=\"href\"></animate></a></svg>keep <b>me</b>"
    );
}

/// Глубина DOM из сценария не ограничена: копирование и вставка дерева в 20000 уровней проходят, узлы
/// не теряются. Проверка поведения, а не обхода без рекурсии: с прежним рекурсивным кодом тест тоже зелёный.
#[test]
fn deep_tree() {
    let mut p = load("<p id=q>a</p><div id=t contenteditable></div>");
    let made = ev(
        &mut p,
        // Кусками по 200 узлов: перенос растущего поддерева на каждом шаге квадратичен.
        "function bottom(n) { while (n.firstChild) n = n.firstChild; return n; }\
         const part = document.createElement('i');\
         for (let n = part, i = 1; i < 200; i++) n = n.appendChild(document.createElement('i'));\
         function deep(leaf) { const root = part.cloneNode(true); let end = bottom(root);\
         for (let i = 1; i < 100; i++) end = bottom(end.appendChild(part.cloneNode(true)));\
         end.append(leaf); root.hidden = true; return root; }\
         q.append(deep(document.createTextNode('b'))); getSelection().selectAllChildren(q); q.childNodes.length",
    );
    assert_eq!(made, "2");
    ctrl(&mut p, "c");
    ev(&mut p, "t.focus()");
    ctrl(&mut p, "v");
    // Глубже 512 разборщик крепит узел к родителю текущего (`html_construction_site.cc:344`): узлы не
    // теряются. Долг: Chrome неотображаемое не копирует (`styled_markup_serializer.cc:452`) — там 0.
    assert_eq!(ev(&mut p, "[t.firstChild.data, t.querySelectorAll('i').length].join()"), "a,20000");
    let made = ev(
        &mut p,
        "t.replaceChildren(deep(document.createElement('br'))); getSelection().collapse(t, 0);\
         [t.childNodes.length, t.querySelectorAll('i').length, t.querySelectorAll('br').length].join()",
    );
    assert_eq!(made, "1,20000,1");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "t.firstChild.data + t.querySelectorAll('br').length"), "a0");
}

/// Символы вне BMP: удаление, вставка, отмена и `maxlength` суррогатную пару не разрывают.
#[test]
fn surrogate_pairs() {
    let mut p = load("<input id=t><input id=m maxlength=2 value=a><div id=h contenteditable>x</div>");
    ev(&mut p, "t.focus()");
    typed(&mut p, "a\u{1f600}");
    assert_eq!(ev(&mut p, "t.value + t.selectionStart"), "a\u{1f600}3");
    send(&mut p, "Backspace", "", 0);
    assert_eq!(ev(&mut p, "t.value + t.selectionStart"), "a1");
    send(&mut p, "Backspace", "", 0);
    typed(&mut p, "\u{1f600}");
    ctrl(&mut p, "ac");
    // Половина пары общая: U+1F600 и U+1F601.
    typed(&mut p, "\u{1f601}");
    assert_eq!(ev(&mut p, "t.value"), "\u{1f601}");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "t.value"), "\u{1f600}");
    ctrl(&mut p, "y");
    assert_eq!(ev(&mut p, "t.value"), "\u{1f601}");
    ev(&mut p, "m.focus(); m.setSelectionRange(1, 1)");
    ctrl(&mut p, "v");
    assert_eq!(ev(&mut p, "m.value"), "a");
    ev(&mut p, "h.focus(); getSelection().collapse(h.firstChild, 1)");
    typed(&mut p, "\u{1f600}");
    send(&mut p, "Backspace", "", 0);
    assert_eq!(ev(&mut p, "h.textContent"), "x");
    ctrl(&mut p, "vv");
    assert_eq!(ev(&mut p, "h.textContent"), "x\u{1f600}\u{1f600}");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "h.textContent"), "x\u{1f600}");
}

/// Обработчик `beforeinput` убрал поле или сменил его тип: править нечего, `input` нет.
#[test]
fn target_gone_in_handler() {
    for (tag, act) in [
        ("<input id=t value=abc>", "t.remove()"),
        ("<input id=t value=abc>", "t.type = 'checkbox'"),
        ("<input id=t value=abc>", "t.readOnly = true"),
        ("<textarea id=t>abc</textarea>", "t.remove()"),
        ("<div id=t contenteditable>abc</div>", "t.remove()"),
    ] {
        for keys in ["acx", "acv"] {
            let mut p = load(tag);
            ev(&mut p, &format!("t.focus(); window.t = t; t.addEventListener('beforeinput', () => {{ {act} }})"));
            ctrl(&mut p, keys);
            let name = format!("{tag} {act} {keys}");
            assert_eq!(ev(&mut p, "t.value ?? t.textContent"), "abc", "{name}");
            assert!(!log(&mut p).contains(" input:"), "{name}");
            // Следующие клавиши и отмена — уже без поля.
            typed(&mut p, "z");
            ctrl(&mut p, "z");
            assert_eq!(ev(&mut p, "t.value ?? t.textContent"), "abc", "{name}");
        }
    }
}

/// Обработчик снял `contenteditable`: разметка цела, `input` нет — корня правки у команды уже нет
/// (Blink `ReplaceSelectionWithFragment`, `DeleteSelectionCommand::DoApply`, `UndoStep`). `textInput`
/// после `beforeinput` рассылается всё равно.
#[test]
fn host_locked_in_handler() {
    for mode in ["true", "plaintext-only"] {
        for (event, keys, want) in [
            ("beforeinput", "x", "beforeinput:deleteByCut::true"),
            ("beforeinput", "v", "beforeinput:insertFromPaste:DATA:true textInput:::true"),
            ("textInput", "v", "beforeinput:insertFromPaste:DATA:true textInput:::true"),
        ] {
            for lock in ["t.contentEditable = 'false'", "t.inert = true"] {
                let mut p = load(&format!("<div id=t contenteditable={mode}>a<b>b</b>c</div>"));
                ev(&mut p, "t.focus(); addEventListener('textInput', e => log.push('textInput:::' + e.cancelable), true)");
                ctrl(&mut p, "ac");
                // Выделено только `a`: вставка на то же место не повторит прежнюю разметку.
                ev(&mut p, "getSelection().setBaseAndExtent(t.firstChild, 0, t.firstChild, 1)");
                ev(&mut p, &format!("t.addEventListener('{event}', () => {{ {lock} }})"));
                log(&mut p);
                ctrl(&mut p, keys);
                let name = format!("{mode} {event} {keys} {lock}");
                // Простая правка отдаёт текст в `data`, богатая — `null`.
                let want = want.replace("DATA", if mode == "true" { "" } else { "abc" });
                assert_eq!(log(&mut p), want, "{name}");
                assert_eq!(ev(&mut p, "t.innerHTML"), "a<b>b</b>c", "{name}");
            }
        }
    }
}

/// Обработчик `historyUndo`/`historyRedo` меняет само поле. Смена типа снимает его шаги, как удаление
/// (Blink `HTMLInputElement::UpdateType`, `UndoStack::ElementRemoved`); неправимое не меняется, но
/// `input` получает (`IsEditable` в `DoUnapply`, `UndoStep::Unapply`).
#[test]
fn undo_target_changed_in_handler() {
    for (tag, act, input) in [
        ("<input id=t>", "t.type = 'checkbox'", false),
        ("<input id=t>", "t.type = 'email'", false),
        ("<input id=t>", "t.readOnly = true", true),
        ("<textarea id=t></textarea>", "t.disabled = true", true),
        ("<div id=t contenteditable></div>", "t.setAttribute('contenteditable', 'false')", true),
    ] {
        for (keys, ty) in [("z", "historyUndo"), ("y", "historyRedo")] {
            let mut p = load(tag);
            ev(&mut p, "t.focus()");
            typed(&mut p, "a");
            if ty == "historyRedo" {
                ctrl(&mut p, "z");
            }
            ev(&mut p, &format!("var was; t.addEventListener('beforeinput', () => {{ {act}; was = t.value ?? t.innerHTML }})"));
            log(&mut p);
            ctrl(&mut p, keys);
            let name = format!("{tag} {act} {ty}");
            let want = format!("beforeinput:{ty}::true");
            let want = if input { format!("{want} input:{ty}::false") } else { want };
            assert_eq!(log(&mut p), want, "{name}");
            assert_eq!(ev(&mut p, "String((t.value ?? t.innerHTML) === was)"), "true", "{name}");
        }
    }
}

/// Шаги поля, сменившего тип, сняты: отменяется предыдущий шаг — другого поля.
#[test]
fn undo_after_type_change() {
    let mut p = load("<input id=u><input id=t>");
    ev(&mut p, "u.focus()");
    typed(&mut p, "b");
    ev(&mut p, "t.focus()");
    typed(&mut p, "a");
    ev(&mut p, "t.type = 'email'");
    ctrl(&mut p, "z");
    assert_eq!(ev(&mut p, "[u.value, t.value].join()"), ",a");
}

/// Поле убрано в `input`: правка сделана, отменять её некому.
#[test]
fn removed_in_input() {
    for tag in ["<input id=t value=abc>", "<div id=t contenteditable>abc</div>"] {
        let mut p = load(tag);
        ev(&mut p, "t.focus(); window.t = t; t.addEventListener('input', () => t.remove())");
        ctrl(&mut p, "ax");
        assert_eq!(ev(&mut p, "t.value ?? t.textContent"), "", "{tag}");
        log(&mut p);
        ctrl(&mut p, "zv");
        assert_eq!((ev(&mut p, "t.value ?? t.textContent").as_str(), log(&mut p).as_str()), ("", ""), "{tag}");
    }
}
