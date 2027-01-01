#![forbid(unsafe_code)]
//! `gpu.custom={…}`: чужие строки поверх значений модели `based_on`. Полный и короткий файл дают одно и то же.

use serde_json::{Value, json};
use untra_profile::catalog::GpuVendor;
use untra_profile::r#gen::{GpuChoice, Opts, generate, to_text};
use untra_profile::short::ShortFile;
use untra_profile::types::MachineClass;
use untra_profile::{edit, lint, load};

const VENDOR: &str = "Google Inc. (NVIDIA)";
const RENDERER: &str = "ANGLE (NVIDIA, NVIDIA GeForce RTX 9999 Direct3D11 vs_5_0 ps_5_0, D3D11)";
const SLOTS: [&str; 5] = ["default", "low_power", "high_performance", "compatibility", "fallback"];

/// Профиль генератора полным и коротким файлом.
fn both(gpu: GpuChoice, class: MachineClass) -> [String; 2] {
    let o = Opts { seed: 1, gpu, lang: None, tz: None, screen: None, class: Some(class) };
    let p = generate(&o).unwrap();
    [to_text(&p).unwrap(), ShortFile::of(&p).unwrap().to_text().unwrap()]
}

fn custom(text: &str, v: &Value) -> String {
    edit::change_gpu_custom(text, &v.to_string()).unwrap_or_else(|e| panic!("{v}: {e}")).text
}

fn refused(text: &str, raw: &str) -> String {
    match edit::change_gpu_custom(text, raw) {
        Ok(_) => panic!("{raw}: accepted"),
        Err(e) => e,
    }
}

fn value(text: &str) -> Value {
    serde_json::to_value(load(text).unwrap()).unwrap()
}

fn strings(vendor: &str, renderer: &str) -> Value {
    json!({"unmasked_vendor": vendor, "unmasked_renderer": renderer})
}

fn on(id: &str) -> Value {
    json!({"unmasked_vendor": VENDOR, "unmasked_renderer": RENDERER, "based_on": id})
}

/// Выбранная без `based_on` модель.
fn nearest(vendor: &str, renderer: &str) -> String {
    let [full, _] = both(GpuChoice::Nvidia, MachineClass::Desktop);
    let v = value(&custom(&full, &strings(vendor, renderer)));
    assert_eq!(v["meta"]["gpu_custom"]["chosen"], "nearest");
    v["meta"]["gpu_custom"]["based_on"].as_str().unwrap().to_string()
}

#[test]
fn unmasked_strings_reach_both_contexts() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let v = value(&custom(&text, &on("nvidia-rtx-4060")));
        assert_eq!(v["gpu"]["unmasked_vendor"], VENDOR);
        assert_eq!(v["gpu"]["unmasked_renderer"], RENDERER);
        for c in ["webgl", "webgl2"] {
            assert_eq!(v["gpu"][c]["params"]["UNMASKED_VENDOR_WEBGL"], VENDOR, "{c}");
            assert_eq!(v["gpu"][c]["params"]["UNMASKED_RENDERER_WEBGL"], RENDERER, "{c}");
        }
    }
}

#[test]
fn webgpu_strings_reach_every_adapter_and_the_rest_is_of_based_on() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let base = value(&edit::set_gpu(&text, "amd-rx-7600").unwrap());
        let mut c = on("amd-rx-7600");
        c["webgpu"] = json!({"vendor": "acme", "device": "0x1", "description": ""});
        let v = value(&custom(&text, &c));
        assert!(!v["gpu"]["webgpu"]["adapters"]["default"].is_null());
        for s in SLOTS {
            let (was, now) = (&base["gpu"]["webgpu"]["adapters"][s], &v["gpu"]["webgpu"]["adapters"][s]);
            assert_eq!(was.is_null(), now.is_null(), "{s}");
            if was.is_null() {
                continue;
            }
            assert_eq!(now["info"]["vendor"], "acme", "{s}");
            assert_eq!(now["info"]["device"], "0x1", "{s}");
            assert_eq!(now["info"]["description"], "", "{s}");
            assert_eq!(now["info"]["architecture"], was["info"]["architecture"], "{s}");
            assert_eq!(now["limits"], was["limits"], "{s}");
        }
    }
}

#[test]
fn based_on_gives_everything_but_the_strings() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let mut base = value(&edit::set_gpu(&text, "amd-rx-7600").unwrap());
        let mut v = value(&custom(&text, &on("amd-rx-7600")));
        assert_eq!(v["meta"]["gpu_custom"], json!({"based_on": "amd-rx-7600", "chosen": "given"}));
        assert_eq!(v["meta"]["generator"]["gpu_model"], "amd-rx-7600");
        for p in [&mut base, &mut v] {
            p["gpu"]["unmasked_vendor"] = Value::Null;
            p["gpu"]["unmasked_renderer"] = Value::Null;
            for c in ["webgl", "webgl2"] {
                p["gpu"][c]["params"]["UNMASKED_VENDOR_WEBGL"] = Value::Null;
                p["gpu"][c]["params"]["UNMASKED_RENDERER_WEBGL"] = Value::Null;
            }
        }
        assert_eq!(v["gpu"], base["gpu"]);
        assert_eq!(v["gpu_class"], base["gpu_class"]);
        assert_eq!(v["media"], base["media"]);
    }
}

/// Своя карта возвращает список типов каталога: убранный правкой тип больше не отвергнут, отвергнутый отдельно остаётся.
#[test]
fn a_media_type_that_comes_back_is_not_refused() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let all = load(&text).unwrap().media.media_source_types;
        for (key, raw, before, after) in [
            ("media.media_source_types", json!(all[1..]), &all[..1], &[][..]),
            ("media.media_source_refused", json!(["x/y"]), &["x/y".to_string()][..], &["x/y".to_string()][..]),
        ] {
            let text = edit::apply(&text, &[(key.to_string(), raw.to_string())]).unwrap();
            assert_eq!(load(&text).unwrap().media.media_source_refused, before, "{key}");
            let media = load(&custom(&text, &on("nvidia-rtx-4060"))).unwrap().media;
            assert_eq!(media.media_source_types, all, "{key}");
            assert_eq!(media.media_source_refused, after, "{key}");
        }
    }
}

#[test]
fn battery_and_the_machine_stay() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let was = value(&text);
        let v = value(&custom(&text, &on("nvidia-rtx-4060-laptop")));
        assert_eq!(v["features"], was["features"]);
        assert_eq!(v["navigator"], was["navigator"]);
        assert_eq!(v["screen"], was["screen"]);
    }
}

/// User-Agent, подсказки по нему и свой `navigator.platform` смену карты переживают.
#[test]
fn the_user_agent_and_its_hints_stay() {
    let edge = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7339.81 Safari/537.36 Edg/140.0.3485.54";
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        for ua in [edge, "curl/8.5.0"] {
            let pairs = [("navigator.platform".to_string(), "Linux x86_64".to_string())];
            let (text, _) = untra_profile::user_agent::edit(&text, &pairs, ua).unwrap();
            let was = value(&text);
            assert_eq!(was["net"]["user_agent"], ua);
            let list = edit::change_gpu(&text, "amd-rx-7600").unwrap();
            assert!(list.dropped.iter().all(|(k, _)| !k.starts_with("net") && !k.starts_with("navigator")), "{ua}: {:?}", list.dropped);
            for new in [list.text, custom(&text, &on("nvidia-rtx-4060"))] {
                let v = value(&new);
                assert_ne!(v["gpu"], was["gpu"], "{ua}");
                assert_eq!(v["net"], was["net"], "{ua}");
                assert_eq!(v["navigator"], was["navigator"], "{ua}");
            }
        }
    }
}

#[test]
fn full_and_short_files_agree() {
    for id in ["nvidia-rtx-4060", "nvidia-rtx-4060-laptop", "amd-rx-7600", "intel-uhd-770"] {
        let [full, short] = both(GpuChoice::Nvidia, MachineClass::Desktop).map(|t| value(&custom(&t, &on(id))));
        for section in ["gpu", "gpu_class", "media", "features", "navigator", "screen"] {
            assert_eq!(full[section], short[section], "{id}: {section}");
        }
        assert_eq!(full["meta"]["gpu_custom"], short["meta"]["gpu_custom"], "{id}");
    }
}

#[test]
fn format_errors_are_refused() {
    let [full, short] = both(GpuChoice::Nvidia, MachineClass::Desktop);
    let bad = [
        ("{", ""),
        ("[]", "object"),
        (r#"["a","b"]"#, "object"),
        (r#"{"unmasked_vendor":"NVIDIA"}"#, "unmasked_renderer"),
        (r#"{"unmasked_renderer":"NVIDIA"}"#, "unmasked_vendor"),
        (r#"{"unmasked_vendor":"","unmasked_renderer":"NVIDIA"}"#, "unmasked_vendor"),
        (r#"{"unmasked_vendor":"NVIDIA","unmasked_renderer":""}"#, "unmasked_renderer"),
        (r#"{"unmasked_vendor":"NVIDIA","unmasked_renderer":"x","params":{}}"#, "params"),
        (r#"{"unmasked_vendor":"NVIDIA","unmasked_renderer":"x","webgpu":{"limits":{}}}"#, "limits"),
        (r#"{"unmasked_vendor":"NVIDIA","unmasked_renderer":"x","webgpu":["a"]}"#, "webgpu"),
        (r#"{"unmasked_vendor":"NVIDIA","unmasked_renderer":"x","based_on":null}"#, "null"),
        (r#"{"unmasked_vendor":"NVIDIA","unmasked_vendor":"AMD","unmasked_renderer":"x"}"#, "repeated"),
    ];
    for text in [&full, &short] {
        for (raw, word) in bad {
            let e = refused(text, raw);
            assert!(e.contains(word), "{raw}: {e}");
        }
    }
}

#[test]
fn unknown_models_and_vendors_are_refused() {
    let [full, _] = both(GpuChoice::Nvidia, MachineClass::Desktop);
    let e = refused(&full, &on("nvidia-rtx-9999").to_string());
    assert!(e.contains("nvidia-rtx-9999"), "{e}");
    // Снимка этого поколения нет: значений не выдумываем.
    refused(&full, &on("intel-uhd-620").to_string());
    for (v, r) in [("Acme", "Acme Graphics 1"), (VENDOR, "ANGLE (AMD, AMD Radeon RX 7600, D3D11)")] {
        let e = refused(&full, &strings(v, r).to_string());
        assert!(e.contains("based_on"), "{e}");
    }
}

#[test]
fn nearest_model_is_of_the_same_vendor() {
    let amd = "Google Inc. (AMD)";
    assert_eq!(nearest(VENDOR, "ANGLE (NVIDIA, NVIDIA GeForce RTX 4060 Direct3D11 vs_5_0 ps_5_0, D3D11)"), "nvidia-rtx-4060");
    assert_eq!(nearest(VENDOR, "ANGLE (NVIDIA, Renamed Card (0x00002882) Direct3D11, D3D11)"), "nvidia-rtx-4060");
    assert_eq!(nearest("NVIDIA Corporation", "NVIDIA GeForce RTX 4070 SUPER/PCIe/SSE2"), "nvidia-rtx-4070-super");
    assert_eq!(nearest(amd, "ANGLE (AMD, AMD Radeon RX 7650 Direct3D11 vs_5_0 ps_5_0, D3D11)"), "amd-rx-7600");
    assert!(nearest(VENDOR, RENDERER).starts_with("nvidia-"));
}

#[test]
fn second_custom_and_a_catalog_card_replace_the_first() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let mut first = on("amd-rx-7600");
        first["webgpu"] = json!({"vendor": "acme"});
        let first = custom(&text, &first);
        assert_eq!(value(&custom(&first, &on("nvidia-rtx-4060"))), value(&custom(&text, &on("nvidia-rtx-4060"))));
        let back = value(&edit::set_gpu(&first, "amd-rx-7600").unwrap());
        let clean = value(&edit::set_gpu(&text, "amd-rx-7600").unwrap());
        assert_eq!(back["gpu"], clean["gpu"]);
        assert!(back["meta"].get("gpu_custom").is_none_or(Value::is_null));
    }
}

#[test]
fn the_mark_is_not_edited_by_hand() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let text = custom(&text, &on("nvidia-rtx-4060"));
        for key in ["meta.gpu_custom", "meta.gpu_custom.based_on", "meta.gpu_custom.chosen"] {
            assert!(edit::apply(&text, &[(key.into(), "given".into())]).is_err(), "{key}");
        }
        // Правка поля после карты главнее её.
        let text = edit::apply(&text, &[("gpu.unmasked_renderer".into(), "Mine".into())]).unwrap();
        assert_eq!(value(&text)["gpu"]["webgl"]["params"]["UNMASKED_RENDERER_WEBGL"], "Mine");
        assert_eq!(value(&text)["meta"]["gpu_custom"]["based_on"], "nvidia-rtx-4060");
    }
}

#[test]
fn swiftshader_keeps_its_class() {
    let mut v = value(&both(GpuChoice::Nvidia, MachineClass::Desktop)[0]);
    v["gpu"]["unmasked_renderer"] = json!("ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)");
    v.as_object_mut().unwrap().remove("gpu_class");
    let text = custom(&v.to_string(), &on("nvidia-rtx-4060"));
    assert_eq!(value(&text)["gpu_class"], json!({"name": "swiftshader", "backend": "cpu"}));
    let card = value(&edit::set_gpu(&text, "nvidia-rtx-4060").unwrap());
    assert_eq!(card["gpu_class"]["name"], "nvidia-graphite");
}

#[test]
fn lint_names_strings_of_another_vendor() {
    let rules = |text: &str| lint(&load(text).unwrap()).into_iter().map(|v| v.rule.to_string()).collect::<Vec<_>>();
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        let same = rules(&custom(&text, &on("nvidia-rtx-4060")));
        assert!(!same.iter().any(|r| r.starts_with("gpu-")), "{same:?}");
        assert!(rules(&custom(&text, &on("amd-rx-7600"))).iter().any(|r| r == "gpu-custom"));
    }
}

/// Снимок SwiftShader под именем другого устройства: признак — строка или тройка пределов, в любом из контекстов.
#[test]
fn lint_wants_a_class_for_a_swiftshader_snapshot() {
    let named = |v: &Value| lint(&load(&v.to_string()).unwrap()).iter().any(|x| x.rule == "gpu-class");
    let mut base = value(&both(GpuChoice::Nvidia, MachineClass::Desktop)[0]);
    base.as_object_mut().unwrap().remove("gpu_class");
    assert!(!named(&base));
    let signs = [
        json!({"UNMASKED_RENDERER_WEBGL": "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)"}),
        json!({"MAX_TEXTURE_SIZE": 8192, "ALIASED_POINT_SIZE_RANGE": [1, 1023], "MAX_VARYING_VECTORS": 31}),
    ];
    for c in ["webgl", "webgl2"] {
        for sign in &signs {
            let mut v = base.clone();
            for (k, x) in sign.as_object().unwrap() {
                v["gpu"][c]["params"][k] = x.clone();
            }
            assert!(named(&v), "{c}: {sign}");
            v["gpu_class"] = json!({"name": "swiftshader", "backend": "cpu"});
            assert!(!named(&v), "{c}: {sign}");
        }
    }
}

/// Без любой из этих строк движок контекст не создаёт.
#[test]
fn both_contexts_have_the_strings_the_engine_needs() {
    for text in both(GpuChoice::Nvidia, MachineClass::Desktop) {
        for m in untra_profile::catalog::gpu_models() {
            let v = match edit::change_gpu_custom(&text, &on(&m.id).to_string()) {
                Ok(c) => value(&c.text),
                // Отказ — только поколениям Intel без снимка.
                Err(e) => {
                    assert!(m.vendor == GpuVendor::Intel && e.contains("no captured snapshot"), "{}: {e}", m.id);
                    continue;
                }
            };
            for c in ["webgl", "webgl2"] {
                for k in ["VENDOR", "RENDERER", "VERSION", "SHADING_LANGUAGE_VERSION"] {
                    assert!(v["gpu"][c]["params"][k].is_string(), "{}: {c} {k}", m.id);
                }
            }
        }
    }
}

#[test]
fn a_profile_without_custom_has_no_mark() {
    for text in both(GpuChoice::Amd, MachineClass::Laptop) {
        assert!(!text.contains("gpu_custom"));
        let edited = edit::apply(&text, &[("navigator.device_memory".into(), "8".into())]).unwrap();
        assert!(!edited.contains("gpu_custom") && !edited.contains("swiftshader"));
        // Раскрытый файл записывается теми же байтами.
        let full = to_text(&load(&text).unwrap()).unwrap();
        assert_eq!(to_text(&load(&full).unwrap()).unwrap(), full);
    }
}
