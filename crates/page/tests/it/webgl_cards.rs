//! WebGL 1 у профилей с видеокартой (ADR 159): записанное в `gpu.*` страница читает через `getParameter`,
//! `getShaderPrecisionFormat` и список расширений, сцена видна на снимке. Запись — `untra_profile::edit::apply`,
//! тот же путь, что у `untra profile set`. Пределы и точности страница видит из профиля и тогда, когда они выше
//! умений рендерера (ANGLE + SwiftShader).
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, RunLimits, ScreenshotParams, Url};
use untra_profile::Profile;
use untra_profile::r#gen::{GpuChoice, Opts, generate};

use super::webgl_frame::SCENE;
use super::webgl_triangle::{angle, swiftshader_profile};

const NVIDIA: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref-nvidia-graphite.json");
const AMD: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json");

/// Карты нет в каталоге: значения не могут прийти из него по строке.
const VENDOR: &str = "Google Inc. (Acme)";
const RENDERER: &str = "ANGLE (Acme, Acme Vision 9 (0x0000ACE1) Direct3D11 vs_5_0 ps_5_0, D3D11)";

fn write<K: AsRef<str>, V: AsRef<str>>(text: &str, pairs: &[(K, V)]) -> String {
    let pairs: Vec<_> = pairs.iter().map(|(k, v)| (k.as_ref().to_string(), v.as_ref().to_string())).collect();
    untra_profile::edit::apply(text, &pairs).unwrap_or_else(|e| panic!("правка профиля: {e}"))
}

/// Профиль `text` со строками чужой карты.
fn card(text: &str) -> String {
    write(text, &[("gpu.unmasked_vendor", VENDOR), ("gpu.unmasked_renderer", RENDERER)])
}

fn profile(text: &str) -> Profile {
    untra_profile::load(text).expect("профиль")
}

fn load(html: &str, profile: Profile) -> Page {
    angle();
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

const READ: &str = "<!DOCTYPE html><body><script>var gl = api => document.createElement('canvas').getContext(api);
    var show = v => v !== null && typeof v === 'object' ? [...v].join() : String(v);</script>";

fn page(text: &str) -> Page {
    load(READ, profile(text))
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Строки — массивом литералов JS.
fn js_list<'t>(types: impl Iterator<Item = &'t str>) -> String {
    format!("[{}]", types.map(|t| format!("{t:?}")).collect::<Vec<_>>().join(","))
}

fn read_strings(p: &mut Page, api: &str) -> String {
    ev(
        p,
        &format!(
            "(() => {{ const g = gl('{api}'); if (!g) return 'null'; const e = g.getExtension('WEBGL_debug_renderer_info'); \
             return [e.UNMASKED_VENDOR_WEBGL, e.UNMASKED_RENDERER_WEBGL, g.VENDOR, g.RENDERER].map(n => g.getParameter(n)).join('; ') }})()"
        ),
    )
}

/// `ИМЯ=значение` пределов `names` контекста `api`; `ext` — расширение, которое их открывает.
fn read_limits<'n>(p: &mut Page, api: &str, ext: &str, names: impl Iterator<Item = &'n str>) -> String {
    ev(
        p,
        &format!(
            "(() => {{ const g = gl('{api}'); if (!g) return 'null'; const e = g.getExtension('{ext}'); \
             return {}.map(n => n + '=' + show(g.getParameter(g[n] ?? e[n]))).join('; ') }})()",
            js_list(names)
        ),
    )
}

/// `ИМЯ=значение` по записи JSON: `[1,512]` — `1,512`.
fn limits_text(limits: &[(&str, String)]) -> String {
    limits.iter().map(|(n, v)| format!("{n}={}", v.trim_matches(['[', ']']))).collect::<Vec<_>>().join("; ")
}

fn read_precisions(p: &mut Page, api: &str) -> String {
    ev(
        p,
        &format!(
            "(() => {{ const g = gl('{api}'); if (!g) return 'null'; \
             return ['VERTEX_SHADER', 'FRAGMENT_SHADER'].map(s => \
                ['LOW_FLOAT', 'MEDIUM_FLOAT', 'HIGH_FLOAT', 'LOW_INT', 'MEDIUM_INT', 'HIGH_INT'].map(k => {{ \
                    const f = g.getShaderPrecisionFormat(g[s], g[k]); \
                    return [f.rangeMin, f.rangeMax, f.precision].join('/') }}).join()).join('; ') }})()"
        ),
    )
}

/// Точности: JSON раздела `shader_precisions` и ответ [`read_precisions`].
fn precisions(vertex: [(i32, i32, i32); 6], fragment: [(i32, i32, i32); 6]) -> (String, String) {
    let kinds = ["low_float", "medium_float", "high_float", "low_int", "medium_int", "high_int"];
    let stage = |v: &[(i32, i32, i32); 6]| {
        let cells = kinds.iter().zip(v).map(|(k, (a, b, c))| format!(r#""{k}":{{"range_min":{a},"range_max":{b},"precision":{c}}}"#));
        format!("{{{}}}", cells.collect::<Vec<_>>().join(","))
    };
    let shown = |v: &[(i32, i32, i32); 6]| v.map(|(a, b, c)| format!("{a}/{b}/{c}")).join(",");
    (
        format!(r#"{{"vertex":{},"fragment":{}}}"#, stage(&vertex), stage(&fragment)),
        format!("{}; {}", shown(&vertex), shown(&fragment)),
    )
}

#[test]
fn webgl_strings_are_the_written_ones() {
    for base in [NVIDIA, AMD] {
        assert_eq!(read_strings(&mut page(&card(base)), "webgl"), format!("{VENDOR}; {RENDERER}; WebKit; WebKit WebGL"));
    }
}

/// Все числа разные: перепутанные пределы видны.
#[test]
fn webgl_limits_are_the_written_ones() {
    let limits = [
        ("MAX_TEXTURE_SIZE", "4096"),
        ("MAX_CUBE_MAP_TEXTURE_SIZE", "2048"),
        ("MAX_RENDERBUFFER_SIZE", "5120"),
        ("MAX_VERTEX_ATTRIBS", "12"),
        ("MAX_VERTEX_UNIFORM_VECTORS", "1000"),
        ("MAX_FRAGMENT_UNIFORM_VECTORS", "500"),
        ("MAX_VARYING_VECTORS", "15"),
        ("MAX_COMBINED_TEXTURE_IMAGE_UNITS", "24"),
        ("MAX_VERTEX_TEXTURE_IMAGE_UNITS", "9"),
        ("MAX_TEXTURE_IMAGE_UNITS", "14"),
        ("ALIASED_POINT_SIZE_RANGE", "[1,512]"),
        ("MAX_VIEWPORT_DIMS", "[4096,3072]"),
    ];
    let mut pairs = vec![("gpu.webgl.params.MAX_TEXTURE_MAX_ANISOTROPY_EXT".to_string(), "8")];
    pairs.extend(limits.map(|(name, value)| (format!("gpu.webgl.params.{name}"), value)));
    let mut want = limits.map(|(n, v)| (n, v.to_string())).to_vec();
    want.push(("MAX_TEXTURE_MAX_ANISOTROPY_EXT", "8".into()));
    let mut p = page(&write(&card(NVIDIA), &pairs));
    let names = want.iter().map(|(n, _)| *n);
    assert_eq!(read_limits(&mut p, "webgl", "EXT_texture_filter_anisotropic", names), limits_text(&want));
}

/// Пределы `WEBGL_draw_buffers` — тоже из профиля.
#[test]
fn webgl_draw_buffers_limits_are_the_written_ones() {
    let limits = [("MAX_COLOR_ATTACHMENTS_WEBGL", "6".to_string()), ("MAX_DRAW_BUFFERS_WEBGL", "4".to_string())];
    let pairs = limits.clone().map(|(n, v)| (format!("gpu.webgl.params.{n}"), v));
    let mut p = page(&write(&card(NVIDIA), &pairs));
    assert_eq!(read_limits(&mut p, "webgl", "WEBGL_draw_buffers", limits.iter().map(|(n, _)| *n)), limits_text(&limits));
}

/// Списки расширений профиля у контекстов `webgl` и `webgl2`.
fn listed(prof: &Profile) -> [(&'static str, Vec<String>); 2] {
    let gpu = &prof.gpu;
    [("webgl", &gpu.webgl), ("webgl2", &gpu.webgl2)]
        .map(|(api, snap)| (api, snap.as_ref().expect("снимок контекста").extensions.clone()))
}

/// Пишет в профиль `text` список эталона NVIDIA задом наперёд без `EXT_texture_filter_anisotropic`:
/// страница видит его состав и порядок минус то, чего нет у рендерера (список снят с Chrome на
/// SwiftShader); `getExtension` даёт объект видимому имени и `null` убранному.
fn check_extensions(text: &str, apis: &[&str]) {
    const REMOVED: &str = "EXT_texture_filter_anisotropic";
    for ((api, card), (_, renderer)) in listed(&profile(NVIDIA)).into_iter().zip(listed(&swiftshader_profile())) {
        if !apis.contains(&api) {
            continue;
        }
        assert!(card.iter().any(|e| e == REMOVED) && renderer.iter().any(|e| e == REMOVED), "{api}: убирать нечего");
        let written: Vec<_> = card.into_iter().rev().filter(|e| e != REMOVED).collect();
        let (seen, unable): (Vec<_>, Vec<_>) = written.iter().cloned().partition(|e| renderer.contains(e));
        assert!(!unable.is_empty(), "{api}: рендерер умеет всё, случай пуст");

        let mut p = page(&write(text, &[(format!("gpu.{api}.extensions"), written.join(","))]));
        let hidden = [unable, vec![REMOVED.to_string()]].concat();
        let src = format!(
            "(() => {{ const g = gl('{api}'); if (!g) return 'null'; \
             const kind = names => names.split(',').map(n => {{ const e = g.getExtension(n); \
                return n + (e === null ? '=null' : '=' + typeof e) }}).join(); \
             return [g.getSupportedExtensions().join(), kind('{}'), kind('{}'), \
                     g.getSupportedExtensions().join()].join('; ') }})()",
            seen.join(","),
            hidden.join(","),
        );
        let kinds = |names: &[String], kind: &str| names.iter().map(|n| format!("{n}={kind}")).collect::<Vec<_>>().join(",");
        let list = seen.join(",");
        let want = [list.clone(), kinds(&seen, "object"), kinds(&hidden, "null"), list].join("; ");
        assert_eq!(ev(&mut p, &src), want, "{api}");
    }
}

#[test]
fn webgl_extensions_are_the_written_ones_the_renderer_has() {
    check_extensions(&card(NVIDIA), &["webgl"]);
}

/// У каждой ячейки своё значение; `lowp` и `mediump` вершинного — выше, чем у рендерера.
#[test]
fn webgl_precisions_are_the_written_ones() {
    let (json, shown) = precisions(
        [(62, 62, 16), (127, 127, 23), (126, 126, 22), (8, 7, 0), (31, 30, 0), (24, 23, 0)],
        [(9, 9, 7), (13, 13, 10), (30, 31, 18), (9, 8, 0), (16, 15, 0), (23, 22, 0)],
    );
    let mut p = page(&write(&card(NVIDIA), &[("gpu.webgl.shader_precisions", &json)]));
    assert_eq!(read_precisions(&mut p, "webgl"), shown);
}

/// Правка одного поля после записи карты главнее, остальное — карта.
#[test]
fn webgl_single_edit_wins_over_the_card() {
    let renderer = RENDERER.replace("Vision 9", "Vision 10");
    let text = write(
        &card(NVIDIA),
        &[("gpu.unmasked_renderer", renderer.as_str()), ("gpu.webgl.params.MAX_TEXTURE_MAX_ANISOTROPY_EXT", "4")],
    );
    let mut p = page(&text);
    assert_eq!(read_strings(&mut p, "webgl"), format!("{VENDOR}; {renderer}; WebKit; WebKit WebGL"));
    let names = ["MAX_TEXTURE_MAX_ANISOTROPY_EXT", "MAX_VERTEX_ATTRIBS"];
    assert_eq!(
        read_limits(&mut p, "webgl", "EXT_texture_filter_anisotropic", names.into_iter()),
        "MAX_TEXTURE_MAX_ANISOTROPY_EXT=4; MAX_VERTEX_ATTRIBS=16"
    );
}

/// Профиль карты без правок: строки, пределы и точности — его, и после страницы с чужой картой.
#[test]
fn webgl_unedited_card_is_the_profile() {
    const NAMES: [&str; 14] = [
        "MAX_TEXTURE_SIZE",
        "MAX_RENDERBUFFER_SIZE",
        "MAX_VIEWPORT_DIMS",
        "ALIASED_LINE_WIDTH_RANGE",
        "ALIASED_POINT_SIZE_RANGE",
        "MAX_CUBE_MAP_TEXTURE_SIZE",
        "MAX_VERTEX_ATTRIBS",
        "MAX_VERTEX_UNIFORM_VECTORS",
        "MAX_FRAGMENT_UNIFORM_VECTORS",
        "MAX_VARYING_VECTORS",
        "MAX_COMBINED_TEXTURE_IMAGE_UNITS",
        "MAX_VERTEX_TEXTURE_IMAGE_UNITS",
        "MAX_TEXTURE_IMAGE_UNITS",
        "MAX_TEXTURE_MAX_ANISOTROPY_EXT",
    ];
    for base in [NVIDIA, AMD] {
        let own = profile(base);
        let snap = own.gpu.webgl.as_ref().expect("снимок WebGL");
        read_strings(&mut page(&card(base)), "webgl");
        let mut p = page(base);
        let strings = [&own.gpu.unmasked_vendor, &own.gpu.unmasked_renderer].map(|s| s.as_deref().expect("строка карты"));
        assert_eq!(read_strings(&mut p, "webgl"), format!("{}; WebKit; WebKit WebGL", strings.join("; ")));

        let want = NAMES.map(|n| (n, snap.params[n].to_string()));
        assert_eq!(read_limits(&mut p, "webgl", "EXT_texture_filter_anisotropic", NAMES.into_iter()), limits_text(&want));

        // Оба эталона Windows: у всех вещественных 127/127/23, у всех целых 31/30/0.
        let stage = "127/127/23,127/127/23,127/127/23,31/30/0,31/30/0,31/30/0";
        assert_eq!(read_precisions(&mut p, "webgl"), format!("{stage}; {stage}"));
    }
}

/// Профиль, который создаёт генератор (`untra profile new`, профиль по умолчанию): у каждой карты каталога
/// со снимком `webgl` есть и говорит её строками, сцена на снимке; `webgl2` — `null` (ADR 159 п. 8).
#[test]
fn generated_profile_draws() {
    for (gpu, seed) in [(GpuChoice::Any, 1), (GpuChoice::Nvidia, 2), (GpuChoice::Amd, 3)] {
        let own = generate(&Opts { seed, gpu, lang: None, tz: None, screen: None, class: None }).expect("профиль");
        let strings = [&own.gpu.unmasked_vendor, &own.gpu.unmasked_renderer].map(|s| s.as_deref().expect("строка карты").to_string());
        let mut p = load(READ, own.clone());
        assert_eq!(read_strings(&mut p, "webgl"), format!("{}; WebKit; WebKit WebGL", strings.join("; ")));
        assert_eq!(read_strings(&mut p, "webgl2"), "null");
        drop(p);

        let mut p = load(SCENE, own);
        p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: std::time::Duration::from_secs(60) });
        let ratio: u32 = ev(&mut p, "Math.round(devicePixelRatio * 100)").parse().expect("масштаб");
        let shot = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        let at = |x: u32, y: u32| shot.pixel(x * ratio / 100, y * ratio / 100).expect("пиксель");
        assert_eq!([at(20, 20), at(20, 60), at(80, 60)], [[200, 0, 0, 255], [0, 0, 220, 255], [0, 160, 0, 255]], "{}", strings[1]);
    }
}
