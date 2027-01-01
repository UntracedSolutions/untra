//! `form[i]`, `form.имя`, прошлые имена, `select.add`/`remove`/`namedItem`, `fieldset.elements`,
//! `progress`, `title.text`, `style.disabled`, копия `textarea`: ожидания (`*.txt`) — вывод Chrome for
//! Testing 157 Linux на тех же страницах (`*.html`).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

fn check(html: &str, want: &str) {
    let mut p = Page::load_with(html.as_bytes(), LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).expect("загрузка");
    let got = p.evaluate("R.join('\\n')").expect("итоги страницы");
    let want = want.trim_end();
    let bad: Vec<String> = got
        .lines()
        .zip(want.lines())
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.lines().count() == want.lines().count(), "расхождения:\n{}", bad.join("\n"));
}

#[test]
fn form_named_properties_match_chrome() {
    check(include_str!("form_named.html"), include_str!("form_named.txt"));
}

#[test]
fn form_past_names_match_chrome() {
    check(include_str!("form_past_names.html"), include_str!("form_past_names.txt"));
}

/// Поле, перенесённое разборщиком, теряет прошлое имя; несколько `img` без полей в `form.elements`.
#[test]
fn form_parser_moves_match_chrome() {
    check(include_str!("form_parser_moves.html"), include_str!("form_parser_moves.txt"));
}

#[test]
fn form_control_members_match_chrome() {
    check(include_str!("form_controls.html"), include_str!("form_controls.txt"));
}

/// Запись, определение и строгое удаление свойства без сеттера: Blink бросает свой текст, а вне строгого
/// режима считает запись перехваченной (`true`) и имени не читает.
#[test]
fn form_setters_match_chrome() {
    check(include_str!("form_setters.html"), include_str!("form_setters.txt"));
}

/// Поля с именами `action`, `submit`, `method`, `id`, `elements`: отправка, сброс, проверка и
/// владелец формы в движке идут мимо свойств страницы.
#[test]
fn shadowed_members_do_not_break_the_engine() {
    let html = b"<!DOCTYPE html><body><form id=f action=/go method=post>\
        <input name=action value=1><input name=submit><input name=method><input name=id required>\
        <input name=elements><input name=length><input name=reset><button id=b></button></form>";
    let mut p = Page::load_with(html, LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).expect("загрузка");
    let got = p
        .evaluate(
            "(() => {
const f = document.getElementById('f'), b = document.getElementById('b'), log = [];
const own = HTMLFormElement.prototype;
f.addEventListener('submit', e => { e.preventDefault(); log.push('submit ' + (e.submitter === b)); });
f.addEventListener('invalid', e => log.push('invalid ' + e.target.name), true);
f.addEventListener('reset', () => log.push('reset'));
b.click();
f.id.value = 'x'; f.action.value = '2';
b.click();
own.requestSubmit.call(f);
log.push([...new FormData(f)].map(p => p.join('=')).join('&'));
log.push(f.matches('#f[action=\"/go\"]'), document.querySelector('form#f') === f, b.form === f);
log.push(Object.getOwnPropertyDescriptor(own, 'method').get.call(f), f.getAttribute('action'));
own.reset.call(f);
log.push(f.action.value + '|' + f.id.value);
return log.join(', ');
})()",
        )
        .expect("сценарий");
    assert_eq!(
        got,
        "invalid id, submit true, submit false, action=2&submit=&method=&id=x&elements=&length=&reset=, \
         true, true, true, post, /go, reset, 1|"
    );
}

/// Поле `name=id` закрывает `form.id` и в обработчике `onclick` формы (корзины Shopify пишут
/// `this.id.disabled`); съёмка Chrome 157.
#[test]
fn id_field_shadows_form_id() {
    check(
        "<!DOCTYPE html><body><form id=product action=/cart/add onclick=\"R.push([this.id === this.querySelector('[type=hidden]'), \
         this.id.disabled, (this.id.disabled = true, this.querySelector('[type=hidden]').disabled), this.id.value, \
         this.getAttribute('id'), id === this.id].map(String).join('|'))\"><input type=hidden name=id value=42>\
         <button type=button id=b>x</button></form><script>var R=[];b.click();R.push([product.id.disabled, \
         document.getElementById('product') === product, document.forms.product === product, \
         [...new FormData(product)].length].join('|'))</script>",
        "true|false|true|42|product|true\ntrue|true|true|0",
    );
}
