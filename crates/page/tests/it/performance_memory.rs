//! `performance.memory` (Blink 157 `core/timing/memory_info.cc`, `WindowPerformance::memory`,
//! `content/browser/process_lock.cc`). Ожидания — по исходнику, съёмкой не сверены; предел записан
//! в текст профиля и прочитан страницей.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

/// Предел кучи машины с памятью от 12 ГиБ (`derive::js_heap_size_limit`) и его ступень.
const LIMIT: &str = "4395630592";
const LIMIT_BUCKET: &str = "3760000000";
/// Предел не по умолчанию: он бывает при `deviceMemory` 8.
const SMALL: &str = "2197815296";

/// Профиль с пределом `limit` (`None` — поля нет).
fn profile(limit: Option<&str>) -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json");
    let (memory, field) = ("\"device_memory\": 32,", format!("\"js_heap_size_limit\": {LIMIT},"));
    assert!(text.contains(memory) && text.contains(&field));
    let text = match limit {
        Some(LIMIT) => text.to_owned(),
        Some(l) => text.replace(memory, "\"device_memory\": 8,").replace(&field, &format!("\"js_heap_size_limit\": {l},")),
        None => text.replace(&field, ""),
    };
    untra_profile::load(&text).expect("профиль")
}

fn page(url: &str, limit: Option<&str>, html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: Some(Arc::new(profile(limit))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn limit_comes_from_the_profile() {
    for limit in [SMALL, LIMIT] {
        let mut p = page("https://a.test/", Some(limit), "<!DOCTYPE html>");
        assert_eq!(ev(&mut p, "String(performance.memory.jsHeapSizeLimit)"), limit);
    }
}

/// Предела в профиле нет — члены не выдуманы.
#[test]
fn absent_limit_is_not_invented() {
    let mut p = page("https://a.test/", None, "<!DOCTYPE html>");
    assert_eq!(ev(&mut p, "['memory' in performance, performance.memory].map(String).join()"), "true,undefined");
}

/// Новый объект на чтение; интерфейс без объекта в окне (`[LegacyNoInterfaceObject]`).
#[test]
fn shape() {
    let mut p = page("https://a.test/", Some(LIMIT), "<!DOCTYPE html>");
    let src = "(() => { const m = performance.memory; \
        return [m !== performance.memory, String(m), typeof MemoryInfo, Object.keys(Object.getPrototypeOf(m)).sort()].join(); })()";
    assert_eq!(ev(&mut p, src), "true,[object MemoryInfo],undefined,jsHeapSizeLimit,totalJSHeapSize,usedJSHeapSize");
}

/// Точные значения процесса с сайтом обновляются не чаще раза в 50 мс (`kFiftyMs`).
#[test]
fn precise_values_refresh_every_50_ms() {
    let mut p = page("https://a.test/", Some(LIMIT), "<!DOCTYPE html>");
    let src = "(async () => { const v = () => { const m = performance.memory; return [m.totalJSHeapSize, m.usedJSHeapSize]; }; \
        const wait = ms => new Promise(r => setTimeout(r, ms)); \
        await wait(60); \
        const a = v(); globalThis.keep = Array.from({ length: 1e5 }, (_, i) => ({ i })); \
        const b = v(); await wait(30); const c = v(); await wait(30); const d = v(); \
        return [a[1] > 0, a[1] <= a[0], a.join() === b.join(), a.join() === c.join(), d[1] - a[1] > 1e5].join(); })()";
    assert_eq!(ev(&mut p, src), "true,true,true,true,true");
}

/// У сайта без хоста процесс не привязан: ступени `QuantizeMemorySize`, обновление раз в 20 минут.
#[test]
fn documents_without_a_site_get_buckets() {
    for url in ["file:///tmp/page.html", "data:text/html,x", "about:blank"] {
        let mut p = page(url, Some(LIMIT), "<!DOCTYPE html>");
        let src = "(async () => { const v = () => { const m = performance.memory; return [m.totalJSHeapSize, m.usedJSHeapSize, m.jsHeapSizeLimit]; }; \
            const a = v(); globalThis.keep = Array.from({ length: 1e6 }, (_, i) => ({ i })); \
            await new Promise(r => setTimeout(r, 1000)); const b = v(); \
            await new Promise(r => setTimeout(r, 20 * 60 * 1000)); const c = v(); \
            return [a[2], a.every(x => x % 1e5 === 0), a.join() === b.join(), c[1] > a[1]].join(); })()";
        // 20 минут ожидания — по часам цикла.
        let got = p.evaluate_with(src, RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(3600) });
        assert_eq!(got.as_deref(), Ok(format!("{LIMIT_BUCKET},true,true,true").as_str()), "{url}");
    }
}

/// Кадр без своего хоста живёт в процессе страницы с сайтом.
#[test]
fn frames_without_a_host_follow_the_page() {
    let html = "<!DOCTYPE html><script>onmessage = e => globalThis.got = e.data</script><iframe id=blank></iframe>\
        <iframe src=\"data:text/html,<script>parent.postMessage(String(performance.memory.jsHeapSizeLimit), '*')</script>\"></iframe>";
    let mut p = page("https://a.test/", Some(LIMIT), html);
    assert_eq!(ev(&mut p, "String(blank.contentWindow.performance.memory.jsHeapSizeLimit)"), LIMIT);
    assert_eq!(ev(&mut p, "String(globalThis.got)"), LIMIT);
}
