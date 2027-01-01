//! Язык и пояс ICU из профиля (`intl::apply`): страница, её `iframe` и воркер видят их, а не `TZ`/`LANG` хоста.
//! Состояние ICU общее на процесс, поэтому проверка — в дочернем процессе с чужими `TZ`/`LANG`.

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

const CASE_VAR: &str = "UNTRA_INTL_CASE";
const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");

/// Значения `Intl`/`Date`/`navigator` реалма через `|` — функция; её текст исполняется в каждом реалме.
const PROBE: &str = "(() => { const o = Intl.DateTimeFormat().resolvedOptions(), d = new Date(Date.UTC(2020, 0, 2, 3, 4, 5));
    return [o.locale, o.timeZone, new Date(2026, 0, 15, 12).getTimezoneOffset(), new Date(2026, 6, 15, 12).getTimezoneOffset(),
        d.toString(), navigator.language].join('|'); })";

/// Пояс, язык, смещения (минуты, `getTimezoneOffset`) в январе и июле, начало `new Date(Date.UTC(2020,0,2,3,4,5)).toString()`.
const CASES: [(&str, &str, &str, &str, &str); 2] = [
    ("Asia/Tokyo", "ja-JP", "-540", "-540", "Thu Jan 02 2020 12:04:05 GMT+0900"),
    ("Europe/Berlin", "de-DE", "-60", "-120", "Thu Jan 02 2020 04:04:05 GMT+0100"),
];

fn profile(zone: &str, lang: &str) -> Arc<untra_profile::Profile> {
    let mut p = untra_profile::load(WINDOWS).expect("пример профиля");
    p.locale.timezone = zone.into();
    p.locale.languages = vec![lang.into()];
    p.locale.ui = untra_profile::ui_locale::ui_locale(lang);
    Arc::new(p)
}

fn opts(profile: Arc<untra_profile::Profile>) -> LoadOptions {
    LoadOptions { url: Some(Url::parse("https://a.test/").expect("URL")), profile: Some(profile), ..LoadOptions::DEFAULT }
}

/// Тело дочернего процесса: загрузка и вывод значений окна, `iframe` и воркера строками `INTL:`.
fn child(case: &str) {
    let (zone, lang) = case.split_once('|').expect("случай");
    let mut p = Page::load_with(b"<!DOCTYPE html><iframe></iframe>", opts(profile(zone, lang))).expect("загрузка");
    let limits = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    p.run_until_idle(limits);
    let window = p.evaluate(&format!("{PROBE}()")).expect("окно");
    let frame = p.evaluate(&format!("frames[0].eval('(' + {PROBE}.toString() + ')()')")).expect("iframe");
    p.evaluate(&format!(
        "window.log = []; new Worker('data:text/javascript,' + encodeURIComponent('postMessage((' + {PROBE}.toString() + ')())'))
            .onmessage = e => log.push(e.data); 0"
    ))
    .expect("воркер");
    p.run_until_idle(limits);
    let worker = p.evaluate("log.join()").expect("ответ воркера");
    println!("INTL:{window}\nINTL:{frame}\nINTL:{worker}");
}

#[test]
fn profile_timezone_and_language_win_over_host() {
    if let Ok(case) = std::env::var(CASE_VAR) {
        return child(&case);
    }
    for (zone, lang, jan, jul, text) in CASES {
        let out = Command::new(std::env::current_exe().expect("путь теста"))
            .args(["--exact", "intl_profile::profile_timezone_and_language_win_over_host", "--nocapture", "--test-threads=1"])
            .env(CASE_VAR, format!("{zone}|{lang}"))
            .env("TZ", "America/New_York")
            .env("LANG", "en_US.UTF-8")
            .env("LC_ALL", "en_US.UTF-8")
            .output()
            .expect("дочерний процесс");
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(out.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
        let got: Vec<&str> = stdout.lines().filter_map(|l| l.split_once("INTL:").map(|(_, v)| v)).collect();
        assert_eq!(got.len(), 3, "нет ответа ребёнка: {stdout}");
        let f: Vec<&str> = got[0].split('|').collect();
        assert_eq!(f.len(), 6, "{}", got[0]);
        let short = lang.split('-').next().expect("язык");
        assert!(f[0].starts_with(short), "{zone}: язык ICU {}", got[0]);
        assert_eq!(f[1], zone, "{}", got[0]);
        assert_eq!((f[2], f[3]), (jan, jul), "{}", got[0]);
        assert!(f[4].starts_with(text), "{}", got[0]);
        assert_eq!(f[5], lang, "{}", got[0]);
        assert_eq!(got[1], got[0], "iframe");
        assert_eq!(got[2], got[0], "воркер");
    }
}

/// Пояс, которого ICU не знает, и пустой список языков — ошибка загрузки, не паника и не откат к хосту.
#[test]
fn unknown_timezone_or_empty_languages_fail_load() {
    let err = Page::load_with(b"<!DOCTYPE html>", opts(profile("Not/AZone", "en-US"))).map(|_| ()).unwrap_err();
    assert!(err.contains("Not/AZone"), "{err}");
    let mut p = untra_profile::load(WINDOWS).expect("пример профиля");
    p.locale.languages.clear();
    let err = Page::load_with(b"<!DOCTYPE html>", opts(Arc::new(p))).map(|_| ()).unwrap_err();
    assert!(err.contains("languages"), "{err}");
}

/// Язык ICU — `locale.ui`, а не `languages[0]` (эталон 157: `resolvedOptions().locale` = `ru`, `navigator.language` = `ru-RU`).
#[test]
fn icu_locale_is_ui_locale_not_first_language() {
    if let Ok(case) = std::env::var(CASE_VAR) {
        if case != "ui" {
            return;
        }
        let mut p = untra_profile::load(WINDOWS).expect("пример профиля");
        p.locale.ui = "ru".into();
        p.locale.languages = vec!["ru-RU".into(), "ru".into()];
        let mut page = Page::load_with(b"<!DOCTYPE html>", opts(Arc::new(p))).expect("загрузка");
        let r = page.evaluate("Intl.DateTimeFormat().resolvedOptions().locale + '|' + navigator.language").expect("окно");
        println!("INTL:{r}");
        return;
    }
    let out = Command::new(std::env::current_exe().expect("путь теста"))
        .args(["--exact", "intl_profile::icu_locale_is_ui_locale_not_first_language", "--nocapture", "--test-threads=1"])
        .env(CASE_VAR, "ui")
        .env("LANG", "en_US.UTF-8")
        .output()
        .expect("дочерний процесс");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("INTL:ru|ru-RU"), "{stdout}");
}
