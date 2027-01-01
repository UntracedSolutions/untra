//! `requestIdleCallback` (Blink `ScriptedIdleTaskController` и `IdleHelper`) на часах цикла:
//! периоды простоя — короткие между кадрами и длинные (до 50 мс) без кадров, порядок
//! относительно таймеров и `requestAnimationFrame`, `timeout`, отмена, исключения. Логика —
//! по WPT `requestidlecallback/` (Chrome 157 проходит всё, кроме `deadline-max-*-dynamic`:
//! срок периода фиксирован на его начало).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};
use untra_profile::Profile;

const LIMITS: RunLimits = RunLimits {
    max_tasks: 100_000,
    max_time: Duration::from_secs(5),
};

/// Огрубление `performance.now()` и `timeRemaining()`, мс.
const COARSE_MS: f64 = 0.1;

/// Blink `IdleHelper::kMaximumIdlePeriodDuration`, мс.
const MAX_PERIOD_MS: f64 = 50.0;

fn profile(refresh_rate: Option<f64>) -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = refresh_rate;
    p
}

fn load_html(html: &[u8], refresh_rate: Option<f64>, virtual_time: bool) -> Page {
    let opts = LoadOptions {
        virtual_time,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile(refresh_rate))),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html, opts).expect("загрузка")
}

fn load(refresh_rate: Option<f64>) -> Page {
    load_html(b"<!DOCTYPE html><body>", refresh_rate, true)
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn numbers(s: &str) -> Vec<f64> {
    s.split(',').map(|x| x.parse().unwrap_or_else(|_| panic!("число: {x} в {s}"))).collect()
}

/// WPT `basic.html`, `idlharness`: интерфейс, номера, аргумент колбэка.
#[test]
fn basic() {
    let mut page = load(Some(60.0));
    assert_eq!(
        ev(
            &mut page,
            "[typeof requestIdleCallback, typeof cancelIdleCallback, typeof IdleDeadline,
              requestIdleCallback.length, cancelIdleCallback.length].join()"
        ),
        "function,function,function,1,1"
    );
    assert_eq!(ev(&mut page, "String(requestIdleCallback(() => {}) > 0)"), "true");
    let out = ev(
        &mut page,
        "new Promise(r => {
            const a = requestIdleCallback(function (d) {
                'use strict';
                r([b - a, this === undefined, d instanceof IdleDeadline, d.didTimeout,
                   typeof d.timeRemaining(), d.timeRemaining() > 0].join());
            });
            const b = requestIdleCallback(() => {});
        })",
    );
    assert_eq!(out, "1,true,true,false,number,true");
    assert_eq!(ev(&mut page, "String(cancelIdleCallback(0))"), "undefined");
    assert_eq!(ev(&mut page, "String(cancelIdleCallback(4294967295))"), "undefined");
    assert!(ev(&mut page, "requestIdleCallback()").starts_with("ошибка"));
    assert!(ev(&mut page, "requestIdleCallback(1)").starts_with("ошибка"));
}

/// После `load` без кадров колбэк без `timeout` вызывается в ближайшем длинном периоде:
/// срок — не дальше 50 мс, вызов — сразу, когда цикл простаивает.
#[test]
fn called_in_first_idle_period_after_load() {
    for hz in [None, Some(60.0)] {
        let mut page = load_html(
            b"<!DOCTYPE html><body><script>
                addEventListener('load', () => {
                    const t = performance.now();
                    requestIdleCallback(d => {
                        window.r = [performance.now() - t, d.didTimeout, d.timeRemaining()].join();
                    });
                });
            </script>",
            hz,
            true,
        );
        assert_eq!(page.run_until_idle(LIMITS), RunOutcome::Idle);
        let out = ev(&mut page, "String(window.r)");
        let v: Vec<&str> = out.split(',').collect();
        assert_eq!(v.len(), 3, "{out}");
        let wait: f64 = v[0].parse().expect("ожидание");
        let left: f64 = v[2].parse().expect("остаток");
        assert_eq!(v[1], "false", "{out}");
        // Без кадров — сразу; с кадрами — не позже конца первого кадра (16,7 мс).
        assert!(wait <= 1000.0 / 60.0 + COARSE_MS, "частота {hz:?}: {out}");
        assert!(left > 0.0 && left <= MAX_PERIOD_MS, "частота {hz:?}: {out}");
    }
}

/// WPT `deadline-max.html`: `timeRemaining()` — не больше 50 мс.
#[test]
fn deadline_max() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => requestIdleCallback(d => r(String(d.timeRemaining()))))",
    );
    let left: f64 = out.parse().expect("число");
    assert!(left > 0.0 && left <= MAX_PERIOD_MS, "{out}");
}

/// WPT `deadline-max-timeout.html` (Blink `GetNextWakeUp`): срок периода — не позже
/// ближайшего таймера.
#[test]
fn deadline_not_after_pending_timer() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => {
            const t0 = performance.now();
            setTimeout(() => {}, 10);
            requestIdleCallback(d => r([performance.now() + d.timeRemaining() - t0, d.timeRemaining()].join()));
        })",
    );
    let v = numbers(&out);
    assert!(v[0] <= 10.0 + COARSE_MS && v[1] > 0.0, "{out}");
}

/// WPT `deadline-after-expired-timer.html`: просроченный таймер исполняется раньше колбэка.
#[test]
fn expired_timer_runs_before_idle_callback() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            setTimeout(() => log.push('timer'), 0);
            requestIdleCallback(d => { log.push('idle', d.timeRemaining() > 0); r(log.join()); });
        })",
    );
    assert_eq!(out, "timer,idle,true");
}

/// WPT `deadline-max-rAF.html`: с заказанным кадром срок — не позже начала следующего кадра;
/// колбэки идут в коротких периодах между кадрами.
#[test]
fn deadline_not_after_next_frame() {
    let hz = 60.0;
    let mut page = load(Some(hz));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const frames = [], idle = [];
            function frame(t) {
                frames.push(t);
                if (frames.length < 8) requestAnimationFrame(frame);
                else r(frames.join() + ';' + idle.flat().join());
            }
            function onIdle(d) {
                const now = performance.now();
                idle.push([now, now + d.timeRemaining()]);
                requestIdleCallback(onIdle);
            }
            requestAnimationFrame(frame);
            requestIdleCallback(onIdle);
        })",
    );
    let (f, i) = out.split_once(';').unwrap_or_else(|| panic!("{out}"));
    let frames = numbers(f);
    let idle = numbers(i);
    assert!(idle.len() >= 4, "{out}");
    let period = 1000.0 / hz;
    for p in idle.chunks(2) {
        let (now, end) = (p[0], p[1]);
        let next = frames.iter().copied().find(|&t| t > now + COARSE_MS);
        if let Some(next) = next {
            assert!(end <= next + 2.0 * COARSE_MS, "срок {end} за кадром {next}: {out}");
        }
        assert!(end - now <= period + COARSE_MS, "{out}");
    }
}

/// WPT `callback-idle-periods.html`: колбэк, поставленный из колбэка, ждёт следующий период.
#[test]
fn posted_from_callback_waits_for_next_period() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => {
            requestIdleCallback(d1 => {
                const end1 = performance.now() + d1.timeRemaining();
                requestIdleCallback(() => r([performance.now() - end1].join()));
            });
        })",
    );
    let v = numbers(&out);
    assert!(v[0] >= -COARSE_MS, "{out}");
}

/// WPT `callback-multiple-calls.html`: колбэки одного периода — по порядку постановки.
#[test]
fn callbacks_run_in_order() {
    let mut page = load(Some(60.0));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            for (let i = 0; i < 5; i++) requestIdleCallback(() => { log.push(i); if (i === 4) r(log.join()); });
        })",
    );
    assert_eq!(out, "0,1,2,3,4");
}

/// WPT `cancel-invoked.html` и отмена из колбэка того же периода.
#[test]
fn cancel() {
    let mut page = load(Some(60.0));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            const a = requestIdleCallback(() => log.push('a'));
            cancelIdleCallback(a);
            requestIdleCallback(() => { log.push('b'); cancelIdleCallback(c); });
            const c = requestIdleCallback(() => log.push('c'));
            const t = requestIdleCallback(() => log.push('t'), { timeout: 5 });
            cancelIdleCallback(t);
            setTimeout(() => r(log.join()), 100);
        })",
    );
    assert_eq!(out, "b");
    // Отмена исполненного — ничего.
    assert_eq!(
        ev(&mut page, "new Promise(r => { const id = requestIdleCallback(() => { cancelIdleCallback(id); r('ok'); }); })"),
        "ok"
    );
}

/// WPT `callback-exception.html`: исключение сообщается, следующий колбэк исполняется.
#[test]
fn exception_is_reported() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            addEventListener('error', e => { log.push(e.message.includes('boom')); e.preventDefault(); });
            requestIdleCallback(() => { throw new Error('boom'); });
            requestIdleCallback(() => { log.push('next'); r(log.join()); });
        })",
    );
    assert_eq!(out, "true,next");
}

/// WPT `callback-timeout.html`: при простое `timeout` не срабатывает, колбэк — один раз.
#[test]
fn timeout_not_used_when_idle() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => {
            let n = 0, timedOut;
            requestIdleCallback(d => { n++; timedOut = d.didTimeout; }, { timeout: 20 });
            setTimeout(() => r([n, timedOut].join()), 100);
        })",
    );
    assert_eq!(out, "1,false");
}

/// WPT `callback-timeout-when-busy.html`: цикл занят без перерыва — колбэк с `timeout` всё равно
/// вызывается, не раньше `timeout` и вскоре после него, `didTimeout` — истина, остаток — 0;
/// колбэк без `timeout` в это время не вызывается. Реальные часы: занятость — работа задач.
#[test]
fn timeout_fires_when_busy() {
    let mut page = load_html(b"<!DOCTYPE html><body>", Some(60.0), false);
    let out = ev(
        &mut page,
        "new Promise(r => {
            const t0 = performance.now();
            let plain = false, done = false;
            requestIdleCallback(() => { plain = true; });
            const ch = new MessageChannel();
            ch.port1.onmessage = () => {
                const s = performance.now();
                while (performance.now() - s < 1) {}
                if (!done) ch.port2.postMessage(0);
            };
            ch.port2.postMessage(0);
            requestIdleCallback(d => {
                done = true;
                r([performance.now() - t0, d.didTimeout, d.timeRemaining(), plain].join());
            }, { timeout: 20 });
        })",
    );
    let v: Vec<&str> = out.split(',').collect();
    assert_eq!(v.len(), 4, "{out}");
    let at: f64 = v[0].parse().expect("время");
    assert!((20.0..200.0).contains(&at), "{out}");
    assert_eq!(&v[1..], ["true", "0", "false"], "{out}");
}

/// `timeout: 1` (MediaWiki `mw.requestIdleCallback`): вызывается, даже если периода простоя
/// не было, а при простое — в нём.
#[test]
fn short_timeout_always_called() {
    let mut page = load(Some(60.0));
    let out = ev(
        &mut page,
        "new Promise(r => {
            const log = [];
            for (let i = 0; i < 3; i++) requestIdleCallback(d => { log.push(i); if (i === 2) r(log.join()); }, { timeout: 1 });
        })",
    );
    assert_eq!(out, "0,1,2");
}

/// Закрытое окно: 0 без записи, отложенные колбэки кадра не вызываются.
#[test]
fn closed_frame_returns_zero() {
    let mut page = load(None);
    let out = ev(
        &mut page,
        "new Promise(r => {
            const f = document.createElement('iframe');
            document.body.appendChild(f);
            const w = f.contentWindow;
            const ric = w.requestIdleCallback;
            let ran = false;
            w.requestIdleCallback(() => { ran = true; }, { timeout: 5 });
            f.remove();
            setTimeout(() => r([ric.call(w, () => {}), ran].join()), 50);
        })",
    );
    assert_eq!(out, "0,false");
}
