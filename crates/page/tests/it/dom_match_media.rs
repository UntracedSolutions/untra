//! `matchMedia` и `MediaQueryList` (CSSOM View §4.2, Blink `MediaQueryMatcher`,
//! `MediaQueryList`): сериализация запроса (ошибочный — `not all`), вычисление по медиа-среде
//! окна (профиль, переопределения DevTools, окно кадра), новый объект на каждый вызов, событие
//! `change` в шаге 10 кадра (после `resize`) при эмуляции и смене окна, устаревшие
//! `addListener`/`removeListener`, `MediaQueryListEvent`, сборка мусора, снятый кадр.
//! Ожидаемые значения среды — из профиля примера, не зашитые строки.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, Emulation, LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;
use untra_profile::types::{ColorScheme, HoverKind, PointerKind};

const LIMITS: RunLimits = RunLimits {
    max_tasks: 10_000,
    max_time: Duration::from_secs(5),
};

/// Профиль примера с частотой экрана (кадры — для событий).
fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = Some(60.0);
    p
}

fn load(html: &str, p: &Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(p.clone())),
        emulation: Some(Emulation::NONE),
        ..LoadOptions::DEFAULT
    };
    let mut page = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    page.run_until_idle(LIMITS);
    page
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn scheme(s: ColorScheme) -> &'static str {
    match s {
        ColorScheme::Light => "light",
        ColorScheme::Dark => "dark",
    }
}

#[test]
fn media_and_matches_like_chrome() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    let w = p.screen.window.inner_width;
    let q = |page: &mut Page, query: &str| {
        ev(page, &format!("(m => m.media + '|' + m.matches)(matchMedia({query:?}))"))
    };
    assert_eq!(q(&mut page, "(min-width: 100px)"), "(min-width: 100px)|true");
    assert_eq!(q(&mut page, &format!("(min-width: {}px)", w + 1)), format!("(min-width: {}px)|false", w + 1));
    assert_eq!(q(&mut page, &format!("(width: {w}px)")), format!("(width: {w}px)|true"));
    // Нормализация: регистр, пробелы, `and`.
    assert_eq!(q(&mut page, "  SCREEN   AND (MIN-WIDTH:100PX) "), "screen and (min-width: 100px)|true");
    assert_eq!(q(&mut page, "print"), "print|false");
    // Пустой список истинен.
    assert_eq!(q(&mut page, ""), "|true");
    // Ошибочный запрос — `not all`, остальные запросы списка сохраняются.
    assert_eq!(q(&mut page, "min-width: 100px"), "not all|false");
    assert_eq!(q(&mut page, "screen and"), "not all|false");
    assert_eq!(q(&mut page, "screen, print and"), "screen, not all|true");
    // Неизвестное в скобках — `<general-enclosed>`: сохраняется, вычисляется как «неизвестно».
    assert_eq!(q(&mut page, "(bogus-feature)"), "(bogus-feature)|false");

    let mq = &p.features.media_queries;
    let s = scheme(mq.prefers_color_scheme);
    assert_eq!(q(&mut page, &format!("(prefers-color-scheme: {s})")), format!("(prefers-color-scheme: {s})|true"));
    let hover = p.input.hover == HoverKind::Hover;
    assert_eq!(q(&mut page, "(hover: hover)"), format!("(hover: hover)|{hover}"));
    let fine = p.input.pointer == PointerKind::Fine;
    assert_eq!(q(&mut page, "(pointer:fine)"), format!("(pointer: fine)|{fine}"));
}

#[test]
fn new_object_per_call_and_shape() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    let out = ev(
        &mut page,
        "var a = matchMedia('all'), b = matchMedia('all'); \
         [a === b, Object.prototype.toString.call(a), a instanceof EventTarget, \
          Object.getPrototypeOf(a) === MediaQueryList.prototype, a.onchange, \
          typeof a.addListener, typeof a.removeListener].join()",
    );
    assert_eq!(out, "false,[object MediaQueryList],true,true,,function,function");
    let ev_out = ev(
        &mut page,
        "var e = new MediaQueryListEvent('change', {media: '(x)', matches: true}); \
         var d = new MediaQueryListEvent('change'); \
         [e.media, e.matches, e.isTrusted, d.media === '', d.matches, e instanceof Event].join()",
    );
    assert_eq!(ev_out, "(x),true,false,true,false,true");
}

#[test]
fn change_on_emulated_media_in_frame() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    let s = scheme(p.features.media_queries.prefers_color_scheme);
    let other = if s == "dark" { "light" } else { "dark" };
    ev(
        &mut page,
        &format!(
            "window.log = []; window.m = matchMedia('(prefers-color-scheme: {s})'); \
             window.n = matchMedia('(prefers-color-scheme: {other})'); \
             var f = e => log.push('legacy:' + e.matches); \
             m.addEventListener('change', e => log.push(['m', e.matches, e.media, e.target === m, \
               e.isTrusted, e.bubbles, e.cancelable, e instanceof MediaQueryListEvent].join(':'))); \
             m.addListener(f); m.addListener(f); \
             n.onchange = e => log.push('n:' + e.matches); 0"
        ),
    );
    page.set_emulated_media("", vec![("prefers-color-scheme".to_owned(), other.to_owned())]);
    // Событие — в кадре, не синхронно. `matches` до пересчёта стиля здесь не читается: оно забрало бы
    // событие себе (съёмка Chrome — `matches_before_style_takes_the_change`).
    assert_eq!(ev(&mut page, "log.join()"), "");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "[m.matches, n.matches].join()"), "false,true");
    assert_eq!(
        ev(&mut page, "log.join()"),
        format!("m:false:(prefers-color-scheme: {s}):true:true:false:false:true,legacy:false,n:true")
    );

    // Тот же результат — событий нет; `removeListener` снимает устаревший слушатель.
    page.set_emulated_media("", vec![("prefers-color-scheme".to_owned(), other.to_owned())]);
    page.run_until_idle(LIMITS);
    ev(&mut page, "log = []; m.removeListener(f); n.onchange = null; 0");
    page.set_emulated_media("", Vec::new());
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.join()"), format!("m:true:(prefers-color-scheme: {s}):true:true:false:false:true"));
}

/// Смена схемы помечает весь стиль, и списки сверяет его пересчёт: `matches`, прочитанный раньше,
/// уже новое и забирает `change` своего списка (Blink `MediaQueryList::matches` → `UpdateMatches`).
/// Снято 31.12.2026: Chrome for Testing 157.0.8103.78, Linux headless, `Emulation.setEmulatedMedia`,
/// обе стороны смены, по 10 повторов каждого порядка — ответы одинаковы.
#[test]
fn matches_before_style_takes_the_change() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    let s = scheme(p.features.media_queries.prefers_color_scheme);
    let other = if s == "dark" { "light" } else { "dark" };
    ev(
        &mut page,
        &format!(
            "window.log = []; window.lists = {{}}; \
             for (const s of ['{s}', '{other}']) (lists[s] = matchMedia('(prefers-color-scheme: ' + s + ')')).onchange = e => log.push(s + ':' + e.matches); 0"
        ),
    );
    let (mut old, mut new) = (s, other);
    for _ in 0..2 {
        // Читается до кадра → каким спискам приходит событие.
        let gone = format!("{old}:false");
        let came = format!("{new}:true");
        let both = format!("{gone},{came}");
        let cases = [
            ("[]", "", both.as_str()),
            ("[m.matches]", "false", came.as_str()),
            ("[n.matches]", "true", gone.as_str()),
            ("[m.matches, n.matches]", "false,true", ""),
            ("(getComputedStyle(document.body).color, [m.matches, n.matches])", "false,true", both.as_str()),
            ("(getComputedStyle(document.body), [m.matches, n.matches])", "false,true", ""),
            ("(r => (getComputedStyle(document.body).color, r))([m.matches, n.matches])", "false,true", ""),
        ];
        for (read, answer, events) in cases {
            page.set_emulated_media("", vec![("prefers-color-scheme".to_owned(), old.to_owned())]);
            page.run_until_idle(LIMITS);
            ev(&mut page, "log.length = 0; 0");
            page.set_emulated_media("", vec![("prefers-color-scheme".to_owned(), new.to_owned())]);
            let got = ev(&mut page, &format!("((m, n) => String({read}))(lists.{old}, lists.{new})"));
            assert_eq!(got, answer, "{old} → {new}: {read}");
            page.run_until_idle(LIMITS);
            // Порядок событий — порядок создания списков.
            let mut want: Vec<&str> = events.split(',').filter(|e| !e.is_empty()).collect();
            want.sort_by_key(|e| !e.starts_with(s));
            assert_eq!(ev(&mut page, "log.join()"), want.join(","), "{old} → {new}: {read}");
        }
        (old, new) = (new, old);
    }
}

#[test]
fn change_after_resize_in_frame() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    let w = p.screen.window.inner_width;
    assert!(w > 600, "окно профиля шире 600 px");
    ev(
        &mut page,
        "window.log = []; addEventListener('resize', () => log.push('resize')); \
         var m = matchMedia('(min-width: 600px)'); \
         m.onchange = e => log.push('change:' + e.matches + ':' + innerWidth); 0",
    );
    let metrics = DeviceMetrics { width: 500, height: 400, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    page.set_device_metrics_override(metrics).expect("параметры");
    page.run_until_idle(LIMITS);
    // Шаг 8 (`resize`) раньше шага 10 (медиа-запросы).
    assert_eq!(ev(&mut page, "log.join()"), "resize,change:false:500");
    page.clear_device_metrics_override();
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.join()"), format!("resize,change:false:500,resize,change:true:{w}"));
}

#[test]
fn list_with_listener_survives_gc() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    ev(
        &mut page,
        "window.log = []; matchMedia('(max-width: 600px)').addEventListener('change', e => log.push(e.matches)); \
         matchMedia('(max-width: 601px)'); 0",
    );
    page.collect_garbage_precise();
    page.collect_garbage_precise();
    let metrics = DeviceMetrics { width: 500, height: 400, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    page.set_device_metrics_override(metrics).expect("параметры");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.join()"), "true");
}

#[test]
fn frame_viewport_and_detached_frame() {
    let p = profile();
    let mut page = load("<!DOCTYPE html><body><iframe></iframe>", &p);
    let out = ev(
        &mut page,
        "var w = frames[0]; var m = w.matchMedia('(max-width: 300px) and (min-width: 300px)'); \
         var r = [m.matches]; document.querySelector('iframe').remove(); \
         r.push(m.matches, w.matchMedia('all'), m.media); r.join()",
    );
    assert_eq!(out, "true,false,,(max-width: 300px) and (min-width: 300px)");
}

#[test]
fn style_media_like_blink() {
    let p = profile();
    let mut page = load("<!DOCTYPE html><html></html>", &p);
    let w = p.screen.window.inner_width;
    assert_eq!(ev(&mut page, "styleMedia === styleMedia && styleMedia.type"), "screen");
    assert_eq!(ev(&mut page, "styleMedia.matchMedium('(min-width: 100px)')"), "true");
    assert_eq!(ev(&mut page, &format!("styleMedia.matchMedium('(min-width: {}px)')", w + 1)), "false");
    assert_eq!(ev(&mut page, "styleMedia.matchMedium('print')"), "false");
    // Ошибочный запрос — `not all`.
    assert_eq!(ev(&mut page, "styleMedia.matchMedium('min-width: 100px')"), "false");
    assert_eq!(ev(&mut page, "Object.prototype.toString.call(styleMedia)"), "[object StyleMedia]");
}

#[test]
fn style_media_defaults_and_no_global() {
    let p = profile();
    let mut page = load("<!DOCTYPE html><html></html>", &p);
    // `matchMedium()` без аргумента — значение по умолчанию IDL `"undefined"` (неизвестный тип носителя).
    assert_eq!(ev(&mut page, "styleMedia.matchMedium() === styleMedia.matchMedium('undefined')"), "true");
    assert_eq!(ev(&mut page, "styleMedia.matchMedium()"), "false");
    // `[LegacyNoInterfaceObject]`: глобала нет, прототип — есть.
    assert_eq!(ev(&mut page, "typeof StyleMedia"), "undefined");
    assert_eq!(ev(&mut page, "Object.getPrototypeOf(styleMedia) !== Object.prototype"), "true");
}

#[test]
fn origin_agent_cluster_false_for_file() {
    let p = profile();
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("file:///tmp/page.html").expect("URL теста")),
        profile: Some(Arc::new(p.clone())),
        emulation: Some(Emulation::NONE),
        ..LoadOptions::DEFAULT
    };
    let mut page = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "originAgentCluster"), "false");
}

#[test]
fn crash_report_null_in_detached_frame() {
    let p = profile();
    let mut page = load("<!DOCTYPE html><body><iframe></iframe>", &p);
    let out = ev(
        &mut page,
        "var w = frames[0]; var r = [w.crashReport !== null]; \
         document.querySelector('iframe').remove(); r.push(w.crashReport); r.join()",
    );
    assert_eq!(out, "true,");
}

#[test]
fn window_flags_and_crash_report_like_blink() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    assert_eq!(ev(&mut page, "[originAgentCluster, credentialless, offscreenBuffering].join()"), "true,false,true");
    assert_eq!(ev(&mut page, "crashReport === crashReport"), "true");
    // `set` до `initialize` — `InvalidStateError`.
    assert_eq!(
        ev(&mut page, "try { crashReport.set('a', 'b'); 'нет' } catch (e) { e.name }"),
        "InvalidStateError"
    );
    // Размер больше предела — отклонение; повторный вызов — отклонение `InvalidStateError`.
    let r = ev(
        &mut page,
        "var log = []; crashReport.initialize(65537).catch(e => log.push(e.name)); \
         crashReport.initialize(1).catch(e => log.push(e.name)); 'ok'",
    );
    assert_eq!(r, "ok");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.join()"), "NotAllowedError,InvalidStateError");
}

#[test]
fn crash_report_buffer_appears_in_task_not_synchronously() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    // Как Blink (ответ браузера по Mojo): до разрешения промиса буфера нет.
    let out = ev(
        &mut page,
        "var log = []; var pr = crashReport.initialize(10).then(() => log.push('resolved')); \
         try { crashReport.set('a', 'b'); log.push('set') } catch (e) { log.push(e.name) } \
         Promise.resolve().then(() => { try { crashReport.set('a', 'b'); log.push('set') } catch (e) { log.push('micro:' + e.name) } }); 'ok'",
    );
    assert_eq!(out, "ok");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.join()"), "InvalidStateError,micro:InvalidStateError,resolved");
    assert_eq!(ev(&mut page, "crashReport.set('a', 'b'); 'ok'"), "ok");
}

#[test]
fn crash_report_storage_limits() {
    let p = profile();
    let mut page = load("<!DOCTYPE html>", &p);
    ev(&mut page, "crashReport.initialize(20)");
    page.run_until_idle(LIMITS);
    // Буфер 20 + 4 байта длины. `{"z":"` + значение + `"}`: 12 знаков — ровно 24, 13 — за границей.
    assert_eq!(ev(&mut page, "crashReport.set('z', 'x'.repeat(12)); 'ok'"), "ok");
    assert_eq!(
        ev(&mut page, "try { crashReport.set('z', 'x'.repeat(13)); 'нет' } catch (e) { e.name }"),
        "NotAllowedError"
    );
    // Неудачная запись удаляет ключ целиком (Blink `storage_.erase`): место освобождено.
    assert_eq!(ev(&mut page, "crashReport.set('k', 'v'); 'ok'"), "ok");
    assert_eq!(ev(&mut page, "crashReport.delete('k'); crashReport.set('z', 'x'.repeat(12)); 'ok'"), "ok");
}
