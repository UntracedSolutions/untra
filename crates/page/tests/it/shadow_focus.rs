#![forbid(unsafe_code)]
//! Фокус в теневых деревьях: `delegatesFocus` (Blink `Element::GetFocusableArea`,
//! `FocusController::FindFocusableElementInShadowHost` — первый фокусируемый в порядке дерева тени,
//! сначала `autofocus`), хозяин с `delegatesFocus` сам нефокусируем, фокусируемость по плоскому
//! дереву (элемент в тени скрытого хозяина, не назначенный в слот ребёнок и запасное содержимое слота
//! с назначенными узлами — нефокусируемы), `blur()` хозяина при фокусе в его тени. Сценарии — по
//! `shadow-dom/focus/focus-method-delegatesFocus.html` и `focus-autofocus.html` (WPT); весь вывод
//! сверен с Chrome 157 linux (`--headless --dump-dom`).

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MouseAction, MouseButton, MouseInput};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const FOCUS: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name) } };
const name = e => e === null ? 'null' : e === d.body ? 'body' : (e.id || e.nodeName);
const host = d.createElement('div'); host.id = 'host';
const s2 = d.createElement('div'); s2.id = 'slotted2'; s2.slot = 'second'; host.appendChild(s2);
const s1 = d.createElement('div'); s1.id = 'slotted1'; s1.slot = 'first'; host.appendChild(s1);
const loose = d.createElement('div'); loose.id = 'loose'; host.appendChild(loose);
d.body.appendChild(host);
const outside = d.createElement('div'); outside.id = 'outside'; d.body.appendChild(outside);
const root = host.attachShadow({mode: 'open', delegatesFocus: true});
root.innerHTML = '<div id=above>a</div><slot id=first name=first></slot><slot id=second name=second></slot><div id=below>b</div>';
const [above, first, second, below] = ['above', 'first', 'second', 'below'].map(i => root.getElementById(i));
const all = [host, above, first, s1, second, s2, below, outside, loose];
const reset = () => { all.forEach(e => e.removeAttribute('tabindex')); d.activeElement.blur(); };
const tab = (list, v) => list.forEach(e => e.tabIndex = v);
const state = () => name(d.activeElement) + '/' + name(root.activeElement);
const run = (n, f) => t(n, () => { reset(); f(); host.focus(); return state(); });
run('all0', () => tab(all, 0));
run('host-1', () => { tab(all, 0); tab([host], -1); });
run('nohost', () => tab([above, s1, s2, below], 0));
run('all-1', () => tab(all, -1));
run('none', () => {});
run('below', () => tab([host, below], 0));
run('outside', () => tab([host, outside], 0));
run('slotted', () => tab([host, s1, s2, below], 0));
t('kept', () => { reset(); tab([above, below], 0); below.focus(); host.focus(); return state(); });
t('host attrs', () => { reset(); tab([host], 0); return [host.tabIndex, root.delegatesFocus].join(); });
t('inner focus', () => { reset(); tab([above], 0); above.focus(); return state(); });
t('slotted focus', () => { reset(); tab([s1, loose], 0); s1.focus(); const a = state(); loose.focus(); return a + ' ' + state(); });
t('blur host', () => { reset(); tab([above], 0); host.focus(); host.blur(); const a = state(); above.blur(); return a + ' ' + state(); });
const af = d.createElement('div'); af.id = 'af'; const ar = af.attachShadow({mode: 'open', delegatesFocus: true});
ar.innerHTML = '<input id=i1><span id=sp></span><input id=i2 autofocus>';
const sp = ar.getElementById('sp'); const sr = sp.attachShadow({mode: 'open', delegatesFocus: true}); sr.innerHTML = '<input id=deep>';
d.body.appendChild(af);
t('autofocus', () => { af.focus(); return name(d.activeElement) + '/' + name(ar.activeElement); });
t('autofocus nested', () => { d.activeElement.blur(); ar.getElementById('i2').removeAttribute('autofocus'); sp.setAttribute('autofocus', ''); af.focus(); return name(d.activeElement) + '/' + name(ar.activeElement) + '/' + name(sr.activeElement); });
const hid = d.createElement('div'); hid.hidden = true; const hr = hid.attachShadow({mode: 'open'}); hr.innerHTML = '<input id=hi>'; d.body.appendChild(hid);
t('hidden host', () => { d.activeElement.blur(); hr.getElementById('hi').focus(); return name(d.activeElement); });
const fb = d.createElement('div'); const fr = fb.attachShadow({mode: 'open'}); fr.innerHTML = '<slot><input id=fallback></slot>';
const light = d.createElement('input'); light.id = 'light'; fb.appendChild(light); d.body.appendChild(fb);
t('fallback', () => { fr.getElementById('fallback').focus(); const a = name(d.activeElement); light.focus(); return a + ' ' + name(d.activeElement) + '/' + name(fr.activeElement); });
t('unassigned', () => { d.activeElement.blur(); const nh = d.createElement('div'); const u = d.createElement('input'); u.id = 'u'; nh.appendChild(u); nh.attachShadow({mode: 'open'}).innerHTML = '<p>x</p>'; d.body.appendChild(nh); u.focus(); return name(d.activeElement); });
return out.join('\n') })()"####;

#[test]
fn delegates_focus_method() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(FOCUS).expect("сценарий");
    assert_eq!(
        out,
        "all0: host/above
host-1: host/above
nohost: host/above
all-1: host/above
none: body/null
below: host/below
outside: body/null
slotted: host/below
kept: host/below
host attrs: 0,true
inner focus: host/above
slotted focus: slotted1/null slotted1/null
blur host: body/null body/null
autofocus: af/i2
autofocus nested: af/sp/deep
hidden host: body
fallback: body light/null
unassigned: body"
    );
}

fn mouse(action: MouseAction, x: f64, y: f64, button: MouseButton, buttons: u16) -> MouseInput {
    MouseInput { action, x, y, button, buttons, click_count: 1, modifiers: 0, force: None }
}

/// Щелчок по хозяину с `delegatesFocus` (Blink `MouseEventManager::HandleMouseFocus`): фокус — области
/// фокуса хозяина; хозяин без фокусируемого в тени снимает фокус.
#[test]
fn delegates_focus_click() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><style>body { margin: 0 } div { height: 100px }</style>\
        <div id=host></div><div id=empty></div><input id=out>\
        <script>host.attachShadow({mode: 'open', delegatesFocus: true}).innerHTML = '<input id=in>';\
        empty.attachShadow({mode: 'open', delegatesFocus: true}).innerHTML = '<span>x</span>';</script>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let state = "[document.activeElement.id || document.activeElement.nodeName, host.shadowRoot.activeElement?.id].join()";
    for (y, want) in [(90.0, "host,in"), (190.0, "BODY,")] {
        p.evaluate("out.focus()").expect("focus");
        p.dispatch_mouse(&mouse(MouseAction::Move, 50.0, y, MouseButton::None, 0));
        p.dispatch_mouse(&mouse(MouseAction::Down, 50.0, y, MouseButton::Left, 1));
        p.dispatch_mouse(&mouse(MouseAction::Up, 50.0, y, MouseButton::Left, 0));
        assert_eq!(p.evaluate(state).expect("state"), want, "y={y}");
    }
}
