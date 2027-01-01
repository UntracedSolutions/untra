//! WebGL на странице (ADR 071, 072): сцена `crates/webgl/tests/chrome/triangle.html` под профилем
//! класса SwiftShader даёт тот же вывод, что Chrome 157 headless (`triangle.json`: sha256
//! `readPixels`, центр, угол, `getError` для WebGL1/2 × antialias). Профиль — эталон Linux x64
//! с разделом `gpu`, снятым там же, где сцена (`swiftshader-params.json`, Chrome 157 headless
//! `--use-angle=swiftshader-webgl`); преобразование — как `from_ref::webgl_context`.
//!
//! ANGLE — сборка ADR 071: `UNTRA_ANGLE_DIR`, по умолчанию `/Volumes/Untra/tools/angle/out/untra`;
//! нет каталога — тест падает (как `crates/webgl/tests/triangle.rs`); сборка — `crates/webgl/build-angle.sh`.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

pub(crate) const SCENE: &str = include_str!("../../../webgl/tests/chrome/triangle.html");
pub(crate) const CHROME: &str = include_str!("../../../webgl/tests/chrome/triangle.json");
const PARAMS: &str = include_str!("../../../webgl/tests/chrome/swiftshader-params.json");
const BASE: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

/// Каталог ANGLE; нет каталога — паника.
pub(crate) fn angle() -> PathBuf {
    let dir = std::env::var_os("UNTRA_ANGLE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Volumes/Untra/tools/angle/out/untra"));
    if !dir.is_dir() {
        panic!(
            "нет сборки ANGLE в {}: задайте UNTRA_ANGLE_DIR или соберите её через crates/webgl/build-angle.sh",
            dir.display()
        );
    }
    // Каталог на процесс; другой тест мог задать тот же.
    let _ = untra_page::set_angle_dir(&dir);
    dir
}

/// Значение (объект или массив JSON) после `"key":` в `text`, со сбалансированными скобками.
pub(crate) fn value_of<'t>(text: &'t str, key: &str) -> &'t str {
    let at = text.find(&format!("\"{key}\":")).unwrap_or_else(|| panic!("нет «{key}»")) + key.len() + 3;
    let rest = text[at..].trim_start();
    let (open, close) = if rest.starts_with('{') { ('{', '}') } else { ('[', ']') };
    let mut depth = 0;
    let mut in_str = false;
    for (i, ch) in rest.char_indices() {
        match ch {
            '"' if !rest[..i].ends_with('\\') => in_str = !in_str,
            c if c == open && !in_str => depth += 1,
            c if c == close && !in_str => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..=i];
                }
            }
            _ => {}
        }
    }
    panic!("незакрытое «{key}»")
}

/// Строка JSON (с кавычками) после `"key":` в `text`.
pub(crate) fn string_of<'t>(text: &'t str, key: &str) -> &'t str {
    let at = text.find(&format!("\"{key}\":")).unwrap_or_else(|| panic!("нет «{key}»")) + key.len() + 3;
    let rest = text[at..].trim_start();
    let end = rest[1..].find('"').expect("конец строки") + 2;
    &rest[..end]
}

/// Раздел снимка `webgl`/`webgl2` из `swiftshader-params.json` в виде `profile.gpu.webgl*`.
fn webgl_context(api: &str) -> String {
    let node = value_of(PARAMS, api);
    let prec = value_of(node, "shaderPrecision");
    let stage = |s: &str| {
        let kinds = ["low_float", "medium_float", "high_float", "low_int", "medium_int", "high_int"].map(|k| {
            let v = value_of(prec, &format!("{s}.{}", k.to_ascii_uppercase()));
            format!("\"{k}\":{}", v.replace("\"rangeMin\"", "\"range_min\"").replace("\"rangeMax\"", "\"range_max\""))
        });
        format!("\"{s}\":{{{}}}", kinds.join(","))
    };
    let mut attrs = value_of(node, "contextAttributes").to_string();
    for (from, to) in [
        ("failIfMajorPerformanceCaveat", "fail_if_major_performance_caveat"),
        ("powerPreference", "power_preference"),
        ("premultipliedAlpha", "premultiplied_alpha"),
        ("preserveDrawingBuffer", "preserve_drawing_buffer"),
        ("xrCompatible", "xr_compatible"),
    ] {
        attrs = attrs.replace(&format!("\"{from}\""), &format!("\"{to}\""));
    }
    format!(
        "{{\"params\":{},\"extensions\":{},\"shader_precisions\":{{{},{}}},\"context_attributes\":{attrs}}}",
        value_of(node, "params"),
        value_of(node, "extensions"),
        stage("vertex"),
        stage("fragment"),
    )
}

/// Эталон Linux x64 с разделом `gpu` класса SwiftShader (Chrome 157 headless).
pub(crate) fn swiftshader_profile() -> Profile {
    let unmasked = value_of(value_of(PARAMS, "webgl"), "unmasked");
    let gpu = format!(
        "{{\"unmasked_vendor\":{},\"unmasked_renderer\":{},\"webgl\":{},\"webgl2\":{}}}",
        string_of(unmasked, "vendor"),
        string_of(unmasked, "renderer"),
        webgl_context("webgl"),
        webgl_context("webgl2"),
    );
    let at = BASE.find("\"gpu\":").expect("gpu в эталоне");
    let old = value_of(&BASE[at..], "gpu");
    let text = BASE.replacen(old, &gpu, 1);
    untra_profile::load(&text).expect("профиль SwiftShader")
}

/// [`angle`] и контекст `webgl2` у страниц этого потока: в поставке он `null`, пока готовы не все
/// методы WebGL2 (ADR 159 п. 8).
pub(crate) fn angle_webgl2() {
    angle();
    untra_dom::allow_webgl2_for_testing(true);
}

fn run(profile: Option<Profile>, html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_millis(0) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn triangle_matches_chrome() {
    angle_webgl2();
    let mut p = run(Some(swiftshader_profile()), SCENE);
    assert_eq!(ev(&mut p, "document.getElementById('o').textContent"), CHROME.trim());
}

/// Описание устройства — из профиля и совпадает со снятым в Chrome: строки, пределы
/// (`Int32Array`), `UNMASKED_*` только после `getExtension`, список расширений, атрибуты контекста,
/// 12 точностей; режим контекста и один объект расширения на имя.
#[test]
fn description_matches_chrome() {
    angle_webgl2();
    let mut p = run(Some(swiftshader_profile()), "<!DOCTYPE html>");
    for api in ["webgl", "webgl2"] {
        let node = value_of(PARAMS, api);
        let src = format!(
            "(() => {{ const c = document.createElement('canvas'), gl = c.getContext('{api}');
             const prec = [];
             for (const s of ['VERTEX_SHADER', 'FRAGMENT_SHADER'])
               for (const k of ['LOW_FLOAT', 'MEDIUM_FLOAT', 'HIGH_FLOAT', 'LOW_INT', 'MEDIUM_INT', 'HIGH_INT']) {{
                 const f = gl.getShaderPrecisionFormat(gl[s], gl[k]);
                 prec.push(JSON.stringify({{rangeMin: f.rangeMin, rangeMax: f.rangeMax, precision: f.precision}}));
               }}
             const before = [gl.getParameter(0x9246), gl.getError()];
             const ext = gl.getExtension('webgl_debug_renderer_info');
             return JSON.stringify([
               c.getContext('{api}') === gl, c.getContext('2d'), c.getContext('{api}' === 'webgl' ? 'webgl2' : 'webgl'),
               Object.prototype.toString.call(gl), gl.getParameter(gl.VERSION), gl.getParameter(gl.MAX_TEXTURE_SIZE),
               gl.getParameter(gl.MAX_VIEWPORT_DIMS) instanceof Int32Array, Array.from(gl.getParameter(gl.MAX_VIEWPORT_DIMS)),
               before, ext === gl.getExtension('WEBGL_debug_renderer_info'), Object.prototype.toString.call(ext),
               gl.getParameter(ext.UNMASKED_RENDERER_WEBGL), gl.getError(),
               JSON.stringify(gl.getSupportedExtensions()), JSON.stringify(gl.getContextAttributes()), prec]); }})()"
        );
        let params = value_of(node, "params");
        let num = |key: &str| {
            let at = params.find(&format!("\"{key}\":")).expect("параметр") + key.len() + 3;
            params[at..].split([',', '}']).next().expect("значение").to_string()
        };
        let prec_src = value_of(node, "shaderPrecision");
        let prec: Vec<String> = ["vertex", "fragment"]
            .iter()
            .flat_map(|s| {
                ["LOW_FLOAT", "MEDIUM_FLOAT", "HIGH_FLOAT", "LOW_INT", "MEDIUM_INT", "HIGH_INT"]
                    .map(|k| format!("{:?}", value_of(prec_src, &format!("{s}.{k}"))))
            })
            .collect();
        let iface = if api == "webgl" { "WebGLRenderingContext" } else { "WebGL2RenderingContext" };
        let want = format!(
            "[true,null,null,\"[object {iface}]\",{},{},true,{},[null,1280],true,\"[object WebGLDebugRendererInfo]\",{},0,{:?},{:?},[{}]]",
            string_of(params, "VERSION"),
            num("MAX_TEXTURE_SIZE"),
            value_of(params, "MAX_VIEWPORT_DIMS"),
            string_of(value_of(node, "unmasked"), "renderer"),
            value_of(node, "extensions"),
            value_of(node, "contextAttributes"),
            prec.join(","),
        );
        assert_eq!(ev(&mut p, &src), want, "{api}");
    }
}

/// Без переключателя тестов `webgl2` — `null` и в `profile show` записан неработающим, а холст после
/// отказа отдаёт рабочий `webgl`. Свой поток: переключатель других тестов на нём не включён.
#[test]
fn webgl2_is_null_without_test_switch() {
    angle();
    let check = || {
        let profile = swiftshader_profile();
        let list = untra_dom::webgl_reduced(&profile.gpu, profile.gpu_class.as_ref()).expect("контекст есть");
        let off: Vec<_> = list.iter().filter(|r| r.name == "getContext").map(|r| (r.api, r.works.clone())).collect();
        assert_eq!(off, [("webgl2", None)]);
        let mut p = run(Some(profile), "<!DOCTYPE html>");
        let src = "(() => { const c = document.createElement('canvas'), two = c.getContext('webgl2'), gl = c.getContext('webgl');
             gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); const px = new Uint8Array(4);
             gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
             return [two === null, Object.prototype.toString.call(gl), px.join(' '), gl.getError()].join(); })()";
        assert_eq!(ev(&mut p, src), "true,[object WebGLRenderingContext],0 255 0 255,0");
    };
    std::thread::spawn(check).join().expect("поток проверки");
}

/// `webgl_reduced`: у снимка SwiftShader расхождений нет; предел выше рендерера, неизвестный движку предел
/// и чужое расширение — записи; у карты, пока контекст выключен, списка нет.
#[test]
fn webgl_reduced_lists_what_does_not_work() {
    untra_dom::allow_webgl2_for_testing(true);
    let list = |p: &Profile| untra_dom::webgl_reduced(&p.gpu, p.gpu_class.as_ref());
    let mut p = swiftshader_profile();
    assert_eq!(list(&p), Some(vec![]));
    let gl = p.gpu.webgl.as_mut().expect("снимок webgl");
    let size = gl.params["MAX_TEXTURE_SIZE"].to_string();
    for (name, v) in [("MAX_TEXTURE_SIZE", "65536"), ("MAX_UNHEARD_OF", "7")] {
        gl.params.insert(name.into(), v.parse().expect("число"));
    }
    gl.extensions.push("EXT_unheard_of".into());
    let mut got: Vec<_> = list(&p).expect("контекст есть").into_iter().map(|r| (r.api, r.name, r.profile, r.works)).collect();
    got.sort();
    let row = |name: &str, profile: &str, works: Option<String>| ("webgl", name.to_string(), profile.to_string(), works);
    assert_eq!(got.iter().filter(|r| r.1.starts_with("MAX_")).cloned().collect::<Vec<_>>(), [row("MAX_TEXTURE_SIZE", "65536", Some(size)), row("MAX_UNHEARD_OF", "7", None)]);
    assert!(got.iter().any(|r| r.0 == "webgl" && r.1 == "EXT_unheard_of" && r.3.is_none()), "{got:?}");
    assert_eq!(got.len(), 3, "{got:?}");
    let card = untra_profile::load(include_str!("../../../profile/examples/windows-x64-chrome157.json")).expect("пример профиля");
    assert_eq!(list(&card), None);
}

/// Классы без честного рендера (ADR 072, 119): nogpu и «железный» GPU — `null`, без профиля — тоже.
#[test]
fn other_gpu_classes_get_null() {
    let load = |text: &str| untra_profile::load(text).expect("пример профиля");
    let nvidia = load(include_str!("../../../profile/examples/windows-x64-chrome157.json"));
    let nogpu = load(include_str!("../../../profile/examples/windows-x64-chrome157-nogpu.json"));
    for profile in [Some(nvidia), Some(nogpu), None] {
        let mut p = run(profile, "<!DOCTYPE html>");
        assert_eq!(
            ev(&mut p, "const c = document.createElement('canvas'); [c.getContext('webgl'), c.getContext('webgl2'), c.getContext('experimental-webgl')].join()"),
            ",,"
        );
    }
}
