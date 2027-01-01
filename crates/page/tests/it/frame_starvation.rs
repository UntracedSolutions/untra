//! Приоритет кадра при голодании (ADR 125, Blink `MainThreadSchedulerImpl`
//! `kDefaultRenderingStarvationThreshold` 100 мс): `requestAnimationFrame` при длинной очереди
//! `setTimeout(…, 0)` — номер задачи, перед которой прошёл кадр; ниже порога порядок прежний
//! (FIFO), без частоты экрана кадров нет и порядок задач не меняется.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};
use untra_profile::Profile;

fn profile(refresh_rate: Option<f64>) -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = refresh_rate;
    p
}

fn load(refresh_rate: Option<f64>, virtual_time: bool) -> Page {
    let opts = LoadOptions {
        virtual_time,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile(refresh_rate))),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Через `delay` мс после кадра (виртуальные часы, 50 Гц — срок таймера на тике сетки) задача
/// ставит 30 задач `setTimeout(…, 0)` и заказывает кадр. Ответ: порядок задач и число задач,
/// исполненных до колбэка кадра.
fn after_frame(delay: u32) -> String {
    let mut page = load(Some(50.0), true);
    ev(
        &mut page,
        &format!(
            "new Promise(r => {{
                const order = [];
                let raf = -1;
                const fin = () => {{ if (order.length === 30 && raf >= 0) r(raf + ' ' + order.join()); }};
                requestAnimationFrame(() => setTimeout(() => {{
                    for (let i = 0; i < 30; i++) setTimeout(() => {{ order.push(i); fin(); }}, 0);
                    requestAnimationFrame(() => {{ raf = order.length; fin(); }});
                }}, {delay}));
            }})"
        ),
    )
}

fn fifo() -> String {
    (0..30).map(|i| i.to_string()).collect::<Vec<_>>().join(",")
}

/// 200 мс без кадра (≥ 100): кадр, срок которого наступил вместе с задачами, идёт раньше них.
#[test]
fn starved_frame_runs_before_queued_timeouts() {
    assert_eq!(after_frame(200), format!("0 {}", fifo()));
}

/// 40 мс без кадра (< 100): кадр — после всех задач, поставленных до его срока (ADR 042 п. 1).
#[test]
fn frame_after_queued_timeouts_below_threshold() {
    assert_eq!(after_frame(40), format!("30 {}", fifo()));
}

/// Без частоты экрана кадров нет: колбэк кадра не идёт, 30 задач после 200 мс — по порядку.
#[test]
fn no_frames_without_refresh_rate_keeps_order() {
    let mut page = load(None, true);
    let out = ev(
        &mut page,
        "new Promise(r => {
            const order = [];
            let raf = 'нет';
            requestAnimationFrame(() => { raf = 'был'; });
            setTimeout(() => {
                for (let i = 0; i < 30; i++)
                    setTimeout(() => { order.push(i); if (order.length === 30) r(raf + ' ' + order.join()); }, 0);
                requestAnimationFrame(() => { raf = 'был'; });
            }, 200);
        })",
    );
    assert_eq!(out, format!("нет {}", fifo()));
}

/// Настоящие часы, 60 Гц: 30 задач по ≥ 25 мс занятой работы и заказ кадра. Срок кадра (≤ 16,7 мс)
/// наступает до конца первой задачи, 100 мс с прошлого кадра набираются не позже пятой — кадр
/// идёт не позже, чем перед шестой, а не после всех 30. Нагрузка машины удлиняет задачи и
/// только приближает кадр.
#[test]
fn busy_tasks_do_not_starve_frame() {
    let mut page = load(Some(60.0), false);
    let out = ev(
        &mut page,
        "new Promise(r => {
            let n = 0, raf = -1;
            const fin = () => { if (n === 30 && raf >= 0) r(String(raf)); };
            const busy = () => { const t = performance.now(); while (performance.now() - t < 25) {} };
            for (let i = 0; i < 30; i++) setTimeout(() => { busy(); n++; fin(); }, 0);
            requestAnimationFrame(() => { raf = n; fin(); });
        })",
    );
    let raf: u32 = out.parse().unwrap_or_else(|_| panic!("число задач до кадра: {out}"));
    assert!(raf <= 5, "кадр после {raf} задач занятой работы");
}
