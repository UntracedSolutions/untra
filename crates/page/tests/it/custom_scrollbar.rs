//! Толщина полос прокрутки по `::-webkit-scrollbar` у окна и контейнеров: `client*`, `offset*` и
//! рамки. Случаи и ожидания — `custom_scrollbar.tsv`, снято Chrome 157.0.8103.78 win64
//! (`custom_scrollbar_capture.py`) тем же сценарием `custom_scrollbar.js`; числа не вычислены нами.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// Окно, плотность и полосы темы — как у Chrome, с которого сняты ожидания.
fn load(html: &str, window: (u32, u32), density: f64) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    (profile.screen.window.inner_width, profile.screen.window.inner_height) = window;
    profile.screen.device_pixel_ratio = density;
    profile.screen.scrollbar_thickness = 15;
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

/// Известные расхождения: бокс и его нынешний ответ у нас. `gj`: Chrome замораживает обе полосы
/// ещё в замере дорожки. `dyn-axis`: после `insertRule` Chrome не пересчитывает полосы
/// контейнера, только окна. Вне полос: `zoom` элемента не масштабирует раскладку (`zoomed*`,
/// `c11`, `c12`, высоты `html` и `body` в `containers`); при дробной плотности раскладка идёт в
/// CSS px, не в точках экрана, а высота окна съёмки известна только в целых CSS px (`dpr*`);
/// у хоста тестов нет Times New Roman, строка выше на 1 px (`win-body-inline`, `lists`).
/// Список точный: другой ответ, в том числе верный, роняет тест.
#[rustfmt::skip]
const KNOWN: &[(&str, &str)] = &[
    ("win-body-inline", "html client 0,0,1164,628 offset 1164,2043 rect 0,0,1164,2043"),
    ("win-body-inline", "body client 0,0,0,0 offset 1164,2043 rect 0,19,1164,2005"),
    ("win-body-inline", "k client 0,0,3000,2000 offset 3000,2000 rect 0,19,3000,2000"),
    ("win-body-inline", "v client 0,0,1164,5 offset 1164,5 rect 0,2019,1164,5"),
    ("lists", "html client 0,0,1184,649 offset 1184,76 rect 0,0,1184,76"),
    ("lists", "body client 0,0,1168,60 offset 1168,60 rect 8,8,1168,60"),
    // CSS zoom не реализован: −45 = `zoomed` 90 вместо 180 (−90) и `zoomed-half` 90 вместо 45 (+45).
    ("containers", "html client 0,0,1169,649 offset 1169,1146 rect 0,0,1169,1146"),
    // CSS zoom не реализован: те же −90 и +45.
    ("containers", "body client 0,0,1153,1130 offset 1153,1130 rect 8,8,1153,1130"),
    ("containers", "gj client 0,0,23,4 offset 30,15 rect 45,465,30,15"),
    ("containers", "zoomed client 0,0,113,85 offset 120,90 rect 8,958,120,90"),
    ("containers", "c11 client 0,0,113,10 offset 113,10 rect 8,958,113,10"),
    // CSS zoom не реализован: размер — рамка и полосы не умножены на 0.5; сдвиг −90 — от `zoomed`.
    ("containers", "zoomed-half client 0,0,113,85 offset 120,90 rect 8,1048,120,90"),
    // CSS zoom не реализован: размер — от `zoomed-half` и своей высоты; сдвиг −90 — от `zoomed`.
    ("containers", "c12 client 0,0,113,10 offset 113,10 rect 8,1048,113,10"),
    ("dyn-axis", "a client 0,0,117,81 offset 120,90 rect 8,8,120,90"),
    ("dpr1.25-win", "html client 0,0,1177,641 offset 1177,2021 rect 0,0,1176.8125,2021"),
    ("dpr1.25-win", "body client 0,0,1161,2005 offset 1161,2005 rect 8,8,1160.8125,2005"),
    ("dpr1.25-win", "v client 0,0,1161,5 offset 1161,5 rect 8,2008,1160.8125,5"),
    ("dpr1.5-win", "html client 0,0,1177,640 offset 1177,2021 rect 0,0,1176.671875,2021"),
    ("dpr1.5-win", "body client 0,0,1161,2005 offset 1161,2005 rect 8,8,1160.671875,2005"),
    ("dpr1.5-win", "v client 0,0,1161,5 offset 1161,5 rect 8,2008,1160.671875,5"),
];

#[test]
fn like_chrome() {
    crate::testfonts::setup();
    let mut bad = Vec::new();
    let mut known = Vec::new();
    for line in include_str!("custom_scrollbar.tsv").lines() {
        let [name, html, want] = line.split('\t').collect::<Vec<_>>()[..] else {
            panic!("столбцов не три: {line}")
        };
        let (window, want) = want.split_once("; ").expect("окно");
        let (w, h) = window.split_once('x').expect("ширина и высота");
        let want: Vec<_> = want.split("; ").collect();
        // Плотность съёмки — в имени: `dpr<k>-…`.
        let density = name.strip_prefix("dpr").and_then(|n| n.split_once('-')).map_or("1", |(d, _)| d);
        let mut p = load(
            &format!("<!doctype html><meta charset=utf-8>{html}"),
            (w.parse().expect("ширина"), h.parse().expect("высота")),
            density.parse().expect("плотность"),
        );
        // Кадры `srcdoc` ставят размеры в своём `onload`.
        let limits = RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) };
        assert_eq!(p.run_until_idle(limits), RunOutcome::Idle, "{name}");
        let got = p.evaluate(include_str!("custom_scrollbar.js")).unwrap_or_else(|e| format!("ошибка: {e}"));
        let got: Vec<_> = got.split("; ").collect();
        if got.len() != want.len() {
            bad.push(format!("{name}: элементов {} вместо {}: {got:?}", got.len(), want.len()));
        }
        for (g, w) in got.iter().zip(&want).filter(|(g, w)| g != w) {
            if let Some(k) = KNOWN.iter().find(|k| **k == (name, *g)) {
                known.push(k);
                continue;
            }
            bad.push(format!("{name}: есть  {g}\n{name}: нужно {w}"));
        }
    }
    for (name, ours) in KNOWN.iter().filter(|k| !known.contains(k)) {
        bad.push(format!("{name}: известного расхождения больше нет: {ours}"));
    }
    assert!(bad.is_empty(), "не совпало {}:\n{}", bad.len(), bad.join("\n"));
}

/// Чтение `getComputedStyle` между двумя сменами цвета хозяина полосы: обновились ли стили, видно
/// по итогу правила `:corner-present`, само убирающего полосу (один пересчёт — 115×84, два — 115×90).
/// В Chrome эти случаи НЕ сняты: ответ выведен из Blink 157 — document.cc:2937
/// `NeedsLayoutTreeUpdateForNodeIncludingDisplayLocked` и style_engine.cc:4499 `AnalyzeAncestors`:
/// стили обновляются, когда читаемый элемент или его предок — корень пересчёта или его сосед.
#[test]
fn computed_style_recalcs_bars_as_blink_flushes() {
    crate::testfonts::setup();
    let html = "<!doctype html><meta charset=utf-8><style>.s{width:120px;height:90px}\
        .s::-webkit-scrollbar{width:5px;height:6px}.s::-webkit-scrollbar:corner-present{display:none}#w::before{content:''}</style>\
        <body><div id=w><div id=a class=s style='overflow:scroll'><div id=c style='width:300px;height:300px'></div></div>\
        <div id=n></div></div><section id=u><b id=b></b></section>";
    let cases = [
        ("без чтения", "", "115,84"),
        ("сам элемент", "getComputedStyle(a).color", "115,90"),
        ("потомок", "getComputedStyle(c).color", "115,90"),
        ("сосед", "getComputedStyle(n).color", "115,90"),
        ("родитель", "getComputedStyle(w).color", "115,84"),
        ("псевдоэлемент родителя", "getComputedStyle(w,'::before').color", "115,90"),
        ("псевдоэлемента нет", "getComputedStyle(w,'::after').color", "115,84"),
        ("чужая ветка", "getComputedStyle(b).color", "115,84"),
        ("общий предок двух сброшенных", "b.style.color='red';getComputedStyle(u).color", "115,90"),
        ("текст в чужой ветке", "b.textContent='x';getComputedStyle(b).color", "115,90"),
        ("после удаления", "n.remove();getComputedStyle(a).color", "115,90"),
        ("после вставки", "u.append(document.createElement('p'));getComputedStyle(a).color", "115,90"),
    ];
    let mut bad = Vec::new();
    for (name, read, want) in cases {
        let mut p = load(html, (1184, 649), 1.0);
        let script = format!(
            "document.body.offsetWidth;a.style.color='red';{read};a.style.color='blue';[a.clientWidth,a.clientHeight].join()"
        );
        let got = p.evaluate(&script).unwrap_or_else(|e| format!("ошибка: {e}"));
        if got != want {
            bad.push(format!("{name}: есть {got}, нужно {want}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
