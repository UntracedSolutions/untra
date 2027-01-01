//! HTML «named access on the Window object» и `window[i]` (Blink
//! `WindowProperties::AnonymousNamedGetter`, `LocalDOMWindow::AnonymousIndexedGetter`).
//! Ожидания сверены с Chrome 157 (`./x chrome`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Элементы по `id` (любые) и `name` (`img`, `form`, `embed`, `object`): один — он сам,
/// несколько — живая `HTMLCollection` (тот же объект); свойства окна и прототипов не
/// затеняются; присваивание создаёт собственное свойство окна.
#[test]
fn named_elements() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "(() => {
var d = document.createElement('div');
d.innerHTML = '<div id=\"nA1\"></div><img name=\"nB1\"><img name=\"nB2\" id=\"nB3\"><form name=\"nC1\"></form><span name=\"nD1\"></span><a id=\"nE1\"></a><b id=\"nE1\"></b><object name=\"nF1\"></object><embed name=\"nG1\"><svg id=\"nH1\"></svg><input name=\"nI1\"><p id=\"alert\"></p><p id=\"Array\"></p><img id=\"nJ1\">';
var r = [typeof window.nA1, 'nA1' in window];
document.body.appendChild(d);
r.push(window.nA1 === d.firstChild, typeof window.nD1, window.nB1 === d.children[1], window.nB3 === d.children[2],
  window.nB2 === d.children[2], String(window.nC1), String(window.nE1), window.nE1.length, nE1[0].tagName,
  String(nF1), String(nG1), nH1.namespaceURI, typeof window.nI1, typeof alert, typeof Array, String(nJ1),
  'nA1' in window, Object.getOwnPropertyDescriptor(window, 'nA1') === undefined, window.hasOwnProperty('nA1'));
var c = window.nE1;
r.push(c === window.nE1);
d.querySelector('b').remove();
r.push(c.length, window.nE1 === d.querySelector('a'));
d.querySelector('a').id = 'nE2';
r.push(c.length, typeof window.nE1, typeof window.nE2);
window.nA1 = 5;
r.push(window.nA1, window.hasOwnProperty('nA1'), Object.getOwnPropertyDescriptor(window, 'nA1').enumerable);
var x = document.createElement('i'); x.id = 'nK1';
r.push(typeof window.nK1);
d.remove();
r.push(typeof window.nB1, 'nB1' in window, window[''] === undefined, window['0'] === undefined);
return r.map(String).join('|');
})()"
        ),
        "undefined|false|true|undefined|true|true|true|[object HTMLFormElement]|[object HTMLCollection]|2|A|\
         [object HTMLObjectElement]|[object HTMLEmbedElement]|http://www.w3.org/2000/svg|undefined|function|function|\
         [object HTMLImageElement]|true|true|false|true|1|true|0|undefined|object|5|true|true|undefined|undefined|\
         false|true|true"
    );
}

/// Дочерние кадры: `window[i]` — окно кадра в порядке создания, имя навигируемого важнее
/// элементов, первый кадр с именем закрывает следующие; кадр другого происхождения виден по
/// имени, совпадающему с атрибутом `name`; у снятого окна свойств нет.
#[test]
fn named_and_indexed_frames() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "(() => {
var base = frames.length;
var mk = (attrs) => { var f = document.createElement('iframe'); for (var k in attrs) f.setAttribute(k, attrs[k]); document.body.appendChild(f); return f; };
var a = mk({name: 'nfA'}), b = mk({id: 'nfB'}), c = mk({name: 'nfC', id: 'nfC'});
var p = document.createElement('p'); p.id = 'nfA'; document.body.appendChild(p);
var s = mk({name: 'nfS', sandbox: 'allow-scripts'});
var r = [frames.length - base, frames[base] === a.contentWindow, window[base + 1] === b.contentWindow,
  frames[base + 4] === undefined, window[base].frameElement === a, frames[base].document === a.contentDocument,
  window.nfA === a.contentWindow, window.nfB === b, window.nfC === c.contentWindow, window.nfS === s.contentWindow,
  base + 1 in window, base + 4 in window];
b.contentWindow.name = 'nfD';
a.contentWindow.name = 'nfX';
r.push(window.nfD === b.contentWindow, window.nfA === p, window.nfX === a.contentWindow, typeof window.nfB);
var a2 = mk({name: 'nfE'}); a2.contentWindow.name = 'nfD';
r.push(window.nfD === b.contentWindow);
b.remove();
r.push(window.nfD === a2.contentWindow, frames[base + 1] === c.contentWindow);
var w = c.contentWindow; c.remove();
r.push(typeof w.nfA, w[0] === undefined);
for (var f of [a, s, p, a2]) f.remove();
return r.map(String).join('|');
})()"
        ),
        "4|true|true|true|true|true|true|true|true|true|true|false|true|true|true|object|true|true|true|undefined|true"
    );
}
