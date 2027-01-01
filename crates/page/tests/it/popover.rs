#![forbid(unsafe_code)]
//! Popover API (HTML «the popover attribute», Blink `HTMLElement::ShowPopoverInternal`/
//! `HidePopoverInternal`/`HideAllPopoversUntil`, `HTMLFormControlElement::HandlePopoverTriggering`):
//! методы и исключения, стеки `auto`/`hint`, `beforetoggle`/`toggle` и их объединение, смена и снятие
//! атрибута, вызыватели `popovertarget`, фокус при показе и скрытии, лёгкое закрытие щелчком.
//! Ожидаемое первых трёх сценариев снято с Chrome 157 linux (`--headless --dump-dom`, тот же скрипт).

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MouseAction, MouseButton, MouseInput};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const METHODS: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + ' ' + e.message) } };
const mk = (id, v, parent) => { const e = d.createElement('div'); e.id = id; if (v !== undefined) e.setAttribute('popover', v); (parent || d.body).appendChild(e); return e; };
const log = []; const ev = e => log.push(e.type + '(' + e.target.id + ' ' + e.oldState + '>' + e.newState + (e.cancelable ? ' c' : '') + (e.source ? ' src=' + e.source.id : '') + ')');
const watch = e => { e.addEventListener('beforetoggle', ev); e.addEventListener('toggle', ev); return e; };
const open = () => [...d.querySelectorAll('[popover], dialog')].filter(e => e.matches(':popover-open')).map(e => e.id).join(',') || '-';
const flush = () => { const r = log.join(' '); log.length = 0; return r; };
const none = mk('none');
t('not popover show', () => none.showPopover());
t('not popover hide', () => none.hidePopover());
t('not popover toggle', () => none.togglePopover());
t('reflect', () => ['', 'AUTO', 'Hint', 'manual', 'x'].map(v => { none.setAttribute('popover', v); return none.popover; }).join() + ',' + (none.removeAttribute('popover'), none.popover));
const loose = d.createElement('div'); loose.popover = 'auto';
t('disconnected', () => loose.showPopover());
t('disconnected hide', () => loose.hidePopover());
t('disconnected toggle', () => loose.togglePopover());
const a = watch(mk('a', 'auto')), b = watch(mk('b', 'auto')), m = watch(mk('m', 'manual')), h = watch(mk('h', 'hint'));
const a1 = watch(mk('a1', 'auto', a)), a2 = watch(mk('a2', '', a1));
t('show a', () => { a.showPopover(); return open() + ' ' + flush(); });
t('show a again', () => { a.showPopover(); return open() + ' ' + flush(); });
t('show b', () => { b.showPopover(); return open() + ' ' + flush(); });
t('show m', () => { m.showPopover(); return open() + ' ' + flush(); });
t('nested', () => { a.showPopover(); a1.showPopover(); a2.showPopover(); return open() + ' ' + flush(); });
t('hint', () => { h.showPopover(); return open() + ' ' + flush(); });
t('hide a1', () => { a1.hidePopover(); return open() + ' ' + flush(); });
t('hide a1 again', () => { a1.hidePopover(); return open() + ' ' + flush(); });
t('toggle', () => [a.togglePopover(), a.togglePopover(), a.togglePopover(true), a.togglePopover(true), a.togglePopover({force: false}), a.togglePopover(false)].join() + ' ' + open() + ' ' + flush());
t('source', () => { const s = mk('srcbtn'); const n = d.createElement('button'); n.id = 'bn'; d.body.append(n); b.showPopover({source: n}); const r = open() + ' ' + flush(); b.togglePopover({source: n}); return r + ' | ' + flush(); });
t('cancel', () => { const f = e => e.preventDefault(); b.addEventListener('beforetoggle', f); b.showPopover(); b.removeEventListener('beforetoggle', f); return open() + ' ' + flush(); });
t('attr change', () => { b.showPopover(); flush(); b.popover = 'manual'; return open() + ' ' + flush() + ' ' + b.popover; });
t('attr remove', () => { b.popover = 'auto'; b.showPopover(); flush(); b.removeAttribute('popover'); return open() + ' ' + flush(); });
t('remove node', () => { b.popover = 'auto'; b.showPopover(); flush(); b.remove(); const r = open() + ' ' + flush(); d.body.append(b); return r + ' ' + b.matches(':popover-open'); });
t('manual stays', () => { m.hidePopover(); flush(); m.showPopover(); a.showPopover(); b.showPopover(); return open() + ' ' + flush(); });
t('hide in beforetoggle', () => { m.hidePopover(); b.hidePopover(); flush(); const f = () => a.hidePopover(); a.addEventListener('beforetoggle', f, {once: true}); try { a.showPopover(); } catch (e) { return 'threw ' + e.name + ' ' + e.message + ' ' + open() + ' ' + flush(); } return 'no throw ' + open() + ' ' + flush(); });
t('show in beforetoggle', () => { a.hidePopover(); flush(); const f = () => { try { b.showPopover(); log.push('inner ok'); } catch (e) { log.push('inner ' + e.name + ' ' + e.message); } }; a.addEventListener('beforetoggle', f, {once: true}); a.showPopover(); return open() + ' ' + flush(); });
t('close all', () => { a.hidePopover(); return open() + ' ' + flush(); });
const done = () => { out.push('async: ' + flush() + ' ' + open()); d.getElementById('o').textContent = out.join('\n'); };
setTimeout(done, 50);
return 'started'; })()"####;

const INVOKERS: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + ' ' + e.message) } };
d.body.insertAdjacentHTML('beforeend', '<div id=p popover><button id=inner popovertarget=q>in</button></div><div id=q popover>q</div><div id=m popover=manual>m</div>' +
  '<button id=bt popovertarget=p>t</button><button id=bs popovertarget=p popovertargetaction=SHOW>s</button><button id=bh popovertarget=p popovertargetaction=hide>h</button>' +
  '<input id=ib type=button popovertarget=p><input id=it type=text popovertarget=p><input id=ir type=reset popovertarget=p><button id=bd disabled popovertarget=p>d</button>' +
  '<form><button id=fs popovertarget=p>fs</button><button id=fb type=button popovertarget=p>fb</button></form><button id=bm popovertarget=m>m</button>' +
  '<button id=bn popovertarget=none>n</button><span id=sp popovertarget=p>s</span>');
const log = []; const ev = e => log.push(e.type + '(' + e.target.id + ' ' + e.oldState + '>' + e.newState + (e.source ? ' src=' + e.source.id : '') + ')');
for (const id of ['p', 'q', 'm']) { d.getElementById(id).addEventListener('beforetoggle', ev); }
const open = () => [...d.querySelectorAll('[popover]')].filter(e => e.matches(':popover-open')).map(e => e.id).join(',') || '-';
const flush = () => { const r = log.join(' '); log.length = 0; return r; };
const click = id => { d.getElementById(id).click(); return open() + ' ' + flush(); };
const $ = id => d.getElementById(id);
t('reflect', () => [$('bt').popoverTargetElement?.id, $('bs').popoverTargetAction, $('bh').popoverTargetAction, $('bt').popoverTargetAction, $('bn').popoverTargetElement, $('it').popoverTargetElement?.id, 'popoverTargetElement' in $('sp')].join());
t('toggle on', () => click('bt'));
t('toggle off', () => click('bt'));
t('show', () => click('bs'));
t('show again', () => click('bs'));
t('hide', () => click('bh'));
t('hide again', () => click('bh'));
t('input button', () => click('ib'));
t('input button off', () => click('ib'));
t('input text', () => click('it'));
t('input reset', () => click('ir'));
t('reset off', () => click('ir'));
t('disabled', () => click('bd'));
t('form submit', () => { $('fs').closest('form').addEventListener('submit', e => e.preventDefault()); return click('fs'); });
t('form button', () => click('fb'));
t('nested invoker', () => click('inner'));
t('manual', () => click('bm'));
t('manual off', () => click('bm'));
t('prevented click', () => { const f = e => e.preventDefault(); $('bt').addEventListener('click', f); const r = click('bt'); $('bt').removeEventListener('click', f); return r; });
t('set element', () => { $('bt').popoverTargetElement = $('q'); return [$('bt').getAttribute('popovertarget'), click('bt'), click('bt')].join(' | '); });
t('change type', () => { $('bt').type = 'reset'; const a = click('bt'); $('bt').type = 'submit'; return a; });
t('hide p', () => { $('p').hidePopover(); return open() + ' ' + flush(); });
t('shadow', () => { const h = d.createElement('div'); d.body.append(h); const r = h.attachShadow({mode: 'open'}); r.innerHTML = '<button id=sb popovertarget=sq>x</button><div id=sq popover>y</div><button id=out popovertarget=p>o</button>'; const sb = r.getElementById('sb'); sb.click(); const a = r.getElementById('sq').matches(':popover-open'); r.getElementById('out').click(); return a + ' ' + open() + ' ' + [sb.popoverTargetElement?.id, r.getElementById('out').popoverTargetElement].join(); });
d.getElementById('o').textContent = out.join('\n');
return 'ok'; })()"####;

const FOCUS: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + ' ' + e.message) } };
d.body.insertAdjacentHTML('beforeend', '<button id=b>b</button><div id=p popover><input id=i1><input id=i2 autofocus></div>' +
  '<div id=s popover tabindex=0 autofocus>s</div><div id=m popover=manual><input id=mi autofocus></div><div id=n popover><span>none</span></div>' +
  '<div id=c popover><input id=ci autofocus><div id=c2 popover><input id=c2i autofocus></div></div>');
const $ = id => d.getElementById(id); const act = () => d.activeElement.id || d.activeElement.nodeName;
t('autofocus child', () => { $('b').focus(); $('p').showPopover(); const a = act(); $('p').hidePopover(); return a + ' ' + act(); });
t('autofocus self', () => { $('b').focus(); $('s').showPopover(); const a = act(); $('s').hidePopover(); return a + ' ' + act(); });
t('manual', () => { $('b').focus(); $('m').showPopover(); const a = act(); $('m').hidePopover(); return a + ' ' + act(); });
t('no autofocus', () => { $('b').focus(); $('n').showPopover(); const a = act(); $('n').hidePopover(); return a + ' ' + act(); });
t('focus moved out', () => { $('b').focus(); $('p').showPopover(); const a = act(); $('i1').blur(); $('b').focus(); d.body.focus(); $('p').hidePopover(); return a + ' ' + act(); });
t('nested', () => { $('b').focus(); $('c').showPopover(); $('c2').showPopover(); const a = act(); $('c').hidePopover(); return a + ' ' + act(); });
t('nested inner', () => { $('b').focus(); $('c').showPopover(); $('c2').showPopover(); $('c2').hidePopover(); const a = act(); $('c').hidePopover(); return a + ' ' + act(); });
const pp = $('p'); t('removed', () => { $('b').focus(); pp.showPopover(); const a = act(); pp.remove(); return a + ' ' + act(); });
t('light dismiss toggle', () => { d.body.append(pp); $('b').focus(); $('p').showPopover(); $('p').togglePopover(); return act(); });
t('dynamic type', () => { $('b').focus(); $('n').showPopover(); $('p').showPopover(); return act() + ' ' + $('n').matches(':popover-open'); });
d.getElementById('o').textContent = out.join('\n');
return 'ok'; })()"####;

/// Фокус `dialog` с `popover`, без случаев `d4`/`d5` (диалог без делегата фокуса
/// фокусируется сам — Blink `HTMLDialogElement::SupportsFocus`, в `focus.rs` его нет).
const DIALOG_FOCUS: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + ' ' + e.message) } };
d.body.insertAdjacentHTML('beforeend', '<button id=b>b</button><dialog id=d1 popover><span>x</span><button id=d1n tabindex=-1>n</button><input id=d1i><input id=d1a autofocus></dialog>' +
  '<dialog id=d2 popover><button id=d2n tabindex=-1>n</button><input id=d2i></dialog><dialog id=d3 popover tabindex=0 autofocus><input id=d3i></dialog>');
const $ = id => d.getElementById(id); const act = () => d.activeElement.id || d.activeElement.nodeName;
for (const id of ['d1', 'd2', 'd3']) t(id, () => { $('b').focus(); $(id).showPopover(); const a = act(); $(id).hidePopover(); return a + ' ' + act(); });
d.getElementById('o').textContent = out.join('\n');
return 'ok'; })()"####;

fn run(script: &str) -> String {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body><pre id=o></pre></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    p.evaluate(script).expect("сценарий");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.evaluate("o.textContent").expect("вывод")
}

/// Методы, исключения (тексты Blink `IsPopoverReady`), стеки, события и их объединение.
#[test]
fn popover_methods() {
    assert_eq!(
        run(METHODS),
        r#"not popover show: !NotSupportedError Failed to execute 'showPopover' on 'HTMLElement': Not supported on elements that are not popovers.
not popover hide: !NotSupportedError Failed to execute 'hidePopover' on 'HTMLElement': Not supported on elements that are not popovers. This might have been the result of the "beforetoggle" event handler changing the state of this popover.
not popover toggle: !NotSupportedError Failed to execute 'togglePopover' on 'HTMLElement': Not supported on elements that are not popovers.
reflect: auto,auto,hint,manual,manual,null
disconnected: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
disconnected hide: undefined
disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
show a: a beforetoggle(a closed>open c)
show a again: a 
show b: b beforetoggle(b closed>open c) beforetoggle(a open>closed)
show m: b,m beforetoggle(m closed>open c)
nested: a,a1,a2,m beforetoggle(a closed>open c) beforetoggle(b open>closed) beforetoggle(a1 closed>open c) beforetoggle(a2 closed>open c)
hint: a,a1,a2,m,h beforetoggle(h closed>open c)
hide a1: a,m,h beforetoggle(a2 open>closed) beforetoggle(a1 open>closed)
hide a1 again: a,m,h 
toggle: false,true,true,true,false,false m beforetoggle(a open>closed) beforetoggle(a closed>open c) beforetoggle(h open>closed) beforetoggle(a open>closed)
source: b,m beforetoggle(b closed>open c src=bn) | beforetoggle(b open>closed)
cancel: m beforetoggle(b closed>open c)
attr change: m beforetoggle(b open>closed) manual
attr remove: m beforetoggle(b open>closed)
remove node: m  false
manual stays: m,b beforetoggle(m closed>open c) beforetoggle(a closed>open c) beforetoggle(b closed>open c) beforetoggle(a open>closed)
hide in beforetoggle: no throw a beforetoggle(a closed>open c)
show in beforetoggle: a beforetoggle(a closed>open c) inner InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid to show a popover during another show operation
close all: - beforetoggle(a open>closed)
async: toggle(a2 closed>closed) toggle(a1 closed>closed) toggle(h closed>closed) toggle(b closed>closed) toggle(m closed>closed) toggle(b closed>closed) toggle(a closed>closed) -"#
    );
}

/// Вызыватели `popovertarget` и `popovertargetaction`: `button`, `input`, неподходящие элементы
/// управления, вложенный вызыватель как предок.
#[test]
fn popover_invokers() {
    assert_eq!(
        run(INVOKERS),
        r#"reflect: p,show,hide,toggle,,p,false
toggle on: p beforetoggle(p closed>open src=bt)
toggle off: - beforetoggle(p open>closed src=bt)
show: p beforetoggle(p closed>open src=bs)
show again: p 
hide: - beforetoggle(p open>closed src=bh)
hide again: - 
input button: p beforetoggle(p closed>open src=ib)
input button off: - beforetoggle(p open>closed src=ib)
input text: - 
input reset: p beforetoggle(p closed>open src=ir)
reset off: - beforetoggle(p open>closed src=ir)
disabled: - 
form submit: - 
form button: p beforetoggle(p closed>open src=fb)
nested invoker: p,q beforetoggle(q closed>open src=inner)
manual: p,q,m beforetoggle(m closed>open src=bm)
manual off: p,q beforetoggle(m open>closed src=bm)
prevented click: p,q 
set element:  | p beforetoggle(q open>closed src=bt) | q beforetoggle(q closed>open src=bt) beforetoggle(p open>closed)
change type: - beforetoggle(q open>closed src=bt)
hide p: - 
shadow: true - sq,"#
    );
}

/// Фокус при показе (`autofocus`) и возврат фокуса при скрытии.
#[test]
fn popover_focus() {
    assert_eq!(
        run(FOCUS),
        r#"autofocus child: i2 b
autofocus self: s b
manual: mi mi
no autofocus: b b
focus moved out: i2 b
nested: c2i b
nested inner: c2i b
removed: i2 BODY
light dismiss toggle: b
dynamic type: i2 false"#
    );
}

/// `dialog` как всплывающий элемент: шаги фокуса диалога (Blink `SetFocusForDialog`) —
/// `autofocus`, затем первый потомок с неотрицательным `tabindex`, затем сам диалог.
#[test]
fn popover_dialog_focus() {
    assert_eq!(run(DIALOG_FOCUS), "d1: d1a b\nd2: d2i b\nd3: d3 b");
}

fn mouse(action: MouseAction, x: f64, y: f64, button: MouseButton, buttons: u16) -> MouseInput {
    MouseInput { action, x, y, button, buttons, click_count: 1, modifiers: 0, force: None }
}

/// Лёгкое закрытие щелчком (HTML «light dismiss open popovers», Blink
/// `HandlePopoverLightDismissForClick`): щелчок вне `auto` закрывает стек до общего предка нажатия
/// и отпускания; внутри — остаётся открытым; ручной не закрывается; нажатие и отпускание в разных
/// всплывающих элементах — ничего (WPT html/semantics/popovers/popover-light-dismiss.html).
#[test]
fn popover_light_dismiss() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><style>body { margin: 0 } [popover] { margin: 0; padding: 0; border: 0; inset: auto; \
        top: 0; width: 100px; height: 100px } #p { left: 0 } #q { left: 200px } #m { left: 400px }</style>\
        <div id=p popover><div id=q popover></div></div><div id=m popover=manual></div>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let state = "['p', 'q', 'm'].filter(i => document.getElementById(i).matches(':popover-open')).join() || '-'";
    let click = |p: &mut Page, down: (f64, f64), up: (f64, f64)| {
        p.dispatch_mouse(&mouse(MouseAction::Move, down.0, down.1, MouseButton::None, 0));
        p.dispatch_mouse(&mouse(MouseAction::Down, down.0, down.1, MouseButton::Left, 1));
        p.dispatch_mouse(&mouse(MouseAction::Move, up.0, up.1, MouseButton::Left, 1));
        p.dispatch_mouse(&mouse(MouseAction::Up, up.0, up.1, MouseButton::Left, 0));
        assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
        p.evaluate(state).expect("state")
    };
    p.evaluate("m.showPopover(); p.showPopover(); q.showPopover()").expect("show");
    assert_eq!(p.evaluate(state).expect("state"), "p,q,m");
    assert_eq!(click(&mut p, (250.0, 50.0), (250.0, 50.0)), "p,q,m", "внутри q");
    assert_eq!(click(&mut p, (250.0, 50.0), (50.0, 50.0)), "p,q,m", "из q в p");
    assert_eq!(click(&mut p, (50.0, 50.0), (50.0, 50.0)), "p,m", "внутри p");
    assert_eq!(click(&mut p, (450.0, 50.0), (450.0, 50.0)), "m", "внутри ручного");
    p.evaluate("p.showPopover()").expect("show");
    assert_eq!(click(&mut p, (50.0, 300.0), (50.0, 300.0)), "m", "вне всех");
}

const ELEMENTS: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + ' ' + e.message) } };
for (const tag of ['div', 'input', 'button', 'textarea', 'video', 'iframe']) {
  const e = d.createElement(tag); e.setAttribute('popover', 'auto'); d.body.appendChild(e);
  e.showPopover(); e.hidePopover(); e.togglePopover(); e.togglePopover(); e.remove();
  t(tag + ' disconnected show', () => e.showPopover());
  t(tag + ' disconnected toggle', () => e.togglePopover());
}
const host = d.body.appendChild(d.createElement('div')); host.id = 'host';
const root = host.attachShadow({mode: 'open'});
const src = d.createElement('button'); src.id = 'src'; const tgt = d.createElement('div'); tgt.id = 'tgt';
root.append(src, tgt);
const ev = new ToggleEvent('toggle', {source: src});
t('before dispatch', () => ev.source && ev.source.id);
let inside = '';
tgt.addEventListener('toggle', e => { inside = e.source && e.source.id; });
tgt.dispatchEvent(ev);
t('during', () => inside);
t('after dispatch', () => ev.source && ev.source.id);
const loose = new ToggleEvent('toggle', {source: d.createElement('span')});
t('detached source', () => loose.source && loose.source.tagName);
d.getElementById('o').textContent = out.join('\n'); })();"####;

/// Отсоединённые всплывающие элементы разных тегов (WPT popover-attribute-all-elements) и
/// `ToggleEvent.source`, перенацеленный против документа вне рассылки (Blink `Event::Retarget`,
/// WPT toggleevent-interface). Ожидаемое снято с Chrome 157 linux (`--headless --dump-dom`).
#[test]
fn popover_elements_and_toggle_source() {
    assert_eq!(
        run(ELEMENTS),
        r#"div disconnected show: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
div disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
input disconnected show: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
input disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
button disconnected show: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
button disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
textarea disconnected show: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
textarea disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
video disconnected show: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
video disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
iframe disconnected show: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.
iframe disconnected toggle: !InvalidStateError Failed to execute 'togglePopover' on 'HTMLElement': Invalid on disconnected popover elements.
before dispatch: host
during: src
after dispatch: host
detached source: SPAN"#
    );
}

