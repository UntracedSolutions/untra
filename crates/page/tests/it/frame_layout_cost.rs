#![forbid(unsafe_code)]
//! Цена вложенных кадров для главной страницы: фиксация документа кадра раскладку родителя не
//! запускает (Blink `LocalFrame::CreateView` → `HTMLFrameOwnerElement::SetEmbeddedContentView`
//! берёт готовый размер вида). Счётчик — `untra_dom::layout_count_for_testing`, не время.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_dom::layout_count_for_testing as layouts;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

struct MemLoader(HashMap<String, String>);

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let body = self.0.get(request.url.as_str()).cloned();
        reply.send(Ok(Response {
            nav: None,
            status: if body.is_some() { 200 } else { 404 },
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.unwrap_or_default().into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn load(html: &str, routes: &[(&str, &str)], frames: bool) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("профиль");
    profile.screen.refresh_rate = frames.then_some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(MemLoader(routes.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(20) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Главная с `@container`, `n` элементами и четырьмя кадрами внутри контейнера размера.
fn model(n: usize, container: bool) -> String {
    let kind = if container { "container-type: inline-size" } else { "" };
    format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} #w {{ {kind} }} .i {{ width: 10px }} \
         @container (min-width: 500px) {{ .i {{ width: 20px }} iframe {{ width: 320px; height: 50px }} }}</style>\
         <div id=w>{}<iframe></iframe><iframe></iframe><iframe></iframe><iframe></iframe></div>",
        "<div class=i>x</div>".repeat(n)
    )
}

const PLAIN: &str = "<!DOCTYPE html><p>кадр</p>";
const STYLED: &str = "<!DOCTYPE html><style>@media (max-width: 400px) { p { order: 1 } }</style><p>кадр</p>";
const SCRIPT: &str = "<!DOCTYPE html><p>кадр</p><script>document.body.append('x')</script>";

/// Четыре кадра фиксируют документ `url` в одной пачке задач; `dirty` — `load` каждого кадра меняет
/// стиль главной, и следующая фиксация застаёт её неразложенной. Число раскладок всех документов и
/// ещё одно — сколько их добавит чтение главной после пачки.
fn batch(container: bool, body: &str, host: &str, frames: bool, dirty: bool) -> (u64, u64) {
    let mut p = load(&model(200, container), &[(host, body)], frames);
    ev(&mut p, "w.offsetWidth");
    let before = layouts();
    ev(
        &mut p,
        &format!(
            "var h = 30, dirty = () => {{ if ({dirty}) w.firstChild.style.height = ++h + 'px' }}; dirty();
             document.querySelectorAll('iframe').forEach(f => {{ f.onload = dirty; f.src = '{host}' }}); 0"
        ),
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "h"), if dirty { "35" } else { "30" }, "все четыре кадра загрузились");
    let batch = layouts();
    ev(&mut p, "w.offsetWidth");
    (batch - before, layouts() - batch)
}

const SAME: &str = "https://a.test/f";
const CROSS: &str = "https://b.other/f";

/// Грязная главная стоит столько же раскладок, сколько чистая: фиксация её не раскладывает.
/// Исключение — кадр того же процесса внутри контейнера размера: конец разбора каждого из четырёх
/// обновляет его стили, и `ParentLayoutUpgrade` раскладывает главную. Chrome 157 (trace
/// `devtools.timeline`, эта же модель): 9 раскладок главной против 5 без контейнера, лишние — из
/// `Document::FinishedParsing`; кадр другого сайта прибавки не даёт. Разница грязной и чистой главной
/// у Chrome — 5 с контейнером и 1 без него, здесь — 4 и 0: постоянная 1 — кадр отрисовки главной,
/// совпадает прибавка от контейнера (4).
#[test]
fn commit_does_not_lay_out_parent() {
    for frames in [true, false] {
        for body in [PLAIN, SCRIPT] {
            for (container, host) in [(false, SAME), (false, CROSS), (true, SAME), (true, CROSS)] {
                let (dirty, clean) = (batch(container, body, host, frames, true), batch(container, body, host, frames, false));
                let what = format!("кадры {frames}, контейнер {container}, {host}, {body}");
                if container && host == SAME {
                    // Без кадров отрисовки последнюю правку главной раскладывает только чтение.
                    assert_eq!(dirty.0 + dirty.1, clean.0 + clean.1 + 4, "{what}");
                } else {
                    assert_eq!(dirty.0, clean.0, "{what}");
                }
            }
        }
    }
}

/// Таблицы кадра зависят от размера окна (Blink `ParentLayoutUpgrade`): раскладку родителя до
/// стилей ждёт только кадр в его процессе.
#[test]
fn viewport_media_lays_out_same_process_parent_only() {
    assert_eq!(batch(true, STYLED, CROSS, true, true).0, batch(true, STYLED, CROSS, true, false).0);
    assert!(batch(true, STYLED, SAME, true, true).0 > batch(true, STYLED, SAME, true, false).0);
}

/// Зависимость таблиц кадра от размера окна запоминается по набору таблиц: правки дерева и состояния
/// пользователя их заново не обходят, новая таблица — обходит один раз.
#[test]
fn frame_sheets_are_scanned_once_per_set() {
    let frame = "<!DOCTYPE html><style>.a { order: 1 } p:focus { order: 2 }</style><style>b { order: 3 }</style><p tabindex=0>x</p>";
    let mut p = load("<!DOCTYPE html><iframe id=f src=/f></iframe>", &[(SAME, frame)], true);
    ev(&mut p, "var d = f.contentDocument, q = d.querySelector('p'), s = f.contentWindow.getComputedStyle(q); s.order");
    let mut scans = |src: &str, want: &str| {
        let before = untra_dom::sheet_scan_count_for_testing();
        assert_eq!(ev(&mut p, src), want, "{src}");
        untra_dom::sheet_scan_count_for_testing() - before
    };
    for edit in [
        "q.className = i % 2 ? '' : 'a'",
        "q.setAttribute('data-x', i)",
        "q.style.width = i + 'px'",
        "d.body.append(d.createElement('b'))",
        "q.before(d.createElement('i'))",
        "d.body.lastChild.remove()",
        "q.firstChild.data = i",
        "i % 2 ? q.blur() : q.focus()",
        "w = f.style.width = 300 + i + 'px'",
    ] {
        let src = format!("var n = 0; for (var i = 0; i < 20; i++) {{ {edit}; n += s.order !== '' }} n");
        assert_eq!(scans(&src, "20"), 0, "{edit}");
    }
    let sheet = "d.head.append(Object.assign(d.createElement('style'), { textContent: 'p { order: 9 }' }));";
    let src = format!("{sheet} var r = []; for (var i = 0; i < 20; i++) {{ q.title = i; q.className = 'c' + i; r.push(s.order) }} r.join('')");
    assert_eq!(scans(&src, &"9".repeat(20)), 1, "новая таблица");
}

/// Поиск контейнера размера общий для целей: предки решаются один раз на версию стилей и раскладки,
/// а их смена ответ обновляет.
#[test]
fn size_container_lookup_is_shared() {
    let html = format!(
        "<!DOCTYPE html><style>.c {{ container-type: inline-size; width: 300px }} \
         @container (min-width: 200px) {{ b {{ order: 7 }} }}</style><div><div id=c class=c><div><div id=in>{}</div></div></div></div>",
        "<b>x</b>".repeat(100)
    );
    let mut p = load(&html, &[], true);
    let read = "[...document.querySelectorAll('b')].map(e => getComputedStyle(e).order).join('')";
    let checks = |p: &mut Page, order: &str| {
        let before = untra_dom::size_container_check_count_for_testing();
        assert_eq!(ev(p, read), order.repeat(100));
        untra_dom::size_container_check_count_for_testing() - before
    };
    ev(&mut p, "c.offsetWidth");
    let first = checks(&mut p, "7");
    assert!(first <= 12, "предков пять, целей сто: {first}");
    assert_eq!(checks(&mut p, "7"), 0, "без изменений");
    ev(&mut p, "c.className = ''; 0");
    checks(&mut p, "0");
    ev(&mut p, "document.getElementById('in').style.cssText = 'container-type: inline-size; width: 250px'; 0");
    checks(&mut p, "7");
    ev(&mut p, "document.getElementById('in').style.width = '100px'; 0");
    checks(&mut p, "0");
}

/// Цепочка из `depth` вложенных кадров во всю ширину вида; `d` — самый глубокий документ, `e` — его
/// элемент, `f` — верхний `iframe`.
fn nested(depth: usize) -> Page {
    let mut p = load("<!DOCTYPE html><body style='margin: 0'></body>", &[], true);
    ev(
        &mut p,
        &format!(
            "var d = document, f, e; for (let i = 0; i < {depth}; i++) {{ const c = d.createElement('iframe'); \
             c.style.cssText = 'border: 0; display: block; width: ' + (i ? '100%' : '800px'); d.body.append(c); f ??= c; \
             d = c.contentDocument; d.body.style.margin = 0 }} \
             e = d.body.appendChild(d.createElement('input')); e.style.cssText = 'display: block; width: 100%; box-sizing: border-box'; 0"
        ),
    );
    idle(&mut p);
    p
}

/// Чтение геометрии во вложенном кадре и кадр отрисовки проверяют раскладку каждого документа цепочки
/// ограниченное число раз: цена растёт с глубиной линейно, с фокусом внутри — тоже. Новая ширина
/// верхнего `iframe` чтению на дне видна сразу.
#[test]
fn nested_frames_cost_is_linear() {
    let cost = |depth: usize, focus: bool| {
        let mut p = nested(depth);
        if focus {
            ev(&mut p, "e.focus(); 0");
            idle(&mut p);
        }
        let mut count = |src: &str, want: &str, frame: bool| {
            let before = untra_dom::layout_pass_count_for_testing();
            assert_eq!(ev(&mut p, src), want, "{src}");
            if frame {
                idle(&mut p);
            }
            untra_dom::layout_pass_count_for_testing() - before
        };
        [
            count("e.offsetWidth", "800", false),
            count("f.style.width = '600px'; e.offsetWidth", "600", false),
            count("0", "0", true),
            count("f.style.width = '500px'; 0", "0", true),
            count("e.offsetWidth", "500", false),
            count("d.defaultView.innerWidth", "500", false),
        ]
    };
    for focus in [false, true] {
        for depth in [8, 16] {
            let documents = depth as u64 + 1;
            let got = cost(depth, focus);
            // Чтение без правок — каждый документ один раз; с фокусом ещё раз сверяется элемент в фокусе.
            assert_eq!(got[0], documents + u64::from(focus), "глубина {depth}, фокус {focus}");
            assert!(got.iter().all(|n| *n <= 5 * documents), "глубина {depth}, фокус {focus}: {got:?}");
        }
    }
}
