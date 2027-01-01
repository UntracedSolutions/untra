//! `document.currentScript`, `domain`, `defaultView` у страницы с адресом: значения по
//! спецификации HTML (страница Chrome-эталона локальная, поэтому адресные свойства
//! проверены на странице с известным URL).
#![forbid(unsafe_code)]

use std::sync::Arc;

use untra_page::{CookieStore, LoadOptions, Page, Url};

/// Реестр суффиксов для `document.domain`: только правило `*` списка общих суффиксов
/// (неизвестный домен верхнего уровня — суффикс из одной метки).
struct Registry;

impl CookieStore for Registry {
    fn cookies_for_document(&self, _: &Url) -> String {
        String::new()
    }
    fn set_from_document(&self, _: &Url, _: &str) {}
    fn registrable_domain(&self, host: &str) -> Option<String> {
        let labels: Vec<&str> = host.split('.').collect();
        (labels.len() >= 2).then(|| labels[labels.len() - 2..].join("."))
    }
}

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://www.example.test:8443/a/b?q#h").expect("URL")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

#[test]
fn current_script_is_set_only_while_a_classic_script_runs() {
    let mut p = load(
        "<!DOCTYPE html><html><head><script id=s1>var a = document.currentScript && document.currentScript.id; \
         setTimeout(() => { window.t = document.currentScript; }, 0);</script></head>\
         <body><script id=s2>var b = document.currentScript.id; var c = document.currentScript === document.getElementById('s2'); \
         var n = Object.prototype.toString.call(document.currentScript);</script>\
         </body></html>",
    );
    p.run_until_idle(Default::default());
    assert_eq!(
        p.evaluate("[a, b, c, n, t, document.currentScript].join('|')").unwrap(),
        "s1|s2|true|[object HTMLScriptElement]||"
    );
}

/// Аудит 10: после исполнения `currentScript` документа, взятого до исполнения, — прежнее
/// значение, даже если скрипт перенёс свой элемент в другой документ.
#[test]
fn current_script_is_restored_in_the_document_of_execution_start() {
    let mut p = load(
        "<!DOCTYPE html><script id=s1>window.other = document.implementation.createHTMLDocument(''); \
         other.adoptNode(document.currentScript); window.inside = String(other.currentScript);</script>",
    );
    p.run_until_idle(Default::default());
    assert_eq!(
        p.evaluate("[inside, document.currentScript, other.currentScript].join('|')").unwrap(),
        "null||"
    );
}

#[test]
fn address_properties_follow_the_document_url() {
    let mut p = load("<!DOCTYPE html><title>t</title>");
    assert_eq!(
        p.evaluate("[document.domain, document.defaultView === window, document.hidden, document.visibilityState, document.compatMode, document.contentType, document.hasFocus(), new DOMParser().parseFromString('<p>', 'text/html').hasFocus()].join('|')").unwrap(),
        "www.example.test|true|false|visible|CSS1Compat|text/html|true|false"
    );
    assert_eq!(p.evaluate("document.domain = 'www.example.test'; 'ok'").unwrap(), "ok");
    assert_eq!(
        p.evaluate("try { document.domain = 'example.invalid' } catch (e) { e.name + '|' + e.message }").unwrap(),
        "SecurityError|Failed to set the 'domain' property on 'Document': 'example.invalid' is not a suffix of 'www.example.test'."
    );
}

/// Blink `Document::setDomain` (Chrome 157): проверки по порядку и их тексты; родительский домен
/// проходит проверки, но не меняет `domain` — агентский кластер с ключом по происхождению.
#[test]
fn set_domain_checks_then_ignored_in_origin_keyed_cluster() {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://www.example.test:8443/a/b?q#h").expect("URL")),
        cookies: Some(Arc::new(Registry)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка");
    let set = |p: &mut Page, v: &str| {
        p.evaluate(&format!("try {{ document.domain = {v}; 'ok|' + document.domain }} catch (e) {{ e.name + '|' + e.message }}"))
            .unwrap()
    };
    let err = |m: &str| format!("SecurityError|Failed to set the 'domain' property on 'Document': {m}");
    assert_eq!(set(&mut p, "'EXAMPLE.test'"), "ok|www.example.test");
    assert_eq!(set(&mut p, "'WWW.Example.Test'"), "ok|www.example.test");
    assert_eq!(set(&mut p, "'test'"), err("'test' is a top-level domain."));
    assert_eq!(set(&mut p, "'xample.test'"), err("'xample.test' is not a suffix of 'www.example.test'."));
    assert_eq!(set(&mut p, "''"), err("'' is an empty domain."));
    assert_eq!(set(&mut p, "'example.test:8443'"), err("'example.test:8443' could not be parsed properly."));
    assert_eq!(
        p.evaluate("try { new DOMParser().parseFromString('<p>', 'text/html').domain = 'x' } catch (e) { e.name + '|' + e.message }")
            .unwrap(),
        err("A browsing context is required to set a domain.")
    );
}

/// Blink `SecurityOrigin::CanonicalizeHost`: у `file` значение канонизируется как хост особой
/// схемы (строчные, IPv4 канонически, пробел экранирован), не как непрозрачный хост; домена у
/// страницы нет — значение не суффикс пустого.
#[test]
fn set_domain_canonicalizes_special_host_for_file() {
    let url = "file:///tmp/a.html";
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL")),
        cookies: Some(Arc::new(Registry)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><title>t</title>", opts).expect("загрузка");
    let set = |p: &mut Page, v: &str| {
        p.evaluate(&format!("try {{ document.domain = {v}; 'ok|' + document.domain }} catch (e) {{ e.message }}"))
            .unwrap()
    };
    let err = |m: &str| format!("Failed to set the 'domain' property on 'Document': {m}");
    assert_eq!(p.evaluate("document.domain").unwrap(), "");
    assert_eq!(set(&mut p, "'A b'"), err("'a%20b' is not a suffix of ''."));
    assert_eq!(set(&mut p, "'0x7F.1'"), err("'127.0.0.1' is not a suffix of ''."));
    assert_eq!(set(&mut p, "'a<b'"), err("'a<b' could not be parsed properly."));
}
