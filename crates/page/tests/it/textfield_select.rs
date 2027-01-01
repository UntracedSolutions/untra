//! `setRangeText` и программное событие `select` текстовых полей (Blink
//! `TextControlElement::setRangeText`, `setSelectionRangeForBinding` → `ScheduleSelectEvent`):
//! режимы выделения, исключения, грязный флаг; `select` — в шаге событий кадра, только при
//! изменении выделения путём привязок, без схлопывания, и у неподключённого поля.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page};

/// Страница с профилем (кадры идут, выделение направленное, как Chrome на Windows/Linux).
fn page() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    Page::load_with(b"<!DOCTYPE html><body><input id=i value=abcdef><textarea id=ta>abcdef</textarea>", opts)
        .expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Пробник: `t(имя, f)` пишет `имя: JSON` или `имя: !Имя|текст`; `frames()` — как
/// `waitForEvents` WPT `select-event.html` (два кадра и задача).
const PRELUDE: &str = "globalThis.out = []; globalThis.t = (n, f) => { try { out.push(n + ': ' + JSON.stringify(f())) } \
    catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } }; \
    globalThis.frames = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r)))); 0";

#[test]
fn set_range_text_modes() {
    let mut p = page();
    ev(&mut p, PRELUDE);
    let got = ev(
        &mut p,
        "const s = el => [el.value, el.selectionStart, el.selectionEnd];
        const mk = () => { const x = document.createElement('input'); x.value = 'abcdef'; x.setSelectionRange(1, 3); return x; };
        t('select', () => { const x = mk(); x.setRangeText('XY', 2, 4, 'select'); return s(x); });
        t('start', () => { const x = mk(); x.setRangeText('XY', 2, 4, 'start'); return s(x); });
        t('end', () => { const x = mk(); x.setRangeText('XYZ', 2, 4, 'end'); return s(x); });
        t('preserve', () => { const x = mk(); x.setRangeText('XY', 2, 4); return s(x); });
        t('preserve after', () => { const x = mk(); x.setSelectionRange(5, 6); x.setRangeText('', 0, 2, 'preserve'); return s(x); });
        t('one arg', () => { const x = mk(); x.setRangeText('Q'); return s(x); });
        t('clamped', () => { const x = mk(); x.setRangeText('Z', 100, 200, 'select'); return s(x); });
        t('order', () => { const x = mk(); x.setRangeText('Z', 5, 2); });
        t('two args', () => { const x = mk(); x.setRangeText('Z', 1); });
        t('bad mode', () => { const x = mk(); x.setRangeText('Z', 1, 2, 'bogus'); });
        t('newline input', () => { const x = mk(); x.setRangeText('a\\nb', 0, 0, 'select'); return s(x); });
        t('textarea crlf', () => { const x = document.createElement('textarea'); x.value = 'abc'; x.setRangeText('1\\r\\n2', 1, 2, 'end'); return s(x); });
        t('utf16', () => { const x = mk(); x.value = 'a\\u{1F600}b'; x.setRangeText('-', 1, 3, 'end'); return s(x); });
        t('dirty input', () => { const x = document.createElement('input'); x.defaultValue = 'something'; x.selectionStart = 4; x.selectionEnd = 6;
            x.setRangeText('xyz'); x.defaultValue = 'other'; return x.value; });
        t('dirty textarea', () => { const x = document.createElement('textarea'); x.defaultValue = 'something'; x.selectionStart = 4; x.selectionEnd = 6;
            x.setRangeText('xyz'); x.defaultValue = 'other'; return x.value; });
        t('same text dirty', () => { const x = document.createElement('textarea'); x.defaultValue = 'abc'; x.setRangeText('b', 1, 2);
            x.defaultValue = 'zzz'; return x.value; });
        for (const ty of ['email', 'number', 'checkbox', 'hidden']) {
            t('type ' + ty, () => { const x = document.createElement('input'); x.type = ty; x.setRangeText('z'); });
            t('type4 ' + ty, () => { const x = document.createElement('input'); x.type = ty; x.setRangeText('z', 0, 0, 'end'); });
        }
        t('lengths', () => [HTMLInputElement.prototype.setRangeText.length, HTMLTextAreaElement.prototype.setRangeText.length]);
        out.join('\\n')",
    );
    // «two args» — как генератор Blink (bind_gen/interface.py, после выбора по числу аргументов);
    // `ExceptionMessages::InvalidArity` привязки Chrome 157 не зовут.
    let want = r#"select: ["abXYef",2,4]
start: ["abXYef",2,2]
end: ["abXYZef",5,5]
preserve: ["abXYef",1,4]
preserve after: ["cdef",3,4]
one arg: ["aQdef",1,2]
clamped: ["abcdefZ",6,7]
order: !IndexSizeError|Failed to execute 'setRangeText' on 'HTMLInputElement': The provided start value (5) is larger than the provided end value (2).
two args: !TypeError|Failed to execute 'setRangeText' on 'HTMLInputElement': Overload resolution failed.
bad mode: !TypeError|Failed to execute 'setRangeText' on 'HTMLInputElement': The provided value 'bogus' is not a valid enum value of type SelectionMode.
newline input: ["ababcdef",0,3]
textarea crlf: ["a1\n2c",5,5]
utf16: ["a-b",2,2]
dirty input: "somexyzing"
dirty textarea: "somexyzing"
same text dirty: "abc"
type email: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('email') does not support selection.
type4 email: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('email') does not support selection.
type number: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('number') does not support selection.
type4 number: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('number') does not support selection.
type checkbox: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('checkbox') does not support selection.
type4 checkbox: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('checkbox') does not support selection.
type hidden: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('hidden') does not support selection.
type4 hidden: !InvalidStateError|Failed to execute 'setRangeText' on 'HTMLInputElement': The input element's type ('hidden') does not support selection.
lengths: [1,1]"#;
    assert_eq!(got, want);
}

#[test]
fn select_event_is_queued_to_frame() {
    let mut p = page();
    ev(&mut p, PRELUDE);
    // Не синхронно; доверенное, всплывает, не отменяется; одно на изменение.
    let got = ev(
        &mut p,
        "(async () => {
            const ev = []; i.addEventListener('select', e => ev.push([e.isTrusted, e.bubbles, e.cancelable, e.eventPhase]));
            let bubbled = 0; document.body.addEventListener('select', () => bubbled++);
            i.setSelectionRange(1, 3);
            const sync = ev.length;
            await frames();
            const first = ev.length;
            i.setSelectionRange(1, 3);
            i.selectionStart = 1; i.selectionDirection = 'forward';
            await frames();
            const same = ev.length;
            return JSON.stringify([sync, first, same, bubbled, ev[0]]);
        })()",
    );
    assert_eq!(got, "[0,1,1,1,[true,true,false,2]]");
}

#[test]
fn select_event_per_binding_change() {
    let mut p = page();
    ev(&mut p, PRELUDE);
    // Каждое изменение путём привязок — своё событие (без схлопывания в кадре): `select()`,
    // `selectionStart`/`End`/`Direction`, `setRangeText`; у неподключённого клона — тоже.
    let got = ev(
        &mut p,
        "(async () => {
            const res = [];
            for (const el of [i, ta]) {
                let n = 0; el.onselect = () => n++;
                el.selectionEnd = 2; el.select();
                await frames(); res.push(n); n = 0;
                el.selectionDirection = 'backward'; el.selectionStart = 1; el.selectionEnd = 3; el.selectionEnd = 1000;
                await frames(); res.push(n); n = 0;
                el.setRangeText('Q', 0, 1, 'select'); el.setRangeText('Q', 0, 1, 'select');
                await frames(); res.push(n); n = 0;
                const c = el.cloneNode(true); let m = 0; c.addEventListener('select', () => m++);
                c.select(); c.select();
                await frames(); res.push(m);
            }
            return JSON.stringify(res);
        })()",
    );
    assert_eq!(got, "[2,4,1,1,2,4,1,1]");
}

#[test]
fn no_select_event_from_internal_paths() {
    let mut p = page();
    ev(&mut p, PRELUDE);
    // `value =`, `defaultValue`, смена `type`, сброс формы двигают выделение внутренним
    // `SetSelectionRange` — без `select`; документ без окна — без события.
    let got = ev(
        &mut p,
        "(async () => {
            let n = 0; i.onselect = () => n++; ta.onselect = () => n++;
            i.value = 'something else'; ta.value = 'other text';
            i.type = 'password'; i.type = 'text';
            ta.defaultValue = 'changed';
            await frames();
            const doc = document.implementation.createHTMLDocument('');
            const x = doc.createElement('input'); x.value = 'abc'; let k = 0; x.onselect = () => k++;
            x.select();
            await frames();
            return JSON.stringify([n, k, i.selectionStart, i.selectionEnd, x.selectionEnd]);
        })()",
    );
    assert_eq!(got, "[0,0,14,14,3]");
}
