#![forbid(unsafe_code)]
//! `Page::select_option` (инструмент MCP `select_option`): поиск варианта по значению или
//! подписи, как Playwright `selectOption`, и выбор сырым вводом (ADR 015): выпадающий список —
//! щелчок открывает его, стрелки, Enter; список — щелчки,
//! в `multiple` — с Control. События `input`/`change` — доверенные, от поведения `select` по умолчанию.
//! Ошибки — без ввода. Виртуальные часы, режим `Fast`.

use std::sync::Arc;
use std::time::Duration;
use untra_input::{Button, ClickKind, Mode};
use untra_page::{LoadOptions, Page, RefNode, RunLimits, RunOutcome};

/// Журнал событий на документе (всплытие): `тип@id` + `!` у недоверенных, и выбор `select` на
/// момент события.
const LOG: &str = "<script>var log = []; for (const t of ['input', 'change']) \
    document.addEventListener(t, e => log.push(t + '@' + e.target.id + (e.isTrusted ? '' : '!') \
    + '=' + [...e.target.options].filter(o => o.selected).map(o => o.value).join('+')));</script>";

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const WIN: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");

fn load_on(profile: &str, html: &str) -> Page {
    let profile = untra_profile::load(profile).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html>{html}{LOG}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn load(html: &str) -> Page {
    load_on(WIN, html)
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn log(p: &mut Page) -> String {
    ev(p, "(() => { const s = log.join(' '); log = []; return s; })()")
}

fn ref_of(p: &mut Page, id: &str) -> u32 {
    fn walk(nodes: &[RefNode], id: &str) -> Option<u32> {
        nodes.iter().find_map(|n| match n {
            RefNode::Element { ref_id, attrs, children, .. } => {
                if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some(*ref_id) } else { walk(children, id) }
            }
            _ => None,
        })
    }
    walk(&p.snapshot_refs().nodes, id).expect("ссылка")
}

fn values(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn actor(p: &mut Page) -> untra_input::Actor {
    let mut a = p.actor(7).expect("сессия");
    a.mode = Mode::Fast;
    a
}

fn select(p: &mut Page, r: u32, v: &[&str]) -> Result<untra_page::InputOutcome, String> {
    let mut a = actor(p);
    p.select_option(&mut a, r, &values(v))
}

/// Клавиши на `select` в фокусе (Windows): у закрытого выпадающего списка стрелки и End/Home
/// пропускают выключенные и `display: none` варианты, тот же вариант — без событий; у списка
/// щелчок по варианту и стрелка вниз. Каждая смена — доверенные `input`/`change`.
#[test]
fn keys_on_focused_select() {
    let mut p = load_on(
        WIN,
        "<select id=s><option value=a>A<option value=b disabled>B<option value=c>C<option value=d style=display:none>D</select>\
         <select id=l size=4><option id=x value=x>X<option value=y>Y<option value=z>Z</select>",
    );
    let mut a = actor(&mut p);
    ev(&mut p, "s.focus()");
    p.press_key(&mut a, "ArrowDown").expect("клавиша");
    assert_eq!(ev(&mut p, "s.value"), "c");
    p.press_key(&mut a, "End").expect("клавиша");
    p.press_key(&mut a, "ArrowDown").expect("клавиша");
    assert_eq!(ev(&mut p, "s.value"), "c");
    p.press_key(&mut a, "Home").expect("клавиша");
    assert_eq!(ev(&mut p, "s.selectedIndex"), "0");
    assert_eq!(log(&mut p), "input@s=c change@s=c input@s=a change@s=a");
    let x = ref_of(&mut p, "x");
    p.click(&mut a, x, Button::Left, ClickKind::Single).expect("клик");
    p.press_key(&mut a, "ArrowDown").expect("клавиша");
    assert_eq!(ev(&mut p, "l.value + ' ' + document.activeElement.id"), "y l");
    assert_eq!(log(&mut p), "input@l=x change@l=x input@l=y change@l=y");
}

const SINGLE: &str = "<select id=s><option value=a>Apple</option><option value=b selected>Banana</option>\
    <option value=c label=Cherry>c-text</option></select>";

/// Поиск по набору в открытом выпадающем списке: повтор первой буквы перебирает варианты с ней
/// (`kCycleFirstChar`), выключенные пропускаются; выбор применяет Enter.
#[test]
fn type_ahead_cycles_first_char() {
    let mut p = load_on(WIN, "<select id=s><option value=1>Alpha<option value=2 disabled>Avocado<option value=3>Apricot<option value=4>Berry</select>");
    let s = ref_of(&mut p, "s");
    select(&mut p, s, &["4"]).expect("выбор");
    log(&mut p);
    let mut a = actor(&mut p);
    p.click(&mut a, s, Button::Left, ClickKind::Single).expect("клик");
    for _ in 0..2 {
        p.press_key(&mut a, "a").expect("клавиша");
    }
    assert_eq!(ev(&mut p, "s.value"), "4");
    p.press_key(&mut a, "Enter").expect("клавиша");
    assert_eq!(ev(&mut p, "s.value"), "3");
    assert_eq!(log(&mut p), "input@s=3 change@s=3");
}

/// Windows: щелчок открывает список, стрелки до цели и Enter; `input`/`change` — один раз.
#[test]
fn menu_list_arrows_on_windows() {
    let mut p = load_on(WIN, SINGLE);
    let s = ref_of(&mut p, "s");
    select(&mut p, s, &["Cherry"]).expect("выбор");
    assert_eq!(ev(&mut p, "s.value + ' ' + document.activeElement.id"), "c s");
    assert_eq!(log(&mut p), "input@s=c change@s=c");
    select(&mut p, s, &["a"]).expect("выбор");
    assert_eq!(ev(&mut p, "s.value"), "a");
    assert_eq!(log(&mut p), "input@s=a change@s=a");
}

/// Все события страницы с перехватом: тип, `!` у недоверенных; у `click` — класс, `detail`,
/// `pointerType`.
const ALL: &str = "<script>var all = []; for (const t of ['keydown', 'keypress', 'keyup', 'mousedown', 'mouseup', \
    'click', 'input', 'change']) document.addEventListener(t, e => all.push(t + (e.isTrusted ? '' : '!') \
    + (t == 'click' ? ':' + e.constructor.name + ',' + e.detail + ',' + e.pointerType : '')), true);</script>";

fn all(p: &mut Page) -> String {
    ev(p, "(() => { const s = all.join(' '); all = []; return s; })()")
}

/// Открытый выпадающий список (Windows) забирает клавиши: страница не видит `keydown`/`keyup`,
/// выбор не меняется до Enter; Enter — `input`/`change` и `click` без `mouseup`, `keyup` уже
/// странице. Escape без смены выбора — без событий.
#[test]
fn open_popup_takes_keys_on_windows() {
    let mut p = load_on(WIN, &format!("{SINGLE}{ALL}"));
    let mut a = actor(&mut p);
    let s = ref_of(&mut p, "s");
    p.click(&mut a, s, Button::Left, ClickKind::Single).expect("клик");
    assert_eq!(all(&mut p), "mousedown mouseup click:PointerEvent,1,mouse");
    p.press_key(&mut a, "ArrowDown").expect("клавиша");
    assert_eq!(ev(&mut p, "s.value"), "b");
    assert_eq!(all(&mut p), "");
    p.press_key(&mut a, "Enter").expect("клавиша");
    assert_eq!(ev(&mut p, "s.value"), "c");
    assert_eq!(all(&mut p), "input change click:PointerEvent,0, keyup");
    p.click(&mut a, s, Button::Left, ClickKind::Single).expect("клик");
    all(&mut p);
    p.press_key(&mut a, "Escape").expect("клавиша");
    assert_eq!(all(&mut p), "keyup");
    p.press_key(&mut a, "ArrowUp").expect("клавиша");
    assert_eq!(ev(&mut p, "s.value"), "b");
    assert_eq!(all(&mut p), "keydown input change keyup");
}

/// Уже выбранный вариант: ввод не меняет выбор, событий нет.
#[test]
fn already_selected_fires_nothing() {
    let mut p = load(SINGLE);
    let s = ref_of(&mut p, "s");
    select(&mut p, s, &["Banana"]).expect("выбор");
    assert_eq!(ev(&mut p, "s.value"), "b");
    assert_eq!(log(&mut p), "");
}

/// Список (`size`): щелчок по варианту — выбор и доверенные `input`/`change`.
#[test]
fn list_box_click() {
    let mut p = load("<select id=s size=3><option value=a>A<option value=b>B<option value=c>C</select>");
    let s = ref_of(&mut p, "s");
    select(&mut p, s, &["c"]).expect("выбор");
    assert_eq!(ev(&mut p, "s.selectedIndex + ' ' + document.activeElement.id"), "2 s");
    assert_eq!(log(&mut p), "input@s=c change@s=c");
}

/// Без `multiple` из нескольких значений берётся первый подходящий вариант в порядке документа;
/// ненайденные остальные — не ошибка (Playwright: остаток сбрасывается после первого).
#[test]
fn single_takes_first_in_document_order() {
    let mut p = load(SINGLE);
    let s = ref_of(&mut p, "s");
    select(&mut p, s, &["zzz", "c", "Apple"]).expect("выбор");
    assert_eq!(ev(&mut p, "s.value"), "a");
}

/// `multiple`: щелчок по первому найденному сбрасывает прочие, остальные — щелчки с Control;
/// подпись `optgroup`-варианта — текст; каждое значение обязано найтись.
#[test]
fn multiple_selects_all_given() {
    for profile in [WIN, LINUX] {
        let mut p = load_on(
            profile,
            "<select id=m multiple><option value=1 selected>One</option><option value=2>Two</option>\
             <optgroup label=G><option value=3>Three</option></optgroup></select>",
        );
        let m = ref_of(&mut p, "m");
        select(&mut p, m, &["Three", "2"]).expect("выбор");
        assert_eq!(ev(&mut p, "[...m.options].filter(o => o.selected).map(o => o.value).join()"), "2,3");
        assert_eq!(log(&mut p), "input@m=2 change@m=2 input@m=2+3 change@m=2+3");
        let e = select(&mut p, m, &["1", "nope"]).expect_err("нет варианта");
        assert_eq!(e, "did not find some options");
        assert_eq!(ev(&mut p, "[...m.options].filter(o => o.selected).map(o => o.value).join()"), "2,3");
        assert_eq!(log(&mut p), "");
    }
}

/// Ошибки как у Playwright — без ввода, без изменений выбора и без событий: не `select`, нет варианта,
/// вариант выключен (сам или `optgroup`), `select` выключен (`fieldset`), не виден.
#[test]
fn errors_leave_selection_untouched() {
    let mut p = load(&format!(
        "<button id=b>B</button>{SINGLE}<select id=d><option>x</option><option disabled>y</option>\
         <optgroup label=G disabled><option>z</option></optgroup></select>\
         <fieldset disabled><select id=f><option>q</option></select></fieldset>"
    ));
    let (b, s, d, f) = (ref_of(&mut p, "b"), ref_of(&mut p, "s"), ref_of(&mut p, "d"), ref_of(&mut p, "f"));
    let err = |p: &mut Page, r: u32, v: &str| select(p, r, &[v]).expect_err("ошибка");
    assert_eq!(err(&mut p, b, "a"), "Element is not a <select> element");
    assert_eq!(err(&mut p, s, "Durian"), "did not find some options");
    assert_eq!(err(&mut p, d, "y"), "option being selected is not enabled");
    assert_eq!(err(&mut p, d, "z"), "option being selected is not enabled");
    assert_eq!(err(&mut p, f, "q"), "element is not enabled");
    ev(&mut p, "s.style.visibility = 'hidden'");
    assert_eq!(err(&mut p, s, "a"), "element is not visible");
    assert_eq!(ev(&mut p, "s.value + ' ' + d.value"), "b x");
    assert_eq!(log(&mut p), "");
}

/// Ссылка на `label` — выбор в его `control` (Playwright `retarget(…, 'follow-label')`).
#[test]
fn label_follows_to_control() {
    let mut p = load("<label id=l style=display:block>Fruit <select id=s><option value=a>A</option><option value=b>B</option></select></label>");
    let l = ref_of(&mut p, "l");
    select(&mut p, l, &["B"]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ev(&mut p, "s.value"), "b");
}

/// Обработчик `change` отправляет форму: навигация запрошена с новым значением.
#[test]
fn change_handler_navigation_is_reported() {
    let mut p = load("<form action=https://a.test/next><select id=s name=v onchange='this.form.submit()'><option>a</option><option>b</option></select></form>");
    let s = ref_of(&mut p, "s");
    select(&mut p, s, &["b"]).expect("выбор");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    p.run_until_idle(lim);
    let nav = p.take_requested_navigation().expect("запрос навигации");
    assert_eq!(nav.url.as_str(), "https://a.test/next?v=b");
}
