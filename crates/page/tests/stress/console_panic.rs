//! Паника в конструкторе страницы после установки приёмника консоли (загрузчик падает на
//! внешнем скрипте разбора): приёмник держит кадры страницы и снимается, пока изолят жив, —
//! процесс цел, изолят освобождён (соединитель `WebSocket` потока с журналом консоли снят),
//! следующая страница потока пишет журнал. Тесты бинарника — по одному (`crate::serial`):
//! сборка мусора под нагрузкой (`stress_gc`) на весь процесс.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_js::testing::leaked_runtimes;
use untra_page::{InitOptions, LoadOptions, Page, Reply, Request, ResourceLoader, Url};

struct Boom;

impl ResourceLoader for Boom {
    fn start(&self, _: Request, _: Reply) {
        panic!("загрузчик теста");
    }
}

#[test]
fn console_sink_released_on_constructor_panic() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    let opts = LoadOptions {
        loader: Some(Arc::new(Boom)),
        url: Some(Url::parse("https://example.test/").expect("URL")),
        ..LoadOptions::DEFAULT
    };
    let html = b"<!DOCTYPE html><iframe></iframe><script>console.log('a', {})</script><script src=/a.js></script>";
    let base = leaked_runtimes();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Page::load_with(html, opts)));
    assert!(r.is_err(), "паника загрузчика выходит из конструктора");
    assert_eq!(leaked_runtimes(), base, "корни журнала консоли не пережили изолят");
    let mut p = Page::load_with(b"<!DOCTYPE html><script>console.log('b')</script>", LoadOptions::DEFAULT)
        .expect("загрузка");
    p.collect_garbage_precise();
    let log = p.console_log();
    assert_eq!(log.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["b"]);
}
