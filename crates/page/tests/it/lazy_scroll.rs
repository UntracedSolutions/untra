#![forbid(unsafe_code)]
//! `loading=lazy` после прокрутки окна и контейнера: изображения, которые прокрутка приблизила к
//! области просмотра на поле запаса (`4g` профиля: 1250 px сверху и снизу, Blink
//! `LazyLoadMediaObserver::StartMonitoringNearViewport`, `settings.json5`), запрашиваются, прочие —
//! нет.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

#[derive(Default)]
struct Log(Mutex<Vec<String>>);

impl ResourceLoader for Log {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().unwrap().push(request.url.path().to_string());
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: vec![],
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }));
    }
}

fn load(body: &str) -> (Page, Arc<Log>) {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    // Кадры идут только с частотой экрана (ADR 042).
    profile.screen.refresh_rate = Some(60.0);
    let log = Arc::new(Log::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(log.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head></head><body style='margin:0'>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, log)
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn images(log: &Log) -> Vec<String> {
    let mut v = log.0.lock().unwrap().clone();
    v.retain(|p| p.ends_with(".png"));
    v
}

/// Окно высотой H (профиль): до прокрутки — только картинка у верха (граница H+1250); после
/// `scrollTo(0, 3000)` — пересекающие [3000−1250, 3000+H+1250], остальные — нет.
#[test]
fn window_scroll_loads_lazy_images() {
    let (mut p, log) = load(
        "<div style='height:6000px;position:relative'>\
         <img src=/a0.png loading=lazy style='position:absolute;top:0;height:100px'>\
         <img src=/a1.png loading=lazy style='position:absolute;top:2500px;height:100px'>\
         <img src=/a2.png loading=lazy style='position:absolute;top:4400px;height:100px'>\
         <img src=/a3.png loading=lazy style='position:absolute;top:5200px;height:100px'>\
         <img src=/a4.png loading=lazy style='position:absolute;top:1000px;height:100px'></div>",
    );
    let h = p.evaluate("innerHeight").unwrap().parse::<u32>().unwrap();
    assert!(3000 + h + 1250 > 4500 && 3000 + h + 1250 < 5200, "высота окна {h} не подходит раскладке теста");
    assert!(h + 1250 > 1100 && h + 1250 < 2500);
    let mut first = images(&log);
    first.sort();
    assert_eq!(first, ["/a0.png", "/a4.png"]);
    p.evaluate("window.scrollTo(0, 3000); 1").unwrap();
    idle(&mut p);
    let mut got = images(&log);
    got.sort();
    assert_eq!(got, ["/a0.png", "/a1.png", "/a2.png", "/a4.png"]);
}

/// Контейнер `overflow:auto`: поле запаса действует и на корень-контейнер прокрутки.
#[test]
fn container_scroll_loads_lazy_images() {
    let (mut p, log) = load(
        "<div id=c style='height:300px;overflow:auto'><div style='height:6000px;position:relative'>\
         <img src=/b1.png loading=lazy style='position:absolute;top:1000px;height:100px'>\
         <img src=/b2.png loading=lazy style='position:absolute;top:2400px;height:100px'>\
         <img src=/b3.png loading=lazy style='position:absolute;top:5000px;height:100px'></div></div>",
    );
    // Окно контейнера [0, 300] + поле 1250.
    assert_eq!(images(&log), ["/b1.png"]);
    p.evaluate("c.scrollTop = 2000; 1").unwrap();
    idle(&mut p);
    let mut got = images(&log);
    got.sort();
    assert_eq!(got, ["/b1.png", "/b2.png"]);
}

/// Верхняя граница области [Y−1250, Y+H+1250]: после прокрутки далеко вниз и обратно вверх на Y
/// из ещё не загруженных грузится только та, что ниже границы Y−1250.
#[test]
fn upper_edge_of_margin() {
    let (mut p, log) = load(
        "<div style='height:12000px;position:relative'>\
         <img src=/c0.png loading=lazy style='position:absolute;top:0;height:100px'>\
         <img src=/c1.png loading=lazy style='position:absolute;top:3000px;height:100px'>\
         <img src=/c2.png loading=lazy style='position:absolute;top:5000px;height:100px'>\
         <img src=/c3.png loading=lazy style='position:absolute;top:9000px;height:100px'>\
         <img src=/c4.png loading=lazy style='position:absolute;top:11500px;height:100px'></div>",
    );
    let h = p.evaluate("innerHeight").unwrap().parse::<u32>().unwrap();
    // Первая прокрутка: [7750, 9000+H+1250] берёт c3, но не c4; граница Y−1250 = 4000 второй
    // прокрутки (Y = 5250) лежит между c1 (до 3100) и c2 (5000), низ 5250+H+1250 — выше c3.
    assert!(h + 1250 > 100 && h + 1250 < 3000 && 9000 + h + 1250 < 11500 && 5250 + h + 1250 < 9000);
    assert_eq!(images(&log), ["/c0.png"]);
    p.evaluate("window.scrollTo(0, 9000); 1").unwrap();
    idle(&mut p);
    let mut got = images(&log);
    got.sort();
    assert_eq!(got, ["/c0.png", "/c3.png"]);
    p.evaluate("window.scrollTo(0, 5250); 1").unwrap();
    idle(&mut p);
    let mut got = images(&log);
    got.sort();
    assert_eq!(got, ["/c0.png", "/c2.png", "/c3.png"]);
}
