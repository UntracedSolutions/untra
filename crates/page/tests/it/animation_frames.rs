//! Кадры страницы (ADR 042 п. 3–4) на виртуальных часах: период — `1 / screen.refresh_rate`
//! профиля, колбэки `requestAnimationFrame` с отметкой тика, порядок «задача → кадр», отмена,
//! повторный заказ, страница без частоты и скрытая страница.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};
use untra_profile::Profile;

const LIMITS: RunLimits = RunLimits {
    max_tasks: 10_000,
    max_time: Duration::from_secs(5),
};

/// Огрубление отметок (`performance.now` и rAF), мс.
const COARSE_MS: f64 = 0.1;

fn profile(refresh_rate: Option<f64>) -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = refresh_rate;
    p
}

fn load(profile: Option<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn numbers(s: &str) -> Vec<f64> {
    s.split(',').map(|x| x.parse().unwrap_or_else(|_| panic!("число: {x} в {s}"))).collect()
}

/// Период профиля в мс.
fn period_ms(hz: f64) -> f64 {
    1000.0 / hz
}

/// `d` — целое число периодов (с точностью огрубления двух отметок); возвращает это число.
fn periods(d: f64, period: f64) -> f64 {
    let k = (d / period).round();
    assert!((d - k * period).abs() <= 2.0 * COARSE_MS, "разность {d} не кратна периоду {period}");
    k
}

#[test]
fn raf_runs_with_tick_timestamp() {
    let hz = 60.0;
    let mut page = load(Some(profile(Some(hz))));
    // Заказы — из таймеров с разными сроками, чтобы кадр шёл не сразу после прошлого.
    let out = ev(
        &mut page,
        "new Promise(r => {
            const out = [];
            const delays = [0, 7, 25, 3, 40];
            let i = 0;
            function frame(t) {
                out.push(t, performance.now());
                if (++i < delays.length) setTimeout(() => requestAnimationFrame(frame), delays[i]);
                else r(out.join());
            }
            setTimeout(() => requestAnimationFrame(frame), delays[0]);
        })",
    );
    let v = numbers(&out);
    assert_eq!(v.len(), 10, "{out}");
    let p = period_ms(hz);
    let mut prev = None;
    for pair in v.chunks(2) {
        let (t, now) = (pair[0], pair[1]);
        assert!(t <= now, "отметка {t} позже performance.now() {now}");
        assert!(t >= 0.0, "{out}");
        if let Some(prev) = prev {
            assert!(periods(t - prev, p) >= 1.0, "кадры в одном тике: {out}");
        }
        prev = Some(t);
    }
}

#[test]
fn rerequest_from_callback_goes_to_next_tick() {
    let hz = 60.0;
    let mut page = load(Some(profile(Some(hz))));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            requestAnimationFrame(t => {
                log.push('a', t);
                requestAnimationFrame(t2 => { log.push('c', t2); r(log.join()); });
            });
            requestAnimationFrame(t => log.push('b', t));
        })",
    );
    let parts: Vec<&str> = out.split(',').collect();
    assert_eq!(parts.len(), 6, "{out}");
    assert_eq!([parts[0], parts[2], parts[4]], ["a", "b", "c"], "{out}");
    let (ta, tb, tc) = (numbers(parts[1])[0], numbers(parts[3])[0], numbers(parts[5])[0]);
    assert_eq!(ta, tb, "колбэки одного кадра — одна отметка");
    assert_eq!(periods(tc - ta, period_ms(hz)), 1.0, "повторный заказ — следующий тик: {out}");
}

#[test]
fn task_runs_before_next_frame() {
    let mut page = load(Some(profile(Some(60.0))));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            requestAnimationFrame(() => {
                log.push('raf1');
                Promise.resolve().then(() => log.push('micro'));
                setTimeout(() => log.push('timeout'), 0);
                requestAnimationFrame(() => { log.push('raf2'); r(log.join()); });
            });
        })",
    );
    assert_eq!(out, "raf1,micro,timeout,raf2");
}

#[test]
fn cancel_animation_frame() {
    let mut page = load(Some(profile(Some(60.0))));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            const a = requestAnimationFrame(() => log.push('a'));
            let c;
            requestAnimationFrame(() => { log.push('b'); cancelAnimationFrame(c); });
            c = requestAnimationFrame(() => log.push('c'));
            requestAnimationFrame(() => log.push('d'));
            cancelAnimationFrame(a);
            requestAnimationFrame(() => requestAnimationFrame(() => r(log.join())));
        })",
    );
    assert_eq!(out, "b,d");
}

#[test]
fn iframe_document_gets_frames() {
    let hz = 60.0;
    let mut page = load(Some(profile(Some(hz))));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const f = document.createElement('iframe');
            document.body.appendChild(f);
            const w = f.contentWindow;
            const log = [];
            w.requestAnimationFrame(t => log.push('inner', t <= w.performance.now()));
            requestAnimationFrame(() => { log.push('top'); });
            requestAnimationFrame(() => requestAnimationFrame(() => r(log.join())));
        })",
    );
    assert_eq!(out, "top,inner,true");
}

/// Без частоты кадров нет: колбэк зарегистрирован (номер > 0), но не исполняется, цикл не ждёт кадра.
fn assert_no_frames(page: &mut Page) {
    assert_eq!(
        ev(page, "window.ran = 0; String(requestAnimationFrame(() => window.ran++) > 0)"),
        "true"
    );
    assert_eq!(page.run_until_idle(LIMITS), RunOutcome::Idle);
    assert_eq!(ev(page, "String(window.ran)"), "0");
}

#[test]
fn no_profile_no_frames() {
    assert_no_frames(&mut load(None));
}

#[test]
fn profile_without_refresh_rate_no_frames() {
    assert_no_frames(&mut load(Some(profile(None))));
}

#[test]
fn hidden_page_has_no_frames() {
    let hz = 60.0;
    let mut page = load(Some(profile(Some(hz))));
    page.set_hidden(true);
    assert_no_frames(&mut page);
    // Задачи у скрытой страницы идут.
    assert_eq!(
        ev(&mut page, "new Promise(r => setTimeout(() => r('timer'), 10))"),
        "timer"
    );
    assert_eq!(ev(&mut page, "String(window.ran)"), "0");
    // Показ — прежний период, заказанный колбэк исполняется.
    page.set_hidden(false);
    let out = ev(
        &mut page,
        "new Promise(r => requestAnimationFrame(t => requestAnimationFrame(t2 => r(window.ran + ',' + t + ',' + t2))))",
    );
    let v = numbers(&out);
    assert_eq!(v[0], 1.0, "{out}");
    assert_eq!(periods(v[2] - v[1], period_ms(hz)), 1.0, "{out}");
}

#[test]
fn invalid_refresh_rate_rejected() {
    for hz in [0.0, -60.0, f64::INFINITY, f64::NAN] {
        let opts = LoadOptions {
            virtual_time: true,
            profile: Some(Arc::new(profile(Some(hz)))),
            ..LoadOptions::DEFAULT
        };
        assert!(Page::load_with(b"", opts).is_err(), "частота {hz}");
    }
}
