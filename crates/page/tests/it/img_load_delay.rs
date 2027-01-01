#![forbid(unsafe_code)]
//! `load` документа ждёт микрозадачу обновления данных `img` (Blink
//! `ImageLoader::EnqueueImageLoadingMicroTask`: `delay_until_do_update_from_element_`), а затем —
//! загрузку, поставленную в ней (`delay_until_image_notify_finished_`): в `onload` кадра без
//! скриптов изображение уже получено, `load`/`error` элемента — раньше `load` окна.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const DOC: &str = "https://a.test/dir/page.html";

/// PNG 1×1.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Ответы по URL; нет маршрута — 404. Ответ — прямо из `start`.
struct MemLoader {
    routes: HashMap<String, (&'static str, Vec<u8>)>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let (status, headers, body) = match self.routes.get(request.url.as_str()) {
            Some((ty, body)) => (200, vec![("content-type".to_string(), ty.to_string())], body.clone()),
            None => (404, vec![], Vec::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers,
            body,
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn page(body: &str) -> Page {
    let base = Url::parse(DOC).unwrap();
    let routes = [("i.png", ("image/png", PNG.to_vec()))];
    let loader = Arc::new(MemLoader {
        routes: routes.into_iter().map(|(u, r)| (base.join(u).unwrap().to_string(), r)).collect(),
    });
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(base),
        loader: Some(loader),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body><script>globalThis.log = [];</script>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join(' | ')").unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Кадр `srcdoc` с `img` без скриптов (WPT `sizes/support/sizes-iframed.sub.html`): в `onload`
/// кадра изображение получено — `complete`, `currentSrc`, собственные размеры.
#[test]
fn frame_load_waits_for_image_update() {
    let mut p = page(
        "<iframe id=f srcdoc='<img src=\"i.png\">'></iframe><script>f.onload = () => { \
         const i = f.contentDocument.images[0]; \
         log.push(`${i.complete} ${i.currentSrc} ${i.naturalWidth}`); };</script>",
    );
    assert_eq!(log(&mut p), "true https://a.test/dir/i.png 1");
}

/// Ошибка загрузки и URL `data:` тоже успевают до `load` кадра.
#[test]
fn frame_load_waits_for_error_and_data_images() {
    let data = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAYAAACddGYaAAAAEklEQVR4nGP8z8Dwn4EIwEhIAQBgEQMADV5pOgAAAABJRU5ErkJggg==";
    let mut p = page(&format!(
        "<iframe id=f srcdoc='<img src=\"missing.png\"><img src=\"{data}\"><img src=\"\">'></iframe>\
         <script>f.onload = () => log.push([...f.contentDocument.images].map(i => \
         `${{i.complete}}:${{i.naturalWidth}}:${{i.currentSrc.slice(-11)}}`).join(' '));</script>"
    ));
    assert_eq!(log(&mut p), "true:0:missing.png true:3:U5ErkJggg== true:0:");
}

/// Главный документ: `load` и `error` элементов — раньше `load` окна, в нём `complete`.
#[test]
fn window_load_after_image_events() {
    let mut p = page(
        "<script>addEventListener('load', () => log.push('window ' + [...document.images].map(i => i.complete)), \
         true);</script><img src='i.png' onload=\"log.push('img load')\"><img src='missing.png' \
         onerror=\"log.push('img error')\">",
    );
    assert_eq!(log(&mut p), "img load | img error | window true,true");
}

/// Изображение, у которого `src` сменили до микрозадачи, задерживает `load` один раз: смена
/// отменяет прежнее обновление, `load` окна — после нового.
#[test]
fn requeued_update_delays_once() {
    let mut p = page(
        "<script>const i = document.createElement('img'); i.onload = () => log.push('img load'); \
         i.onerror = () => log.push('img error'); i.src = 'missing.png'; i.src = 'i.png'; \
         addEventListener('load', () => log.push('window ' + i.complete));</script>",
    );
    assert_eq!(log(&mut p), "img load | window true");
}

/// Элемент сменил документ до микрозадачи (Blink `ElementDidMoveToNewDocument`): задержка и
/// загрузка уходят с ним — `load` прежнего документа не ждёт, нового — ждёт.
#[test]
fn moved_image_delays_new_document() {
    let mut p = page(
        "<iframe id=f srcdoc='<script>const i = document.createElement(&quot;img&quot;); i.src = &quot;i.png&quot;; \
         parent.document.body.append(i);</script>'></iframe><script>\
         f.onload = () => log.push('frame ' + f.contentDocument.images.length); \
         addEventListener('load', () => log.push('window ' + document.images[0].complete));</script>",
    );
    assert_eq!(log(&mut p), "frame 0 | window true");
}
