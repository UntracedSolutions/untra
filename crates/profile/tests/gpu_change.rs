#![forbid(unsafe_code)]
//! `gpu=<id>`: любая модель каталога вместо любой карты профиля. Полный и короткий файл дают одно и то же.

use serde_json::{Value, json};
use untra_profile::catalog::{self, GpuVendor};
use untra_profile::r#gen::{GpuChoice, Opts, generate, to_text};
use untra_profile::short::ShortFile;
use untra_profile::types::MachineClass;
use untra_profile::{Profile, edit, lint, load};

const NOGPU: &str = include_str!("../examples/windows-x64-chrome157-nogpu.json");

fn opts(seed: u64, gpu: GpuChoice, class: MachineClass) -> Opts {
    Opts { seed, gpu, lang: None, tz: None, screen: None, class: Some(class) }
}

/// Профиль генератора полным и коротким файлом.
fn both(o: &Opts) -> [String; 2] {
    let p = generate(o).unwrap();
    [to_text(&p).unwrap(), ShortFile::of(&p).unwrap().to_text().unwrap()]
}

fn set(text: &str, pairs: &[(&str, &str)]) -> String {
    let pairs: Vec<_> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    edit::apply(text, &pairs).unwrap()
}

fn gpu(text: &str, id: &str) -> String {
    edit::set_gpu(text, id).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn vendor_of(p: &Profile) -> GpuVendor {
    catalog::model_by_renderer(p.gpu.unmasked_renderer.as_deref().unwrap()).unwrap().vendor
}

fn edits(short: &str) -> Value {
    serde_json::from_str::<Value>(short).unwrap()["edits"].clone()
}

/// Карта целиком, как у профиля, который генератор создал сразу с этим вендором.
fn assert_whole_card(p: &Profile) {
    let choice = match vendor_of(p) {
        GpuVendor::Nvidia => GpuChoice::Nvidia,
        GpuVendor::Amd => GpuChoice::Amd,
        GpuVendor::Intel => GpuChoice::Intel,
    };
    let born = generate(&opts(1, choice, MachineClass::Laptop)).unwrap();
    let born = load(&gpu(&to_text(&born).unwrap(), &catalog::model_by_renderer(p.gpu.unmasked_renderer.as_deref().unwrap()).unwrap().id)).unwrap();
    assert_eq!(p.gpu, born.gpu);
    assert_eq!(p.gpu_class, born.gpu_class);
    assert_eq!((&p.media.codecs, &p.media.media_source_types), (&born.media.codecs, &born.media.media_source_types));
}

/// NVIDIA → AMD → Intel → прежняя карта: на каждом шаге вся карта нового вендора, в конце — исходный профиль.
#[test]
fn a_card_of_another_vendor_replaces_the_whole_card_and_back_restores_the_profile() {
    for class in [MachineClass::Desktop, MachineClass::Laptop] {
        for seed in 1..=6 {
            let start = generate(&opts(seed, GpuChoice::Nvidia, class)).unwrap();
            let own = start.meta.generator.clone().unwrap().gpu_model;
            let mut files = both(&opts(seed, GpuChoice::Nvidia, class));
            for id in ["amd-rx-6600", "intel-iris-xe-tgl", &own] {
                files = files.map(|t| gpu(&t, id));
                let [full, short] = files.each_ref().map(|t| load(t).unwrap());
                assert_eq!(full.hash(), short.hash(), "{seed} {id}");
                assert_whole_card(&full);
                assert_eq!(full.meta.generator.as_ref().unwrap().gpu_model, id);
                assert!(full.gpu_class.is_some());
                assert!(!lint(&full).iter().any(|v| v.rule == "gpu-snapshot" || v.rule == "webgl-snapshot"), "{:?}", lint(&full));
            }
            assert_eq!(load(&files[0]).unwrap(), start, "{seed} {class:?}");
            assert_eq!(edits(&files[1]), json!({ "gpu": own }));
        }
    }
}

/// Карты нет вовсе, она не из каталога или раздела `gpu_class` в профиле не было.
#[test]
fn the_old_card_need_not_be_from_the_catalog() {
    let p = load(&gpu(NOGPU, "amd-rx-6600")).unwrap();
    assert_whole_card(&p);
    assert_eq!(p.screen, load(NOGPU).unwrap().screen);

    let odd = "ANGLE (Matrox, Matrox G200)";
    for text in both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop)) {
        let text = set(&text, &[("gpu.unmasked_renderer", odd), ("gpu.webgl.params.UNMASKED_RENDERER_WEBGL", odd)]);
        for id in ["nvidia-rtx-3060", "amd-rx-6600"] {
            assert_whole_card(&load(&gpu(&text, id)).unwrap());
        }
    }

    let mut old: Value = serde_json::from_str(&both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop))[0]).unwrap();
    old.as_object_mut().unwrap().remove("gpu_class");
    for id in ["nvidia-rtx-3060", "amd-rx-6600"] {
        assert!(load(&gpu(&old.to_string(), id)).unwrap().gpu_class.is_some(), "{id}");
    }
}

/// Рендерер чужого вендора вписан рукой: снимок в профиле прежний, и по одной строке он не считается своим.
#[test]
fn a_renderer_written_by_hand_does_not_make_the_snapshot_native() {
    let amd = catalog::gpu_models().iter().find(|m| m.id == "amd-rx-6600").unwrap().unmasked_renderer().unwrap();
    let files = both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop));
    let [full, short] = files.map(|t| load(&gpu(&set(&t, &[("gpu.unmasked_renderer", &amd)]), "amd-rx-7800-xt")).unwrap());
    assert_whole_card(&full);
    assert_eq!(full.hash(), short.hash());
}

/// Файл без записи генератора, обе строки карты вписаны рукой: снимок узнаётся по адаптеру WebGPU, а не по ним.
#[test]
fn both_strings_written_by_hand_do_not_make_the_snapshot_native() {
    let model = catalog::gpu_models().iter().find(|m| m.id == "amd-rx-6600").unwrap();
    let amd = generate(&opts(1, GpuChoice::Amd, MachineClass::Desktop)).unwrap().gpu.unmasked_vendor.unwrap();
    let mut full: Value = serde_json::from_str(&both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop))[0]).unwrap();
    full["meta"].as_object_mut().unwrap().remove("generator");
    let edited = set(&full.to_string(), &[("gpu.unmasked_vendor", &amd), ("gpu.unmasked_renderer", &model.unmasked_renderer().unwrap())]);
    assert_whole_card(&load(&gpu(&edited, "amd-rx-7800-xt")).unwrap());
}

/// Правки карты уступают модели, правки остальных разделов остаются.
#[test]
fn edits_of_the_card_give_way_and_the_others_stay() {
    let own = [
        ("locale.languages", "de-DE,de"),
        ("navigator.hardware_concurrency", "12"),
        ("navigator.device_memory", "16"),
        ("media.devices.video_inputs", "2"),
        ("gpu.webgl2.params.MAX_SAMPLES", "2"),
        ("gpu.unmasked_vendor", "Me"),
    ];
    let files = both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop)).map(|t| gpu(&set(&t, &own), "amd-rx-6600"));
    let [full, short] = files.each_ref().map(|t| load(t).unwrap());
    assert_eq!(full.hash(), short.hash());
    assert_whole_card(&full);
    assert_eq!((full.navigator.hardware_concurrency, full.navigator.device_memory), (12, 16.0));
    assert_eq!((full.locale.languages.join(","), full.media.devices.video_inputs), ("de-DE,de".to_string(), 2));
    let e = edits(&files[1]);
    assert!(e.as_object().unwrap().keys().all(|k| !k.starts_with("gpu.")), "{e}");

    // Правка раздела `media` целиком: устройства остаются, кодеки — новой карты.
    let mut media = serde_json::to_value(load(NOGPU).unwrap().media).unwrap();
    media["codecs"].as_array_mut().unwrap().truncate(1);
    media["devices"]["video_inputs"] = json!(3);
    let files = both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop)).map(|t| gpu(&set(&t, &[("media", &media.to_string())]), "amd-rx-6600"));
    let [full, short] = files.map(|t| load(&t).unwrap());
    assert_eq!(full.hash(), short.hash());
    assert_whole_card(&full);
    assert_eq!(serde_json::to_value(&full.media.devices).unwrap(), media["devices"]);
}

/// Тип, убранный правкой, возвращается с новой картой — и из отвергнутых уходит; отвергнутый отдельно остаётся.
#[test]
fn a_media_type_of_the_new_card_is_not_refused() {
    const TYPES: &str = "media.media_source_types";
    const REFUSED: &str = "media.media_source_refused";
    let files = both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop));
    let all = load(&files[0]).unwrap().media.media_source_types;
    let less = json!(all[1..]).to_string();
    for (pairs, before, after) in [
        (&[(TYPES, less.as_str())][..], &all[..1], &[][..]),
        (&[(REFUSED, "[\"x/y\"]")][..], &["x/y".to_string()][..], &["x/y".to_string()][..]),
    ] {
        let hashes = files.each_ref().map(|t| {
            let t = set(t, pairs);
            assert_eq!(load(&t).unwrap().media.media_source_refused, before);
            let p = load(&gpu(&t, "amd-rx-6600")).unwrap();
            assert_whole_card(&p);
            assert!(p.media.media_source_types.contains(&all[0]));
            assert_eq!(p.media.media_source_refused, after);
            p.hash()
        });
        assert_eq!(hashes[0], hashes[1]);
    }
}

/// Файл старого каталога: карта другого вендора — по новейшему, возврат к своему — прежний профиль.
#[test]
fn a_file_of_an_old_catalog_takes_the_card_of_the_newest_one() {
    for version in 1..=5 {
        for (from, to) in [(GpuChoice::Nvidia, "amd-rx-6600"), (GpuChoice::Nvidia, "intel-iris-xe-tgl"), (GpuChoice::Amd, "nvidia-rtx-3060")] {
            let p = generate(&opts(3, from, MachineClass::Desktop)).unwrap();
            let file = ShortFile { catalog: version, ..ShortFile::of(&p).unwrap() };
            let own = file.gpu.clone();
            let text = file.to_text().unwrap();
            let there = gpu(&text, to);
            assert_whole_card(&load(&there).unwrap());
            assert_eq!(load(&gpu(&there, &own)).unwrap(), load(&text).unwrap(), "{version} {to}");
        }
    }
}

/// Батарея следует классу машины; записанная пользователем и у карты без известного класса — остаётся.
#[test]
fn battery_follows_the_class_but_not_over_an_edit() {
    let own = r#"{"charging":true,"level":0.5,"charging_time":null,"discharging_time":null}"#;
    let files = both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop));
    let to = |text: &str, id: &str| load(&gpu(text, id)).unwrap().features.battery;
    for text in &files {
        assert!(to(text, "nvidia-rtx-4060-laptop").is_none());
        assert!(to(text, "intel-iris-xe-tgl").is_none());
        let edited = set(text, &[("features.battery", own)]);
        assert_eq!(to(&edited, "intel-iris-xe-tgl").unwrap().level, 0.5);
    }
    let nogpu = load(NOGPU).unwrap().features.battery;
    assert_eq!(to(NOGPU, "intel-iris-xe-tgl"), nogpu);
}

/// Поколения Intel без снимка — отказ и из профиля другого вендора; файл Linux карту принимает.
#[test]
fn cards_without_a_snapshot_are_refused() {
    for text in both(&opts(1, GpuChoice::Amd, MachineClass::Desktop)) {
        for id in ["intel-uhd-620", "intel-arc-a770"] {
            let e = edit::set_gpu(&text, id).unwrap_err();
            assert!(e.contains(id) && e.contains("Gen12 LP") && e.contains("no captured snapshot"), "{e}");
        }
    }
    let linux = include_str!("../examples/linux-x64-cft157-ref.json");
    assert_whole_card(&load(&gpu(linux, "amd-rx-6600")).unwrap());
}

const UNMASKED: [(&str, &str); 2] = [("gpu.unmasked_vendor", "UNMASKED_VENDOR_WEBGL"), ("gpu.unmasked_renderer", "UNMASKED_RENDERER_WEBGL")];

fn value(text: &str, key: &str) -> Value {
    edit::get(text, key).unwrap().unwrap()
}

/// `UNMASKED_*` страница берёт из `gpu.unmasked_*`: каким бы именем поле ни записали, значение одно во всех копиях.
#[test]
fn unmasked_strings_are_one_value_under_every_name() {
    for text in both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop)) {
        for (field, param) in UNMASKED {
            let copies = ["webgl", "webgl2"].map(|c| format!("gpu.{c}.params.{param}"));
            for key in [field, &copies[0], &copies[1]] {
                let new = set(&text, &[(key, "Any \"card\"")]);
                let p = serde_json::to_value(load(&new).unwrap()).unwrap();
                assert_eq!(value(&new, field), "Any \"card\"", "{key}");
                for c in ["webgl", "webgl2"] {
                    assert_eq!(p["gpu"][c]["params"][param], "Any \"card\"", "{key} {c}");
                }
            }
        }
        // Копии, которой в профиле нет, запись не создаёт.
        let mut v = serde_json::to_value(load(&text).unwrap()).unwrap();
        v["gpu"]["webgl2"] = Value::Null;
        let new = load(&set(&v.to_string(), &[("gpu.webgl2.params.UNMASKED_VENDOR_WEBGL", "Me")])).unwrap();
        assert_eq!((new.gpu.unmasked_vendor.as_deref(), new.gpu.webgl2), (Some("Me"), None));
    }
}

/// Верхние поля страница не видит: `set` отказывает по имени и называет действующие поля обоих контекстов.
#[test]
fn copies_that_no_site_sees_are_refused_with_the_effective_names() {
    for text in both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop)) {
        for (key, field) in [
            ("version", "params.VERSION"),
            ("vendor", "params.VENDOR"),
            ("renderer", "params.RENDERER"),
            ("shading_language_version", "params.SHADING_LANGUAGE_VERSION"),
            ("extensions", "extensions"),
            ("shader_precisions", "shader_precisions"),
            ("shader_precisions.vertex.high_float", "shader_precisions"),
        ] {
            let key = format!("gpu.{key}");
            let same = value(&text, &key).to_string();
            for raw in ["x", &same] {
                let e = edit::apply(&text, &[(key.clone(), raw.to_string())]).expect_err(&key).to_string();
                assert!(["webgl", "webgl2"].iter().all(|c| e.contains(&format!("gpu.{c}.{field}"))), "{key}: {e}");
            }
        }
    }
}

/// Файл, правленный руками, загружается; расхождение копий — одна строка `lint` со всеми именами.
#[test]
fn copies_that_differ_load_and_are_named_by_lint() {
    let text = &both(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop))[0];
    let lines = |v: &Value| -> Vec<String> {
        let p = load(&v.to_string()).unwrap();
        lint(&p).into_iter().filter(|v| v.rule == "webgl-snapshot").map(|v| v.message).collect()
    };
    let mut v: Value = serde_json::from_str(text).unwrap();
    assert_eq!(lines(&v), [""; 0]);
    v["gpu"]["version"] = "WebGL 1.0 (Any)".into();
    v["gpu"]["extensions"] = json!(["ANY"]);
    v["gpu"]["webgl2"]["params"]["UNMASKED_VENDOR_WEBGL"] = "Any".into();
    let got = lines(&v);
    assert_eq!(got.len(), 1);
    for name in ["gpu.version", "gpu.webgl.params.VERSION", "gpu.extensions", "gpu.webgl.extensions", "gpu.webgl2.params.UNMASKED_VENDOR_WEBGL", "gpu.unmasked_vendor"] {
        assert!(got[0].contains(name), "{name}: {got:?}");
    }
}

/// Списки `SAMPLES` сняты только у NVIDIA: смена модели ставит их вместе с картой и убирает вместе с ней — в полном
/// файле и в коротком.
#[test]
fn sample_lists_come_and_go_with_the_card() {
    let lists = |text: &str| load(text).unwrap().gpu.webgl2.unwrap().internalformat_samples;
    let capture = load(include_str!("../examples/windows-x64-cft157-ref.json")).unwrap();
    let want = capture.gpu.webgl2.unwrap().internalformat_samples;
    assert_eq!(want.as_ref().map(|l| l.len()), Some(46));
    for start in [GpuChoice::Nvidia, GpuChoice::Amd, GpuChoice::Intel] {
        let nvidia = matches!(start, GpuChoice::Nvidia);
        for text in both(&opts(1, start, MachineClass::Desktop)) {
            assert_eq!(lists(&text), want.clone().filter(|_| nvidia));
            let mut text = text;
            for id in ["nvidia-rtx-5070", "nvidia-rtx-3060", "amd-rx-6600", "nvidia-rtx-5070", "intel-iris-xe-tgl"] {
                text = gpu(&text, id);
                assert_eq!(lists(&text), want.clone().filter(|_| id.starts_with("nvidia")), "{id}");
            }
        }
    }
    let nogpu = gpu(NOGPU, "nvidia-rtx-5070");
    assert_eq!(lists(&nogpu), want);
    assert_eq!(lists(&gpu(&nogpu, "amd-rx-6600")), None);

    // Файл каталога 5 списков не имеет; карта другого вендора приходит из новейшего, возврат к своей их убирает.
    let file = ShortFile::of(&generate(&opts(1, GpuChoice::Nvidia, MachineClass::Desktop)).unwrap()).unwrap();
    let own = file.gpu.clone();
    let mut cut = load(&file.to_text().unwrap()).unwrap();
    let old = ShortFile { catalog: 5, ..file }.to_text().unwrap();
    assert_eq!(lists(&old), None);
    // Полный вид файла каталога 5 — тот же профиль без списков и без пометки `gpu.webgl2`: версии каталога в нём нет,
    // поэтому пропажа списков неотличима от прежнего профиля и замечания не даёт.
    assert_ne!(own, "nvidia-rtx-5070");
    let unverified = &mut cut.meta.generator.as_mut().unwrap().unverified;
    assert!(unverified.iter().any(|f| f == "gpu.webgl2"));
    unverified.retain(|f| f != "gpu.webgl2");
    cut.gpu.webgl2.as_mut().unwrap().internalformat_samples = None;
    assert_eq!(cut, load(&old).unwrap());
    assert!(!lint(&cut).iter().any(|v| v.rule == "gpu-snapshot" || v.rule == "webgl-samples"), "{:?}", lint(&cut));
    let amd = gpu(&old, "amd-rx-6600");
    assert_eq!(lists(&amd), None);
    assert_eq!(lists(&gpu(&amd, &own)), None);
    let file = ShortFile::of(&generate(&opts(1, GpuChoice::Amd, MachineClass::Desktop)).unwrap()).unwrap();
    let old = ShortFile { catalog: 5, ..file }.to_text().unwrap();
    assert_eq!(lists(&old), None);
    let nvidia = gpu(&old, "nvidia-rtx-5070");
    assert_eq!(lists(&nvidia), want);
    assert_eq!(lists(&gpu(&nvidia, "amd-rx-6600")), None);
}
