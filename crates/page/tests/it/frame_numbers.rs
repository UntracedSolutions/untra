#![forbid(unsafe_code)]
//! Сколько кадров заказывает страница без зрителя: шаги цикла событий (каждый кадр — шаг), колбэки
//! `requestAnimationFrame` и `ResizeObserver`, раскладки, виртуальное время тишины. Каждая
//! страница — без `requestAnimationFrame` и с ним в каждой задаче.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");

/// Имя, правки по таймерам через 40 мс, числа: шаги, раскладки, rAF, ResizeObserver, время тишины.
/// Число кадров то же, что до съёма последней раскладки; раскладок у `commitStyles` на две меньше: документ
/// раскладывается до урезания стека, как в Blink.
const PAGES: &[(&str, &[&str], &str)] = &[
    ("без анимаций", &["d.style.height = '90px'", "d.dataset.n = 1", "k.textContent = 'x'", "getComputedStyle(d).color", "d.style.color = 'red'"], "12 3 0 2 700 / 15 3 5 2 700"),
    ("WAAPI идёт", &["a = d.animate({height: ['100px', '50px']}, {duration: 100, fill: 'forwards'})", "getComputedStyle(d).height", "d.dataset.n = 1"], "15 7 0 7 650 / 15 7 3 7 650"),
    ("WAAPI ступени", &["a = d.animate({opacity: [1, 0]}, {duration: 300, easing: 'steps(3)'})", "getComputedStyle(d).opacity", "", "getComputedStyle(d).opacity"], "14 3 0 1 850 / 17 3 4 1 850"),
    ("остановленная", &["a = d.animate({height: ['100px', '50px']}, 1000); a.pause()", "a.currentTime = 500", "getComputedStyle(d).height", "a.currentTime = 500; getComputedStyle(d).height", "a.currentTime = 700; getComputedStyle(d).height"], "13 3 0 3 700 / 15 3 5 3 700"),
    ("кадры, цель, отмена", &["a = d.animate({height: ['100px', '50px']}, 1000); a.pause(); a.currentTime = 500", "a.effect.setKeyframes({height: ['10px', '20px']}); getComputedStyle(d).height", "a.effect.composite = 'add'", "a.effect.target = k; getComputedStyle(d).height", "a.effect.target = d", "a.cancel(); getComputedStyle(d).height"], "17 7 0 7 750 / 17 7 6 7 750"),
    ("скрытая", &["a = k.animate({height: ['100px', '50px']}, 1000); a.pause()", "a.currentTime = 500; getComputedStyle(k).height", "a.cancel()"], "11 1 0 1 633 / 11 1 3 1 633"),
    ("CSS-анимация", &["d.className = 'm'", "getComputedStyle(d).height", "d.className = ''; getComputedStyle(d).height", "d.className = 'm'; getComputedStyle(d).height"], "22 12 0 12 767 / 22 12 4 12 767"),
    ("commitStyles", &["a = d.animate({height: '50px'}, {duration: 1, fill: 'forwards'}); z = d.animate({height: '70px'}, {duration: 1, fill: 'forwards'})", "a.commitStyles()", "a.commitStyles()", "z.commitStyles(); z.cancel(); a.cancel()"], "13 4 0 2 667 / 14 4 4 2 667"),
    ("опрос бесконечной", &["a = d.animate({opacity: [1, 0]}, {duration: 1000, iterations: Infinity})", "a.effect.getComputedTiming().progress", "getComputedStyle(d).opacity", "", "a.effect.getComputedTiming().progress", "a.timeline = null"], "12 1 0 1 740 / 17 3 6 1 750"),
    ("фокус", &["d.tabIndex = 0; d.focus(); getComputedStyle(d).height", "d.blur()", "k.tabIndex = 0; k.focus()"], "13 3 0 1 650 / 13 3 3 1 650"),
    ("в кадре", &["a = d.animate({height: ['100px', '50px']}, 1000); a.pause()", "requestAnimationFrame(() => { n++; a.currentTime = 500; getComputedStyle(d).height })", "once = () => { a.currentTime = 700; getComputedStyle(d).height }; d.style.width = '50%'"], "13 4 1 4 650 / 13 4 4 4 650"),
];

#[test]
fn page_orders_the_same_frames() {
    let mut out = Vec::new();
    for (what, turns, want) in PAGES {
        let turns: Vec<String> = turns.iter().map(|t| format!("() => {{ {t} }}")).collect();
        let mut got = Vec::new();
        for raf in ["", "requestAnimationFrame(() => n++)"] {
            let html = format!(
                "<!DOCTYPE html><style>@keyframes m {{ to {{ height: 50px }} }} .m {{ animation: m 100ms forwards }}</style>\
                 <body><div id=d style='height:100px'></div><div style='display:none'><b id=k></b></div><script>\
                 let a, z, once, n = 0, ro = 0; new ResizeObserver(() => {{ ro++; if (once) {{ once(); once = null }} }}).observe(d);\
                 const turns = [{}]; const next = i => i < turns.length && setTimeout(() => {{ turns[i](); {raf}; next(i + 1) }}, 40);\
                 setTimeout(() => next(0), 500)</script>",
                turns.join(",")
            );
            let mut profile = untra_profile::load(WINDOWS).expect("пример профиля");
            profile.screen.refresh_rate = Some(60.0);
            let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
            let layouts = untra_dom::layout_count_for_testing();
            let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
            let mut steps = 1;
            while p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) != RunOutcome::Idle {
                steps += 1;
                assert!(steps < 5000, "{what}: страница не затихла");
            }
            let layouts = untra_dom::layout_count_for_testing() - layouts;
            let seen = p.evaluate("`${n} ${ro} ${Math.round(performance.now())}`").expect("числа");
            got.push(format!("{steps} {layouts} {seen}"));
        }
        let got = got.join(" / ");
        if got != *want {
            out.push(format!("{what}: {got}, было {want}"));
        }
    }
    assert!(out.is_empty(), "{}", out.join("\n"));
}
