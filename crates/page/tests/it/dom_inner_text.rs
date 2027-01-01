//! `innerText`/`outerText` (`untra-dom`, `inner_text.rs`): геттер по вычисленным стилям,
//! сеттеры — HTML «rendered text fragment» и слияние соседних текстов. Ожидания — Chrome 157.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

/// Лист страницы на месте нужных правил `html.css`.
const UA: &str = "<style>div,p,pre,summary{display:block} pre{white-space:pre} table{display:table}
 tbody{display:table-row-group} tr{display:table-row} td{display:table-cell} script,style{display:none}</style>";

fn load_with(html: &str, profile: Option<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    load_with(html, Some(untra_profile::load(text).expect("пример профиля")))
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// `innerText` и `outerText` элемента `#t` (или первого ребёнка `#c`) после записи разметки.
fn text(p: &mut Page, html: &str) -> String {
    let src = format!(
        "{{ const c = document.getElementById('c'); c.innerHTML = {html:?};
         const e = document.getElementById('t') || c.firstElementChild;
         const r = e.innerText; r === e.outerText ? r : 'outerText: ' + e.outerText }}"
    );
    ev(p, &src)
}

#[test]
fn getter_whitespace_and_breaks() {
    let mut p = load(&format!("<!DOCTYPE html>{UA}<div id=c></div>"));
    let cases = [
        ("<div> abc  def </div>", "abc def"),
        ("<div>abc\n\tdef</div>", "abc def"),
        ("<div>abc <br> def</div>", "abc\ndef"),
        ("<div>abc<br></div>", "abc\n"),
        ("<div><span>abc </span> def</div>", "abc def"),
        ("<div>abc <b><i></i></b> def</div>", "abc def"),
        ("<pre> a  b\tc</pre>", " a  b\tc"),
        ("<div style='white-space-collapse:preserve-breaks'> a  b \n c</div>", "a b\nc"),
        ("<div>abc <span style='display:inline-block'></span> def</div>", "abc  def"),
        ("<div>123<span style='display:inline-flex'> abc </span>def</div>", "123abcdef"),
        ("<div>abc <img> def</div>", "abc  def"),
        ("<div><input> <div>abc</div></div>", "abc"),
        ("<div>abc<p>def</p>ghi</div>", "abc\n\ndef\n\nghi"),
        ("<div>abc<div style='float:left'>123</div>def</div>", "abc\n123\ndef"),
        ("<div>abc<span style='position:absolute'>123</span>def</div>", "abc\n123\ndef"),
        ("<div style='display:flex'><span>1</span><span>2</span></div>", "1\n2"),
    ];
    for (html, want) in cases {
        assert_eq!(text(&mut p, html), want, "{html}");
    }
}

/// Шорткат `white-space` (раскрывается в `white-space-collapse` и `text-wrap-mode`), как в
/// таблице агента Chrome (`pre { white-space: pre }`) и у страниц.
#[test]
fn getter_white_space_shorthand() {
    let mut p = load(&format!("<!DOCTYPE html>{UA}<div id=c></div>"));
    let cases = [
        ("<pre style='white-space-collapse:collapse;white-space:pre'> a  b\tc</pre>", " a  b\tc"),
        ("<div style='white-space:pre-line'> a  b \n c</div>", "a b\nc"),
        ("<div style='white-space:pre-wrap'> a  b</div>", " a  b"),
        ("<div style='white-space:nowrap'> a  b </div>", "a b"),
        ("<div style='white-space:break-spaces'> a  b</div>", " a  b"),
    ];
    for (html, want) in cases {
        assert_eq!(text(&mut p, html), want, "{html}");
    }
}

#[test]
fn getter_rendering_rules() {
    let mut p = load(&format!("<!DOCTYPE html>{UA}<div id=c></div>"));
    let cases = [
        ("<div style='visibility:hidden'>abc</div>", ""),
        ("<div>123<span style='visibility:hidden'>abc</span></div>", "123"),
        ("<div style='visibility:hidden'>123<span style='visibility:visible'>abc</span></div>", "abc"),
        // Не отображается — `textContent`.
        ("<div style='display:none'>a<br>b</div>", "ab"),
        ("<canvas><div id='t'>abc</div></canvas>", "abc"),
        ("<div><div style='display:contents'>   </div></div>", ""),
        ("<div>123<span style='display:contents'>abc</span></div>", "123abc"),
        ("<div><textarea>abc</textarea><iframe>abc</iframe><video>abc</video></div>", ""),
        ("<div><audio>abc</audio></div>", ""),
        ("<div><noscript style='display:block'>abc</noscript></div>", ""),
        ("<div><svg><text>abc</text></svg></div>", "abc"),
        ("<div><svg><stop>abc</stop></svg></div>", ""),
        ("<div><details><summary>abc</summary>123</details></div>", "abc"),
        ("<div><details open><summary>abc</summary>123</details></div>", "abc\n123"),
        ("<br>", ""),
        ("<div style='text-transform:uppercase'>Ma\u{df}</div>", "MASS"),
        ("<div lang='tr' style='text-transform:uppercase'>i \u{131}</div>", "\u{130} I"),
        ("<div style='text-transform:capitalize'>abc def-ghi</div>", "Abc Def-Ghi"),
    ];
    for (html, want) in cases {
        assert_eq!(text(&mut p, html), want, "{html}");
    }
}

#[test]
fn getter_tables_and_select() {
    let mut p = load(&format!("<!DOCTYPE html>{UA}<div id=c></div>"));
    let cases = [
        ("<div><table><tr><td>abc<td><td>def</table></div>", "abc\t\tdef"),
        ("<div><table><tr><td>abc<tr><td>def</table></div>", "abc\ndef"),
        ("<div>abc<table><td>def</table>ghi</div>", "abc\ndef\nghi"),
        ("<table><tr><td id=t>abc</td><td>def</td></table>", "abc"),
        ("<div><select><option>abc</option><option> d  e </option></select></div>", "abc\nd e"),
        ("<div>a<select><optgroup></select>bc</div>", "a\nbc"),
        ("<div>a<option>123</option>bc</div>", "a\n123\nbc"),
        ("<select><option>one</option><div><optgroup label=x><div><option><span>two</select>", "one\ntwo"),
    ];
    for (html, want) in cases {
        assert_eq!(text(&mut p, html), want, "{html}");
    }
}

#[test]
fn getter_without_rendering_is_text_content() {
    // Без профиля стилей нет — элемент не отображается.
    let mut p = load_with("<!DOCTYPE html><div id=c><p id=t> a <br>b </p></div>", None);
    assert_eq!(ev(&mut p, "document.getElementById('t').innerText"), " a b ");
    drop(p);
    let mut p = load(&format!("<!DOCTYPE html>{UA}"));
    assert_eq!(
        ev(&mut p, "const d = document.createElement('div'); d.innerHTML = ' a <br>b '; d.innerText"),
        " a b "
    );
}

#[test]
fn inner_text_setter() {
    let mut p = load("<!DOCTYPE html><div id=d>x<b>y</b></div>");
    let r = ev(
        &mut p,
        "const d = document.getElementById('d'); const old = d.firstChild;
         d.innerText = 'abc'; const a = [d.childNodes.length, d.firstChild.data, d.firstChild !== old];
         d.innerText = 'a\\r\\nb\\rc\\n\\nd'; a.push(d.innerHTML);
         d.innerText = ''; a.push(d.childNodes.length);
         d.innerText = null; a.push(d.childNodes.length);
         d.innerText = '\\n'; a.push(d.innerHTML);
         a.join('|')",
    );
    assert_eq!(r, "1|abc|true|a<br>b<br>c<br><br>d|0|0|<br>");
}

#[test]
fn outer_text_setter() {
    let mut p = load("<!DOCTYPE html><div id=p>x<span id=s>y</span>z</div><div id=q><i id=i>1</i></div>");
    let r = ev(
        &mut p,
        "const p = document.getElementById('p'); document.getElementById('s').outerText = 'Q';
         const a = [p.childNodes.length, p.firstChild.data];
         const q = document.getElementById('q'); document.getElementById('i').outerText = '';
         a.push(q.childNodes.length, q.firstChild.nodeType, JSON.stringify(q.firstChild.data));
         q.innerHTML = 'a<i>1</i>b'; q.children[0].outerText = 'c\\nd'; a.push(q.innerHTML);
         try { document.createElement('span').outerText = 'x'; } catch (e) { a.push(e.name + ': ' + e.message); }
         a.join('|')",
    );
    assert_eq!(r, "1|xQz|1|3|\"\"|ac<br>db|NoModificationAllowedError: Failed to set the 'outerText' property on 'HTMLElement': The element has no parent.");
}
