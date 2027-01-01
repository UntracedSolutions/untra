//! Цель `:target` (HTML «indicated part», Blink `Document::SetCSSTarget`): после
//! `DOMContentLoaded` по фрагменту URL; смена — переход по фрагменту (`location.hash`) и обход
//! истории (`history.back`); `pushState`/`replaceState` цель не меняют.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str, url: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const BODY: &str = "<!DOCTYPE html><p id=a>a</p><p id=b>b</p><a name=n>n</a>
<script>
  globalThis.t = () => { const e = document.querySelector(':target'); return e ? (e.id || e.name) : 'null'; };
  globalThis.r = [];
  r.push('script:' + t());
  document.addEventListener('DOMContentLoaded', () => r.push('dcl:' + t()));
  addEventListener('load', () => r.push('load:' + t()));
  addEventListener('hashchange', () => r.push('hc:' + t()));
</script>";

#[test]
fn target_after_dom_content_loaded() {
    let mut p = load(BODY, "https://a.test/#b");
    idle(&mut p);
    assert_eq!(ev(&mut p, "r.join(' ')"), "script:null dcl:null load:b");
    assert_eq!(ev(&mut p, "[b.matches(':target'), a.matches(':target')].join()"), "true,false");
}

#[test]
fn hash_and_history_change_target() {
    let mut p = load(BODY, "https://a.test/");
    idle(&mut p);
    assert_eq!(ev(&mut p, "t()"), "null");
    // Переход по фрагменту — цель сразу.
    assert_eq!(ev(&mut p, "location.hash = 'a'; t()"), "a");
    assert_eq!(ev(&mut p, "location.hash = 'n'; t()"), "n");
    idle(&mut p);
    // Обход истории: цель — по фрагменту восстановленной записи, к `hashchange` уже новая.
    ev(&mut p, "r.length = 0; history.back(); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "t() + '|' + r.join(' ')"), "a|hc:a");
    ev(&mut p, "history.back(); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "t() + '|' + location.hash"), "null|");
    // Фрагмент без элемента — цели нет.
    assert_eq!(ev(&mut p, "location.hash = 'zz'; t()"), "null");
}

#[test]
fn push_and_replace_state_keep_target() {
    let mut p = load(BODY, "https://a.test/#a");
    idle(&mut p);
    assert_eq!(ev(&mut p, "t()"), "a");
    assert_eq!(ev(&mut p, "history.pushState(null, '', '#b'); location.hash + ':' + t()"), "#b:a");
    assert_eq!(ev(&mut p, "history.replaceState(null, '', '#n'); location.hash + ':' + t()"), "#n:a");
    idle(&mut p);
    assert_eq!(ev(&mut p, "t()"), "a");
    // Возврат к записи `#a` (с `#n` после замены): цель снова по фрагменту.
    ev(&mut p, "history.back(); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "location.hash + ':' + t()"), "#a:a");
}
