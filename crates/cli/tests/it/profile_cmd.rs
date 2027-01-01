//! `untra profile check|lint|show|get|set|fields`: обёртка над крейтом профиля, без своей логики.

use std::process::{Command, Output};

const EXAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-chrome157-nogpu.json");
const WINDOWS_GPU: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-chrome157.json");

fn untra(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_untra")).args(args).output().unwrap()
}

fn copy() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("my.json");
    std::fs::copy(EXAMPLE, &path).unwrap();
    (dir, path.to_str().unwrap().to_string())
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn check_accepts_shipped_profile() {
    let o = untra(&["profile", "check", EXAMPLE]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert!(out(&o).contains("the format is valid (sha256 "));
}

/// Шрифтов профиля нет в каталоге — `check` называет их в stderr; профиль при этом годен, код 0.
#[test]
fn check_names_profile_fonts_missing_on_the_machine() {
    let dir = tempfile::tempdir().unwrap();
    let ttf = concat!(env!("CARGO_MANIFEST_DIR"), "/../gfx/tests/data/webfont/KaTeX_Main-Regular.ttf");
    std::fs::copy(ttf, dir.path().join("one.ttf")).unwrap();
    let o = untra(&["--fonts-dir", dir.path().to_str().unwrap(), "profile", "check", EXAMPLE]);
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(0), "{}{err}", out(&o));
    let line = err.lines().find(|l| l.contains("fonts.families of the profile are not in the font directory")).expect(&err);
    assert!(line.starts_with("untra: warning: ") && line.contains("Arial"), "{line}");
}

#[test]
fn show_is_a_short_summary() {
    let o = untra(&["profile", "show", EXAMPLE]);
    assert_eq!(o.status.code(), Some(0));
    let text = out(&o);
    let n = text.lines().count();
    assert!((15..=20).contains(&n), "{n} строк:\n{text}");
    for key in ["UA", "platform", "languages", "timezone", "screen", "window", "cores", "memory", "gpu", "fonts", "sha256"] {
        assert!(text.lines().any(|l| l.starts_with(key)), "нет «{key}»:\n{text}");
    }
}

#[test]
fn set_changes_allowed_fields_and_keeps_profile_consistent() {
    let (_d, f) = copy();
    let o = untra(&["profile", "set", &f, "locale.languages=de-DE,en-US", "locale.timezone=Europe/Berlin", "navigator.hardware_concurrency=8", "screen.window.screen_x=0"]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let c = untra(&["profile", "check", &f]);
    assert_eq!(c.status.code(), Some(0), "{}", out(&c));
    let shown = out(&untra(&["profile", "show", &f]));
    assert!(shown.contains("de-DE, en-US") && shown.contains("de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7"), "{shown}");
    assert!(shown.contains("Europe/Berlin"));
}

#[test]
fn set_format_error_leaves_file_untouched() {
    let (_d, f) = copy();
    let before = std::fs::read(&f).unwrap();
    for arg in ["locale.timezone=Europe/Atlantis", "navigator.device_memory=\"x\"", "navigator.hardware_concurrency=500", "screen.device_pixel_ratio=0", "locale.languages=ru_RU"] {
        let o = untra(&["profile", "set", &f, arg]);
        assert_eq!(o.status.code(), Some(1), "{arg}");
        assert!(String::from_utf8_lossy(&o.stderr).contains("rule "), "{arg}");
        assert_eq!(std::fs::read(&f).unwrap(), before, "{arg}");
    }
}

#[test]
fn set_refuses_what_is_not_configurable() {
    let (_d, f) = copy();
    let before = std::fs::read(&f).unwrap();
    for (arg, why) in [
        ("net.tls_profile=x", "`net.tls_profile` is not configurable:"),
        ("net.http2_profile=x", "`net.http2_profile` is not configurable:"),
        ("net.trust_anchor_ids=1.2", "`net.trust_anchor_ids` is not configurable:"),
        ("net.server_padding=16", "`net.server_padding` is not configurable:"),
        ("net.header_order=x", "`net.header_order` is not configurable yet"),
        ("nope=1", "no field `nope`"),
        ("navigator.device_memory=x", "cannot be parsed"),
        ("gpu=intel-uhd-620", "there is no captured snapshot of this Intel generation"),
        ("gpu=nope", "valid ids: "),
    ] {
        let o = untra(&["profile", "set", &f, arg]);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(!o.status.success() && err.contains(why), "{arg}: {:?} {err}", o.status);
        assert_eq!(std::fs::read(&f).unwrap(), before, "{arg}");
    }
    assert_eq!(untra(&["profile", "set", &f]).status.code(), Some(2));
    assert_eq!(untra(&["profile", "set", &f, "novalue"]).status.code(), Some(2));
}

/// `gpu=<id>`: карта другого вендора и вместо карты не из каталога; что пропало — в stderr, готовым для `set` видом.
#[test]
fn set_gpu_replaces_any_card_and_names_what_gave_way() {
    let (_d, f) = copy();
    let set = |args: &[&str]| {
        let o = untra(&[&["profile", "set", &f], args].concat());
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(o.status.success(), "{args:?}: {err}");
        err
    };
    let get = |key: &str| String::from_utf8_lossy(&untra(&["profile", "get", &f, key]).stdout).trim().to_string();
    for file in [None, Some(WINDOWS_GPU)] {
        if let Some(file) = file {
            std::fs::copy(file, &f).unwrap();
        }
        let err = set(&["gpu=amd-rx-6600"]);
        assert!(err.contains("replaced as a whole") && err.contains("not kept"), "{err}");
        assert!(get("gpu.unmasked_renderer").contains("RX 6600"));
    }

    std::fs::remove_file(&f).unwrap();
    let new = untra(&["profile", "new", "--seed", "1", "--gpu", "nvidia", "--class", "desktop", "-o", &f]);
    assert!(new.status.success());
    set(&["gpu.unmasked_vendor=It's me", "locale.timezone=Europe/Berlin"]);
    // Правка поля в той же команде сильнее карты, в каком бы порядке их ни записали.
    let err = set(&["gpu.webgl2.params.MAX_SAMPLES=2", "gpu=amd-rx-6600"]);
    assert!(err.contains(r#"'gpu.unmasked_vendor="It'\''s me"'"#), "{err}");
    assert!(!err.contains("MAX_SAMPLES") && !err.contains("timezone"), "{err}");
    assert_eq!(get("gpu.webgl2.params.MAX_SAMPLES"), "2");
    assert!(get("locale.timezone").contains("Europe/Berlin"));
    // `UNMASKED_*` пишется в действующее поле, `show` печатает то, что видит страница.
    let err = set(&["gpu.webgl2.params.UNMASKED_VENDOR_WEBGL=Any", "gpu.webgl.params.VERSION=WebGL 1.0 (Any)"]);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("is written to gpu.unmasked_vendor"), "{err}");
    let shown = String::from_utf8_lossy(&untra(&["profile", "show", &f]).stdout).into_owned();
    assert!(shown.contains("gpu       Any / ") && shown.contains("WebGL     WebGL 1.0 (Any); WebGL 2.0 ("), "{shown}");
    // Поле, которого движок не читает, пишется с предупреждением — по пометке схемы.
    let err = set(&["gpu.params.max_texture_size=4096", "locale.timezone=Europe/Paris"]);
    assert!(err.contains("warning: gpu.params.max_texture_size") && err.contains("gpu.webgl2"), "{err}");
    assert!(!err.contains("timezone"), "{err}");
    // Без ручных правок карты сообщать не о чем.
    assert!(set(&["gpu=intel-iris-xe-tgl"]).contains("MAX_SAMPLES=2"));
    assert_eq!(set(&["gpu=nvidia-rtx-3060"]), "");
}

/// Любое поле: `set` пишет, `get` отдаёт, `lint` называет несочетаемое и ничего не запрещает.
#[test]
fn any_field_is_set_and_read_back() {
    let (_d, f) = copy();
    let agent = "Mozilla/5.0 (X11; Linux x86_64) Any/1.0";
    for (path, value) in [
        ("net.user_agent", agent),
        ("navigator.hardware_concurrency", "200"),
        ("features.media_queries.prefers_color_scheme", "dark"),
        ("navigator.do_not_track", "1"),
        ("privacy.do_not_track", "0"),
        ("privacy.global_privacy_control", "true"),
        ("machine.cpu_name", "AMD Ryzen 7 9700X"),
    ] {
        let o = untra(&["profile", "set", &f, &format!("{path}={value}")]);
        assert_eq!(o.status.code(), Some(0), "{path}: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(out(&untra(&["profile", "get", &f, path])).trim_end(), value, "{path}");
    }
    assert_eq!(untra(&["profile", "get", &f, "nope"]).status.code(), Some(2));

    let check = untra(&["profile", "check", &f]);
    assert_eq!(check.status.code(), Some(0), "{}", out(&check));
    let lint = untra(&["profile", "lint", &f]);
    assert_eq!(lint.status.code(), Some(0));
    assert!(out(&lint).contains("[ua-ch-os]"), "{}", out(&lint));
    assert!(out(&untra(&["profile", "show", &f])).contains("AMD Ryzen 7 9700X: a note, sites do not see it"));
}

/// Число потоков, записанное командой, читают и страница, и её воркер.
#[test]
fn page_and_worker_read_the_thread_count_that_was_set() {
    use std::io::{Read, Write};
    let (_d, f) = copy();
    let o = untra(&["profile", "set", &f, "navigator.hardware_concurrency=200"]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = s.read(&mut [0u8; 4096]);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 15\r\nConnection: close\r\n\r\n<!DOCTYPE html>");
        }
    });
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    let read = "new Promise((done, failed) => {
        const w = new Worker(URL.createObjectURL(new Blob(['postMessage(navigator.hardwareConcurrency)'])));
        w.onmessage = e => done([navigator.hardwareConcurrency, e.data]);
        w.onerror = e => failed(new Error('worker: ' + e.message));
    })";
    let o = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" })
        .args(["fetch", &url, "--allow-private", "--profile", &f, "--eval", read])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap(), serde_json::json!([200, 200]));
}

const WINDOWS_REF: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Копия эталона Windows без `screen.refresh_rate` в файле `path`.
fn without_refresh_rate(path: &std::path::Path) {
    let mut p: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(WINDOWS_REF).unwrap()).unwrap();
    p["screen"]["refresh_rate"] = serde_json::Value::Null;
    std::fs::write(path, p.to_string()).unwrap();
}

/// Нет частоты кадров — совет, а не ошибка; пробел из `<имя>.gaps.txt` назван пробелом эталона.
#[test]
fn lint_names_missing_refresh_rate_and_known_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("ref.json");
    without_refresh_rate(&f);
    let lint = || {
        let o = untra(&["profile", "lint", f.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(0), "{}", out(&o));
        out(&o)
    };
    assert_eq!(untra(&["profile", "check", f.to_str().unwrap()]).status.code(), Some(0));
    let text = lint();
    assert!(text.contains("  [screen-refresh-rate] screen.refresh_rate is not captured: rAF and IntersectionObserver do not work"), "{text}");
    let gaps = std::fs::read_to_string(WINDOWS_REF.replace(".json", ".gaps.txt")).unwrap();
    std::fs::write(dir.path().join("ref.gaps.txt"), format!("{gaps}screen.refresh_rate  # убрана тестом\n")).unwrap();
    let text = lint();
    assert!(text.contains("  known reference gap [screen-refresh-rate]"), "{text}");
}

#[test]
fn run_loads_profile_without_refresh_rate_with_one_warning() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = "<!DOCTYPE html><title>t</title><p>x</p>";
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("p.json");
    without_refresh_rate(&f);
    let gate = option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty());
    let o = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if gate { "1" } else { "0" })
        .args(["run", &format!("http://127.0.0.1:{port}/p"), "--profile", f.to_str().unwrap(), "--allow-private", "--eval", "document.title"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{err}");
    assert_eq!(err.matches("screen.refresh_rate is not captured: rAF and IntersectionObserver do not work").count(), 1, "{err}");
}

/// Пояс, который принимает формат профиля, принимает и ICU движка; отвергнутый — отвергает; каждый пояс, который ICU
/// называет сам (`Intl.supportedValuesOf`, только канонические имена), формат знает. Умолчания ICU общие на
/// процесс, поэтому проверка — в дочернем.
#[test]
fn time_zones_of_the_format_are_those_of_icu() {
    const NAME: &str = "profile_cmd::time_zones_of_the_format_are_those_of_icu";
    if std::env::var_os("UNTRA_ZONES_CASE").is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap());
        let o = child.args(["--exact", NAME, "--nocapture"]).env("UNTRA_ZONES_CASE", "1").output().unwrap();
        assert!(o.status.success(), "{}{}", out(&o), String::from_utf8_lossy(&o.stderr));
        return;
    }
    let example = std::fs::read_to_string(EXAMPLE).unwrap();
    let mut p = untra_profile::load(&example).unwrap();
    let load = |p: &untra_profile::Profile| {
        let profile = Some(std::sync::Arc::new(p.clone()));
        untra_page::Page::load_with(b"", untra_page::LoadOptions { profile, ..untra_page::LoadOptions::DEFAULT })
    };
    let of_icu = load(&p).unwrap().evaluate("Intl.supportedValuesOf('timeZone').join(' ')").unwrap();
    assert!(of_icu.split(' ').count() > 300, "{of_icu}");
    let names = concat!(include_str!("../../../profile/src/iana_zones.txt"), include_str!("../../../profile/src/icu_zones.txt"));
    let offsets = "GMT+05:00 GMT+5 GMT+05 gmt-530 GMT+0530 GMT+53059 GMT+053059 GMT+5:30 GMT-05:30:15 GMT+23:59";
    let unknown = "Etc/Unknown Mars/Olympus GMT+ GMT+24 GMT+5:3 GMT+5:60 GMT+1234567 GMT+05: GMT+a UTC+5 +05:00 europe/berlin";
    let digits = load(&p)
        .unwrap()
        .evaluate(r"(() => { let r = []; for (let c = 0; c < 0x110000; c++) if (/^\p{Nd}$/u.test(String.fromCodePoint(c))) r.push(c); return r.join(' '); })()")
        .unwrap();
    let digits: Vec<String> = digits
        .split(' ')
        .map(|c| format!("GMT+{}", char::from_u32(c.parse().unwrap()).unwrap()))
        .chain(["GMT+٥", "GMT-٠٥:٣٠", "GMT+1５", "GMT+𝟎𝟓", "GMT+𝟎:30", "GMT+²", "GMT+五", "GMT+5：30"].map(String::from))
        .collect();
    assert!(digits.len() > 700, "{}", digits.len());
    let mut wrong = Vec::new();
    for zone in of_icu.split(' ').filter(|z| !names.split_whitespace().any(|n| n == *z)) {
        wrong.push(format!("{zone}: known to ICU, not to the format"));
    }
    let spelled = offsets.split(' ').chain(unknown.split(' ')).chain(digits.iter().map(String::as_str));
    for zone in names.split_whitespace().chain(spelled) {
        p.locale.timezone = zone.into();
        let format = untra_profile::check_format(&serde_json::to_string(&p).unwrap(), None).violations.is_empty();
        let icu = load(&p);
        if format != icu.is_ok() {
            wrong.push(format!("{zone}: format {format}, ICU {}", icu.is_ok()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `fields` печатает ту же таблицу, что лежит в `FIELDS.md`; `--json` — те же поля.
#[test]
fn fields_lists_every_field() {
    let o = untra(&["profile", "fields"]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(out(&o), include_str!("../../../profile/FIELDS.md"));
    let o = untra(&["profile", "fields", "--json"]);
    assert_eq!(o.status.code(), Some(0));
    let rows: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let row = |path: &str| rows.as_array().unwrap().iter().find(|r| r["path"] == path).unwrap_or_else(|| panic!("{path}")).clone();
    assert_eq!(row("navigator.device_memory")["site"], "yes");
    assert_eq!(row("input.keyboard_layout")["optional"], true);
    assert!(row("net.tls_profile")["locked"].as_str().unwrap().starts_with("is not configurable"));
    assert_eq!(untra(&["profile", "fields", "my.json"]).status.code(), Some(2));
}
