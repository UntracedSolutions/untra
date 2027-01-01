//! `HTMLSelectElement.selectedOptions` (Blink `HTMLSelectElement::selectedOptions`, коллекция
//! `kSelectedOptions`, html_collection.cc:252). Проверки — из WPT
//! `html/semantics/forms/the-select-element/select-selectedOptions*.{html,window.js}` (в Chrome 157
//! проходят все: файлов `-expected.txt` нет) и сценарий Playwright `selectOption`: выбор в служебном
//! мире (`Page.createIsolatedWorld`), чтение `[...m.selectedOptions]` в главном.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{ContextId, LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn ev_in(p: &mut Page, ctx: ContextId, src: &str) -> String {
    p.evaluate_in_world(ctx, src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Разметка WPT `select-selectedOptions.html`.
const WPT_PAGE: &str = r#"<!DOCTYPE html><body>
<select id="select-none-selected"><option>One</option><option>Two</option><option>Three</option></select>
<select id="select-one-selected"><option>One</option><option selected>Two</option><option>Three</option></select>
<select multiple id="multiple-select-none-selected"><option>One</option><option>Two</option><option>Three</option></select>
<select multiple id="multiple-select-two-selected"><option>One</option><option selected>Two</option><option selected>Three</option></select>
<select id="select-named-selected"><option>One</option><option>Two</option><option id="named-option" selected>Three</option></select>
<select id="invalid-select"><option selected>One</option><option selected>Two</option><option>Three</option></select>
<select id="select-same-object"><option>One</option><option selected>Two</option><option>Three</option></select>
<select multiple id="select-same-object-change"><option selected>One</option><option selected>Two</option><option selected>Three</option></select>
<select id="sel"><option id="opt1" value="x">1st opt</option><option id="opt2" value="y">2nd opt</option></select>
"#;

#[test]
fn selected_options_wpt() {
    let mut p = load(WPT_PAGE);
    let src = r#"(() => {
      const $ = id => document.getElementById(id);
      const arr = (c, a) => c.length === a.length && a.every((x, i) => c[i] === x);
      const r = [];
      let s = $("select-none-selected");
      r.push(arr(s.selectedOptions, [s.children[0]]) && s.selectedOptions.length === 1);
      s = $("select-one-selected");
      r.push(arr(s.selectedOptions, [s.children[1]]) && s.selectedOptions.length === 1);
      s = $("multiple-select-none-selected");
      r.push(s.selectedOptions.item(0) === null && s.selectedOptions.length === 0);
      s = $("multiple-select-two-selected");
      r.push(s.selectedOptions.item(0) === s.children[1] && s.selectedOptions.item(1) === s.children[2]
        && s.selectedOptions.length === 2);
      s = $("invalid-select");
      r.push(arr(s.selectedOptions, [s.children[1]]) && s.selectedOptions.length === 1);
      s = $("select-named-selected");
      r.push(s.selectedOptions.constructor === HTMLCollection
        && Object.getPrototypeOf(s.selectedOptions) === HTMLCollection.prototype
        && s.selectedOptions.namedItem("named-option") === s.children[2]);
      r.push($("select-same-object").selectedOptions === $("select-same-object").selectedOptions);
      s = $("select-same-object-change");
      const before = s.selectedOptions;
      const l0 = before.length;
      s.selectedOptions[1].selected = false;
      r.push(l0 === 3 && before === s.selectedOptions && before.length === 2);
      // select-selectedOptions-and-value.html
      s = $("sel");
      s.value = "x";
      const a = s.selectedOptions[0] === $("opt1");
      s.value = "y";
      r.push(a && s.selectedOptions[0] === $("opt2"));
      // Сброс формы и алгоритм выбора на созданном скриптом select.
      const form = document.createElement("form");
      s = document.createElement("select");
      let o1 = new Option("a"), o2 = new Option("b");
      s.append(o1, o2); form.append(s); document.body.append(form);
      let opts = s.selectedOptions;
      const i1 = arr([...opts], [o1]);
      s.selectedIndex = -1;
      const i2 = arr([...opts], []);
      form.reset();
      r.push(i1 && i2 && o1.selected && arr([...opts], [o1]));
      s = document.createElement("select");
      o1 = new Option("a", "a", true, true); o2 = new Option("b");
      s.append(o1, o2); document.body.append(s);
      opts = s.selectedOptions;
      const j1 = arr([...opts], [o1]);
      s.selectedIndex = -1;
      const j2 = arr([...opts], []);
      o2.remove();
      r.push(j1 && j2 && o1.selected && arr([...opts], [o1]));
      return r.join();
    })()"#;
    assert_eq!(ev(&mut p, src), ["true"; 11].join(","));
}

/// WPT `select-selectedOptions-nesting.window.js`, первые две группы: опция во вложенном
/// `option`/`hr`/`select` (и `optgroup` внутри `optgroup`) не принадлежит `select` и в `selectedOptions` не попадает. Группы с
/// `<div>` внутри `select` проверяют владение опцией по Blink 157 (`WalkAncestorsForRelatedParts`),
/// которого в `forms::option_select` пока нет, — вне этой задачи.
#[test]
fn selected_options_nesting_wpt() {
    let mut p = load("<!DOCTYPE html><body>");
    let src = r#"(() => {
      const r = [];
      for (const name of ["option", "hr", "select"]) {
        const select = document.createElement("select");
        const so = select.selectedOptions;
        select.innerHTML = "<option>1";
        let ok = so.length === 1 && so[0] === select.firstChild && select.value === "1";
        const parent = select.appendChild(document.createElement(name));
        const option = parent.appendChild(document.createElement("option"));
        option.setAttribute("selected", "");
        option.textContent = "2";
        r.push(ok && so.length === 1 && so[0] === select.firstChild && select.value === "1");
      }
      for (const name of ["option", "hr", "select", "optgroup"]) {
        const select = document.createElement("select");
        const so = select.selectedOptions;
        select.innerHTML = "<optgroup><option>1";
        const first = select.firstChild.firstChild;
        const same = () => so.length === 1 && so[0] === first && select.value === "1";
        const a = same();
        const parent = select.firstChild.appendChild(document.createElement(name));
        const b = same();
        const option = parent.appendChild(document.createElement("option"));
        option.setAttribute("selected", "");
        option.textContent = "2";
        r.push(a && b && same());
      }
      return r.join();
    })()"#;
    assert_eq!(ev(&mut p, src), ["true"; 7].join(","));
}

/// Форма с одиночным и множественным `select`.
const FORM: &str = r#"<title>f</title><select id=s><option value=a>A</option><option value=b>B</option><option value=c>C</option></select><select id=m multiple><option value=1>1</option><option value=2>2</option><option value=3>3</option></select>"#;

/// Выбор так, как его делает Playwright (`InjectedScript.selectOptions`) в служебном мире.
const SELECT_IN_WORLD: &str = r#"function sel(select, pick) {
  const options = [...select.options];
  const chosen = [];
  for (const o of options) { if (pick(o)) { chosen.push(o); if (!select.multiple) break; } }
  select.value = undefined;
  chosen.forEach(o => o.selected = true);
  select.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
  select.dispatchEvent(new Event('change', { bubbles: true }));
  return chosen.map(o => o.value).join('+');
}"#;

#[test]
fn select_in_isolated_world_then_read_selected_options_in_main() {
    let mut p = load(FORM);
    ev(&mut p, "var evs = []; for (const t of ['input', 'change']) addEventListener(t, e => evs.push(t + ':' + e.target.id), true)");
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    ev_in(&mut p, w, SELECT_IN_WORLD);
    let r1 = ev_in(&mut p, w, "sel(document.querySelector('#s'), o => o.value === 'b')");
    let r2 = ev_in(&mut p, w, "sel(document.querySelector('#s'), o => o.label === 'C')");
    let r3 = ev_in(&mut p, w, "sel(document.querySelector('#m'), o => ['1', '3'].includes(o.value))");
    assert_eq!([r1.as_str(), r2.as_str(), r3.as_str()], ["b", "c", "1+3"]);
    assert_eq!(ev(&mut p, "JSON.stringify([s.value, [...m.selectedOptions].map(o => o.value)])"), r#"["c",["1","3"]]"#);
    assert_eq!(
        ev_in(&mut p, w, "JSON.stringify([...document.querySelector('#m').selectedOptions].map(o => o.value))"),
        r#"["1","3"]"#
    );
    assert_eq!(ev(&mut p, "evs.join()"), "input:s,change:s,input:s,change:s,input:m,change:m");
}
