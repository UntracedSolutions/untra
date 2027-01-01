#![forbid(unsafe_code)]
//! Раскладка `details`: без `open` боксы даёт только первый `summary` (Blink
//! `html_details_element.cc:77-100`, слот содержимого с `content-visibility: hidden`). Ожидания —
//! отношения, выводимые из Blink; профиль linux-x64.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const HTML: &str = "<!DOCTYPE html><style>body { margin: 0; font: 14px sans-serif } p { margin: 16px 0 }</style><body>\
    <details id=c><summary id=cs>Closed</summary><p id=cp>Hidden <a id=hl href='#x'>link</a></p>text</details>\
    <details id=o open><summary id=os>Open</summary><p id=op>Shown</p></details>\
    <details id=t><summary>Tall</summary><div style='height: 5000px'></div></details>";

fn load() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn num(p: &mut Page, src: &str) -> f64 {
    p.evaluate(src).expect("значение").parse().expect("число")
}

/// Закрытый: высота `details` = высота `summary`; у `p` в слоте с `content-visibility: hidden`
/// настоящий бокс (Chrome: `getBoundingClientRect` принудительно раскладывает заблокированное
/// поддерево; на 21-typography `p` закрытого `details` — [8 704.67 929 19], ниже `summary` на поле 16).
/// Содержимое слота в `scrollHeight` документа не входит.
#[test]
fn closed_details_content_has_box_but_no_height() {
    let mut p = load();
    assert_eq!(num(&mut p, "c.offsetHeight"), num(&mut p, "cs.offsetHeight"));
    assert!(num(&mut p, "cp.offsetHeight") > 0.0);
    assert_eq!(num(&mut p, "cp.getClientRects().length"), 1.0);
    assert_eq!(
        num(&mut p, "cp.getBoundingClientRect().top - cs.getBoundingClientRect().bottom"),
        16.0
    );
    // Блок высотой 5000 px в закрытом слоте: прокручиваемой области не добавляет.
    assert_eq!(
        num(&mut p, "document.documentElement.scrollHeight"),
        num(&mut p, "document.documentElement.clientHeight"),
    );
}

/// Открытый: `p` разложен, `details` выше `summary` на высоту `p` с полями.
#[test]
fn open_details_lays_out_content() {
    let mut p = load();
    assert!(num(&mut p, "op.offsetHeight") > 0.0);
    assert!(num(&mut p, "o.offsetHeight") > num(&mut p, "os.offsetHeight") + num(&mut p, "op.offsetHeight"));
}

/// Изменение `open` из скрипта сразу меняет раскладку.
#[test]
fn toggling_open_relayouts() {
    let mut p = load();
    let closed = num(&mut p, "c.offsetHeight");
    assert!(num(&mut p, "(c.open = true, c.offsetHeight)") > closed);
    assert_eq!(num(&mut p, "(c.removeAttribute('open'), c.offsetHeight)"), closed);
    // Закрытие открытого: высота сворачивается до `summary`, бокс `p` остаётся.
    assert_eq!(num(&mut p, "(o.removeAttribute('open'), o.offsetHeight)"), num(&mut p, "os.offsetHeight"));
    assert!(num(&mut p, "op.offsetHeight") > 0.0);
}

/// Заблокированное поддерево (`content-visibility: hidden`) в проверку попадания не входит
/// (Blink `DisplayLockContext`): в точке скрытого `p` и скрытой ссылки — следующий за `details`
/// элемент, а не содержимое слота.
#[test]
fn closed_details_content_is_not_hit() {
    let mut p = load();
    for target in ["cp", "hl"] {
        let src = format!(
            "(() => {{ const r = {target}.getBoundingClientRect(); \
             const e = document.elementFromPoint(r.left + 2, r.top + r.height / 2); \
             return e && c.contains(e) && e !== cs && !cs.contains(e) ? 1 : 0; }})()"
        );
        assert_eq!(num(&mut p, &src), 0.0, "{target}");
    }
    assert_eq!(num(&mut p, "cp.getBoundingClientRect().height > 0 ? 1 : 0"), 1.0);
}
