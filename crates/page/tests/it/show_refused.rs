//! Отказ в кадре из-за близкой работы страницы ([`untra_page::Watch::crowded`]): когда помнится и когда забыт.

use std::sync::Arc;
use std::time::{Duration, Instant};

use untra_page::{Crowded, LoadOptions, Page, RunLimits, Watch};

const DEAR: Duration = Duration::from_secs(3600);
const REFUSED: Option<Crowded> = Some(Crowded { cost: DEAR, rest: None, shot: false });

fn load(watch: &Arc<Watch>) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = Some(Arc::new(untra_profile::load(text).unwrap()));
    // До таймера дальше любого съёма и ближе цены `DEAR`.
    let html = "<!DOCTYPE html><p id=p>текст</p><script>setInterval(() => {}, 1e6)</script>";
    Page::load_with(html.as_bytes(), LoadOptions { profile, watch: Some(watch.clone()), ..LoadOptions::DEFAULT }).unwrap()
}

fn page(watch: &Arc<Watch>) -> Page {
    let mut p = load(watch);
    p.evaluate("p.offsetWidth").unwrap();
    // Остаётся одна работа — таймер: задачи загрузки, кадр, заказанный раскладкой, и окно тишины сети проходят,
    // сколько бы ни заняли на этой машине. Съёму годна только раскладка, которую страница посчитала сама.
    let end = Instant::now() + Duration::from_secs(60);
    while p.next_work().is_none_or(|due| due < Duration::from_secs(100)) {
        assert!(Instant::now() < end, "страница не затихла: работа через {:?}", p.next_work());
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(50) });
    }
    p
}

/// Просьба, на которую посмотрели при цене съёма `cost`; `true` — кадр снят.
fn ask(p: &mut Page, watch: &Watch, cost: Duration) -> bool {
    p.expect_capture_cost_for_testing(cost);
    watch.request_frame(320, 200);
    p.serve_watch();
    watch.take_frame().is_some()
}

#[test]
fn a_refusal_is_remembered_while_the_request_waits() {
    let watch = Watch::new();
    let mut p = page(&watch);
    assert_eq!(watch.crowded(), None, "просьбы не было");
    for _ in 0..3 {
        assert!(!ask(&mut p, &watch, DEAR));
        assert_eq!(watch.crowded(), REFUSED, "каждый новый отказ помнится");
    }
    // Снятый кадр: просьбы больше нет, следующая отказа не застаёт.
    assert!(ask(&mut p, &watch, Duration::ZERO));
    assert_eq!(watch.crowded(), None);
    watch.request_frame(300, 200);
    assert_eq!(watch.crowded(), None, "отказ прежней просьбе");
}

#[test]
fn a_refusal_is_forgotten_with_its_page_and_its_tab() {
    let watch = Watch::new();
    let mut p = page(&watch);
    assert!(!ask(&mut p, &watch, DEAR));
    watch.hide();
    assert_eq!(watch.crowded(), None, "вкладку не показывают");
    assert!(!ask(&mut p, &watch, DEAR));
    drop(p);
    let p = load(&watch);
    assert_eq!(watch.crowded(), None, "новый документ");
    drop(p);
    // Отдых после съёма: о нём окну говорит срок, а не цена. Наблюдатель свой: невыполненную просьбу прежней
    // страницы новая исполнила бы ещё при загрузке, и отдых шёл бы по цене съёма на этой машине.
    let watch = Watch::new();
    let mut p = page(&watch);
    // Ближе таймера, а отдых после такого съёма дольше любого прогона.
    let cost = Duration::from_secs(100);
    p.expect_capture_cost_for_testing(cost);
    watch.request_frame(320, 200);
    // Кадр, заказанный раскладкой, и тишина сети ближе этой цены: они проходят, остаётся далёкий таймер.
    let end = Instant::now() + Duration::from_secs(60);
    let frame = loop {
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(1) });
        p.serve_watch();
        if let Some(frame) = watch.take_frame() {
            break frame;
        }
        assert!(Instant::now() < end, "кадра нет");
    };
    assert_eq!(frame.cost, cost, "отдых — по заданной цене");
    p.evaluate("p.textContent = 'другой'; p.offsetWidth").unwrap();
    watch.request_frame(320, 200);
    p.serve_watch();
    assert!(watch.take_frame().is_none(), "кадр в отдыхе");
    assert!(watch.state(0).resting.is_some(), "отдых не сообщён");
    assert_eq!(watch.crowded(), None);
}
