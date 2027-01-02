use serde_json::Value;
use std::path::Path;
use untra_profile::{Host, derive, load, rules, schema_errors, validate};

const EXAMPLE: &str = include_str!("../examples/linux-chrome157-draft.json");

#[derive(Clone)]
enum Seg {
    Key(String),
    Idx(usize),
}

/// Пути ко всем ключам объектов (включая объекты внутри массивов).
fn key_paths(v: &Value, cur: &mut Vec<Seg>, out: &mut Vec<Vec<Seg>>) {
    match v {
        Value::Object(m) => {
            for (k, c) in m {
                cur.push(Seg::Key(k.clone()));
                out.push(cur.clone());
                key_paths(c, cur, out);
                cur.pop();
            }
        }
        Value::Array(a) => {
            for (i, c) in a.iter().enumerate() {
                cur.push(Seg::Idx(i));
                key_paths(c, cur, out);
                cur.pop();
            }
        }
        _ => {}
    }
}

fn parent_mut<'a>(v: &'a mut Value, path: &[Seg]) -> &'a mut Value {
    let mut cur = v;
    for s in &path[..path.len() - 1] {
        cur = match s {
            Seg::Key(k) => cur.get_mut(k).unwrap(),
            Seg::Idx(i) => cur.get_mut(*i).unwrap(),
        };
    }
    cur
}

fn example_value() -> Value {
    serde_json::from_str(EXAMPLE).unwrap()
}

#[test]
fn example_passes_schema_load_and_all_rules() {
    let r = validate(EXAMPLE, None);
    // Черновик (`meta.source = "draft"`): частоты кадров в эталоне нет, правило screen-refresh-rate
    // его не пропускает — так и должно быть; остальные правила чисты.
    assert_eq!(example_value()["meta"]["source"], "draft");
    assert_eq!(rule_ids(&r), ["screen-refresh-rate"], "{:?}", r.violations);
    assert!(r.profile.is_some());
    assert!(schema_errors(&example_value()).is_empty());
    assert_eq!(rules::RULES.len(), 46);
}

#[test]
fn corpus_rejected_by_own_rule() {
    let problems = untra_profile::corpus::run(Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn schema_and_types_agree_on_required_fields() {
    let base = example_value();
    let mut paths = Vec::new();
    key_paths(&base, &mut Vec::new(), &mut paths);
    assert!(
        paths.len() > 150,
        "обход нашёл слишком мало полей: {}",
        paths.len()
    );
    for p in &paths {
        let mut v = base.clone();
        let key = match p.last().unwrap() {
            Seg::Key(k) => k.clone(),
            Seg::Idx(_) => unreachable!(),
        };
        parent_mut(&mut v, p).as_object_mut().unwrap().remove(&key);
        let name: String = p
            .iter()
            .map(|s| match s {
                Seg::Key(k) => format!(".{k}"),
                Seg::Idx(i) => format!("[{i}]"),
            })
            .collect();
        // Верхние поля gpu необязательны по схеме (nogpu), при WebGL их требует правило.
        let gpu_top = p.len() == 2
            && matches!(&p[0], Seg::Key(k) if k == "gpu")
            && !matches!(key.as_str(), "webgl" | "webgl2");
        if gpu_top {
            assert!(
                has_rule(&validate(&v.to_string(), None), "webgl-snapshot"),
                "правило приняло профиль без {name}"
            );
            continue;
        }
        assert!(
            !schema_errors(&v).is_empty(),
            "схема приняла профиль без {name}"
        );
        assert!(
            load(&v.to_string()).is_err(),
            "типы приняли профиль без {name}"
        );
    }
}

#[test]
fn schema_and_types_agree_on_unknown_fields() {
    let base = example_value();
    let mut paths = Vec::new();
    key_paths(&base, &mut Vec::new(), &mut paths);
    for p in &paths {
        let mut v = base.clone();
        // Добавляем лишний ключ в объект, который содержит p.
        let obj = parent_mut(&mut v, p);
        obj.as_object_mut()
            .unwrap()
            .insert("zz_extra".into(), Value::from(1));
        assert!(
            !schema_errors(&v).is_empty(),
            "схема приняла лишнее поле рядом с {:?}",
            p.len()
        );
        assert!(load(&v.to_string()).is_err(), "типы приняли лишнее поле");
    }
}

#[test]
fn wrong_schema_version_rejected() {
    let mut v = example_value();
    v["schema"] = Value::from(1);
    assert!(!schema_errors(&v).is_empty());
    assert!(load(&v.to_string()).is_err());
}

#[test]
fn host_arch_rule_and_flag() {
    let p = load(EXAMPLE).unwrap();
    assert!(rules::check_host_arch(&p, p.meta.os.arch, false).is_ok());
    let other = if p.meta.os.arch == untra_profile::types::Arch::X86_64 {
        untra_profile::types::Arch::Aarch64
    } else {
        untra_profile::types::Arch::X86_64
    };
    assert!(rules::check_host_arch(&p, other, false).is_err());
    assert!(rules::check_host_arch(&p, other, true).is_ok());
    let r = validate(
        EXAMPLE,
        Some(Host {
            arch: other,
            allow_arch_mismatch: false,
        }),
    );
    assert_eq!(rest(&r).len(), 1);
    assert_eq!(rest(&r)[0].rule, rules::RULE_ARCH_HOST);
}

/// Правило 5 с фактом о битах NaN (ADR 146): без флага чужая архитектура проходит только парой
/// «профиль x86-64, машина aarch64» и только при NaN x86.
#[test]
fn host_nan_rule_branches() {
    use untra_profile::types::Arch::{Aarch64, X86_64};
    use untra_profile::rules::HostNan;
    let x86 = load(EXAMPLE).unwrap();
    assert_eq!(x86.meta.os.arch, X86_64);
    let mut arm = x86.clone();
    arm.meta.os.arch = Aarch64;
    let facts = [HostNan::Native, HostNan::X86, HostNan::X86Unavailable("no such mode")];
    for (p, host) in [(&x86, X86_64), (&x86, Aarch64), (&arm, X86_64), (&arm, Aarch64)] {
        for nan in facts {
            let case = format!("{:?} на {host:?}, {nan:?}", p.meta.os.arch);
            assert!(rules::check_host_nan(p, host, true, nan).is_ok(), "флаг: {case}");
            let r = rules::check_host_nan(p, host, false, nan);
            let x86_on_arm = p.meta.os.arch == X86_64 && host == Aarch64;
            let ok = p.meta.os.arch == host || (x86_on_arm && nan == HostNan::X86);
            assert_eq!(r.is_ok(), ok, "{case}");
            if let Err(e) = r {
                let named = x86_on_arm && nan == HostNan::X86Unavailable("no such mode");
                assert_eq!(e.contains("x86 NaN mode is unavailable: no such mode"), named, "{case}: {e}");
            }
        }
    }
}

#[test]
fn derived_values() {
    let p = load(EXAMPLE).unwrap();
    assert_eq!(
        derive::navigator_platform(p.meta.os.family, p.meta.os.arch),
        "Linux x86_64"
    );
    assert_eq!(derive::navigator_language(&p), "en-US");
    assert_eq!(derive::screen_pixel_depth(&p), 24);
    assert_eq!(derive::chrome_major(&p.meta.chrome_version), Some(157));
    assert_eq!(
        derive::navigator_app_version(&p.net.user_agent),
        "5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36"
    );
    assert_eq!(
        derive::sec_ch_ua(157, p.meta.browser.brand.as_deref()),
        r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(
            157,
            p.meta.browser.brand.as_deref(),
            &p.meta.chrome_version
        ),
        r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="157.0.7340.58", "Chromium";v="157.0.7340.58""#
    );
    let langs: Vec<String> = ["ru-RU", "ru", "en-US", "en"].map(String::from).to_vec();
    assert_eq!(
        derive::accept_language(&langs),
        "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7"
    );
}

#[test]
fn hash_is_stable_hex() {
    let p = load(EXAMPLE).unwrap();
    let h = p.hash();
    assert_eq!(h.len(), 64);
    assert_eq!(h, load(EXAMPLE).unwrap().hash());
}

/// Эталон Chrome for Testing 157 на Windows (`./x ref windows-x64/chrome-157.0.8103.78/values/navigator/userAgentData`
/// и заголовок `sec-ch-ua` из `.../net/h2`): без бренда остаются Chromium и GREASE.
#[test]
fn brands_without_brand_equal_reference_157() {
    assert_eq!(
        derive::sec_ch_ua(157, None),
        r#""Chromium";v="157", "Not-A.Brand";v="99""#
    );
    assert_eq!(
        derive::user_agent_data_brands(157, None),
        vec![
            ("Chromium".to_string(), "157".to_string()),
            ("Not-A.Brand".to_string(), "99".to_string())
        ]
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(157, None, "157.0.8103.78"),
        r#""Chromium";v="157.0.8103.78", "Not-A.Brand";v="99.0.0.0""#
    );
}

/// Выведено из `user_agent_utils.cc` (тег 157.0.8103.78: GenerateBrandVersionList, GetRandomOrder), не из эталона:
/// брендированного Chrome в эталонах пока нет. Версия 120 известна по реальным заголовкам Chrome 120.
#[test]
fn brands_with_brand_derived_from_chromium_source() {
    let b = Some("Google Chrome");
    // seed 157: grease "Not-A.Brand";v=99, порядок [0, 2, 1]
    assert_eq!(
        derive::sec_ch_ua(157, b),
        r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#
    );
    // seed 120: grease "Not_A Brand";v=8, порядок [0, 1, 2]
    assert_eq!(
        derive::sec_ch_ua(120, b),
        r#""Not_A Brand";v="8", "Chromium";v="120", "Google Chrome";v="120""#
    );
    assert_eq!(
        derive::sec_ch_ua(120, None),
        r#""Not_A Brand";v="8", "Chromium";v="120""#
    );
    // seed 121: порядок для двух брендов [1, 0]
    assert_eq!(
        derive::sec_ch_ua(121, None),
        r#""Chromium";v="121", "Not A(Brand";v="99""#
    );
}

#[test]
fn brand_field_is_required_but_nullable() {
    let mut v = example_value();
    v["meta"]["browser"]["brand"] = Value::Null;
    assert!(load(&v.to_string()).is_ok());
    v["meta"]["browser"]
        .as_object_mut()
        .unwrap()
        .remove("brand");
    assert!(load(&v.to_string()).is_err());
    assert!(!untra_profile::schema_errors(&v).is_empty());
}

fn reference_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference")
}

/// Поля схемы, которых нет в эталоне: без чернового профиля — отказ со списком, с ним — взяты из него и
/// перечислены в `gaps`. Обязательных полей без источника эталона у Windows и Linux разный набор.
#[test]
fn from_ref_requires_fill_for_gaps_and_lists_them() {
    use untra_profile::from_ref::{build, load_ref};
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    // `approx` — поля, заданные приближением или правилом платформы: в `gaps` есть, отказа не дают.
    let check = |spec: &str, miss: &[&str], approx: &[&str]| {
        let r = load_ref(&reference_dir(), spec).unwrap();
        let err = build(&r, None).err().expect("в эталоне нет настроек ввода");
        assert!(err.contains(&format!("({})", miss.len())), "{spec}: {err}");
        for m in miss {
            assert!(err.lines().any(|l| l.trim() == *m), "{spec}: {m}: {err}");
        }
        for a in approx {
            assert!(!err.contains(a), "{spec}: {a}: {err}");
        }
        let built = build(&r, Some(&draft)).unwrap();
        assert_eq!(built.gaps, [miss, approx].concat(), "{spec}");
        let rebuilt = untra_profile::validate(&built.profile.to_string(), None);
        assert!(rebuilt.violations.is_empty(), "{spec}: {:?}", rebuilt.violations);
        built.profile
    };
    let windows = check(
        "windows-x64/chrome-157.0.8103.78",
        &[
            "meta.v8_version",
            "meta.revision",
            "fonts.antialiasing",
            "gpu.drawing_buffer_color_space",
            "input.wheel_delta_px",
            "input.key_repeat_delay_ms",
            "input.key_repeat_interval_ms",
            "input.pointer_device",
            "input.poll_hz",
            "input.double_click_interval_ms",
            "input.double_click_radius_px",
        ],
        &[
            "connection.rtt_raw_ms",
            "connection.downlink_raw_kbps",
            "fonts.hinting",
            "fonts.subpixel_positioning",
            "features.battery",
            "navigator.js_heap_size_limit",
            "theme_colors",
            "gpu.webgl2.internalformat_samples",
        ],
    );
    assert_eq!(windows["fonts"]["defaults"]["sans_serif"], "Arial");
    check(
        "linux-x64/chrome-157.0.8103.78",
        &[
            "meta.v8_version",
            "meta.revision",
            "meta.os.version",
            "fonts.antialiasing",
            "fonts.hinting",
            "fonts.subpixel_positioning",
            "input.wheel_delta_px",
            "input.key_repeat_delay_ms",
            "input.key_repeat_interval_ms",
            "input.pointer_device",
            "input.poll_hz",
            "input.double_click_interval_ms",
            "input.double_click_radius_px",
        ],
        &["connection.rtt_raw_ms", "connection.downlink_raw_kbps", "navigator.js_heap_size_limit"],
    );
}

/// Эталон старого съёма: без `geom-box.json` и без замера частоты кадров эти поля — пробелы, а не догадка.
#[test]
fn from_ref_without_geom_box_and_refresh_rate_lists_them_as_gaps() {
    use untra_profile::from_ref::{build, load_ref};
    let mut r = load_ref(&reference_dir(), "windows-x64/chrome-157.0.8103.78").unwrap();
    r.geom_box = None;
    r.values["screen"].as_object_mut().unwrap().remove("refreshRate").expect("замер частоты");
    let err = build(&r, None).err().expect("полей нет в эталоне");
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    let gaps = build(&r, Some(&draft)).unwrap().gaps;
    for f in ["screen.refresh_rate", "screen.scrollbar_thickness"] {
        assert!(err.contains(f), "{err}");
        assert!(gaps.iter().any(|g| g == f), "{f}: {gaps:?}");
    }
}

/// Профиль macOS убран (ADR 148): понятный отказ вместо `unknown variant`, в `load` и в `validate`, и это
/// единственное сообщение.
#[test]
fn macos_profile_is_refused_with_reason() {
    const WHY: &str = "macOS profiles were removed (ADR 148); use a Windows profile, it runs on a Mac host";
    for text in [EXAMPLE, WIN_CFT, WIN_BRANDED] {
        let mut v: Value = serde_json::from_str(text).unwrap();
        v["meta"]["os"]["family"] = Value::from("macos");
        let text = v.to_string();
        assert_eq!(load(&text).unwrap_err(), WHY);
        let r = validate(&text, None);
        assert!(r.profile.is_none());
        assert_eq!(r.violations.len(), 1, "{:?}", r.violations);
        assert_eq!((r.violations[0].rule.as_str(), r.violations[0].message.as_str()), ("load", WHY));
        // Прочие неизвестные семейства — обычная ошибка схемы и разбора.
        v["meta"]["os"]["family"] = Value::from("beos");
        assert!(load(&v.to_string()).unwrap_err().contains("beos"));
    }
}

#[test]
fn refresh_rate_must_be_finite_and_positive() {
    let mut p = load(EXAMPLE).unwrap();
    for hz in [0.0, -60.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        p.screen.refresh_rate = Some(hz);
        assert!(rules::window_within_screen(&p).is_err(), "{hz}");
    }
    for ok in [Some(60.0), None] {
        p.screen.refresh_rate = ok;
        assert!(rules::window_within_screen(&p).is_ok());
    }
}

#[test]
fn linux_x64_reference_profile_is_built_from_ref_and_valid_on_host() {
    use untra_profile::from_ref::{build, load_ref};
    use untra_profile::types::Arch;
    let r = load_ref(&reference_dir(), "linux-x64/chrome-157.0.8103.78").unwrap();
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    let built = build(&r, Some(&draft)).unwrap();
    // Толщина полосы прокрутки снята с `geom-box.json` эталона, не из чернового профиля.
    assert!(
        !built.gaps.iter().any(|g| g == "screen.scrollbar_thickness"),
        "{:?}",
        built.gaps
    );
    let checked_in: Value =
        serde_json::from_str(include_str!("../examples/linux-x64-cft157-ref.json")).unwrap();
    assert_eq!(built.profile, checked_in);
    // Настройка «стандартный шрифт» — из `fonts.defaultFamilies.standard` эталона (без кавычек),
    // нарисованная гарнитура `standard` — из `fonts.platform`.
    assert_eq!(
        checked_in["fonts"]["defaults"]["standard_setting"],
        "Times New Roman"
    );
    assert_eq!(checked_in["fonts"]["defaults"]["standard"], "DejaVu Sans");
    assert_eq!(checked_in["meta"]["source"], "reference");
    let text = checked_in.to_string();
    let v = validate(&text, None);
    assert!(v.violations.is_empty(), "{:?}", v.violations);
    if cfg!(target_arch = "x86_64") {
        let r = validate(
            &text,
            Some(Host {
                arch: Arch::X86_64,
                allow_arch_mismatch: false,
            }),
        );
        assert!(r.violations.is_empty(), "{:?}", r.violations);
    }
}

#[test]
fn windows_x64_reference_profile_equals_generator_output() {
    use untra_profile::from_ref::{build, load_ref};
    let r = load_ref(&reference_dir(), "windows-x64/chrome-157.0.8103.78").unwrap();
    // Растеризация Windows (hinting medium, subpixel_positioning) — правило платформы в генераторе.
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    let built = build(&r, Some(&draft)).unwrap();
    let checked_in: Value =
        serde_json::from_str(include_str!("../examples/windows-x64-cft157-ref.json")).unwrap();
    assert_eq!(built.profile, checked_in);
    assert_eq!(checked_in["meta"]["source"], "reference");
    assert_eq!(checked_in["meta"]["browser"]["brand"], Value::Null);
    let v = validate(&checked_in.to_string(), None);
    assert!(v.violations.is_empty(), "{:?}", v.violations);
}

#[test]
fn nogpu_example_equals_generator_output_from_nogpu_snapshot() {
    use untra_profile::from_ref::nogpu_from;
    let base: Value = serde_json::from_str(WIN_CFT).unwrap();
    let snap: Value = serde_json::from_str(
        &std::fs::read_to_string(
            reference_dir().join("windows-x64/chrome-157.0.8103.78/gpu/nogpu/meta.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let vals =
        read_json(&reference_dir().join("windows-x64/chrome-157.0.8103.78/gpu/nogpu/values.json"));
    let got = nogpu_from(&base, &snap, &vals).unwrap();
    let checked_in: Value =
        serde_json::from_str(include_str!("../examples/windows-x64-chrome157-nogpu.json")).unwrap();
    assert_eq!(got, checked_in);
    assert_eq!(checked_in["meta"]["chrome_version"], "157.0.8103.78");
    assert_eq!(checked_in["gpu"]["webgl"], Value::Null);
    assert_eq!(checked_in["gpu"]["webgl2"], Value::Null);
    // WebGPU съёма nogpu: все пять адаптеров `null`, формат холста и WGSL — как у GPU-эталона.
    let wg = &checked_in["gpu"]["webgpu"];
    for k in [
        "default",
        "low_power",
        "high_performance",
        "compatibility",
        "fallback",
    ] {
        assert_eq!(wg["adapters"][k], Value::Null, "{k}");
    }
    assert_eq!(
        wg["preferred_canvas_format"],
        vals["webgpu"]["preferredCanvasFormat"]
    );
    assert_eq!(
        wg["wgsl_language_features"],
        vals["webgpu"]["wgslLanguageFeatures"]
    );
    assert_eq!(checked_in["gpu"].as_object().unwrap().len(), 3);
    assert!(
        validate(&checked_in.to_string(), None)
            .violations
            .is_empty()
    );
    // съём не nogpu или другой версии — отказ
    let mut other = snap.clone();
    other["chrome_version"] = "157.0.8103.79".into();
    assert!(nogpu_from(&base, &other, &vals).is_err());
    let mut gpu = snap.clone();
    gpu["gpu_class"] = "nvidia-graphite".into();
    assert!(nogpu_from(&base, &gpu, &vals).is_err());
    let mut webgl = vals.clone();
    webgl["webgl"]["available"] = true.into();
    assert!(nogpu_from(&base, &snap, &webgl).is_err());
}

fn read_json(p: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// Листья, различающиеся между двумя снимками (пути через `/`; отсутствующий лист — `None`).
fn leaf_diff(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                let p = format!("{path}/{k}");
                match (x.get(k), y.get(k)) {
                    (Some(l), Some(r)) => leaf_diff(l, r, &p, out),
                    _ => out.push(p),
                }
            }
        }
        _ if a != b => out.push(path.to_string()),
        _ => {}
    }
}

/// Чем снимок nogpu отличается от GPU-хоста того же компьютера и почему: `(префикс, листья, причина)`.
/// Список полный: новое или пропавшее отличие эталона обязано получить здесь объяснение.
const NOGPU_DIFFERENCES: &[(&str, &[&str], &str)] = &[
    (
        "/mediaSupport/canPlayType/",
        HEVC,
        "своего декодера HEVC в Chrome нет, только аппаратный в процессе GPU; с --disable-gpu его нет",
    ),
    ("/mediaSupport/mediaSource/", HEVC, "то же: MediaSource принимает только то, что есть чем декодировать"),
    (
        "/mediaSupport/decoding/",
        &[
            "video/mp4; codecs=\"av01.0.05M.08\"/powerEfficient",
            "video/mp4; codecs=\"avc1.42E01E\"/powerEfficient",
        ],
        "AV1 и H.264 декодирует процессор: играет, но не powerEfficient",
    ),
    (
        "/mediaSupport/decoding/",
        &[
            "video/mp4; codecs=\"hev1.1.6.L93.B0\"/powerEfficient",
            "video/mp4; codecs=\"hev1.1.6.L93.B0\"/smooth",
            "video/mp4; codecs=\"hev1.1.6.L93.B0\"/supported",
            "video/mp4; codecs=\"hvc1.2.4.L93.B0\"/powerEfficient",
            "video/mp4; codecs=\"hvc1.2.4.L93.B0\"/smooth",
            "video/mp4; codecs=\"hvc1.2.4.L93.B0\"/supported",
        ],
        "HEVC Main и Main 10 декодировать нечем",
    ),
    ("/screen/", &["refreshRate"], "без GPU кадры идут по таймеру 60 Гц, а не по монитору 165 Гц"),
    ("/volatile/connection/", &["downlink"], "оценка сети в момент съёма, от GPU не зависит"),
    ("/webgl/", WEBGL, "контекста нет: available = false, остальных полей нет"),
    ("/webgl2/", WEBGL, "контекста нет: available = false, остальных полей нет"),
    (
        "/webgpu/adapters/",
        &["compatibility", "default", "high-performance", "low-power"],
        "адаптера нет: null (fallback — null и у GPU-хоста)",
    ),
];

/// HEVC Main, Main 10 и RExt, которые GPU-хост (NVIDIA) играет.
const HEVC: &[&str] = &[
    "video/mp4; codecs=\"hev1.1.6.L93.B0\"",
    "video/mp4; codecs=\"hev1.2.4.L120.B0\"",
    "video/mp4; codecs=\"hvc1.1.6.L93.B0\"",
    "video/mp4; codecs=\"hvc1.2.4.L93.B0\"",
    "video/mp4; codecs=\"hvc1.4.10.L93.99.08\"",
    "video/mp4; codecs=\"hvc1.4.10.L93.9D.08\"",
    "video/mp4; codecs=\"hvc1.4.10.L93.9D.88\"",
    "video/mp4; codecs=\"hvc1.4.10.L93.9F.08\"",
];

const WEBGL: &[&str] = &[
    "available",
    "contextAttributes",
    "drawingBufferColorSpace",
    "extensions",
    "params",
    "shaderPrecision",
    "unmasked",
    "unpackColorSpace",
];

#[test]
fn nogpu_example_fields_equal_nogpu_values_on_every_difference() {
    let dir = reference_dir().join("windows-x64/chrome-157.0.8103.78");
    let host = read_json(&dir.join("values.json"));
    let nogpu = read_json(&dir.join("gpu/nogpu/values.json"));
    let ex: Value =
        serde_json::from_str(include_str!("../examples/windows-x64-chrome157-nogpu.json")).unwrap();
    let mut diff = Vec::new();
    leaf_diff(&host, &nogpu, "", &mut diff);
    let explained: std::collections::BTreeSet<String> = NOGPU_DIFFERENCES
        .iter()
        .flat_map(|(at, leaves, _)| leaves.iter().map(move |l| format!("{at}{l}")))
        .collect();
    assert_eq!(diff.iter().cloned().collect::<std::collections::BTreeSet<_>>(), explained);
    let (mut checked, mut outside) = (0, Vec::new());
    for p in &diff {
        let parts: Vec<&str> = p.trim_start_matches('/').splitn(3, '/').collect();
        match parts.as_slice() {
            ["screen", "refreshRate"] => {
                assert_eq!(ex["screen"]["refresh_rate"], nogpu["screen"]["refreshRate"]);
                checked += 1;
            }
            ["volatile", "connection", "downlink"] => {
                let mbps = nogpu["volatile"]["connection"]["downlink"]
                    .as_f64()
                    .unwrap();
                assert_eq!(
                    ex["connection"]["downlink_raw_kbps"],
                    (mbps * 1000.0).round() as u64
                );
                checked += 1;
            }
            ["mediaSupport", "canPlayType", t] => {
                let got = ex["media"]["codecs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["type"] == *t);
                assert_eq!(
                    got.map(|c| &c["can_play"]),
                    Some(&nogpu["mediaSupport"]["canPlayType"][*t]),
                    "{t}"
                );
                checked += 1;
            }
            ["mediaSupport", "mediaSource", t] => {
                let listed = ex["media"]["media_source_types"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|x| x == *t);
                assert_eq!(
                    Value::Bool(listed),
                    nogpu["mediaSupport"]["mediaSource"][*t],
                    "{t}"
                );
                checked += 1;
            }
            ["webgl" | "webgl2", _] => {
                // доступность — gpu.webgl* = null; остальное у nogpu отсутствует
                assert_eq!(nogpu[parts[0]]["available"], false);
                assert_eq!(ex["gpu"][parts[0]], Value::Null);
                checked += 1;
            }
            _ => outside.push(p.clone()),
        }
    }
    // схема профиля не хранит decoding (powerEfficient/smooth/supported); webgpu — gpu.webgpu,
    // сверено в `nogpu_example_equals_generator_output_from_nogpu_snapshot`
    assert!(
        outside
            .iter()
            .all(|p| p.starts_with("/mediaSupport/decoding/") || p.starts_with("/webgpu/")),
        "{outside:?}"
    );
    assert_eq!(checked + outside.len(), explained.len());
}

#[test]
fn gpu_top_fields_are_all_or_none_and_required_with_webgl() {
    let nogpu: Value =
        serde_json::from_str(include_str!("../examples/windows-x64-chrome157-nogpu.json")).unwrap();
    let cft: Value = serde_json::from_str(WIN_CFT).unwrap();
    // WebGL есть, а верхнего поля нет
    let mut v = cft.clone();
    v["gpu"].as_object_mut().unwrap().remove("version");
    assert!(has_rule(&validate(&v.to_string(), None), "webgl-snapshot"));
    // верхние поля заданы частично (одно скопировано из GPU-профиля)
    let mut v = nogpu;
    v["gpu"]["renderer"] = cft["gpu"]["renderer"].clone();
    assert!(has_rule(&validate(&v.to_string(), None), "webgl-snapshot"));
}

#[test]
fn empty_platform_version_only_for_linux() {
    let mut v: Value =
        serde_json::from_str(include_str!("../examples/linux-x64-cft157-ref.json")).unwrap();
    assert!(
        untra_profile::validate(&v.to_string(), None)
            .violations
            .is_empty()
    );
    let win: Value = serde_json::from_str(WIN_CFT).unwrap();
    v = win;
    v["net"]["client_hints"]["platform_version"] = Value::from("");
    let r = untra_profile::validate(&v.to_string(), None);
    assert!(
        r.violations
            .iter()
            .any(|x| x.message.contains("platform_version")),
        "{:?}",
        r.violations
    );
}

fn example_with(f: impl FnOnce(&mut Value)) -> untra_profile::Report {
    let mut v = example_value();
    f(&mut v);
    untra_profile::validate(&v.to_string(), None)
}

/// Нарушения без `screen-refresh-rate`: у черновика linux частоты кадров ещё нет
/// (замер на его платформе), правило их не пропускает и значение не подставляется.
fn rest(r: &untra_profile::Report) -> Vec<&untra_profile::Violation> {
    r.violations
        .iter()
        .filter(|x| x.rule != "screen-refresh-rate")
        .collect()
}

fn rule_ids(r: &untra_profile::Report) -> Vec<&str> {
    r.violations.iter().map(|x| x.rule.as_str()).collect()
}

fn has_rule(r: &untra_profile::Report, rule: &str) -> bool {
    r.violations.iter().any(|x| x.rule == rule)
}

#[test]
fn linux_nonempty_platform_version_rejected() {
    let r = example_with(|v| v["net"]["client_hints"]["platform_version"] = Value::from("6.8.0"));
    assert!(has_rule(&r, "ua-ch-os"), "{:?}", r.violations);
}

#[test]
fn accept_language_expands_base_subtag() {
    let l =
        |a: &[&str]| derive::accept_language(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(
        l(&["de-DE", "fr-FR"]),
        "de-DE,de;q=0.9,fr-FR;q=0.8,fr;q=0.7"
    );
    assert_eq!(l(&["en-US", "en-GB"]), "en-US,en-GB;q=0.9,en;q=0.8");
    assert_eq!(l(&["en-US", "fr", "en"]), "en-US,en;q=0.9,fr;q=0.8");
    assert_eq!(l(&["x-pig-latin", "ru"]), "x-pig-latin,ru;q=0.9");
    assert_eq!(l(&["ru"]), "ru");
}

#[test]
fn linux_aarch64_user_agent_is_x86_64() {
    let ua = derive::expected_user_agent(
        untra_profile::types::OsFamily::Linux,
        untra_profile::types::Arch::Aarch64,
        157,
    );
    assert!(ua.contains("(X11; Linux x86_64)"), "{ua}");
}

#[test]
fn empty_languages_is_violation_not_panic() {
    let r = example_with(|v| v["locale"]["languages"] = Value::Array(vec![]));
    assert!(
        has_rule(&r, "schema") || has_rule(&r, "accept-language"),
        "{:?}",
        r.violations
    );
}

#[test]
fn hardware_concurrency_accepts_real_values() {
    for n in [11u32, 18, 22] {
        let r = example_with(|v| v["navigator"]["hardware_concurrency"] = Value::from(n));
        assert!(!has_rule(&r, "closed-sets"), "{n}: {:?}", r.violations);
    }
}

#[test]
fn linux_vulkan_renderer_accepted() {
    let r = example_with(|v| {
        v["gpu"]["unmasked_renderer"] = Value::from(
            "ANGLE (Intel, Vulkan 1.3.0 (Intel(R) Graphics (MTL)), Intel open-source Mesa driver)",
        );
        v["gpu"]["unmasked_vendor"] = Value::from("Google Inc. (Intel)");
    });
    assert!(!has_rule(&r, "gpu-os"), "{:?}", r.violations);
}

#[test]
fn hardware_concurrency_any_positive_integer() {
    for n in [3u32, 5, 96] {
        let r = example_with(|v| v["navigator"]["hardware_concurrency"] = Value::from(n));
        assert!(!has_rule(&r, "closed-sets"), "{n}: {:?}", r.violations);
    }
    let r = example_with(|v| v["navigator"]["hardware_concurrency"] = Value::from(0));
    assert!(has_rule(&r, "closed-sets"), "{:?}", r.violations);
}

#[test]
fn accept_language_x_prefix_is_case_sensitive() {
    let l =
        |a: &[&str]| derive::accept_language(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(l(&["X-foo", "ru"]), "X-foo,X;q=0.9,ru;q=0.8");
    assert_eq!(l(&["x-foo", "ru"]), "x-foo,ru;q=0.9");
}

#[test]
fn webgl_snapshot_fields_are_required_and_consistent() {
    let base: Value = serde_json::from_str(WIN_CFT).unwrap();
    let r = untra_profile::validate(WIN_CFT, None);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    for ctx in ["webgl", "webgl2"] {
        for key in [
            "params",
            "extensions",
            "shader_precisions",
            "context_attributes",
        ] {
            let mut v = base.clone();
            v["gpu"][ctx].as_object_mut().unwrap().remove(key);
            assert!(!schema_errors(&v).is_empty(), "{ctx}.{key}");
            assert!(load(&v.to_string()).is_err(), "{ctx}.{key}");
        }
    }
    for k in ["webgl", "webgl2"] {
        let mut v = base.clone();
        v["gpu"].as_object_mut().unwrap().remove(k);
        assert!(
            !schema_errors(&v).is_empty() && load(&v.to_string()).is_err(),
            "{k}"
        );
    }
    let mut v = base.clone();
    v["gpu"]
        .as_object_mut()
        .unwrap()
        .remove("drawing_buffer_color_space");
    assert!(has_rule(&validate(&v.to_string(), None), "webgl-snapshot"));
    // WebGL2 отличается от WebGL1 (порядок расширений и набор параметров)
    assert_ne!(
        base["gpu"]["webgl"]["extensions"],
        base["gpu"]["webgl2"]["extensions"]
    );
    assert!(
        base["gpu"]["webgl2"]["params"].as_object().unwrap().len()
            > base["gpu"]["webgl"]["params"].as_object().unwrap().len()
    );
    assert_eq!(base["audio"]["channel_count"], 2);
    let r = example_with_text(base.clone(), |v| {
        v["gpu"]["webgl"]["params"]["MAX_TEXTURE_SIZE"] = Value::from(1)
    });
    assert!(has_rule(&r, "webgl-snapshot"), "{:?}", r.violations);
    let r = example_with_text(base.clone(), |v| {
        v["gpu"]["webgl2"]["params"]["VERSION"] = Value::from("WebGL 1.0")
    });
    assert!(has_rule(&r, "webgl-snapshot"), "{:?}", r.violations);
    let r = example_with_text(base, |v| {
        let e = v["gpu"]["webgl"]["extensions"].clone();
        v["gpu"]["webgl"]["extensions"] =
            Value::Array(e.as_array().unwrap().iter().rev().cloned().collect());
    });
    assert!(has_rule(&r, "webgl-snapshot"), "{:?}", r.violations);
}

fn example_with_text(mut v: Value, f: impl FnOnce(&mut Value)) -> untra_profile::Report {
    f(&mut v);
    validate(&v.to_string(), None)
}

/// Брендированный Chrome 157 (`brand = "Google Chrome"`): `sec-ch-ua`, `sec-ch-ua-full-version-list`
/// и `userAgentData.brands` строятся из трёх брендов в порядке user_agent_utils.cc (seed 157).
#[test]
fn branded_chrome_157_three_brands_everywhere() {
    let brand = Some("Google Chrome");
    let ua = derive::sec_ch_ua(157, brand);
    assert_eq!(
        ua,
        r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(157, brand, "157.0.8103.78"),
        r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="157.0.8103.78", "Chromium";v="157.0.8103.78""#
    );
    let brands = derive::user_agent_data_brands(157, brand);
    let joined: Vec<String> = brands
        .iter()
        .map(|(b, v)| format!("\"{b}\";v=\"{v}\""))
        .collect();
    assert_eq!(joined.join(", "), ua);
}

const WIN_CFT: &str = include_str!("../examples/windows-x64-cft157-ref.json");
const WIN_BRANDED: &str = include_str!("../examples/windows-x64-chrome157.json");

/// Брендированный профиль = CfT с заменой ровно четырёх полей (единственный источник различий).
#[test]
fn branded_windows_equals_cft_plus_listed_fields() {
    let mut want: Value = serde_json::from_str(WIN_CFT).unwrap();
    let got: Value = serde_json::from_str(WIN_BRANDED).unwrap();
    let replacements = [
        ("/meta/id", "windows-x64-chrome-157.0.8103.79"),
        ("/meta/chrome_version", "157.0.8103.79"),
        ("/meta/browser/brand", "Google Chrome"),
        ("/meta/source", "generator"),
    ];
    for (ptr, v) in replacements {
        *want.pointer_mut(ptr).unwrap() = Value::from(v);
    }
    *want.pointer_mut("/media/drm/widevine").unwrap() = Value::Bool(true);
    *want.pointer_mut("/media/drm/key_systems").unwrap() =
        serde_json::json!(["com.widevine.alpha", "org.w3.clearkey"]);
    assert_eq!(want, got);
    fn diff(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for (k, v) in x {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    diff(v, &y[k], &p, out);
                }
            }
            _ if a != b => out.push(path.to_string()),
            _ => {}
        }
    }
    let cft: Value = serde_json::from_str(WIN_CFT).unwrap();
    let mut paths = Vec::new();
    diff(&cft, &got, "", &mut paths);
    paths.sort();
    assert_eq!(
        paths,
        [
            "media.drm.key_systems",
            "media.drm.widevine",
            "meta.browser.brand",
            "meta.chrome_version",
            "meta.id",
            "meta.source"
        ]
    );
}

#[test]
fn both_windows_profiles_valid_with_their_brand_strings() {
    let cft = load(WIN_CFT).unwrap();
    let branded = load(WIN_BRANDED).unwrap();
    for text in [WIN_CFT, WIN_BRANDED] {
        let v = validate(text, None);
        assert!(v.violations.is_empty(), "{:?}", v.violations);
    }
    let (bb, cb) = (
        branded.meta.browser.brand.as_deref(),
        cft.meta.browser.brand.as_deref(),
    );
    assert_eq!(
        derive::sec_ch_ua(157, bb),
        r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(157, bb, &branded.meta.chrome_version),
        r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="157.0.8103.79", "Chromium";v="157.0.8103.79""#
    );
    assert_eq!(
        derive::user_agent_data_brands(157, bb),
        [
            ("Not-A.Brand", "99"),
            ("Google Chrome", "157"),
            ("Chromium", "157")
        ]
        .map(|(b, v)| (b.to_string(), v.to_string()))
    );
    assert_eq!(
        derive::sec_ch_ua(157, cb),
        r#""Chromium";v="157", "Not-A.Brand";v="99""#
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(157, cb, &cft.meta.chrome_version),
        r#""Chromium";v="157.0.8103.78", "Not-A.Brand";v="99.0.0.0""#
    );
    assert_eq!(
        derive::user_agent_data_brands(157, cb),
        [("Chromium", "157"), ("Not-A.Brand", "99")].map(|(b, v)| (b.to_string(), v.to_string()))
    );
    for p in [&cft, &branded] {
        assert!(
            p.net.user_agent.ends_with("Chrome/157.0.0.0 Safari/537.36"),
            "{}",
            p.net.user_agent
        );
    }
    let toml = include_str!("../../../versions.toml");
    let chrome = toml.split("[chrome]").nth(1).unwrap();
    let ver = chrome
        .lines()
        .find_map(|l| l.trim().strip_prefix("version"))
        .unwrap();
    let ver = ver.split('"').nth(1).unwrap();
    assert_eq!(ver.split('.').next(), Some("157"));
}

/// Векторы Chromium: user_agent_utils_unittest.cc:473-477,498-502 (seed 84), perftest :31 (seed 117).
#[test]
fn chromium_brand_vectors() {
    assert_eq!(
        derive::sec_ch_ua(84, None),
        r#""Not;A=Brand";v="8", "Chromium";v="84""#
    );
    assert_eq!(
        derive::sec_ch_ua(117, Some("Google Chrome")),
        r#""Google Chrome";v="117", "Not;A=Brand";v="8", "Chromium";v="117""#
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(84, None, "84.0.0.0"),
        r#""Not;A=Brand";v="8.0.0.0", "Chromium";v="84.0.0.0""#
    );
    assert_eq!(
        derive::sec_ch_ua(85, None),
        r#""Chromium";v="85", "Not=A?Brand";v="99""#
    );
    assert_eq!(
        derive::sec_ch_ua_full_version_list(85, None, "85.0.0.0"),
        r#""Chromium";v="85.0.0.0", "Not=A?Brand";v="99.0.0.0""#
    );
}

/// Соли шума выводятся из `meta.id` (FNV-1a 64 по `id`, нуля и метки), диапазоны Chrome: 1..=21 и 1..=20.
/// Ожидания посчитаны отдельно (python), не кодом профиля.
#[test]
fn network_salts_derive_from_profile_seed() {
    let mut p = load(EXAMPLE).unwrap();
    assert_eq!((derive::header_salt(&p), derive::blink_salt(&p)), (21, 10));
    p.meta.id = "windows-x64-chrome-157.0.8103.78".into();
    assert_eq!((derive::header_salt(&p), derive::blink_salt(&p)), (2, 10));
    p.meta.id = "linux-x64-chrome-157.0.8103.78".into();
    assert_eq!((derive::header_salt(&p), derive::blink_salt(&p)), (16, 7));
    for i in 0..200 {
        p.meta.id = format!("profile-{i}");
        assert!((1..=21).contains(&derive::header_salt(&p)));
        assert!((1..=20).contains(&derive::blink_salt(&p)));
    }
}

fn ref_profile(os: &str) -> Value {
    use untra_profile::from_ref::{build, load_ref};
    let r = load_ref(&reference_dir(), &format!("{os}/chrome-157.0.8103.78")).unwrap();
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    build(&r, Some(&draft)).unwrap().profile
}

fn fb(p: &Value, generic: &str, script: &str) -> Vec<String> {
    p["fonts"]["fallback"][generic][script]
        .as_array()
        .unwrap_or_else(|| panic!("{generic}/{script}"))
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn fonts_fallback_from_two_references() {
    let w = ref_profile("windows-x64");
    assert_eq!(fb(&w, "standard", "Hani"), ["Microsoft YaHei"]);
    assert_eq!(fb(&w, "standard", "Hira"), ["Yu Gothic"]);
    assert_eq!(fb(&w, "standard", "Taml"), ["Nirmala UI"]);
    assert_eq!(fb(&w, "standard", "block:Arrows"), ["Times New Roman"]);
    assert_eq!(fb(&w, "standard", "block:Dingbats"), ["Segoe UI Symbol"]);
    assert_eq!(fb(&w, "standard", "plane:U+20000"), ["SimSun-ExtB"]);
    assert_eq!(fb(&w, "standard", "Hani:Kore"), ["Malgun Gothic"]);
    assert_eq!(fb(&w, "standard", "Hani:Hant"), ["微軟正黑體"]);
    assert_eq!(fb(&w, "standard", "Hira:Hant"), ["微軟正黑體"]);
    assert_eq!(fb(&w, "standard", "char:U+263A+FE0E"), ["Times New Roman"]);
    assert_eq!(fb(&w, "standard", "Syrc"), ["Segoe UI Historic"]);
    assert_eq!(w["fonts"]["fallback"].as_object().unwrap().len(), 14);
    assert!(
        w["fonts"]["fallback"]
            .as_object()
            .unwrap()
            .values()
            .all(|s| s.as_object().unwrap().len() == 66)
    );
    let l = ref_profile("linux-x64");
    assert!(
        l["fonts"]["fallback"]
            .as_object()
            .unwrap()
            .values()
            .all(|s| s.as_object().unwrap().len() == 66)
    );
    assert_eq!(fb(&l, "standard", "Hani"), ["DejaVu Sans"]);
    for (g, scripts) in l["fonts"]["fallback"].as_object().unwrap() {
        for (sc, names) in scripts.as_object().unwrap() {
            let names = names.as_array().unwrap();
            assert!(!names.is_empty(), "{g}/{sc}");
            assert!(
                names
                    .iter()
                    .all(|n| n.as_str().unwrap().starts_with("DejaVu")),
                "{g}/{sc}: {names:?}"
            );
        }
    }
    for p in [&w, &l] {
        let r = validate(&p.to_string(), None);
        assert!(!has_rule(&r, "fonts-fallback"), "{:?}", r.violations);
    }
}

#[test]
fn fonts_fallback_optional_and_roundtrips() {
    let mut v = example_value();
    assert!(v["fonts"].get("fallback").is_none());
    assert!(load(EXAMPLE).unwrap().fonts.fallback.is_none());
    v["fonts"]["fallback"] = serde_json::json!({ "standard": { "Hani": ["DejaVu Sans"] } });
    let p = load(&v.to_string()).unwrap();
    assert_eq!(
        p.fonts.fallback.as_ref().unwrap()["standard"]["Hani"],
        ["DejaVu Sans"]
    );
    assert_eq!(
        serde_json::to_value(&p).unwrap()["fonts"]["fallback"],
        v["fonts"]["fallback"]
    );
    let r = example_with(|v| {
        v["fonts"]["fallback"] = serde_json::json!({ "standard": { "Hani": ["DejaVu Sans"] } })
    });
    assert!(rest(&r).is_empty(), "{:?}", r.violations);
}

#[test]
fn fonts_fallback_rule_rejects_each_branch() {
    let bad = |fallback: Value| {
        let r = example_with(|v| v["fonts"]["fallback"] = fallback);
        has_rule(&r, "fonts-fallback")
    };
    assert!(bad(
        serde_json::json!({ "standard": { "Hani": ["DejaVu Sans", "DejaVu Sans"] } })
    ));
    assert!(bad(
        serde_json::json!({ "fancy": { "Hani": ["DejaVu Sans"] } })
    ));
    assert!(bad(
        serde_json::json!({ "standard": { "Xxxx": ["DejaVu Sans"] } })
    ));
    assert!(bad(serde_json::json!({ "standard": { "Hani": [""] } })));
    assert!(bad(
        serde_json::json!({ "standard": { "Hani": ["Нет Такого Шрифта"] } })
    ));
    assert!(bad(
        serde_json::json!({ "standard": { "block:Nope": ["DejaVu Sans"] } })
    ));
    assert!(bad(
        serde_json::json!({ "standard": { "Hani:Xxxx": ["DejaVu Sans"] } })
    ));
    // пустой список ловит схема
    let r = example_with(|v| {
        v["fonts"]["fallback"] = serde_json::json!({ "standard": { "Hani": [] } })
    });
    assert!(!r.violations.is_empty());
}

/// Эталон с частью проб (старый съём — 11 письменностей, без `(default)`): пропущенные пробы и пустые
/// списки в профиль не попадают, снятые остаются как есть.
#[test]
fn fonts_fallback_from_partial_reference_skips_missing_probes() {
    use untra_profile::from_ref::{build, load_ref};
    const OLD: [&str; 11] = [
        "latin", "cyrillic", "greek", "han", "kana", "hangul", "arabic", "hebrew", "thai", "devanagari", "emoji",
    ];
    let mut r = load_ref(&reference_dir(), "windows-x64/chrome-157.0.8103.78").unwrap();
    let platform = r.values["fonts"]["platform"].as_object_mut().unwrap();
    platform.remove("(default)").expect("проба (default)");
    for scripts in platform.values_mut() {
        scripts.as_object_mut().unwrap().retain(|name, _| OLD.contains(&name.as_str()));
    }
    platform["serif"]["thai"] = serde_json::json!([]);
    // `fonts.defaults.standard` снимается с той же пробы `(default)`, её даёт черновик.
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    let part = build(&r, Some(&draft)).unwrap().profile;
    let full = ref_profile("windows-x64");
    let fallback = part["fonts"]["fallback"].as_object().unwrap();
    assert!(!fallback.contains_key("standard"));
    assert_eq!(fallback.len(), 13);
    for (generic, scripts) in fallback {
        let scripts = scripts.as_object().unwrap();
        assert_eq!(scripts.len(), if generic == "serif" { 10 } else { 11 }, "{generic}");
        for (script, names) in scripts {
            assert_eq!(names, &full["fonts"]["fallback"][generic][script], "{generic}/{script}");
        }
    }
    assert!(!has_rule(&validate(&part.to_string(), None), "fonts-fallback"));
}

/// Имя вне `fonts.families` правило не пропускает ни на одной ОС профиля.
#[test]
fn fonts_fallback_membership_checked_on_every_os() {
    for os in ["windows-x64", "linux-x64"] {
        let mut p = ref_profile(os);
        p["fonts"]["fallback"]["standard"]["Hani"] = serde_json::json!(["Нет В Списке"]);
        assert!(has_rule(&validate(&p.to_string(), None), "fonts-fallback"), "{os}");
    }
}

#[test]
fn fonts_fallback_new_keys_and_localized_name() {
    let ok = |w: &Value| !has_rule(&validate(&w.to_string(), None), "fonts-fallback");
    let mut w = ref_profile("windows-x64");
    assert!(ok(&w));
    assert!(
        !w["fonts"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "微軟正黑體")
    );
    assert!(
        w["fonts"]["families"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "Microsoft JhengHei")
    );
    // соответствие отсутствует в families
    let fam = w["fonts"]["families"].as_array_mut().unwrap();
    fam.retain(|f| f != "Microsoft JhengHei");
    assert!(!ok(&w));
    // чужое имя вне families
    let mut w = ref_profile("windows-x64");
    w["fonts"]["fallback"]["standard"]["Hani:Hant"] = serde_json::json!(["微软雅黑"]);
    assert!(!ok(&w));
    let mut l = ref_profile("linux-x64");
    l["fonts"]["fallback"]["standard"]["Hani:Hant"] = serde_json::json!(["微軟正黑體"]);
    assert!(!ok(&l));
}

#[test]
fn chrome_version_pattern_is_strict() {
    let base = example_value();
    for ok in ["157.0.7339.2", "0.0.0.0", "1.22.333.4444"] {
        let mut v = base.clone();
        v["meta"]["chrome_version"] = ok.into();
        assert!(schema_errors(&v).is_empty(), "{ok}");
    }
    for bad in [
        "",
        "157",
        "157.0.7339",
        "157.0.7339.",
        ".157.0.7339.2",
        "157.0.7339.2.1",
        "157.0.7339.2\n",
        " 157.0.7339.2",
        "157.0.7339.2 ",
        "157.0.7339.x",
        "157,0,7339,2",
        "١٥٧.0.7339.2",
        "157.0.7339.２",
        "157..7339.2",
        "v157.0.7339.2",
        "-1.0.0.0",
    ] {
        let mut v = base.clone();
        v["meta"]["chrome_version"] = bad.into();
        assert!(!schema_errors(&v).is_empty(), "{bad:?}");
    }
    let mut v = base;
    v["meta"]["chrome_version"] = 157.into();
    assert!(!schema_errors(&v).is_empty(), "число вместо строки");
}

#[test]
fn schema_pattern_v8_version_and_revision() {
    for bad in ["15.7.112", "15.7.112.x", "v15.7.112.43", ""] {
        rejects(&["meta", "v8_version"], bad.into(), bad);
    }
    for bad in [
        "4b3d0dabb8250b6f152d2d85d79e7706e309d087",
        "@4B3D0DABB8250B6F152D2D85D79E7706E309D087",
        "@4b3d0dab",
        "@4b3d0dabb8250b6f152d2d85d79e7706e309d0870",
        "@zb3d0dabb8250b6f152d2d85d79e7706e309d087",
    ] {
        rejects(&["meta", "revision"], bad.into(), bad);
    }
}

/// Профиль с одной правкой по пути: схема обязана её отвергнуть.
fn rejects(path: &[&str], value: Value, why: &str) {
    let mut v = example_value();
    let mut cur = &mut v;
    for k in path {
        cur = &mut cur[*k];
    }
    *cur = value;
    assert!(
        !schema_errors(&v).is_empty(),
        "{why}: схема приняла {path:?}"
    );
}

#[test]
fn schema_rejects_each_rule_kind() {
    rejects(&["meta", "os", "family"], "freebsd".into(), "enum");
    rejects(&["net", "client_hints", "bitness"], 64.into(), "type");
    rejects(&["schema"], 3.into(), "const");
    rejects(
        &["navigator", "hardware_concurrency"],
        "8".into(),
        "type: строка вместо целого",
    );
    rejects(
        &["navigator", "hardware_concurrency"],
        8.5.into(),
        "type: integer",
    );
    rejects(&["navigator", "hardware_concurrency"], 0.into(), "minimum");
    rejects(&["navigator", "max_touch_points"], (-1).into(), "minimum 0");
    rejects(
        &["navigator", "device_memory"],
        0.into(),
        "exclusiveMinimum",
    );
    rejects(
        &["screen", "device_pixel_ratio"],
        0.into(),
        "exclusiveMinimum",
    );
    rejects(&["meta", "browser", "brand"], "".into(), "minLength");
    rejects(&["net", "header_order"], serde_json::json!([]), "minItems");
    rejects(
        &["net", "header_order"],
        serde_json::json!([""]),
        "items + $ref + minLength",
    );
    rejects(
        &["net", "header_order"],
        serde_json::json!([1]),
        "items: тип элемента",
    );
    rejects(&["locale", "languages"], serde_json::json!([]), "minItems");
    rejects(
        &["gpu", "params", "max_viewport_dims"],
        serde_json::json!([1, 2, 3]),
        "maxItems",
    );
    rejects(
        &["gpu", "params", "max_viewport_dims"],
        serde_json::json!([1]),
        "minItems диапазона",
    );
    rejects(
        &["gpu", "params", "max_viewport_dims"],
        serde_json::json!([1, "x"]),
        "items диапазона",
    );
    rejects(&["gpu", "webgl"], 5.into(), "oneOf: ни один вариант");
    rejects(
        &["gpu", "webgl"],
        serde_json::json!({}),
        "oneOf + required внутри варианта",
    );
    rejects(
        &["navigator", "plugins"],
        serde_json::json!([{}]),
        "required в элементе массива",
    );
    rejects(&["navigator", "plugins"], 1.into(), "type array");
}

#[test]
fn schema_rejects_missing_required_and_extra_fields() {
    let mut v = example_value();
    v.as_object_mut().unwrap().remove("navigator");
    assert!(!schema_errors(&v).is_empty(), "required на верхнем уровне");
    let mut v = example_value();
    v["meta"].as_object_mut().unwrap().remove("os");
    assert!(
        !schema_errors(&v).is_empty(),
        "required во вложенном объекте"
    );
    let mut v = example_value();
    v["lishnee"] = 1.into();
    assert!(
        !schema_errors(&v).is_empty(),
        "additionalProperties:false наверху"
    );
    let mut v = example_value();
    v["navigator"]["lishnee"] = 1.into();
    assert!(
        !schema_errors(&v).is_empty(),
        "additionalProperties:false вложенно"
    );
    let mut v = example_value();
    v["navigator"]["plugins"][0]["lishnee"] = 1.into();
    assert!(
        !schema_errors(&v).is_empty(),
        "additionalProperties:false в элементе массива"
    );
    assert!(
        !schema_errors(&serde_json::json!([])).is_empty(),
        "корень не объект"
    );
}

#[test]
fn drm_brand_rule() {
    let has = |v: &Value| has_rule(&validate(&v.to_string(), None), "drm-brand");
    let mut b: Value = serde_json::from_str(WIN_BRANDED).unwrap();
    assert!(!has(&b));
    // бренд без Widevine
    b["media"]["drm"] = serde_json::json!({"widevine": false, "key_systems": ["org.w3.clearkey"]});
    assert!(has(&b));
    // флаг и список расходятся
    b["media"]["drm"] = serde_json::json!({"widevine": true, "key_systems": ["org.w3.clearkey"]});
    assert!(has(&b));
    // CfT с Widevine (Linux) допустим
    let mut c: Value = serde_json::from_str(WIN_CFT).unwrap();
    c["media"]["drm"] = serde_json::json!({"widevine": true, "key_systems": ["com.widevine.alpha", "org.w3.clearkey"]});
    assert!(!has(&c));
}

#[test]
fn locale_ui_rule() {
    let has = |v: &Value| has_rule(&validate(&v.to_string(), None), "locale-ui");
    let mut b: Value = serde_json::from_str(WIN_BRANDED).unwrap();
    // эталон: navigator.language «ru-RU», Intl default «ru»
    assert_eq!(b["locale"]["ui"], "ru");
    assert!(!has(&b));
    // регион в UI-локали, которой нет в списке
    b["locale"]["ui"] = Value::from("ru-RU");
    assert!(has(&b));
    // локаль из списка, но не та, что даёт l10n_util для languages[0]
    b["locale"]["ui"] = Value::from("en-US");
    assert!(has(&b));
    b["locale"]["languages"] = serde_json::json!(["en-US", "en"]);
    assert!(!has(&b));
}

fn win_branded_with(f: impl FnOnce(&mut Value)) -> untra_profile::Report {
    let mut v: Value = serde_json::from_str(WIN_BRANDED).unwrap();
    f(&mut v);
    untra_profile::validate(&v.to_string(), None)
}

#[test]
fn platform_version_os_rule() {
    let pv = |s: &'static str, ver: &'static str| {
        has_rule(
            &win_branded_with(|v| {
                v["net"]["client_hints"]["platform_version"] = Value::from(s);
                v["meta"]["os"]["version"] = Value::from(ver);
            }),
            "platform-version-os",
        )
    };
    assert!(!pv("19.0.0", "10.0.26200.9974"));
    assert!(!pv("13.0.0", "10.0.22631.1"));
    assert!(!pv("10.0.0", "10.0.19045.1"));
    // Windows 11 с версией Windows 10 и наоборот
    assert!(pv("10.0.0", "10.0.26200.9974"));
    assert!(pv("15.0.0", "10.0.19045.1"));
    // формат и предел
    assert!(pv("20.0.0", "10.0.26200.9974"));
    assert!(pv("0.0.0", "10.0.26200.9974"));
    assert!(pv("19.0", "10.0.26200.9974"));
    assert!(pv("19.0.1", "10.0.26200.9974"));
    assert!(has_rule(
        &win_branded_with(|v| v["net"]["client_hints"]["model"] = Value::from("Pixel")),
        "platform-version-os"
    ));
}

#[test]
fn fonts_windows_version_rule() {
    let has = |build: &'static str, icons: bool| {
        has_rule(
            &win_branded_with(|v| {
                v["meta"]["os"]["version"] = Value::from(build);
                let f = v["fonts"]["families"].as_array_mut().unwrap();
                f.retain(|x| x != "Segoe Fluent Icons");
                if icons {
                    f.push(Value::from("Segoe Fluent Icons"));
                }
            }),
            "fonts-windows-version",
        )
    };
    assert!(!has("10.0.26200.9974", true));
    assert!(has("10.0.26200.9974", false));
    assert!(!has("10.0.19045.1", false));
    assert!(has("10.0.19045.1", true));
}

#[test]
fn screen_taskbar_rule() {
    let has = |f: fn(&mut Value)| has_rule(&win_branded_with(f), "screen-taskbar");
    assert!(!has(|_| {}));
    assert!(has(|v| v["screen"]["avail_height"] = Value::from(1080)));
    assert!(has(|v| v["screen"]["avail_top"] = Value::from(-1)));
    assert!(has(|v| v["screen"]["avail_top"] = Value::from(100)));
    // панель слева: ширина меньше, смещение внутри экрана
    assert!(!has(|v| {
        v["screen"]["avail_height"] = Value::from(1080);
        v["screen"]["avail_width"] = Value::from(1800);
        v["screen"]["avail_left"] = Value::from(120);
    }));
    // второй монитор: слева, справа, сверху, снизу, со сдвигом по другой оси
    for (left, top) in [(-1920, 0), (1920, 0), (0, -1080), (0, 1080), (-1920, 300), (2560, -200)] {
        let r = windows_with(|v| {
            v["screen"]["avail_left"] = left.into();
            v["screen"]["avail_top"] = top.into();
            v["screen"]["window"]["screen_x"] = (left - 8).into();
            v["screen"]["window"]["screen_y"] = (top - 8).into();
        });
        assert!(r.violations.is_empty(), "{left}, {top}: {:?}", r.violations);
    }
    // экран накрыл бы основной монитор
    for (left, top) in [(-1, 0), (-1919, 0), (100, 0), (0, -1031), (-500, -500), (300, 200)] {
        let r = windows_with(|v| {
            v["screen"]["avail_left"] = left.into();
            v["screen"]["avail_top"] = top.into();
        });
        assert!(has_rule(&r, "screen-taskbar"), "{left}, {top}: {:?}", r.violations);
    }
    // рабочая область больше экрана — и у второго монитора
    assert!(has(|v| {
        v["screen"]["avail_left"] = Value::from(1920);
        v["screen"]["avail_width"] = Value::from(1921);
    }));
}

#[test]
fn connection_ect_rule() {
    let has = |ect: &'static str, rtt: u32| {
        has_rule(
            &win_branded_with(|v| {
                v["connection"]["effective_type"] = Value::from(ect);
                v["connection"]["rtt_raw_ms"] = Value::from(rtt);
            }),
            "connection-ect",
        )
    };
    assert!(!has("4g", 100));
    assert!(!has("4g", 271));
    assert!(!has("3g", 272));
    assert!(!has("2g", 1420));
    assert!(!has("slow-2g", 2010));
    assert!(has("4g", 3000));
    assert!(has("3g", 100));
    assert!(has("2g", 271));
    assert!(has("4g", 0));
}

#[test]
fn window_chrome_rule() {
    let has = |f: fn(&mut Value)| has_rule(&win_branded_with(f), "window-chrome");
    assert!(!has(|_| {}));
    assert!(has(|v| v["screen"]["window"]["inner_height"] = v["screen"]["window"]["outer_height"].clone()));
    assert!(has(|v| v["screen"]["window"]["outer_width"] = Value::from(0)));
}

#[test]
fn orientation_rule() {
    let has = |ty: &'static str, angle: u32, w: u32, h: u32| {
        has_rule(
            &win_branded_with(|v| {
                v["screen"]["orientation"] = serde_json::json!({"type": ty, "angle": angle});
                v["screen"]["width"] = Value::from(w);
                v["screen"]["height"] = Value::from(h);
                // окно и рабочая область не мешают проверке
                v["screen"]["avail_width"] = Value::from(w.min(1900));
                v["screen"]["avail_height"] = Value::from(h.min(1000));
                v["screen"]["window"]["outer_width"] = Value::from(500);
                v["screen"]["window"]["outer_height"] = Value::from(500);
                v["screen"]["window"]["inner_width"] = Value::from(400);
                v["screen"]["window"]["inner_height"] = Value::from(400);
            }),
            "orientation",
        )
    };
    assert!(!has("landscape-primary", 0, 1920, 1080));
    assert!(!has("portrait-primary", 0, 1080, 1920));
    assert!(!has("landscape-primary", 90, 1920, 1080));
    assert!(!has("portrait-secondary", 90, 1080, 1920));
    assert!(!has("landscape-secondary", 180, 1920, 1080));
    assert!(!has("landscape-secondary", 270, 1920, 1080));
    assert!(!has("portrait-primary", 270, 1080, 1920));
    assert!(has("landscape-primary", 90, 1080, 1920));
    assert!(has("portrait-primary", 0, 1920, 1080));
    assert!(has("landscape-primary", 45, 1920, 1080));
}

#[test]
fn touch_pointer_rule() {
    let has = |f: fn(&mut Value)| has_rule(&win_branded_with(f), "touch-pointer");
    assert!(!has(|_| {}));
    assert!(has(|v| v["input"]["pointer"] = Value::from("coarse")));
    assert!(!has(|v| {
        v["navigator"]["max_touch_points"] = Value::from(10);
        v["input"]["any_pointer"] = Value::from("coarse");
    }));
    assert!(has(|v| v["input"]["pointer"] = Value::from("none")));
    assert!(!has(|v| {
        v["input"]["pointer"] = Value::from("none");
        v["input"]["hover"] = Value::from("none");
    }));
}

#[test]
fn navigator_pdf_rule() {
    let has = |f: fn(&mut Value)| has_rule(&win_branded_with(f), "navigator-pdf");
    assert!(!has(|_| {}));
    assert!(has(|v| {
        v["navigator"]["plugins"].as_array_mut().unwrap().pop();
    }));
    assert!(has(|v| v["navigator"]["mime_types"] = serde_json::json!([])));
    assert!(has(|v| v["navigator"]["pdf_viewer_enabled"] = Value::from(false)));
    assert!(!has(|v| {
        v["navigator"]["pdf_viewer_enabled"] = Value::from(false);
        v["navigator"]["plugins"] = serde_json::json!([]);
        v["navigator"]["mime_types"] = serde_json::json!([]);
    }));
}

/// Отчёт об эталонном профиле Windows с правкой `f`.
fn windows_with(f: impl FnOnce(&mut Value)) -> untra_profile::Report {
    let mut v: Value = serde_json::from_str(WIN_CFT).unwrap();
    f(&mut v);
    validate(&v.to_string(), None)
}

/// Правило `media-devices` — совет: профиль со списком, который не сходится, загружается и сохраняется без потерь.
#[test]
fn media_device_list_agrees_with_the_counters() {
    let d = |kind: &str, id: &str| serde_json::json!({ "kind": kind, "label": "L", "device_id": id, "group_id": "g" });
    let run = |list: Option<Value>, salt: bool, granted: &str| {
        windows_with(|p| {
            let m = &mut p["media"]["devices"];
            (m["audio_inputs"], m["video_inputs"], m["audio_outputs"]) = (1.into(), 0.into(), 2.into());
            if let Some(list) = list {
                m["list"] = list;
            }
            if salt {
                m["salt"] = "s".into();
            }
            for x in p["features"]["permissions"].as_array_mut().unwrap() {
                if x["name"] == granted {
                    x["state"] = "granted".into();
                }
            }
        })
    };
    let full = serde_json::json!([d("audioinput", "a"), d("audiooutput", "default"), d("audiooutput", "b")]);
    for r in [run(Some(full.clone()), true, "microphone"), run(None, false, ""), run(None, false, "camera")] {
        assert!(!has_rule(&r, "media-devices"), "{:?}", r.violations);
    }
    let p = run(Some(full.clone()), true, "").profile.unwrap();
    assert_eq!(serde_json::to_value(&p.media.devices).unwrap()["list"], full);
    assert_eq!(p.media.devices.salt.as_deref(), Some("s"));
    for (r, part) in [
        (run(Some(serde_json::json!([d("audioinput", "a")])), true, ""), "media.devices.audio_outputs = 2, but media.devices.list has 0"),
        (run(Some(full), false, ""), "without media.devices.salt"),
        (run(None, false, "microphone"), "media.devices.audio_inputs = 1, but media.devices.list is not set"),
    ] {
        let hit = r.violations.iter().find(|x| x.rule == "media-devices");
        assert!(hit.is_some_and(|x| x.message.contains(part)), "{part}: {:?}", r.violations);
        assert!(r.profile.is_some(), "{part}");
    }
    let r = run(Some(serde_json::json!([{ "kind": "audioinput", "label": "L", "device_id": "a" }])), true, "");
    assert!(has_rule(&r, "schema") && has_rule(&r, "load"), "{:?}", r.violations);
}

/// Правило `battery`: связи полей Windows — `ComputeWebBatteryStatus`; у Linux они не проверяются.
#[test]
fn battery_fields_agree_as_on_windows() {
    let b = |charging: bool, level: f64, up: Option<f64>, down: Option<f64>| {
        serde_json::json!({ "charging": charging, "level": level, "charging_time": up, "discharging_time": down })
    };
    let run = |v: Value| windows_with(|p| p["features"]["battery"] = v);
    for ok in [
        b(true, 1.0, Some(0.0), None),
        b(true, 0.57, None, None),
        b(true, 0.0, None, None),
        b(false, 0.29, None, Some(5400.0)),
        b(false, 1.0, None, None),
        b(false, 0.0, None, Some(0.0)),
    ] {
        let r = run(ok.clone());
        assert!(r.violations.is_empty(), "{ok}: {:?}", r.violations);
    }
    for (bad, part) in [
        (b(true, 1.0, None, None), "charging_time = null: Windows reports 0"),
        (b(true, 0.99, Some(0.0), None), "charging_time = 0: Windows reports null"),
        (b(true, 0.5, Some(600.0), None), "charging_time = 600: Windows reports null"),
        (b(false, 1.0, Some(0.0), None), "charging_time = 0: Windows reports null"),
        (b(true, 1.0, Some(0.0), Some(60.0)), "discharging_time = 60: Windows reports null"),
        (b(false, 0.123, None, None), "level = 0.123: 0 to 1 with at most two decimals"),
        (b(false, 1.01, None, None), "level = 1.01: 0 to 1"),
        (b(false, 0.5, None, Some(-1.0)), "discharging_time = -1: seconds >= 0"),
    ] {
        let r = run(bad.clone());
        let hit = r.violations.iter().find(|x| x.rule == "battery");
        assert!(hit.is_some_and(|x| x.message.contains(part)), "{bad}: {:?}", r.violations);
    }
    // Поля обязательны внутри раздела, `null` — значение, а не пропуск; самого раздела может не быть.
    for key in ["charging", "level", "charging_time", "discharging_time"] {
        let mut v = b(true, 1.0, Some(0.0), None);
        v.as_object_mut().unwrap().remove(key);
        let r = run(v);
        assert!(has_rule(&r, "schema") && has_rule(&r, "load"), "{key}: {:?}", r.violations);
    }
    let r = windows_with(|p| {
        p["features"].as_object_mut().unwrap().remove("battery");
    });
    assert!(r.violations.is_empty() && r.profile.unwrap().features.battery.is_none());
    let r = example_with(|p| p["features"]["battery"] = b(true, 0.5, Some(600.0), None));
    assert!(!has_rule(&r, "battery"), "{:?}", r.violations);
}

/// Правило `keyboard-layout`: имя без таблицы символов отклоняется, отсутствие поля — нет.
#[test]
fn keyboard_layout_needs_a_table() {
    for (layout, ok) in [("us", true), ("de", false), ("US", false), ("gb", false)] {
        let r = windows_with(|p| p["input"]["keyboard_layout"] = layout.into());
        assert_eq!(r.violations.is_empty(), ok, "{layout}: {:?}", r.violations);
        assert_eq!(has_rule(&r, "keyboard-layout"), !ok, "{layout}");
    }
    let r = windows_with(|p| {
        p["input"].as_object_mut().unwrap().remove("keyboard_layout");
    });
    assert!(r.violations.is_empty(), "{:?}", r.violations);
}

/// Раскладка и батарея из эталона: карта клавиш не US — раскладки нет; GPU ноутбука или вне каталога —
/// батареи нет, и в пробелах её нет.
#[test]
fn from_ref_sets_layout_and_battery_only_when_known() {
    use untra_profile::from_ref::{build, load_ref};
    let draft: Value = serde_json::from_str(EXAMPLE).unwrap();
    let load = || load_ref(&reference_dir(), "windows-x64/chrome-157.0.8103.78").unwrap();
    let got = build(&load(), Some(&draft)).unwrap();
    assert_eq!(got.profile["input"]["keyboard_layout"], "us");
    assert_eq!(got.profile["features"]["battery"]["charging"], true);

    let mut r = load();
    r.values["keyboard"]["KeyZ"] = "y".into();
    let got = build(&r, Some(&draft)).unwrap();
    assert!(got.profile["input"].get("keyboard_layout").is_none());

    let laptop = untra_profile::catalog::gpu_models()
        .iter()
        .find(|m| m.machine_class == untra_profile::types::MachineClass::Laptop)
        .unwrap();
    for renderer in [laptop.unmasked_renderer().unwrap(), "ANGLE (unknown)".to_string()] {
        let mut r = load();
        let from = got.profile["gpu"]["unmasked_renderer"].as_str().unwrap();
        let text = serde_json::to_string(&r.values).unwrap().replace(from, &renderer);
        r.values = serde_json::from_str(&text).unwrap();
        let got = build(&r, Some(&draft)).unwrap();
        assert_eq!(got.profile["gpu"]["unmasked_renderer"], renderer.as_str());
        assert!(got.profile["features"].get("battery").is_none(), "{renderer}");
        assert!(!got.gaps.iter().any(|g| g == "features.battery"));
    }
}

/// Необязательный раздел `system_colors` (цвета выделения ОС): обе схемы и оба цвета или ничего,
/// форма цвета — правилом; профиль без раздела пишется и хешируется как раньше.
#[test]
fn system_colors_all_or_nothing() {
    let pair = |a: &str, b: &str| serde_json::json!({ "highlight": a, "highlight_text": b });
    let with = |v: Value| example_with(|p| p["system_colors"] = v);
    let good = serde_json::json!({ "light": pair("#0102fe", "#ffffff"), "dark": pair("#01020380", "#000000") });
    assert!(rest(&with(good.clone())).is_empty(), "{:?}", with(good.clone()).violations);

    for (scheme, word) in [("light", "highlight"), ("dark", "highlight_text")] {
        for color in ["", "0102fe", "#0102f", "#0102FE", "#0102fe8", "#0102feg0", "rgb(1, 2, 3)", "#ффф"] {
            let mut bad = good.clone();
            bad[scheme][word] = color.into();
            let r = with(bad);
            assert!(!r.violations.is_empty(), "{color}");
            assert!(color.is_empty() || has_rule(&r, "system-colors"), "{color}: {:?}", rule_ids(&r));
        }
        for path in [vec![scheme], vec![scheme, word]] {
            let mut bad = good.clone();
            let parent = path[..path.len() - 1].iter().fold(&mut bad, |v, k| &mut v[*k]);
            parent.as_object_mut().unwrap().remove(path[path.len() - 1]);
            assert!(!with(bad).violations.is_empty(), "без {path:?}");
        }
    }
    let mut extra = good.clone();
    extra["light"]["accent"] = "#000000".into();
    assert!(!with(extra).violations.is_empty());

    let plain = untra_profile::load(EXAMPLE).unwrap();
    assert!(plain.system_colors.is_none());
    assert!(!serde_json::to_string(&plain).unwrap().contains("system_colors"));
    let mut v = example_value();
    v["system_colors"] = good;
    let full = untra_profile::load(&v.to_string()).unwrap();
    assert_ne!(full.hash(), plain.hash());
    let again = untra_profile::load(&serde_json::to_string(&full).unwrap()).unwrap();
    assert_eq!((again.hash(), again.system_colors), (full.hash(), full.system_colors));
}

/// Необязательный раздел `geolocation`: три обязательных числа в пределах; профиль без раздела пишется без него.
#[test]
fn geolocation_is_optional_and_has_limits() {
    let with = |v: Value| example_with(|p| p["geolocation"] = v);
    let good = serde_json::json!({ "latitude": 52.52, "longitude": 13.405, "accuracy": 25.0 });
    // Советы о самих координатах — `geolocation_advice`.
    let fits = |r: &untra_profile::Report| rest(r).iter().all(|x| x.rule.starts_with("geolocation-"));
    assert!(fits(&with(good.clone())), "{:?}", with(good.clone()).violations);
    for key in ["latitude", "longitude", "accuracy"] {
        let mut bad = good.clone();
        bad.as_object_mut().unwrap().remove(key);
        assert!(!fits(&with(bad)), "без {key}");
    }
    let with_field = |key: &str, value: Value| {
        let mut v = good.clone();
        v[key] = value;
        fits(&with(v))
    };
    for (key, ok, bad) in [
        ("latitude", &[-90.0, 90.0][..], &[-90.1, 90.1][..]),
        ("longitude", &[-180.0, 180.0], &[-180.1, 180.1]),
        ("accuracy", &[0.0], &[-1.0]),
        ("altitude", &[-430.0, 8848.0], &[]),
        ("altitude_accuracy", &[0.0], &[-1.0]),
        ("heading", &[0.0, 359.9], &[-0.1, 360.0]),
        ("speed", &[0.0], &[-1.0]),
    ] {
        ok.iter().for_each(|x| assert!(with_field(key, (*x).into()), "{key} {x}"));
        bad.iter().for_each(|x| assert!(!with_field(key, (*x).into()), "{key} {x}"));
        assert!(!with_field(key, "1".into()) && !with_field(key, Value::Null), "{key}");
    }
    assert!(!with_field("city", "Berlin".into()));

    let plain = untra_profile::load(EXAMPLE).unwrap();
    assert!(plain.geolocation.is_none() && !serde_json::to_string(&plain).unwrap().contains("\"geolocation\":"));
    let mut v = example_value();
    v["geolocation"] = good;
    let full = untra_profile::load(&v.to_string()).unwrap();
    assert_ne!(full.hash(), plain.hash());
    let again = untra_profile::load(&serde_json::to_string(&full).unwrap()).unwrap();
    assert_eq!((again.hash(), again.geolocation), (full.hash(), full.geolocation));
}

/// Советы о координатах: разрешение не выдано; долгота далека от пояса. Настоящие края поясов совета не дают.
#[test]
fn geolocation_advice() {
    let place = |lon: f64, tz: &str, state: &str| {
        windows_with(|p| {
            p["geolocation"] = serde_json::json!({ "latitude": 40.0, "longitude": lon, "accuracy": 25.0 });
            p["locale"]["timezone"] = tz.into();
            for e in p["features"]["permissions"].as_array_mut().unwrap() {
                if e["name"] == "geolocation" {
                    e["state"] = state.into();
                }
            }
        })
    };
    for (state, ok) in [("granted", true), ("prompt", false), ("denied", false)] {
        let r = place(13.4, "Europe/Berlin", state);
        assert_eq!(has_rule(&r, "geolocation-permission"), !ok, "{state}: {:?}", r.violations);
        assert!(!has_rule(&r, "geolocation-timezone"));
    }
    for (lon, tz, ok) in [
        (-74.0, "Europe/Berlin", false),
        (13.4, "America/New_York", false),
        (13.4, "Asia/Tokyo", false),
        (73.5, "Asia/Shanghai", true),
        (-73.0, "America/Nuuk", true),
        (172.9, "America/Adak", true),
        (-169.7, "Asia/Anadyr", true),
        (-157.4, "Pacific/Kiritimati", true),
        (88.4, "Asia/Calcutta", true),
        (13.4, "UTC", true),
        (13.4, "Etc/GMT+9", true),
        (13.4, "GMT+09:00", true),
    ] {
        let r = place(lon, tz, "granted");
        assert_eq!(has_rule(&r, "geolocation-timezone"), !ok, "{lon} {tz}: {:?}", r.violations);
    }
    // Каждый пояс IANA с местом есть в таблице смещений ровно один раз.
    let mut have: Vec<&str> = include_str!("../src/iana_offsets.txt").lines().flat_map(|l| l.split(' ').skip(1)).collect();
    have.sort_unstable();
    let names = include_str!("../src/iana_zones.txt").lines();
    let mut want: Vec<&str> = names.filter(|z| z.contains('/') && !z.starts_with("Etc/")).collect();
    want.sort_unstable();
    assert_eq!(have, want);
}

/// Правило `media-source-refused`: отказ закрывает тип по контейнеру и кодекам, как `covers` в `dom`; совет называет оба.
#[test]
fn a_refusal_covers_types_by_container_and_codecs() {
    let vp9 = r#"video/webm; codecs="vp9""#;
    for (refused, listed, covered) in [
        (vp9, vp9, true),
        (vp9, "video/webm; codecs=vp9", true),
        (vp9, "VIDEO/WebM;codecs=vp9", true),
        (vp9, r#"video/webm; codecs="opus, vp9""#, true),
        (r#"video/webm; codecs="vp9,opus""#, r#"video/webm; codecs="opus, vp9""#, true),
        (r#"video/webm; codecs="vp9,opus""#, vp9, false),
        (vp9, r#"video/mp4; codecs="vp9""#, false),
        (vp9, "video/webm", false),
        ("video/webm", vp9, false),
        ("audio/mpeg", "Audio/MPEG", true),
        (vp9, r#"video/webm; codecs="vp09.00.10.08""#, false),
        (vp9, r#"video/webm; codecs="vp8""#, false),
    ] {
        let r = windows_with(|p| {
            p["media"]["media_source_types"] = serde_json::json!([listed]);
            p["media"]["media_source_refused"] = serde_json::json!([refused]);
        });
        let advice = r.violations.iter().find(|v| v.rule == "media-source-refused");
        assert_eq!(advice.is_some(), covered, "{refused} | {listed}: {:?}", r.violations);
        if let Some(v) = advice {
            assert!(v.message.contains(&format!("refused `{refused}` covers `{listed}`")), "{}", v.message);
        }
    }
}

/// `features.voices`: нет поля — не снято, пустой список — голосов нет; порядок сохраняется, отказ — за формат.
#[test]
fn voices_are_optional_and_ordered() {
    let with = |v: Value| windows_with(|p| p["features"]["voices"] = v);
    let voice = |name: &str| serde_json::json!({ "name": name, "lang": "en-US", "local_service": true });
    let absent = windows_with(|_| ()).profile.unwrap();
    assert!(absent.features.voices.is_none() && !serde_json::to_string(&absent).unwrap().contains("voices"));
    let empty = with(serde_json::json!([]));
    assert!(empty.violations.is_empty(), "{:?}", empty.violations);
    let empty = empty.profile.unwrap();
    assert_eq!(empty.features.voices.as_deref(), Some(&[][..]));
    assert_ne!(empty.hash(), absent.hash());

    let r = with(serde_json::json!([voice("b"), voice("a")]));
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    let p = r.profile.unwrap();
    let names = |p: &untra_profile::Profile| p.features.voices.iter().flatten().map(|v| v.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&p), ["b", "a"]);
    let again = untra_profile::load(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!((names(&again), again.hash()), (names(&p), p.hash()));

    for (key, bad) in [("name", Value::from("")), ("name", 1.into()), ("lang", Value::Null), ("local_service", "yes".into()), ("voice_uri", "a".into()), ("default", true.into())] {
        let mut v = voice("a");
        v[key] = bad;
        assert!(has_rule(&with(serde_json::json!([v])), "schema"), "{key}");
    }
    for key in ["name", "lang", "local_service"] {
        let mut v = voice("a");
        v.as_object_mut().unwrap().remove(key);
        assert!(has_rule(&with(serde_json::json!([v])), "schema"), "без {key}");
    }
    assert!(has_rule(&with(Value::Null), "schema"));
}

/// Необязательный раздел `theme_colors` (цвета темы ОС): обе схемы и все пять слов или ничего, форма цвета —
/// правилом; профиль без раздела пишется без него.
#[test]
fn theme_colors_all_or_nothing() {
    const WORDS: [&str; 5] = ["button_face", "gray_text", "link_text", "active_text", "visited_text"];
    let with = |v: Value| example_with(|p| p["theme_colors"] = v);
    let words = |alpha: &str| -> Value {
        WORDS.iter().zip(1..).map(|(w, i)| (w.to_string(), format!("#0{i}02fe{alpha}").into())).collect::<serde_json::Map<_, _>>().into()
    };
    let good = serde_json::json!({ "light": words(""), "dark": words("80") });
    assert!(rest(&with(good.clone())).is_empty(), "{:?}", with(good.clone()).violations);

    for scheme in ["light", "dark"] {
        for word in WORDS {
            for color in ["0102fe", "#0102f", "#0102FE", "#0102fe8", "#0102feg0", "rgb(1, 2, 3)", "#ффф"] {
                let mut bad = good.clone();
                bad[scheme][word] = color.into();
                let r = with(bad);
                let named = |v: &&untra_profile::Violation| v.rule == "theme-colors" && v.message.contains(&format!("{scheme}.{word}"));
                assert!(r.violations.iter().any(|v| named(&v)), "{scheme}.{word} {color}: {:?}", r.violations);
            }
            let mut bad = good.clone();
            bad[scheme].as_object_mut().unwrap().remove(word);
            assert!(!with(bad).violations.is_empty(), "без {scheme}.{word}");
        }
        let mut bad = good.clone();
        bad.as_object_mut().unwrap().remove(scheme);
        assert!(!with(bad).violations.is_empty(), "без {scheme}");
        let mut extra = good.clone();
        extra[scheme]["canvas"] = "#000000".into();
        assert!(!with(extra).violations.is_empty());
    }

    let plain = untra_profile::load(EXAMPLE).unwrap();
    assert!(plain.theme_colors.is_none());
    assert!(!serde_json::to_string(&plain).unwrap().contains("theme_colors"));
    let r = windows_with(|p| assert!(p.as_object_mut().unwrap().remove("theme_colors").is_some()));
    assert!(r.violations.is_empty() && r.profile.unwrap().theme_colors.is_none(), "{:?}", r.violations);
    let mut v = example_value();
    v["theme_colors"] = good;
    let full = untra_profile::load(&v.to_string()).unwrap();
    assert_ne!(full.hash(), plain.hash());
    let again = untra_profile::load(&serde_json::to_string(&full).unwrap()).unwrap();
    assert_eq!((again.hash(), again.theme_colors), (full.hash(), full.theme_colors));
}

/// Умолчания темы ставятся эталону Windows без контрастной темы: при ней цвета выбрал пользователь. У Linux раздела нет.
#[test]
fn theme_colors_come_from_the_default_windows_theme_only() {
    use untra_profile::from_ref::{build, load_ref};
    let built = |os: &str, forced: Option<&str>| {
        let mut r = load_ref(&reference_dir(), &format!("{os}/chrome-157.0.8103.78")).unwrap();
        if let Some(v) = forced {
            r.values["media"]["forced-colors"] = serde_json::json!([v]);
        }
        build(&r, Some(&example_value())).unwrap().profile
    };
    let p = built("windows-x64", None);
    assert_eq!(p["features"]["media_queries"]["forced_colors"], "none");
    assert_eq!(p["theme_colors"]["light"]["button_face"], "#f0f0f0");
    let p = built("windows-x64", Some("active"));
    assert_eq!(p["features"]["media_queries"]["forced_colors"], "active");
    assert!(p.get("theme_colors").is_none());
    assert!(built("linux-x64", None).get("theme_colors").is_none());
}

type Samples = std::collections::BTreeMap<String, Vec<u32>>;

/// Списки `SAMPLES` по ответам съёмки: форматы, которые хоть в одном состоянии ответили без ошибки.
fn captured_samples() -> Samples {
    let mut out = Samples::new();
    for l in include_str!("data/webgl2-samples.txt").lines().filter(|l| !l.starts_with('#')) {
        let (_, l) = l.split_once(' ').unwrap();
        let (format, answer) = l.split_once(' ').unwrap();
        if answer == "error 1280" {
            continue;
        }
        let list: Vec<u32> = serde_json::from_str(answer).unwrap();
        assert_eq!(out.entry(format.to_string()).or_insert_with(|| list.clone()), &list, "{format}: ответ зависит от состояния");
    }
    out
}

/// Списки есть у профилей с карты съёмки и равны её ответам; у AMD, Linux и профиля без GPU их нет.
#[test]
fn internalformat_samples_are_those_of_the_capture() {
    use untra_profile::from_ref::{build, load_ref};
    let want = captured_samples();
    assert_eq!((want.len(), want.values().filter(|l| l.is_empty()).count()), (46, 21));
    for (format, list) in [("RGBA8", &[8, 4, 2, 1][..]), ("RGBA16F", &[8, 4, 2, 1]), ("R16_EXT", &[8, 4, 2, 1]), ("RGBA8UI", &[]), ("RGBA", &[])] {
        assert_eq!(want[format], list, "{format}");
    }
    assert!(!want.contains_key("RGB16F") && !want.contains_key("DEPTH_STENCIL"));

    let of = |p: &Value| p["gpu"]["webgl2"].get("internalformat_samples").map(|v| serde_json::from_value::<Samples>(v.clone()).unwrap());
    let built = |os: &str, f: &dyn Fn(&mut Value)| {
        let mut r = load_ref(&reference_dir(), &format!("{os}/chrome-157.0.8103.78")).unwrap();
        f(&mut r.values);
        build(&r, Some(&example_value())).unwrap().profile
    };
    assert_eq!(of(&built("windows-x64", &|_| ())), Some(want.clone()));
    assert_eq!(of(&built("linux-x64", &|_| ())), None);
    // Другая карта и другая версия Chrome не сняты.
    assert_eq!(of(&built("windows-x64", &|v| v["webgl2"]["unmasked"]["renderer"] = "ANGLE (Other)".into())), None);
    let full = |v: &mut Value| v["navigator"]["userAgentData"]["highEntropy"]["uaFullVersion"]["uaFullVersion"] = "158.0.0.1".into();
    assert_eq!(of(&built("windows-x64", &full)), None);

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    for (file, has) in [
        ("windows-x64-cft157-ref.json", true),
        ("windows-x64-cft157-ref-nvidia-graphite.json", true),
        ("windows-x64-chrome157.json", true),
        ("windows-x64-cft157-ref-amd-graphite.json", false),
        ("windows-x64-chrome157-nogpu.json", false),
        ("linux-x64-cft157-ref.json", false),
        ("linux-chrome157-draft.json", false),
    ] {
        let p = serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap();
        assert_eq!(of(&p), has.then(|| want.clone()), "{file}");
    }
}

/// Поле необязательное: пишется и читается без потерь, профиль без него читается и нарушений не получает, но о
/// пропаже списков снятой карты говорит пометка.
#[test]
fn internalformat_samples_round_trip_and_may_be_absent() {
    let full = untra_profile::load(WIN_CFT).unwrap();
    assert_eq!(full.gpu.webgl2.as_ref().unwrap().internalformat_samples, Some(captured_samples()));
    let again = untra_profile::load(&serde_json::to_string(&full).unwrap()).unwrap();
    assert_eq!((again.hash(), &again), (full.hash(), &full));

    let r = windows_with(|p| assert!(p["gpu"]["webgl2"].as_object_mut().unwrap().remove("internalformat_samples").is_some()));
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    let old = r.profile.unwrap();
    assert_eq!(old.gpu.webgl2.as_ref().unwrap().internalformat_samples, None);
    assert!(!serde_json::to_string(&old).unwrap().contains("internalformat_samples"));
    assert_ne!(old.hash(), full.hash());
    assert_eq!(rules::gpu_unverified(&full), None);
    let note = rules::gpu_unverified(&old).unwrap();
    assert!(note.starts_with("GPU nvidia-rtx-5070: ") && note.contains("gpu.webgl2.internalformat_samples is missing"), "{note}");
}

/// Правило `webgl-samples`: строгое убывание, числа от 1 до `MAX_SAMPLES`, у WebGL 1 поля нет.
#[test]
fn internalformat_samples_rule() {
    let found = |f: &dyn Fn(&mut Value)| texts(&windows_with(f), "webgl-samples");
    let list = |v: Value| found(&|p| p["gpu"]["webgl2"]["internalformat_samples"]["RGBA8"] = v.clone());
    for good in [serde_json::json!([]), serde_json::json!([1]), serde_json::json!([8, 4, 2, 1])] {
        assert!(list(good.clone()).is_empty(), "{good}");
    }
    for (bad, part) in [
        (serde_json::json!([1, 2, 4, 8]), "go down"),
        (serde_json::json!([8, 4, 4, 1]), "without repeats"),
        (serde_json::json!([4, 2, 0]), "start from 1"),
        (serde_json::json!([16, 8]), "MAX_SAMPLES = 8"),
    ] {
        let got = list(bad.clone());
        assert!(got.len() == 1 && got[0].contains("internalformat_samples.RGBA8") && got[0].contains(part), "{bad}: {got:?}");
    }
    let got = found(&|p| assert!(p["gpu"]["webgl2"]["params"].as_object_mut().unwrap().remove("MAX_SAMPLES").is_some()));
    assert!(got.len() == 1 && got[0].contains("not a number"), "{got:?}");
    let got = found(&|p| p["gpu"]["webgl"]["internalformat_samples"] = serde_json::json!({}));
    assert!(got.len() == 1 && got[0].contains("gpu.webgl.internalformat_samples"), "{got:?}");
    for bad in [serde_json::json!([-1]), serde_json::json!([1.5]), serde_json::json!(["4"]), serde_json::json!(4), Value::Null] {
        let r = windows_with(|p| p["gpu"]["webgl2"]["internalformat_samples"]["RGBA8"] = bad.clone());
        assert!(!r.violations.is_empty(), "{bad}");
    }
}

/// Сверка с каталогом: свои списки у снятого профиля без образца в каталоге — не расхождение, отличие от снятого — расхождение,
/// а сгенерированному профилю чужие списки не годятся.
#[test]
fn internalformat_samples_against_the_catalog() {
    use untra_profile::r#gen::{GpuChoice, Opts, generate};
    let snapshot = |p: &untra_profile::Profile| rules::gpu_snapshot(p).err().unwrap_or_default();
    let put = |p: &mut untra_profile::Profile| p.gpu.webgl2.as_mut().unwrap().internalformat_samples = Some(captured_samples());

    let mut nvidia = untra_profile::load(WIN_CFT).unwrap();
    assert_eq!(snapshot(&nvidia), "");
    nvidia.gpu.webgl2.as_mut().unwrap().internalformat_samples.as_mut().unwrap().insert("RGBA8".into(), vec![4, 2, 1]);
    assert!(snapshot(&nvidia).contains("internalformat_samples.RGBA8"), "{}", snapshot(&nvidia));

    let mut amd = untra_profile::load(include_str!("../examples/windows-x64-cft157-ref-amd-graphite.json")).unwrap();
    put(&mut amd);
    assert_eq!(snapshot(&amd), "");
    // Своих списков у снятой AMD в каталоге нет: у RX 7600 назван весь `gpu.webgl2`, у снятого iGPU — сами списки.
    assert!(rules::gpu_unverified(&amd).unwrap().contains("gpu.webgl2, media"));
    let mut igpu: untra_profile::Profile = serde_json::from_value(amd_as("amd-radeon-graphics-granite-ridge")).unwrap();
    let note = |p: &untra_profile::Profile| rules::gpu_unverified(p).unwrap();
    assert!(!note(&igpu).contains("internalformat_samples"), "{}", note(&igpu));
    put(&mut igpu);
    assert_eq!(snapshot(&igpu), "");
    assert!(note(&igpu).contains("gpu.webgl2.internalformat_samples is not verified"), "{}", note(&igpu));

    let mut made = generate(&Opts { seed: 1, gpu: GpuChoice::Amd, lang: None, tz: None, screen: None, class: None }).unwrap();
    assert_eq!(snapshot(&made), "");
    put(&mut made);
    assert!(snapshot(&made).contains("internalformat_samples"), "{}", snapshot(&made));
}

#[test]
fn css_hex_channels() {
    use untra_profile::types::css_hex;
    assert_eq!(css_hex("#0078d4"), Some([0, 0x78, 0xd4, 255]));
    assert_eq!(css_hex("#0041c6cc"), Some([0, 0x41, 0xc6, 0xcc]));
    assert_eq!(css_hex("0078d4"), None);
}

fn texts(r: &untra_profile::Report, rule: &str) -> Vec<String> {
    r.violations
        .iter()
        .filter(|v| v.rule == rule)
        .map(|v| v.message.clone())
        .collect()
}

#[test]
fn schema_error_texts_name_the_place() {
    let mut v = example_value();
    v["net"]["trust_anchor_ids"] = serde_json::json!(["1.2", "3", "1.2", "x"]);
    v["navigator"]["a/b~c"] = Value::from(1);
    v["locale"]["languages"] = serde_json::json!(["en-US", 5]);
    let mut got = schema_errors(&v);
    got.sort();
    assert_eq!(
        got,
        [
            r#""x" does not match pattern ^(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*))*$ (in /net/trust_anchor_ids/3)"#,
            r#"5 does not have type "string" (in /locale/languages/1)"#,
            r#"["1.2","3","1.2","x"] contains duplicates (in /net/trust_anchor_ids)"#,
            r#"unexpected field "a/b~c" (in /navigator/a~1b~0c)"#,
        ]
    );
}

#[test]
fn repeated_key_is_refused_with_its_place() {
    // повтор с тем же значением: в `Value` он незаметен
    let text = EXAMPLE.replacen('{', "{\"schema\": 4,", 1);
    let r = validate(&text, None);
    assert!(r.profile.is_none());
    assert_eq!(texts(&r, "schema"), [""; 0]);
    assert_eq!(texts(&r, "load"), [load(&text).unwrap_err()]);
    assert!(
        texts(&r, "load")[0].starts_with("duplicate field `schema` at line "),
        "{:?}",
        r.violations
    );
}

#[test]
fn type_error_keeps_line_and_column() {
    let mut v = example_value();
    v["navigator"]["hardware_concurrency"] = Value::from("8");
    let text = serde_json::to_string_pretty(&v).unwrap();
    let r = validate(&text, None);
    assert!(r.profile.is_none());
    assert_eq!(texts(&r, "load"), [load(&text).unwrap_err()]);
    assert!(
        texts(&r, "load")[0].contains(" at line "),
        "{:?}",
        r.violations
    );
}

#[test]
fn validated_profile_equals_loaded_one() {
    for text in [EXAMPLE, WIN_CFT, WIN_BRANDED] {
        let r = validate(text, None);
        // без ошибок схемы и загрузки профиль берётся из уже разобранного `Value`, а не из текста
        assert_eq!(texts(&r, "schema"), [""; 0]);
        assert_eq!(texts(&r, "load"), [""; 0]);
        let (validated, loaded) = (r.profile.unwrap(), load(text).unwrap());
        assert_eq!(validated, loaded);
        assert_eq!(validated.hash(), loaded.hash());
    }
}

/// `navigator.js_heap_size_limit` необязательно; если есть — целое больше 0. У примера — снятое на CfT 157 число.
#[test]
fn js_heap_size_limit_is_an_optional_positive_integer() {
    let r = windows_with(|p| assert_eq!(p["navigator"].as_object_mut().unwrap().remove("js_heap_size_limit"), Some(4_395_630_592_u64.into())));
    assert!(r.violations.is_empty() && r.profile.unwrap().navigator.js_heap_size_limit.is_none(), "{:?}", r.violations);
    let with = |v: Value| windows_with(|p| p["navigator"]["js_heap_size_limit"] = v);
    // Память примера — 32 ГБ: предел один, снятый; при меньшей он бывает ниже, но не выше наибольшего.
    for bad in [1_u64, 4_395_630_591, 4_395_630_593] {
        let r = with(bad.into());
        assert_eq!(rule_ids(&r), ["heap-limit"], "{:?}", r.violations);
        let want = format!("navigator.js_heap_size_limit = {bad}: expected 4395630592 with navigator.device_memory = 32");
        assert_eq!(r.violations[0].message, want);
    }
    for (limit, ok) in [(2_000_000_000_u64, true), (4_395_630_592, true), (4_395_630_593, false)] {
        let r = windows_with(|p| {
            p["navigator"]["device_memory"] = 8.into();
            p["navigator"]["js_heap_size_limit"] = limit.into();
        });
        assert_eq!(has_rule(&r, "heap-limit"), !ok, "{limit}: {:?}", r.violations);
    }
    for bad in [0.into(), (-1).into(), 1.5.into(), "1".into(), Value::Null] {
        let r = with(bad.clone());
        assert!(has_rule(&r, "schema"), "{bad}: {:?}", r.violations);
        assert!(r.violations.iter().any(|v| v.message.contains("js_heap_size_limit")), "{bad}: {:?}", r.violations);
    }
}

/// Меняет одно поле примера Windows по пути `a.b.c`.
fn windows_field(path: &str, value: Value) -> untra_profile::Report {
    windows_with(|p| *p.pointer_mut(&format!("/{}", path.replace('.', "/"))).expect(path) = value)
}

/// Противоречия, которые `check` раньше принимал: каждое даёт ровно одно нарушение своего правила, а сообщение
/// называет поле, значение и чего ждали.
#[test]
fn contradictions_accepted_before_are_rejected() {
    let cases: &[(&str, Value, &str, &str)] = &[
        ("fonts.defaults.serif", "Menlo".into(), "fonts-defaults", "fonts.defaults.serif = `Menlo`: expected a family from fonts.families"),
        ("fonts.defaults.standard_setting", "Nope".into(), "fonts-defaults", "fonts.defaults.standard_setting = `Nope`"),
        ("screen.color_depth", 1.into(), "color-depth", "screen.color_depth = 1: expected one of [16, 24, 30, 32]"),
        ("audio.sample_rate", 1.into(), "audio-limits", "audio.sample_rate = 1: expected 3000 to 768000"),
        ("audio.sample_rate", 768_001.into(), "audio-limits", "audio.sample_rate = 768001"),
        ("audio.max_channel_count", 33.into(), "audio-limits", "audio.max_channel_count = 33: expected 1 to 32"),
        ("audio.channel_count", 32.into(), "audio-limits", "audio.channel_count = 32: expected at most audio.max_channel_count = 2"),
        ("storage.usage_bytes", 10_737_418_241_u64.into(), "storage-usage", "storage.usage_bytes = 10737418241: expected at most storage.quota_bytes = 10737418240"),
        ("screen.window.screen_x", 90_000.into(), "window-position", "screen.window.screen_x = 90000"),
        ("screen.window.screen_y", (-5_000).into(), "window-position", "screen.window.screen_y = -5000"),
        ("navigator.vendor", "Apple Computer, Inc.".into(), "navigator-constants", "navigator.vendor = `Apple Computer, Inc.`: Chrome always reports `Google Inc.`"),
        ("navigator.product_sub", "20100101".into(), "navigator-constants", "navigator.product_sub = `20100101`: Chrome always reports `20030107`"),
        ("navigator.vendor_sub", "x".into(), "navigator-constants", "navigator.vendor_sub = `x`"),
        ("features.permissions", serde_json::json!([]), "permissions-complete", "features.permissions has 0 of 31 states, missing: accelerometer, "),
    ];
    for (path, value, rule, message) in cases {
        let r = windows_field(path, value.clone());
        assert_eq!(rule_ids(&r), [*rule], "{path}: {:?}", r.violations);
        assert!(r.violations[0].message.contains(message), "{path}: {}", r.violations[0].message);
    }
    let r = windows_with(|p| {
        p["navigator"]["max_touch_points"] = 10.into();
        for k in ["pointer", "any_pointer", "hover", "any_hover"] {
            p["input"][k] = "none".into();
        }
    });
    assert_eq!(rule_ids(&r), ["touch-pointer"], "{:?}", r.violations);
    assert!(r.violations[0].message.contains("navigator.max_touch_points = 10 with input.any_pointer = none"));
}

/// Настоящие машины те же правила пропускают: 10-битный монитор, HDR, звук 7.1 на 192 кГц, сенсорный ноутбук с мышью,
/// окно на втором мониторе слева, окно, вынесенное за край, полная квота.
#[test]
fn real_machines_pass_the_new_rules() {
    let edits: &[&[(&str, Value)]] = &[
        &[("screen.color_depth", 30.into()), ("features.media_queries.dynamic_range", "high".into()), ("features.media_queries.color_gamut", "rec2020".into())],
        &[("screen.color_depth", 30.into())],
        &[("audio.sample_rate", 192_000.into()), ("audio.max_channel_count", 8.into())],
        &[("navigator.max_touch_points", 10.into())],
        &[("screen.avail_left", (-1920).into()), ("screen.window.screen_x", (-1928).into())],
        &[("screen.window.screen_x", 1_900.into())],
        &[("screen.window.screen_x", (-900).into())],
        &[("storage.usage_bytes", 10_737_418_240_u64.into())],
    ];
    for edit in edits {
        let r = windows_with(|p| {
            for (path, value) in *edit {
                *p.pointer_mut(&format!("/{}", path.replace('.', "/"))).expect(path) = value.clone();
            }
        });
        assert!(r.violations.is_empty(), "{edit:?}: {:?}", r.violations);
    }
}

/// Одного недостающего разрешения достаточно; таблица правила — ровно имена каждого снятого примера. Черновик неполон
/// по определению, правила полноты его не судят.
#[test]
fn permissions_list_is_the_one_of_the_references() {
    let r = windows_with(|p| p["features"]["permissions"].as_array_mut().unwrap().retain(|e| e["name"] != "midi-sysex"));
    assert_eq!(rule_ids(&r), ["permissions-complete"]);
    assert!(r.violations[0].message.ends_with("has 30 of 31 states, missing: midi-sysex"), "{}", r.violations[0].message);
    for text in [WIN_CFT, include_str!("../examples/linux-x64-cft157-ref.json")] {
        let v: Value = serde_json::from_str(text).unwrap();
        let names: Vec<&str> = v["features"]["permissions"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, rules::PERMISSIONS);
    }
    let r = example_with(|_| ());
    assert!(!has_rule(&r, "permissions-complete") && !has_rule(&r, "fonts-defaults"), "{:?}", r.violations);
}

const WIN_AMD: &str = include_str!("../examples/windows-x64-cft157-ref-amd-graphite.json");

/// Меняет в профиле `text` строку рендерера во всех трёх местах.
fn with_renderer(text: &str, adapter: (&str, &str)) -> Value {
    serde_json::from_str(&text.replace(adapter.0, adapter.1)).unwrap()
}

/// Пример AMD с моделью `id` каталога: строка рендерера и архитектура WebGPU.
fn amd_as(id: &str) -> Value {
    example_as(WIN_AMD, id)
}

fn example_as(text: &str, id: &str) -> Value {
    let mut v: Value = serde_json::from_str(text).unwrap();
    let was = v["gpu"]["unmasked_renderer"].as_str().unwrap().to_owned();
    let known = untra_profile::catalog::gpu_models().iter().find(|m| m.id == id).unwrap();
    v = with_renderer(&v.to_string(), (&was, &known.unmasked_renderer().unwrap()));
    for a in ["default", "low_power", "high_performance", "compatibility"] {
        v["gpu"]["webgpu"]["adapters"][a]["info"]["architecture"] = known.webgpu_architecture.clone().into();
    }
    v
}

/// WebGL, WebGPU и кодеки, не относящиеся к модели GPU: раньше `check` их принимал.
#[test]
fn gpu_answers_of_another_machine_are_rejected() {
    type Edit = fn(&mut Value);
    let cases: &[(Edit, &str)] = &[
        (
            |v| {
                v["gpu"]["webgl2"]["extensions"].as_array_mut().unwrap().truncate(3);
            },
            "gpu.webgl2.extensions[3] = nothing: nvidia-rtx-5070 in catalog ",
        ),
        (|v| v["gpu"]["webgl2"]["params"]["MAX_SAMPLES"] = 4.into(), "gpu.webgl2.params.MAX_SAMPLES = 4: nvidia-rtx-5070 in catalog "),
        (
            |v| v["gpu"]["webgpu"]["adapters"]["default"]["limits"]["maxTextureDimension2D"] = 1.into(),
            "gpu.webgpu.adapters.default.limits.maxTextureDimension2D = 1: nvidia-rtx-5070 in catalog ",
        ),
        (
            |v| v["gpu"]["webgpu"]["adapters"]["default"]["features"] = serde_json::json!(["junk"]),
            "gpu.webgpu.adapters.default.features[0] = \"junk\": nvidia-rtx-5070 in catalog ",
        ),
        (|v| v["media"]["codecs"] = serde_json::json!([]), "media.codecs is empty"),
        (|v| v["media"]["media_source_types"] = serde_json::json!([]), "media.media_source_types is empty"),
        (
            |v| {
                v["media"]["codecs"].as_array_mut().unwrap().remove(0);
            },
            " = nothing: nvidia-rtx-5070 in catalog ",
        ),
    ];
    for text in [WIN_CFT, WIN_BRANDED] {
        for (edit, message) in cases {
            let mut v: Value = serde_json::from_str(text).unwrap();
            edit(&mut v);
            let r = validate(&v.to_string(), None);
            // Списки `SAMPLES` карты больше уменьшенного предела: об этом говорит и своё правило.
            let rules: &[&str] = if message.contains("MAX_SAMPLES") { &["gpu-snapshot", "webgl-samples"] } else { &["gpu-snapshot"] };
            assert_eq!(rule_ids(&r), rules, "{message}: {:?}", r.violations);
            assert!(r.violations[0].message.contains(message), "{message}: {}", r.violations[0].message);
        }
    }
    // Кодеки NVIDIA у AMD: четыре строки HEVC RExt, которых AMD не играет. Съём AMD сделан на iGPU 0x13C0: у снятого
    // профиля сверяется он, а у RX 7600 медиа не сняты — их сверяют только у профиля генератора.
    let nvidia: Value = serde_json::from_str(WIN_CFT).unwrap();
    let mut measured = amd_as("amd-radeon-graphics-granite-ridge");
    assert!(validate(&measured.to_string(), None).violations.is_empty());
    let mut generated: Value = serde_json::from_str(WIN_AMD).unwrap();
    generated["meta"]["source"] = "generator".into();
    assert!(validate(&generated.to_string(), None).violations.is_empty());
    for (v, model) in [(&mut measured, "amd-radeon-graphics-granite-ridge"), (&mut generated, "amd-rx-7600")] {
        v["media"] = nvidia["media"].clone();
        let r = validate(&v.to_string(), None);
        assert_eq!(rule_ids(&r), ["gpu-snapshot"], "{model}: {:?}", r.violations);
        assert!(r.violations[0].message.contains(model), "{}", r.violations[0].message);
    }
}

/// Снятую машину каталог не судит по тому, чего сам не знает: модель вне каталога и поля без съёма проходят с
/// пометкой. Сгенерированному профилю взять такие значения неоткуда — ошибка.
#[test]
fn captured_machine_outside_the_catalog_passes_with_a_note() {
    let unknown = ("NVIDIA GeForce RTX 5070 (0x00002F04)", "NVIDIA GeForce RTX 6090 (0x00003001)");
    let v = with_renderer(WIN_CFT, unknown);
    let r = validate(&v.to_string(), None);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    let note = rules::gpu_unverified(&r.profile.unwrap()).unwrap();
    assert!(note.contains("RTX 6090") && note.contains("is not in the catalog"), "{note}");

    let r = validate(&with_renderer(WIN_BRANDED, unknown).to_string(), None);
    assert_eq!(rule_ids(&r), ["gpu-snapshot"], "{:?}", r.violations);
    assert!(r.violations[0].message.contains("the model is not in the catalog"), "{}", r.violations[0].message);

    // У RX 6600 медиа и WebGL не сняты: свои ответы снятой машины законны.
    let mut v = amd_as("amd-rx-6600");
    v["media"]["codecs"][0]["can_play"] = "".into();
    let r = validate(&v.to_string(), None);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    let note = rules::gpu_unverified(&r.profile.unwrap()).unwrap();
    assert!(note.contains("amd-rx-6600") && note.contains("media"), "{note}");

    // Модели NVIDIA, которых не снимали: WebGL и кодеки в каталоге — с RTX 5070, снятой машине не указ.
    // Профилю генератора те же ответы взять неоткуда.
    for model in ["nvidia-gtx-1060-6gb", "nvidia-rtx-3060"] {
        let mut v = example_as(WIN_CFT, model);
        v["media"]["codecs"][0]["can_play"] = "".into();
        v["gpu"]["webgl2"]["params"]["MAX_SAMPLES"] = 4.into();
        // Списки `SAMPLES` в примере — с RTX 5070, у этой машины их не снимали.
        let lists = v["gpu"]["webgl2"].as_object_mut().unwrap().remove("internalformat_samples").unwrap();
        let r = validate(&v.to_string(), None);
        assert!(r.violations.is_empty(), "{model}: {:?}", r.violations);
        let note = rules::gpu_unverified(&r.profile.unwrap()).unwrap();
        assert!(note.contains(model) && note.contains("gpu.webgl2") && note.contains("media"), "{note}");
        v["gpu"]["webgl2"]["internalformat_samples"] = lists;
        v["meta"]["source"] = "generator".into();
        let r = validate(&v.to_string(), None);
        let found = r.violations.iter().find(|x| x.rule == "gpu-snapshot").unwrap_or_else(|| panic!("{model}: {:?}", r.violations));
        assert!(found.message.contains("MAX_SAMPLES"), "{model}: {}", found.message);
    }
    // На этой пометке держится решение, снята ли модель.
    for m in untra_profile::catalog::gpu_models() {
        let captured = ["nvidia-rtx-5070", "amd-radeon-graphics-granite-ridge"].contains(&m.id.as_str());
        assert_eq!(m.unverified_fields.iter().any(|f| f == "gpu.unmasked_renderer"), !captured, "{}", m.id);
        assert_eq!(m.unverified_fields.iter().any(|f| f == "gpu.webgl2"), !captured, "{}", m.id);
    }

    // Пример AMD — съём iGPU 0x13C0 со строкой RX 7600, у которой каталог съёма не знает; у самого iGPU не сняты
    // только ядра других машин.
    let note = |text: &str| rules::gpu_unverified(&validate(text, None).profile.unwrap());
    let amd = note(WIN_AMD).unwrap();
    assert!(amd.starts_with("GPU amd-rx-7600: ") && amd.contains("gpu.webgl2, media"), "{amd}");
    let measured = note(&amd_as("amd-radeon-graphics-granite-ridge").to_string()).unwrap();
    assert!(measured.contains("no capture of navigator.hardware_concurrency:"), "{measured}");
    for text in [WIN_CFT, WIN_BRANDED, EXAMPLE] {
        assert_eq!(note(text), None);
    }
}
