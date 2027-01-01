//! Объекты окна (панели, `history`, `performance`, `crypto`, `visualViewport`) при
//! сборке мусора: пустая страница их не создаёт; удержанные страницей — те же
//! объекты после сборок; состояние истории и `detail` записей переживают сборку.
//! Идёт под `serial()`: счётчик живых объектов общий на процесс.
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const NAMES: [&str; 8] = [
    "BarProp",
    "History",
    "Performance",
    "PerformanceEntry",
    "PerformanceTiming",
    "PerformanceNavigation",
    "Crypto",
    "VisualViewport",
];

#[test]
fn window_objects_survive_gc() {
    let _serial = crate::serial();
    let mut page = load();
    page.run_until_idle(RunLimits {
        max_tasks: 100,
        max_time: Duration::from_secs(5),
    });
    page.collect_garbage_precise();
    for n in NAMES {
        assert_eq!(live_of(n).0, 0, "пустая страница не создаёт {n}");
    }
    ev(
        &mut page,
        "history.pushState({deep: [1, {x: 'y'}]}, '', '#s');
         performance.mark('m', {detail: {d: 1}});
         globalThis.keep = [toolbar, history, performance, crypto, visualViewport, history.state, performance.getEntriesByName('m')[0].detail];
         0",
    );
    page.collect_garbage_precise();
    page.collect_garbage_precise();
    assert_eq!(
        ev(
            &mut page,
            "[keep[0] === toolbar, keep[1] === history, keep[2] === performance, keep[3] === crypto,
              keep[4] === visualViewport, keep[5] === history.state, history.state.deep[1].x,
              keep[6] === performance.getEntriesByName('m')[0].detail, keep[6].d].join()"
        ),
        "true,true,true,true,true,true,y,true,1"
    );
    assert_eq!(live_of("BarProp").0, 1, "только запрошенная панель");
    // Отметка и записи навигации и видимости (обе в буфере с создания `performance`, Blink `WindowPerformance`).
    assert_eq!(live_of("PerformanceEntry").0, 3);
    // `timing` и `navigation` — первым обращением (Blink `WindowPerformance::timing`/`navigation`).
    assert_eq!(live_of("PerformanceTiming").0 + live_of("PerformanceNavigation").0, 0);
    // Снятые записи собираются; записи навигации и видимости остаются.
    ev(&mut page, "performance.clearMarks(); keep.length = 0; 0");
    page.collect_garbage_precise();
    page.collect_garbage_precise();
    assert_eq!(live_of("PerformanceEntry").0, 2);
    // Переход по истории под сборками: состояние записи живо.
    ev(&mut page, "history.back(); 0");
    page.run_until_idle(RunLimits {
        max_tasks: 100,
        max_time: Duration::from_secs(5),
    });
    page.collect_garbage_precise();
    ev(&mut page, "history.forward(); 0");
    page.run_until_idle(RunLimits {
        max_tasks: 100,
        max_time: Duration::from_secs(5),
    });
    page.collect_garbage_precise();
    assert_eq!(ev(&mut page, "[location.hash, history.state.deep[1].x].join()"), "#s,y");
    drop(page);
}

/// Объекты с редким состоянием окна: заводятся первой записью, чтение и обход их не создают.
const LAZY: [&str; 4] = ["WindowActivity", "WindowBars", "MutationQueue", "WindowExtras"];

/// Байт окна в куче cppgc с заголовком. Больше — новое поле `Window`, которое пустой странице не
/// нужно: ему место в объекте, создаваемом первым обращением (ворота `empty cppgc`).
const WINDOW_BYTES: usize = 264;

#[test]
fn empty_page_window_stays_small() {
    let _serial = crate::serial();
    let mut page = load();
    page.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    page.collect_garbage_precise();
    let (count, bytes) = live_of("Window");
    assert_eq!(count, 1);
    assert!(bytes <= WINDOW_BYTES, "Window вырос: {bytes} Б при пределе {WINDOW_BYTES}");
    for n in LAZY {
        assert_eq!(live_of(n).0, 0, "пустая страница не создаёт {n}");
    }
    // Чтение `status`, правка дерева без наблюдателей и уничтожение контекста кадра — тоже.
    let read = "const f = document.createElement('iframe'); document.body.append(f); globalThis.kept = f.contentWindow;
        kept.document.body.append('x'); f.remove(); [status, kept.closed].join()";
    assert_eq!(ev(&mut page, read), ",true");
    page.collect_garbage_precise();
    assert_eq!(live_of("Window").0, 2, "окно снятого кадра удержано страницей");
    for n in LAZY {
        assert_eq!(live_of(n).0, 0, "чтение и закрытие окна не создают {n}");
    }
    assert_eq!(ev(&mut page, "status = 's'; [status, statusbar === statusbar, statusbar === toolbar].join()"), "s,true,false");
    page.collect_garbage_precise();
    assert_eq!(ev(&mut page, "status"), "s");
    assert_eq!(LAZY.map(|n| live_of(n).0), [0, 1, 0, 0]);
}

/// Сеть без ответов: соединения остаются открываемыми.
#[derive(Default)]
struct Silent(Mutex<Vec<untra_page::Reply>>);

impl untra_page::ResourceLoader for Silent {
    fn start(&self, _: untra_page::Request, reply: untra_page::Reply) {
        self.0.lock().unwrap().push(reply);
    }
    fn websocket(&self, _: untra_dom::WebSocketRequest, _: untra_dom::WebSocketEvents) -> untra_dom::WebSocketCommands {
        Box::new(|_| {})
    }
}

/// Живы ли `Worker`, `EventSource`, `WebSocket`, `PermissionStatus` из `refs` после сборок.
fn held(p: &mut Page) -> String {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
    p.collect_garbage_precise();
    p.collect_garbage_precise();
    ev(p, "refs.map(r => !!r.deref()).join()")
}

/// Объекты с работой переживают сборку без ссылок страницы, закрытые собираются. Списки окна
/// (`WindowActivity`) проверяет только пара `WebSocket` и `PermissionStatus`: у них других держателей
/// здесь нет. `Worker` держит ещё корень канала от потока, `EventSource` — корень ответа сети.
#[test]
fn active_objects_survive_gc() {
    let _serial = crate::serial();
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    let net = Arc::new(Silent::default());
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        loader: Some(net.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    ev(
        &mut p,
        "globalThis.refs = [];
         (() => {
             const url = URL.createObjectURL(new Blob(['onmessage = () => {}'], {type: 'text/javascript'}));
             refs.push(new WeakRef(new Worker(url)), new WeakRef(new EventSource('/es')), new WeakRef(new WebSocket('wss://a.test/')));
             navigator.permissions.query({name: 'geolocation'}).then(s => { refs.push(new WeakRef(s)); });
         })(); 0",
    );
    let t = Instant::now();
    while ev(&mut p, "refs.length") != "4" {
        assert!(t.elapsed() < Duration::from_secs(10), "нет PermissionStatus: {:?}", p.errors().messages);
        p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(50) });
    }
    assert_eq!(held(&mut p), "true,true,true,true", "Worker, EventSource, WebSocket, PermissionStatus");
    assert_eq!(live_of("WindowActivity").0, 1, "один объект на все списки");
    ev(&mut p, "refs[0].deref().terminate(); refs[1].deref().close(); refs[2].deref().close(); 0");
    // Обработчик ответа держит `EventSource` корнем: отменённый запрос загрузчик отпускает.
    let replies = std::mem::take(&mut *net.0.lock().unwrap());
    drop(replies);
    let t = Instant::now();
    loop {
        let now = held(&mut p);
        if now == "false,false,false,true" {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "закрытые объекты не собраны: {now}");
    }
}
