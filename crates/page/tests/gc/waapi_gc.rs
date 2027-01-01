//! Web Animations при сборке мусора: страница без анимаций не создаёт ни таймлайна, ни
//! анимаций; идущая анимация живёт без ссылок страницы и доходит до события; завершённая и
//! снятая без ссылок — собираются.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html><div id=t>x</div>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) -> RunOutcome {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) })
}

fn collect(p: &mut Page) {
    p.collect_garbage_precise();
    p.collect_garbage_precise();
}

const NAMES: [&str; 3] = ["Animation", "KeyframeEffect", "DocumentTimeline"];

#[test]
fn page_without_animations_creates_nothing() {
    let _serial = crate::serial();
    let base = NAMES.map(|n| live_of(n).0);
    let mut page = load();
    ev(&mut page, "getComputedStyle(t).opacity; requestAnimationFrame(() => {}); 0");
    idle(&mut page);
    assert_eq!(NAMES.map(|n| live_of(n).0), base);
}

#[test]
fn running_animation_lives_without_references() {
    let _serial = crate::serial();
    let mut page = load();
    let base = live_of("Animation").0;
    ev(
        &mut page,
        "globalThis.log = [];
         t.animate([{opacity: 0}, {opacity: 1}], 50).onfinish = e => log.push(e.type, e.target.playState);
         0",
    );
    collect(&mut page);
    assert_eq!(live_of("Animation").0, base + 1);
    assert_eq!(idle(&mut page), RunOutcome::Idle);
    assert_eq!(ev(&mut page, "log.join()"), "finish,finished");
    collect(&mut page);
    assert_eq!((live_of("Animation").0, live_of("KeyframeEffect").0), (base, 0), "завершённая собрана");
}

#[test]
fn dropped_animations_are_collected() {
    let _serial = crate::serial();
    let mut page = load();
    let base = live_of("Animation").0;
    ev(
        &mut page,
        "for (let i = 0; i < 20; i++) {
             t.animate([{opacity: 0}, {opacity: 1}], {duration: 1000, iterations: Infinity}).cancel();
             new Animation(new KeyframeEffect(t, {opacity: [0, 1]}, 10), document.timeline);
         }
         globalThis.keep = t.animate([{opacity: 0}, {opacity: 1}], 20);
         0",
    );
    assert_eq!(idle(&mut page), RunOutcome::Idle);
    collect(&mut page);
    assert_eq!(live_of("Animation").0, base + 1, "осталась удержанная");
    assert_eq!(ev(&mut page, "[keep.playState, keep.effect.target === t, t.getAnimations().length].join()"), "finished,true,0");
    ev(&mut page, "delete globalThis.keep; 0");
    collect(&mut page);
    assert_eq!(live_of("Animation").0, base);
}
