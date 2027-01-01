#![forbid(unsafe_code)]
//! Боксы верхнего слоя (модальный `dialog`, открытый popover, их `::backdrop`) — дети окна, где бы
//! элемент ни стоял в дереве. Страницы — `top_layer.cases.tsv` (случай, стили, тело, сценарий, шаги),
//! ответы Windows Chrome 157.0.8103.78 в окне 800×600 — `top_layer.tsv` (случай, шаг, ответы [`READ`] и
//! цвета снимка в точках сетки); случаи с `pop-rev` и ниже сняты на CfT Linux той же версии. `top_layer.debts.tsv` — расхождения другой причины
//! (названа строкой `#`): разойтись должны ровно они.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, ScreenshotParams};

const CASES: &str = include_str!("top_layer.cases.tsv");
const CHROME: &str = include_str!("top_layer.tsv");
const DEBTS: &str = include_str!("top_layer.debts.tsv");
const CSS: &str = "html,body{margin:0}body{height:300px;background:rgb(240,240,240)}#a{width:200px;height:100px;background:rgb(0,160,0)}\
    dialog,[popover]{border:0;padding:0;width:300px;height:200px;background:rgb(200,0,0);overflow:visible}::backdrop{background:rgb(0,0,120)}";
/// Рамки, `offset*`, вычисленные стили, прокрутка и попадание в точки сетки `G` × `V`.
const READ: &str = include_str!("top_layer.js");

fn load(css: &str, body: &str, js: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let html = format!(
        "<!doctype html><html id=html><head><style>{CSS}{css}</style></head><body id=body>{body}<script>{READ};{js}</script></body></html>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let size = DeviceMetrics { width: 800, height: 600, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(size).expect("окно");
    settle(&mut p);
    p
}

fn settle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

/// Ответы страницы: ключ — значение.
fn answers(p: &mut Page) -> BTreeMap<String, String> {
    let text = p.evaluate("Object.entries(Q()).map(e => e.join('=')).join('\\n')").expect("ответы");
    let mut out: BTreeMap<_, _> =
        text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let mut axis = |name: &str| -> Vec<u32> {
        let text = p.evaluate(&format!("{name}.join()")).expect("сетка");
        text.split(',').map(|v| v.parse().expect("точка сетки")).collect()
    };
    let (xs, ys) = (axis("G"), axis("V"));
    let color = |x, y| {
        let [r, g, b, _] = img.pixel(x, y).expect("точка");
        format!("{r:02x}{g:02x}{b:02x}")
    };
    let row = |&y: &u32| xs.iter().map(|&x| color(x, y)).collect::<Vec<_>>().join(" ");
    out.insert("px".to_owned(), ys.iter().map(row).collect::<Vec<_>>().join(" / "));
    out
}

#[test]
fn boxes_match_chrome() {
    let mut debts: Vec<&str> = DEBTS.lines().filter(|l| !l.starts_with('#')).collect();
    let mut bad = Vec::new();
    let mut chrome: BTreeMap<(&str, usize), Vec<&str>> = BTreeMap::new();
    for line in CHROME.lines() {
        let mut f = line.split('\t');
        let (case, step) = (f.next().expect("случай"), f.next().expect("шаг"));
        let twice = chrome.insert((case, step.parse().expect("шаг")), f.collect());
        assert!(twice.is_none(), "{case}, шаг {step}: ответы записаны дважды");
    }
    for line in CASES.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let &[case, css, body, js, ref steps @ ..] = &f[..] else { panic!("{line}") };
        let mut p = load(css, body, js);
        for step in 0..=steps.len() {
            if let Some(js) = step.checked_sub(1).map(|i| steps[i]) {
                p.evaluate(js).unwrap_or_else(|e| panic!("{case} {js}: {e}"));
                settle(&mut p);
            }
            let got = answers(&mut p);
            for want in chrome.remove(&(case, step)).unwrap_or_else(|| panic!("{case}, шаг {step}: нет ответов Chrome")) {
                let (key, want) = want.split_once('=').expect("ответ");
                let got = got.get(key).map_or("нет", String::as_str);
                if got == want {
                    continue;
                }
                let line = format!("{case}\t{step}\t{key}\t{got}\t{want}");
                match debts.iter().position(|d| *d == line) {
                    Some(i) => drop(debts.remove(i)),
                    None => bad.push(line),
                }
            }
        }
    }
    bad.extend(chrome.keys().map(|(case, step)| format!("ответы без случая: {case}, шаг {step}")));
    bad.extend(debts.iter().map(|d| format!("долга больше нет: {d}")));
    assert!(bad.is_empty(), "{} расхождений (случай, шаг, ответ, Untra, Chrome):\n{}", bad.len(), bad.join("\n"));
}

/// Смена списка между раскладками, когда бокс у элемента есть и до, и после: вышел из слоя, вошёл,
/// сменился только порядок. Ответы — как у страницы, разложенной сразу в конечном состоянии:
/// частичную раскладку при другом списке `dom` не берёт (`Shape::same_frame`).
#[test]
fn list_change_matches_a_fresh_layout() {
    const STYLE: &str = "dialog,[popover]{display:block;margin:0;left:30px;top:20px}#d,#e{position:static}";
    const BODY: &str = "<div id=a style='padding:7px;position:relative;left:50px'><dialog id=d class=q></dialog></div>\
        <div id=b style='padding:3px'><div popover=manual id=e class=q></div><div popover=manual id=f class=q style='background:rgb(0,200,200)'></div></div>";
    for (case, before, after) in [
        ("диалог вышел", "$('d').showModal()", "$('d').close()"),
        ("popover вышел", "$('e').showPopover()", "$('e').hidePopover()"),
        ("диалог вошёл", "0", "$('d').showModal()"),
        ("popover вошёл", "0", "$('e').showPopover()"),
        (
            "сменился порядок",
            "$('e').showPopover(),$('f').showPopover()",
            "$('e').hidePopover(),$('e').showPopover()",
        ),
    ] {
        let mut p = load(STYLE, BODY, before);
        let was = answers(&mut p);
        p.evaluate(after).expect("правка");
        settle(&mut p);
        let got = answers(&mut p);
        // Второй изолят в том же потоке нельзя, пока жив первый.
        drop(p);
        let want = answers(&mut load(STYLE, BODY, &format!("{before};{after}")));
        assert_eq!(got, want, "{case}");
        assert_ne!(got, was, "{case}: правка не видна");
    }
}
