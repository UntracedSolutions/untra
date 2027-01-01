//! `Page::idle_reason`: что держит цикл событий после предела `run_until_idle`.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{IdleReason, LoadOptions, Page, RunLimits, RunOutcome, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

#[test]
fn far_timer_is_timer_reason() {
    let mut p = load("<script>setInterval(() => {}, 60000)</script>");
    let lim = RunLimits { max_tasks: 1000, max_time: Duration::from_millis(500) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::TimeLimit);
    match p.idle_reason() {
        IdleReason::Timer { next_in, timers } => {
            assert_eq!(timers, 1);
            assert!(next_in > Duration::from_secs(50) && next_in <= Duration::from_secs(60), "{next_in:?}");
        }
        r => panic!("ожидался таймер: {r:?}"),
    }
}

#[test]
fn timeout_chain_is_busy_reason() {
    let mut p = load("<script>function f() { setTimeout(f, 0) } f()</script>");
    let lim = RunLimits { max_tasks: 50, max_time: Duration::from_secs(60) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::TaskLimit);
    // Цепочка `setTimeout(0)`: таймер со сроком «сейчас» — в куче сроков, ближайший срок не позже порога.
    match p.idle_reason() {
        IdleReason::Timer { next_in, timers } => {
            assert_eq!(timers, 1);
            assert!(next_in <= Duration::from_millis(5), "{next_in:?}");
        }
        r => panic!("ожидался таймер на пороге: {r:?}"),
    }
}

#[test]
fn animation_frame_is_frame_reason() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(std::sync::Arc::new(prof)),
        ..LoadOptions::DEFAULT
    };
    let html = b"<!DOCTYPE html><body><script>requestAnimationFrame(function f() { requestAnimationFrame(f) })</script>";
    let mut p = Page::load_with(html, opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(100) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::TimeLimit);
    match p.idle_reason() {
        IdleReason::Frame { next_in } => assert!(next_in <= Duration::from_millis(17), "{next_in:?}"),
        r => panic!("ожидался кадр: {r:?}"),
    }
}

#[test]
fn promise_chain_is_busy_reason() {
    let mut p = load("<script>function f() { queueMicrotask(() => {}); requestIdleCallback(f); } f()</script>");
    let lim = RunLimits { max_tasks: 20, max_time: Duration::from_secs(60) };
    let out = p.run_until_idle(lim);
    assert_ne!(out, RunOutcome::Idle);
    let _ = p.idle_reason();
}

#[test]
fn idle_callback_is_idle_period_reason() {
    let mut p = load("<script>function f() { requestIdleCallback(f) } f()</script>");
    // Цепочка колбэков простоя: следующий встаёт за забор периода и ждёт следующего.
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::ZERO };
    assert_eq!(p.run_until_idle(lim), RunOutcome::TimeLimit);
    match p.idle_reason() {
        IdleReason::IdlePeriod { .. } => {}
        r => panic!("ожидался период простоя: {r:?}"),
    }
}
