#![forbid(unsafe_code)]
//! Элемент `dialog` (Blink `HTMLDialogElement`), вызыватели `command`/`commandfor` (Blink
//! `HTMLElement::HandleCommandForActivation`) и `method=dialog`. Ожидаемое снято с Chrome
//! 157 linux на этих же страницах: `--headless --dump-dom`, щелчки и Escape — CDP `Input`.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{KeyAction, KeyInput, MouseAction, MouseButton, MouseInput};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const METHODS: &str = r####"<!DOCTYPE html><meta charset=utf-8><body>
<dialog id=d>text<button id=in1>a</button><input id=in2></dialog><dialog id=empty>x</dialog><button id=out>out</button>
<dialog id=af><button id=afa></button><button id=afb autofocus></button></dialog>
<dialog id=nest><dialog id=nin><button id=nb>x</button></dialog></dialog>
<dialog id=pd popover>pd<button id=pdb>b</button></dialog><dialog id=ti tabindex=0>x</dialog>
<div popover id=pop>pop<dialog id=indlg>x</dialog></div>
<pre id=out_></pre>
<script>
const R = [], $ = x => document.getElementById(x); let L = [], C = [];
const P = (n, f) => { let r; try { r = String(f()) } catch (e) { r = '!' + e.name + ' ' + e.message } R.push(n + ': ' + r + (L.length ? ' [' + L.join(' ') + ']' : '')); L = [] };
const ae = () => document.activeElement.id || document.activeElement.tagName;
const st = el => (el.open ? 'open' : 'closed') + (el.matches(':modal') ? '+modal' : '');
for (const el of document.querySelectorAll('dialog, [popover]')) {
  for (const t of ['beforetoggle', 'cancel']) el.addEventListener(t, e => L.push(`${el.id}.${t}${e.newState ? '>' + e.newState : ''}${e.cancelable ? ' c' : ''}${e.bubbles ? ' b' : ''}${e.composed ? ' k' : ''}`));
  el.addEventListener('toggle', e => C.push(`${el.id}.toggle ${e.oldState}>${e.newState}`));
  el.addEventListener('close', e => C.push(`${el.id}.close${+e.bubbles}${+e.cancelable}${+e.isTrusted}`));
}
P('closed', () => { d.requestClose(); return st(d) + d.close('zz') + JSON.stringify(d.returnValue) + d.closedBy + d.tabIndex + ti.tabIndex });
out.focus();
P('show', () => { d.show(); return st(d) + ' ' + ae() + ' ' + d.closedBy });
P('show again', () => d.show());
P('showModal on show', () => d.showModal());
P('showPopover', () => d.showPopover());
P('close', () => { d.close('r1'); return st(d) + ' ' + ae() + ' ' + d.returnValue });
P('showModal', () => { d.showModal(); return st(d) + ' ' + ae() + ' ' + d.closedBy });
P('showModal again', () => d.showModal());
P('show on modal', () => d.show());
P('inert outside', () => { out.focus(); return ae() });
P('close modal', () => { d.close(); return st(d) + ' ' + ae() + ' ' + d.returnValue });
P('returnValue', () => { d.show(); d.close(null); const a = d.returnValue; d.show(); d.close(undefined); const b = d.returnValue; d.returnValue = undefined; return [a, b, d.returnValue].join() });
P('requestClose', () => { d.showModal(); d.requestClose('rc'); return st(d) + ' ' + d.returnValue });
P('requestClose prevented', () => { d.show(); d.addEventListener('cancel', e => e.preventDefault(), {once: true}); d.requestClose('q'); const a = st(d) + ' ' + d.returnValue; d.requestClose(); return a + ' ' + st(d) + ' ' + d.returnValue });
for (const v of ['ANY', 'none', 'CloseRequest', 'bogus', '']) P('closedBy ' + v, () => { d.closedBy = v; return d.closedBy + '/' + d.getAttribute('closedby') });
d.removeAttribute('closedby');
P('focus empty', () => { out.focus(); empty.showModal(); const a = ae(); empty.close(); return a + ' ' + ae() });
P('focus autofocus', () => { af.show(); const a = ae(); af.close(); return a + ' ' + ae() });
P('focus nested', () => { nin.show(); nest.show(); const a = ae(); nest.close(); nin.close(); return a });
P('focus tabindex', () => { ti.show(); const a = ae(); ti.close(); return a });
P('popover dialog', () => { pd.showPopover(); return ae() });
P('popover showModal', () => pd.showModal());
P('popover show', () => { pd.show(); const a = st(pd) + ' ' + pd.matches(':popover-open'); pd.close(); return a });
P('modal showPopover', () => { pd.showModal(); try { pd.showPopover() } finally { pd.close() } });
P('disconnected', () => document.createElement('dialog').showModal());
P('disconnected show', () => { const x = document.createElement('dialog'); x.show(); const a = st(x); x.close('a'); return a + ' ' + st(x) + ' ' + x.returnValue });
P('inactive document', () => { const x = document.implementation.createHTMLDocument('').createElement('dialog'); x.ownerDocument.body.append(x); x.showModal() });
const fresh = f => { const x = document.createElement('dialog'); document.body.append(x); x.addEventListener('beforetoggle', e => f(x, e), {once: true}); x.showModal(); const r = st(x); x.close(); x.remove(); return r };
P('beforetoggle remove', () => fresh(x => x.remove()));
P('beforetoggle prevent', () => fresh((x, e) => e.preventDefault()));
P('beforetoggle open', () => fresh(x => { x.open = true }));
P('hides popovers', () => { pop.showPopover(); d.show(); const a = pop.matches(':popover-open'); d.close(); return a });
P('inside popover', () => { pop.showPopover(); indlg.show(); const a = pop.matches(':popover-open'); indlg.close(); pop.hidePopover(); return a });
P('attribute removed', () => { d.showModal(); d.open = false; const a = st(d); d.showModal(); const b = st(d); d.close(); return a + ' ' + st(d) + ' ' + b });
P('node removed', () => { const p = d.parentNode, n = d.nextSibling, x = d; x.showModal(); x.remove(); const a = st(x); p.insertBefore(x, n); const b = st(x) + ' ' + x.closedBy; x.close(); return a + ' ' + b + ' ' + ae() });
P('CommandEvent', () => { const e = new CommandEvent('command', {command: 'x', source: out, bubbles: true}), z = new CommandEvent('a'); return [e.command, e.source.id, e.bubbles, e.composed, e.cancelable, JSON.stringify(z.command), z.source, CommandEvent.length].join() });
P('CommandEvent source', () => new CommandEvent('command', {source: 1}));
P('CommandEvent empty', () => new CommandEvent());
P('createEvent', () => document.createEvent('CommandEvent'));
P('members', () => [HTMLDialogElement, CommandEvent].map(c => Object.getOwnPropertyNames(c.prototype).join()).join(' '));
setTimeout(() => {
  R.push('toggle: ' + C.filter(x => x.includes('toggle')).join(' '), 'close: ' + C.filter(x => x.includes('close1') || x.includes('close0')).join(' '));
  $('out_').textContent = '@@' + R.join('\n') + '@@';
}, 1000);
</script>"####;

const COMMANDS: &str = r####"<!DOCTYPE html><meta charset=utf-8><body>
<dialog id=d>text<button id=in1>a</button></dialog><div popover id=pop>pop</div><div popover id=pop2>pop2</div><div id=h></div>
<form id=f><button id=b1 command=close commandfor=d></button><button id=b2 command=show-modal commandfor=d type=button></button><button id=b3 type=submit command=show-modal commandfor=d></button><button id=b4 type=reset command=show-modal commandfor=d></button></form>
<button id=c commandfor=d value=vv></button>
<form method=dialog><button id=loose value=sv>s</button></form>
<dialog id=dd><form id=df method=dialog><button id=ds value=yes>s</button><button id=dn>n</button><button id=dg value=get formmethod=get>g</button><input id=dreq><input type=submit id=di value=is></form><form id=dp method=post action="javascript:void 0"><button id=dpb formmethod=dialog value=fm>x</button></form></dialog>
<pre id=out_></pre>
<script>
const R = [], $ = x => document.getElementById(x); let L = [];
const P = (n, f) => { let r; try { r = String(f()) } catch (e) { r = '!' + e.name + ' ' + e.message } R.push(n + ': ' + r + (L.length ? ' [' + L.join(' ') + ']' : '')); L = [] };
const st = el => (el.open ? 'open' : 'closed') + (el.matches(':modal') ? '+modal' : '');
const po = el => el.matches(':popover-open');
for (const el of [d, pop, pop2, h]) for (const t of ['command', 'beforetoggle', 'cancel']) el.addEventListener(t, e => L.push(`${el.id}.${t}${e.command ? ' ' + e.command : ''}${e.newState ? '>' + e.newState : ''} src=${e.source ? e.source.id : e.source} ${+e.bubbles}${+e.cancelable}${+e.composed}${+e.isTrusted}`));
const cmd = (v, to) => { c.setAttribute('command', v); if (to) c.setAttribute('commandfor', to); c.click() };
P('show-modal', () => { cmd('show-modal'); return st(d) });
P('show-modal again', () => { cmd('show-modal'); return st(d) });
P('close', () => { cmd('close'); return st(d) + ' ' + d.returnValue });
P('close closed', () => { cmd('close'); return st(d) });
P('request-close', () => { d.showModal(); c.value = 'rq'; cmd('request-close'); return st(d) + ' ' + d.returnValue });
P('no value', () => { d.showModal(); c.removeAttribute('value'); cmd('close'); return st(d) + ' ' + d.returnValue });
P('case', () => { cmd('SHOW-Modal'); const a = st(d); d.close(); return a });
P('prevented', () => { d.addEventListener('command', e => e.preventDefault(), {once: true}); cmd('show-modal'); return st(d) });
P('removed in handler', () => { d.addEventListener('command', () => d.remove(), {once: true}); const n = d.nextSibling, x = d; cmd('show-modal'); const a = st(x); n.before(x); return a });
P('custom', () => { cmd('--My'); return st(d) });
P('unknown', () => { cmd('bogus'); return st(d) });
P('popover command on dialog', () => { cmd('toggle-popover'); return st(d) });
P('popover toggle', () => { cmd('toggle-popover', 'pop'); return po(pop) });
P('popover hide', () => { cmd('hide-popover'); return po(pop) });
P('popover show', () => { cmd('show-popover'); const a = po(pop); pop.hidePopover(); return a });
P('dialog command on popover', () => { cmd('show-modal'); return po(pop) });
P('unknown with popovertarget', () => { c.setAttribute('popovertarget', 'pop2'); cmd('bogus'); return po(pop2) });
P('custom with popovertarget', () => { cmd('--x'); const a = po(pop2); pop2.hidePopover(); return a });
P('disabled', () => { c.disabled = true; cmd('--x'); c.disabled = false; return 'ok' });
P('div', () => { cmd('show-modal', 'h'); cmd('--z'); return 'ok' });
P('missing target', () => { c.removeAttribute('popovertarget'); cmd('--z', 'nothing'); return 'ok' });
P('form buttons', () => { const l = []; f.onsubmit = e => { e.preventDefault(); l.push('submit ' + e.submitter.id) }; f.onreset = () => l.push('reset'); for (const b of [b1, b2, b3, b4]) { b.click(); l.push(b.id + ' ' + st(d)); d.close() } return l.join() });
P('shadow', () => { const s = h.attachShadow({mode: 'open'}); s.innerHTML = '<button id=sb command=--q commandfor=st></button><div id=st></div>'; const l = []; s.getElementById('st').addEventListener('command', e => l.push('st ' + e.source.id + ' ' + e.composedPath().length)); c.addEventListener('command', e => l.push('c ' + e.source.id)); s.getElementById('sb').commandForElement = c; s.getElementById('sb').click(); s.getElementById('sb').setAttribute('commandfor', 'st'); s.getElementById('sb').click(); return l.join() });
P('dialog form outside', () => { loose.click(); return 'ok' });
for (const b of ['ds', 'dn', 'di', 'dg', 'dpb']) P('dialog form ' + b, () => { dd.returnValue = 'init'; dd.showModal(); let n = 0; df.onformdata = () => n++; if (b == 'dg') df.onsubmit = e => e.preventDefault(); $(b).click(); df.onsubmit = null; const r = st(dd) + ' ' + dd.returnValue + ' ' + n; dd.close(); return r });
P('dialog form invalid', () => { dreq.required = true; dd.showModal(); ds.click(); const r = st(dd); dreq.required = false; dd.close(); return r });
P('form.submit', () => { dd.returnValue = 'init'; dd.showModal(); df.submit(); return st(dd) + ' ' + JSON.stringify(dd.returnValue) });
P('requestSubmit', () => { dd.returnValue = 'init'; dd.showModal(); df.requestSubmit(ds); return st(dd) + ' ' + JSON.stringify(dd.returnValue) });
P('oncommand', () => { const l = []; d.oncommand = e => l.push(e.type + e.command); cmd('--o', 'd'); return l.join() + ('oncommand' in window) + ('oncommand' in document) });
$('out_').textContent = '@@' + R.join('\n') + '@@';
</script>"####;

const BUTTON: &str = r####"<!DOCTYPE html><meta charset=utf-8><body><dialog id=d>x</dialog><form id=f></form><pre id=out_></pre>
<script>
const R = [], $ = x => document.getElementById(x);
const mk = (html, inForm) => { const t = document.createElement('div'); t.innerHTML = html; const b = t.firstChild; (inForm ? f : document.body).append(b); return b };
const show = b => [b.type, b.command, b.willValidate, b.matches(':default')].join();
const P = (n, v) => R.push(n + ': ' + v);
let b = mk('<button>x</button>');
for (const v of ['SHOW-Modal', '--Own', 'bogus', '', ' close']) { b.command = v; P('set ' + v, show(b) + '/' + b.getAttribute('command')) }
b.removeAttribute('command'); P('removed', show(b));
b.type = 'bogus'; P('type bogus', show(b));
b.command = 'close'; P('command again', show(b)); b.type = 'submit'; P('type submit', show(b)); b.type = 'RESET'; P('type reset', show(b));
b.remove(); b = mk('<button command=close commandfor=d>x</button>', true); P('form auto', show(b));
b.type = 'submit'; P('form submit', show(b)); b.type = 'button'; P('form button', show(b)); b.removeAttribute('type'); P('form no type', show(b));
b.removeAttribute('command'); b.removeAttribute('commandfor'); P('form plain', show(b));
b.remove(); b = mk('<button>x</button>'); b.commandForElement = d; b.command = 'show-modal'; b.click(); P('click', d.open + ',' + d.matches(':modal'));
$('out_').textContent = '@@' + R.join('\n') + '@@';
</script>"####;

const LIMITS: RunLimits = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    assert_eq!(p.run_until_idle(LIMITS), RunOutcome::Idle);
    p
}

fn output(html: &str) -> String {
    load(html).evaluate("out_.textContent").expect("вывод").trim_matches('@').to_string()
}

/// Методы, исключения, `returnValue`, `closedBy`, фокус, события и их объединение.
#[test]
fn dialog_methods() {
    assert_eq!(output(METHODS), r#"closed: closedundefined""none-10
show: open in1 none [d.beforetoggle>open c]
show again: undefined
showModal on show: !InvalidStateError Failed to execute 'showModal' on 'HTMLDialogElement': The dialog is already open as a non-modal dialog, and therefore cannot be opened as a modal dialog.
showPopover: !NotSupportedError Failed to execute 'showPopover' on 'HTMLElement': Not supported on elements that are not popovers.
close: closed out r1 [d.beforetoggle>closed]
showModal: open+modal in1 closerequest [d.beforetoggle>open c]
showModal again: undefined
show on modal: !InvalidStateError Failed to execute 'show' on 'HTMLDialogElement': The dialog is already open as a modal dialog, and therefore cannot be opened as a non-modal dialog.
inert outside: in1
close modal: closed out r1 [d.beforetoggle>closed]
returnValue: null,null,undefined [d.beforetoggle>open c d.beforetoggle>closed d.beforetoggle>open c d.beforetoggle>closed]
requestClose: closed rc [d.beforetoggle>open c d.cancel c d.beforetoggle>closed]
requestClose prevented: open rc closed rc [d.beforetoggle>open c d.cancel c d.cancel c d.beforetoggle>closed]
closedBy ANY: any/ANY
closedBy none: none/none
closedBy CloseRequest: closerequest/CloseRequest
closedBy bogus: none/bogus
closedBy : none/
focus empty: empty out [empty.beforetoggle>open c empty.beforetoggle>closed]
focus autofocus: afb out [af.beforetoggle>open c af.beforetoggle>closed]
focus nested: nin [nin.beforetoggle>open c nest.beforetoggle>open c nest.beforetoggle>closed nin.beforetoggle>closed]
focus tabindex: ti [ti.beforetoggle>open c ti.beforetoggle>closed]
popover dialog: pdb [pd.beforetoggle>open c]
popover showModal: !InvalidStateError Failed to execute 'showModal' on 'HTMLDialogElement': The dialog is already open as a Popover, and therefore cannot be opened as a modal dialog.
popover show: open false [pd.beforetoggle>open c pd.beforetoggle>closed pd.beforetoggle>closed]
modal showPopover: !InvalidStateError Failed to execute 'showPopover' on 'HTMLElement': The dialog is already open as a dialog, and therefore cannot be opened as a popover. [pd.beforetoggle>open c pd.beforetoggle>closed]
disconnected: !InvalidStateError Failed to execute 'showModal' on 'HTMLDialogElement': The element is not in a Document.
disconnected show: open closed a
inactive document: !InvalidStateError Failed to execute 'showModal' on 'HTMLDialogElement': Invalid for dialogs within documents that are not fully active.
beforetoggle remove: closed
beforetoggle prevent: closed
beforetoggle open: open
hides popovers: false [pop.beforetoggle>open c d.beforetoggle>open c pop.beforetoggle>closed d.beforetoggle>closed]
inside popover: true [pop.beforetoggle>open c indlg.beforetoggle>open c indlg.beforetoggle>closed pop.beforetoggle>closed]
attribute removed: closed+modal closed open+modal [d.beforetoggle>open c d.beforetoggle>open c d.beforetoggle>closed]
node removed: open open none BODY [d.beforetoggle>open c d.beforetoggle>closed]
CommandEvent: x,out,true,false,false,"",,1
CommandEvent source: !TypeError Failed to construct 'CommandEvent': Failed to read the 'source' property from 'CommandEventInit': Failed to convert value to 'Element'.
CommandEvent empty: !TypeError Failed to construct 'CommandEvent': 1 argument required, but only 0 present.
createEvent: !NotSupportedError Failed to execute 'createEvent' on 'Document': The provided event type ('CommandEvent') is invalid.
members: open,returnValue,closedBy,close,requestClose,show,showModal,constructor source,command,constructor
toggle: empty.toggle closed>closed af.toggle closed>closed nest.toggle closed>closed nin.toggle closed>closed ti.toggle closed>closed pd.toggle closed>closed pd.toggle closed>closed indlg.toggle closed>closed pop.toggle closed>closed d.toggle closed>closed
close: d.close001 d.close001 d.close001 d.close001 d.close001 d.close001 empty.close001 af.close001 nest.close001 nin.close001 ti.close001 pd.close001 pd.close001 d.close001 indlg.close001 d.close001 d.close001"#);
}

/// Элемент вне модального диалога инертен: `focus()` на нём ничего не делает (снято в Chrome 157).
#[test]
fn dialog_inert_outside() {
    let out = output(METHODS);
    assert_eq!(out.lines().find(|l| l.starts_with("inert outside: ")), Some("inert outside: in1"));
}

/// Кнопки `command`/`commandfor` и формы `method=dialog`.
#[test]
fn dialog_commands() {
    assert_eq!(output(COMMANDS), r#"show-modal: open+modal [d.command show-modal src=c 0111 d.beforetoggle>open src=c 0111]
show-modal again: open+modal [d.command show-modal src=c 0111]
close: closed vv [d.command close src=c 0111 d.beforetoggle>closed src=c 0011]
close closed: closed [d.command close src=c 0111]
request-close: closed rq [d.beforetoggle>open src=null 0101 d.command request-close src=c 0111 d.cancel src=undefined 0101 d.beforetoggle>closed src=c 0011]
no value: closed rq [d.beforetoggle>open src=null 0101 d.command close src=c 0111 d.beforetoggle>closed src=c 0011]
case: open+modal [d.command show-modal src=c 0111 d.beforetoggle>open src=c 0111 d.beforetoggle>closed src=null 0001]
prevented: closed [d.command show-modal src=c 0111]
removed in handler: closed [d.command show-modal src=c 0111]
custom: closed [d.command --My src=c 0111]
unknown: closed
popover command on dialog: closed [d.command toggle-popover src=c 0111]
popover toggle: true [pop.command toggle-popover src=c 0111 pop.beforetoggle>open src=c 0111]
popover hide: false [pop.command hide-popover src=c 0111 pop.beforetoggle>closed src=c 0011]
popover show: true [pop.command show-popover src=c 0111 pop.beforetoggle>open src=c 0111 pop.beforetoggle>closed src=null 0001]
dialog command on popover: false
unknown with popovertarget: true [pop2.beforetoggle>open src=c 0111]
custom with popovertarget: true [pop.command --x src=c 0111 pop2.beforetoggle>closed src=null 0001]
disabled: ok
div: ok [pop2.beforetoggle>open src=c 0111 h.command --z src=c 0111]
missing target: ok
form buttons: b1 closed,b2 open+modal,submit b3,b3 closed,reset,b4 closed [d.command show-modal src=b2 0111 d.beforetoggle>open src=b2 0111 pop2.beforetoggle>closed src=null 0001 d.beforetoggle>closed src=null 0001]
shadow: c h,st sb 2
dialog form outside: ok
dialog form ds: closed yes 0
dialog form dn: closed init 0
dialog form di: closed is 0
dialog form dg: open+modal init 0
dialog form dpb: closed fm 0
dialog form invalid: open+modal
form.submit: closed ""
requestSubmit: closed "yes"
oncommand: command--otruetrue [d.command --o src=c 0111]"#);
}

/// `type`, `command`, `willValidate` и `:default` кнопки с `command`/`commandfor` (Blink
/// `HTMLButtonElement::ParseAttribute`), щелчок после записи `command` из скрипта.
#[test]
fn dialog_button_type_and_command() {
    assert_eq!(output(BUTTON), r#"set SHOW-Modal: button,show-modal,false,false/SHOW-Modal
set --Own: button,--Own,false,false/--Own
set bogus: button,,false,false/bogus
set : button,,false,false/
set  close: button,,false,false/ close
removed: button,,false,false
type bogus: submit,,true,false
command again: button,close,false,false
type submit: submit,close,true,false
type reset: reset,close,false,false
form auto: button,close,false,false
form submit: submit,,true,true
form button: button,close,false,false
form no type: button,close,false,false
form plain: button,,false,false
click: true,true"#);
}

fn click(p: &mut Page, down: (f64, f64), up: (f64, f64)) {
    let ev = |action, at: (f64, f64), button, buttons| MouseInput {
        action,
        x: at.0,
        y: at.1,
        button,
        buttons,
        click_count: 1,
        modifiers: 0,
        force: None,
    };
    p.dispatch_mouse(&ev(MouseAction::Move, down, MouseButton::None, 0));
    p.dispatch_mouse(&ev(MouseAction::Down, down, MouseButton::Left, 1));
    p.dispatch_mouse(&ev(MouseAction::Move, up, MouseButton::Left, 1));
    p.dispatch_mouse(&ev(MouseAction::Up, up, MouseButton::Left, 0));
    assert_eq!(p.run_until_idle(LIMITS), RunOutcome::Idle);
}

/// Лёгкое закрытие щелчком (HTML «light dismiss open dialogs», Blink
/// `HTMLDialogElement::HandleDialogLightDismissForClick`): закрывает только `closedby=any` и только
/// когда нажатие и отпускание — вне бокса; подложка модального — вне; `cancel` можно отменить.
#[test]
fn dialog_light_dismiss() {
    let mut p = load(
        "<!DOCTYPE html><style>body { margin: 0 } dialog { margin: 0; padding: 0; border: 0; inset: auto; top: 0; \
         left: 0; width: 100px; height: 100px }</style><dialog id=d closedby=any></dialog>\
         <script>var log = []; d.addEventListener('cancel', () => log.push('cancel'))</script>",
    );
    let state = "[d.open, log.splice(0).join()].join()";
    let (inside, outside) = ((50.0, 50.0), (50.0, 300.0));
    for show in ["d.show()", "d.showModal()"] {
        p.evaluate(show).expect("показ");
        click(&mut p, inside, inside);
        assert_eq!(p.evaluate(state).expect("state"), "true,", "{show}: внутри");
        click(&mut p, inside, outside);
        assert_eq!(p.evaluate(state).expect("state"), "true,", "{show}: изнутри наружу");
        click(&mut p, outside, outside);
        assert_eq!(p.evaluate(state).expect("state"), "false,cancel", "{show}: снаружи");
    }
    p.evaluate("d.closedBy = 'closerequest'; d.showModal()").expect("показ");
    click(&mut p, outside, outside);
    assert_eq!(p.evaluate(state).expect("state"), "true,", "closerequest щелчком не закрывается");
}

/// Escape закрывает со значением последнего `requestClose` (Blink `request_close_return_value_`):
/// до первого — пустая строка, после вызова без аргумента `returnValue` не меняется; закрытие и
/// отменённый `cancel` значение не сбрасывают.
#[test]
fn dialog_escape_return_value() {
    for (script, want) in [
        ("d.returnValue = 'x'; d.showModal()", "false,"),
        ("d.returnValue = 'x'; d.showModal(); d.requestClose(); d.showModal()", "false,x"),
        ("d.showModal(); d.requestClose('a'); d.returnValue = 'x'; d.showModal()", "false,a"),
        (
            "d.addEventListener('cancel', e => e.preventDefault(), {once: true}); d.returnValue = 'x'; d.showModal(); \
             d.requestClose('b')",
            "false,b",
        ),
        ("d.showModal(); d.close('z'); d.showModal()", "false,"),
    ] {
        let mut p = load("<!DOCTYPE html><dialog id=d>x</dialog>");
        p.evaluate(script).expect("сценарий");
        assert_eq!(p.evaluate("d.open").expect("open"), "true", "{script}");
        for action in [KeyAction::RawKeyDown, KeyAction::KeyUp] {
            p.dispatch_key(&KeyInput {
                action,
                key: "Escape".into(),
                code: "Escape".into(),
                key_code: 27,
                text: String::new(),
                location: 0,
                repeat: false,
                modifiers: 0,
                commands: Vec::new(),
            });
        }
        assert_eq!(p.run_until_idle(LIMITS), RunOutcome::Idle);
        assert_eq!(p.evaluate("[d.open, d.returnValue].join()").expect("вывод"), want, "{script}");
    }
}

/// Снятый из документа открытый диалог уходит из списка открытых (Blink
/// `HTMLDialogElement::RemovedFrom`): щелчок снаружи закрывает следующий (снято в Chrome 157).
#[test]
fn dialog_light_dismiss_after_removal() {
    let mut p = load(
        "<!DOCTYPE html><style>body { margin: 0 } dialog { margin: 0; padding: 0; border: 0; inset: auto; top: 0; \
         left: 0; width: 100px; height: 100px }</style><dialog id=d closedby=any></dialog><dialog id=e closedby=any></dialog>\
         <script>var log = []; for (const x of [d, e]) x.addEventListener('cancel', () => log.push(x.id)); \
         d.show(); e.show(); var gone = e; e.remove()</script>",
    );
    click(&mut p, (50.0, 300.0), (50.0, 300.0));
    assert_eq!(p.evaluate("[d.open, gone.open, log.join()].join()").expect("вывод"), "false,true,d");
}
