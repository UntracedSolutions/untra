#![forbid(unsafe_code)]
//! Запросы браузерной части на `load` главного кадра уходят сразу, не задачей в общей очереди
//! (Blink `ProgressTracker::ProgressCompleted` → `UpdateFaviconURL`, браузер грузит вне очереди страницы).

use std::sync::{Arc, Mutex};
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, Url};

struct Mem(Mutex<Vec<Request>>);

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.clone());
        reply.send(Ok(Response {
            status: 200,
            headers: vec![],
            body: Vec::new(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
            nav: None,
        }));
    }
}

#[test]
fn requests_leave_at_load_without_running_tasks() {
    let loader = Arc::new(Mem(Mutex::new(Vec::new())));
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = r#"<!DOCTYPE html><html><head>
<link rel=icon href=/f.ico>
<link rel=manifest href=/m.json>
<link rel=search type=application/opensearchdescription+xml href=/os.xml>
</head><body></body></html>"#;
    // Ни одной задачи очереди не выполнено: запросы уже ушли.
    let page = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let paths: Vec<String> = loader.0.lock().unwrap().iter().map(|r| r.url.path().to_string()).collect();
    for want in ["/f.ico", "/m.json", "/os.xml"] {
        assert!(paths.iter().any(|p| p == want), "{want} не запрошен сразу: {paths:?}");
    }
    drop(page);
}
