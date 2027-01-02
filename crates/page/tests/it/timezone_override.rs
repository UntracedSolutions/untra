//! `Page::set_timezone_override` (CDP `Emulation.setTimezoneOverride`): пояс открытого документа, кадра и
//! воркеров; соседняя страница процесса его не видит. Ожидания — по исходникам Chromium 157
//! (`core/timezone/timezone_controller.cc`); съёмкой не сверены.
#![forbid(unsafe_code)]

use std::sync::{Arc, mpsc};
use std::time::Duration;
use untra_page::{Emulation, LoadOptions, Page, RunLimits, Url};

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
const PROBE: &str = "(() => [Intl.DateTimeFormat().resolvedOptions().timeZone, new Date(2026, 0, 15).getTimezoneOffset(), \
    new Date(2026, 6, 15).getTimezoneOffset(), String(new Date(2026, 0, 15)).slice(25, 33)].join())";
const TOKYO: &str = "Asia/Tokyo,-540,-540,GMT+0900";
const BERLIN: &str = "Europe/Berlin,-60,-120,GMT+0100";
const NEW_YORK: &str = "America/New_York,300,240,GMT-0500";

fn load(zone: &str, timezone: Option<&str>) -> Result<Page, String> {
    let mut p = untra_profile::load(WINDOWS).expect("пример профиля");
    p.locale.timezone = zone.into();
    Page::load_with(
        b"<!DOCTYPE html><iframe></iframe>",
        LoadOptions {
            url: Some(Url::parse("https://a.test/").expect("URL")),
            profile: Some(Arc::new(p)),
            emulation: Some(Emulation { timezone: timezone.map(str::to_owned), ..Emulation::NONE }),
            ..LoadOptions::DEFAULT
        },
    )
}

fn page(zone: &str, timezone: Option<&str>) -> Page {
    load(zone, timezone).expect("загрузка")
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn probe(p: &mut Page) -> String {
    p.evaluate(&format!("{PROBE}()")).expect("проба")
}

/// Окно, кадр, работающий воркер и воркер, созданный после смены; затем снятие.
#[test]
fn override_reaches_window_frame_and_workers() {
    let mut p = page("Europe/Berlin", None);
    p.evaluate(&format!(
        "var log = [], start = () => {{ const w = new Worker('data:text/javascript,' + encodeURIComponent(
            'onmessage = () => postMessage((' + {PROBE}.toString() + ')()); postMessage(\"ready\")'));
            w.onmessage = e => log.push(e.data); return w; }}, old = start(); 0"
    ))
    .expect("воркер");
    run(&mut p);
    p.evaluate("old.postMessage(0)").expect("сообщение");
    run(&mut p);
    assert_eq!(p.evaluate("log.join('|')").expect("журнал"), format!("ready|{BERLIN}"));
    for (zone, want) in [(Some("Asia/Tokyo"), TOKYO), (None, BERLIN)] {
        p.set_timezone_override(zone).expect("пояс");
        assert_eq!(probe(&mut p), want);
        assert_eq!(p.evaluate(&format!("frames[0].eval('(' + {PROBE}.toString() + ')()')")).expect("кадр"), want);
        p.evaluate("log = []; old.postMessage(0)").expect("сообщение");
        run(&mut p);
        p.evaluate("var fresh = start()").expect("воркер");
        run(&mut p);
        p.evaluate("fresh.postMessage(0)").expect("сообщение");
        run(&mut p);
        assert_eq!(p.evaluate("log.join('|')").expect("журнал"), format!("{want}|ready|{want}"));
    }
}

/// Неизвестный пояс — ошибка без изменений; переопределение из параметров загрузки действует до
/// первого скрипта (навигация), неизвестное — отказ загрузки.
#[test]
fn unknown_zone_is_refused_and_navigation_keeps_the_override() {
    let mut p = page("Europe/Berlin", Some("Asia/Tokyo"));
    assert_eq!(probe(&mut p), TOKYO);
    assert!(p.set_timezone_override(Some("No/Such_Zone")).is_err());
    assert_eq!(probe(&mut p), TOKYO);
    assert_eq!(p.emulation().timezone.as_deref(), Some("Asia/Tokyo"));
    drop(p);
    let err = load("Europe/Berlin", Some("No/Such_Zone")).map(|_| ()).unwrap_err();
    assert!(err.contains("No/Such_Zone"), "{err}");
}

/// Страница другого потока с другим профилем: ни загрузка соседа, ни его переопределение её пояс не меняют.
#[test]
fn other_pages_keep_their_zone() {
    let (to, orders) = mpsc::channel::<()>();
    let (answer, answers) = mpsc::channel();
    let th = std::thread::spawn(move || {
        let mut p = page("America/New_York", None);
        answer.send(probe(&mut p)).expect("тест");
        while orders.recv().is_ok() {
            run(&mut p);
            answer.send(probe(&mut p)).expect("тест");
        }
    });
    assert_eq!(answers.recv().expect("сосед"), NEW_YORK);
    let mut p = page("Europe/Berlin", None);
    for zone in [None, Some("Asia/Tokyo"), None] {
        p.set_timezone_override(zone).expect("пояс");
        to.send(()).expect("сосед");
        assert_eq!(answers.recv().expect("сосед"), NEW_YORK, "{zone:?}");
    }
    assert_eq!(probe(&mut p), BERLIN);
    drop(to);
    th.join().expect("сосед");
}
