//! Генератор профиля (`gen::generate`) и каталог (`catalog/`).

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use untra_profile::catalog::{self, GpuVendor};
use untra_profile::r#gen::{GpuChoice, Opts, generate, set_gpu, to_text};
use untra_profile::types::MachineClass;
use untra_profile::{Report, validate};

const BASE: &str = include_str!("../examples/windows-x64-chrome157.json");

fn opts(seed: u64, gpu: GpuChoice) -> Opts {
    Opts {
        seed,
        gpu,
        lang: None,
        tz: None,
        screen: None,
        class: None,
    }
}

fn text(o: &Opts) -> String {
    let p = generate(o).unwrap_or_else(|e| panic!("зерно {}: {e}", o.seed));
    to_text(&p).unwrap()
}

/// Вендоры, которые генератор берёт: со снятым снимком WebGL/WebGPU/медиа.
fn with_snapshot() -> Vec<&'static catalog::Vendor> {
    catalog::vendors()
        .iter()
        .filter(|v| v.snapshot.is_some())
        .collect()
}

fn has_rule(r: &Report, rule: &str) -> bool {
    r.violations.iter().any(|x| x.rule == rule)
}

fn model_of(p: &untra_profile::Profile) -> &'static catalog::GpuModel {
    catalog::model_by_renderer(p.gpu.unmasked_renderer.as_deref().unwrap()).unwrap()
}

#[test]
fn thousand_seeds_any_pass_check() {
    let mut ok = 0;
    for seed in 0..1000 {
        let t = text(&opts(seed, GpuChoice::Any));
        let r = validate(&t, None);
        assert!(r.violations.is_empty(), "зерно {seed}: {:?}", r.violations);
        ok += 1;
    }
    assert_eq!(ok, 1000);
}

#[test]
fn same_seed_same_bytes() {
    for seed in [0, 1, 42, 0xdead_beef, u64::MAX] {
        for gpu in [GpuChoice::Any, GpuChoice::Nvidia] {
            let mut o = opts(seed, gpu);
            o.lang = Some(vec!["de-DE".into(), "en-US".into()]);
            o.tz = Some("Europe/Berlin".into());
            assert_eq!(text(&o), text(&o), "зерно {seed}, {gpu:?}");
        }
    }
    let a = generate(&opts(7, GpuChoice::Any)).unwrap();
    assert_eq!(a.meta.generator.as_ref().unwrap().seed, 7);
    assert_eq!(
        a.meta.id,
        "windows-x64-chrome-157.0.8103.79-gen-0000000000000007"
    );
    let distinct: std::collections::BTreeSet<String> = (0..50)
        .map(|s| generate(&opts(s, GpuChoice::Any)).unwrap().hash())
        .collect();
    assert!(distinct.len() > 40, "{}", distinct.len());
}

#[test]
fn vendor_shares_follow_catalog_weights() {
    // `Any` выбирает по весам среди вендоров со снимком; без снимка — ни разу.
    let ok = with_snapshot();
    let total: u32 = ok.iter().map(|v| v.weight).sum();
    let mut seen: BTreeMap<GpuVendor, u32> = BTreeMap::new();
    for seed in 0..1000 {
        let p = generate(&opts(seed, GpuChoice::Any)).unwrap();
        *seen.entry(model_of(&p).vendor).or_default() += 1;
    }
    for v in catalog::vendors() {
        let got = f64::from(seen.get(&v.vendor).copied().unwrap_or(0)) / 10.0;
        let want = if v.snapshot.is_some() {
            f64::from(v.weight) * 100.0 / f64::from(total)
        } else {
            0.0
        };
        println!(
            "{:?}: {got:.1} % (вес {want:.1} %, в каталоге {})",
            v.vendor, v.weight
        );
        assert!(
            (got - want).abs() <= 3.0,
            "{:?}: {got} % против {want} %",
            v.vendor
        );
    }
}

/// `--gpu intel`: снимок выводится из снимка AMD (`derive: intel-from-amd`) и только для Gen12 LP.
#[test]
fn intel_gen12lp_is_derived_from_amd_snapshot() {
    let v = catalog::vendor(GpuVendor::Intel).unwrap();
    assert_eq!(v.derive.as_deref(), Some("intel-from-amd"));
    let lp: Vec<&str> = catalog::gpu_models()
        .iter()
        .filter(|m| m.vendor == GpuVendor::Intel)
        .filter(|m| m.webgpu_architecture.as_deref() == Some("gen-12lp"))
        .map(|m| m.id.as_str())
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for seed in 1..=40 {
        let p = generate(&opts(seed, GpuChoice::Intel)).unwrap();
        let g = p.meta.generator.as_ref().unwrap();
        assert!(lp.contains(&g.gpu_model.as_str()), "{}", g.gpu_model);
        seen.insert(g.gpu_model.clone());
        let m = catalog::gpu_models()
            .iter()
            .find(|m| m.id == g.gpu_model)
            .unwrap();
        assert_eq!(p.gpu.unmasked_renderer, m.unmasked_renderer());
        assert_eq!(p.gpu.unmasked_vendor.as_deref(), Some("Google Inc. (Intel)"));
        for u in [
            "gpu.webgl2.params.MAX_SAMPLES",
            "gpu.webgpu.adapters.info.subgroup_max_size",
        ] {
            assert!(g.unverified.iter().any(|x| x == u), "{u}");
        }
        let w = p.gpu.webgpu.as_ref().unwrap();
        for ad in [
            &w.adapters.default,
            &w.adapters.low_power,
            &w.adapters.high_performance,
            &w.adapters.compatibility,
        ]
        .into_iter()
        .flatten()
        {
            assert_eq!(ad.info.vendor, "intel");
            assert_eq!(ad.info.architecture, "gen-12lp");
            assert_eq!((ad.info.subgroup_min_size, ad.info.subgroup_max_size), (8, 32));
            assert!(ad.info.device.is_empty() && ad.info.description.is_empty());
        }
        // 4096, как в снимке AMD (NVIDIA дала бы 4095)
        assert_eq!(
            p.gpu.webgl2.as_ref().unwrap().params["MAX_VERTEX_UNIFORM_VECTORS"],
            4096
        );
        assert_eq!(
            p.gpu.webgl.as_ref().unwrap().params["MAX_VERTEX_UNIFORM_VECTORS"],
            4096
        );
    }
    assert!(seen.len() > 1, "{seen:?}");
}

#[test]
fn intel_iris_xe_renderer_string() {
    let mut p = untra_profile::load(BASE).unwrap();
    // строка — из каталога; у основы NVIDIA вместе с моделью меняется вендор и снимок
    let m = catalog::gpu_models()
        .iter()
        .find(|m| m.id == "intel-iris-xe-tgl")
        .unwrap();
    assert_eq!(
        m.unmasked_renderer().unwrap(),
        "ANGLE (Intel, Intel(R) Iris(R) Xe Graphics (0x00009A49) Direct3D11 vs_5_0 ps_5_0, D3D11)"
    );
    set_gpu(&mut p, &m.id).unwrap();
    assert_eq!(p.gpu.unmasked_renderer, m.unmasked_renderer());
    assert_eq!(p.gpu.unmasked_vendor.as_deref(), Some("Google Inc. (Intel)"));
    // сгенерированный Intel-профиль: смена внутри вендора работает, другое поколение — отказ
    let mut g = generate(&opts(3, GpuChoice::Intel)).unwrap();
    let other = catalog::gpu_models()
        .iter()
        .find(|m| m.id == "intel-uhd-730")
        .unwrap();
    set_gpu(&mut g, &other.id).unwrap();
    assert_eq!(g.gpu.unmasked_renderer, other.unmasked_renderer());
    let e = set_gpu(&mut g, "intel-uhd-620").unwrap_err();
    assert!(e.contains("Gen12 LP") && e.contains("intel-uhd-620"), "{e}");
}

/// Gen9, Arc, Xe LPG и прочие Intel вне Gen12 LP — ясный отказ, чужой снимок не подставляется.
#[test]
fn intel_other_generations_are_refused() {
    let mut g = generate(&opts(5, GpuChoice::Intel)).unwrap();
    for id in [
        "intel-uhd-620",
        "intel-uhd-630-cfl",
        "intel-arc-a770",
        "intel-arc-b580",
        "intel-arc-mtl",
    ] {
        let e = set_gpu(&mut g, id).unwrap_err();
        assert!(
            e.contains(id) && e.contains("Gen12 LP"),
            "{id}: {e}"
        );
    }
}

/// `--gpu amd`: WebGL, WebGL2, WebGPU и медиа — из снимка `gpu/amd-graphite/values.json`, а не основы.
#[test]
fn amd_profile_matches_its_snapshot() {
    let snap: Value = serde_json::from_str(
        &std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../reference/windows-x64/chrome-157.0.8103.78/gpu/amd-graphite/values.json",
        ))
        .unwrap(),
    )
    .unwrap();
    let ctx_keys = |v: &Value| -> Vec<String> {
        v.as_object().unwrap().keys().cloned().collect()
    };
    for seed in [0, 1, 7, 42, 99, 0x5EED_0157] {
        let p = generate(&opts(seed, GpuChoice::Amd)).unwrap_or_else(|e| panic!("зерно {seed}: {e}"));
        let t = to_text(&p).unwrap();
        assert!(validate(&t, None).violations.is_empty(), "зерно {seed}");
        let v: Value = serde_json::from_str(&t).unwrap();
        let model = catalog::gpu_models()
            .iter()
            .find(|m| Some(&m.id) == p.meta.generator.as_ref().map(|g| &g.gpu_model))
            .unwrap();
        assert_eq!(model.vendor, GpuVendor::Amd);
        // расширения и параметры WebGL — снимка (кроме строк UNMASKED_*, они модели)
        for (ctx, key) in [("webgl", "webgl"), ("webgl2", "webgl2")] {
            assert_eq!(
                v["gpu"][ctx]["extensions"], snap[key]["extensions"],
                "зерно {seed}: {ctx}.extensions"
            );
            let want = snap[key]["params"].as_object().unwrap();
            let got = v["gpu"][ctx]["params"].as_object().unwrap();
            assert_eq!(ctx_keys(&v["gpu"][ctx]["params"]), ctx_keys(&snap[key]["params"]));
            for (k, w) in want {
                if k.starts_with("UNMASKED_") {
                    continue;
                }
                assert_eq!(&got[k], w, "зерно {seed}: {ctx}.{k}");
            }
        }
        assert_eq!(v["gpu"]["params"]["max_vertex_uniform_vectors"], snap["webgl"]["params"]["MAX_VERTEX_UNIFORM_VECTORS"], "зерно {seed}");
        // WebGPU: пределы и признаки — снимка (vendor amd, subgroup 64), архитектура — модели
        for ad in ["default", "low_power", "high_performance"] {
            let info = &v["gpu"]["webgpu"]["adapters"][ad]["info"];
            assert_eq!(info["vendor"], "amd", "зерно {seed}: {ad}");
            assert_eq!(info["subgroup_max_size"], 64, "зерно {seed}: {ad}");
            assert_eq!(
                info["architecture"].as_str(),
                model.webgpu_architecture.as_deref()
            );
        }
        // медиа — снимка
        let kinds = snap["mediaSupport"]["canPlayType"].as_object().unwrap();
        assert_eq!(v["media"]["codecs"].as_array().unwrap().len(), kinds.len());
        assert_eq!(v["gpu_class"]["name"], "amd-graphite");
        let un = &v["meta"]["generator"]["unverified"];
        // снимок один (iGPU 0x13C0): у остальных моделей WebGL/WebGL2/медиа — не измерены
        let measured = model.pci_device == "13c0";
        for f in ["gpu.webgl", "gpu.webgl2", "media"] {
            assert_eq!(
                un.as_array().unwrap().iter().any(|x| x == f),
                !measured,
                "зерно {seed}: {f}"
            );
        }
    }
}

#[test]
fn fixed_seeds_give_reference_file_hashes() {
    // Эталонные SHA-256 файла (`to_text`) для зёрен × NVIDIA: побайтность между сборками и платформами.
    // Меняются только с каталогом, основой или генератором — тогда переснять и объяснить в коммите.
    let want = [
        (
            1,
            "47772ab4d0abae82faa8048ac9bbfa53e09ca8bd0929710e92d89003123944c3",
        ),
        (
            42,
            "7f62969b3a945ceaef1cc242cdbecd5eb85922e9630a83c6f0afb5e2b868f722",
        ),
        (
            0x5EED_0157,
            "7db35c9c8b081018f0284b0d635830de7d4a3b76572b1d51c8721f7cda370c81",
        ),
    ];
    let got: Vec<(u64, String)> = want
        .iter()
        .map(|&(seed, _)| {
            let t = text(&opts(seed, GpuChoice::Nvidia));
            let h = Sha256::digest(t.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            println!("зерно {seed}: {h}");
            (seed, h)
        })
        .collect();
    for ((seed, w), (_, g)) in want.iter().zip(&got) {
        assert_eq!(g, w, "зерно {seed}");
    }
}

#[test]
fn options_are_applied() {
    let mut o = opts(3, GpuChoice::Nvidia);
    o.lang = Some(vec!["fr-FR".into(), "fr".into(), "en".into()]);
    o.tz = Some("Europe/Paris".into());
    o.screen = Some((2560, 1440));
    let p = generate(&o).unwrap();
    assert_eq!(p.locale.languages, ["fr-FR", "fr", "en"]);
    assert_eq!(p.locale.ui, "fr");
    assert_eq!(
        p.net.accept_language,
        untra_profile::derive::accept_language(&p.locale.languages)
    );
    assert_eq!(p.locale.timezone, "Europe/Paris");
    let s = &p.screen;
    assert_eq!(
        (
            (f64::from(s.width) * s.device_pixel_ratio).round(),
            (f64::from(s.height) * s.device_pixel_ratio).round()
        ),
        (2560.0, 1440.0)
    );
    // без языка и пояса — как в основе
    let base = untra_profile::load(BASE).unwrap();
    let q = generate(&opts(3, GpuChoice::Nvidia)).unwrap();
    assert_eq!(
        (q.locale.languages, q.locale.timezone),
        (base.locale.languages, base.locale.timezone)
    );
    // неизвестный пояс, разрешение не из каталога — ошибка, не профиль
    let mut bad = opts(1, GpuChoice::Any);
    bad.tz = Some("Mars/Olympus".into());
    assert!(generate(&bad).is_err());
    let mut bad = opts(1, GpuChoice::Any);
    bad.screen = Some((1234, 567));
    assert!(generate(&bad).is_err());
}

#[test]
fn reference_machine_screen_and_window_are_reproduced() {
    // Экран эталона (1920x1080, DPR 1) даёт окно эталона: размеры и рамка — из основы.
    let base = untra_profile::load(BASE).unwrap();
    let hit = (0..200)
        .map(|s| {
            let mut o = opts(s, GpuChoice::Nvidia);
            o.class = Some(MachineClass::Desktop);
            o.screen = Some((1920, 1080));
            generate(&o).unwrap()
        })
        .find(|p| p.screen.device_pixel_ratio == 1.0)
        .unwrap();
    assert_eq!(hit.screen.window, base.screen.window);
    assert_eq!(
        (hit.screen.avail_width, hit.screen.avail_height),
        (base.screen.avail_width, base.screen.avail_height)
    );
}

#[test]
fn catalog_parses_and_every_entry_has_source() {
    fn date_ok(d: &str) -> bool {
        let b = d.as_bytes();
        b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b.iter()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    }
    let check = |what: &str, source: &str, date: &str, unverified: bool, fields: &[String]| {
        assert!(!source.trim().is_empty(), "{what}: нет source");
        assert!(date_ok(date), "{what}: date «{date}»");
        assert_eq!(
            unverified,
            !fields.is_empty(),
            "{what}: unverified ↔ unverified_fields"
        );
        assert!(
            !fields.iter().any(|f| f == "weight"),
            "{what}: вес — через estimate"
        );
    };
    // Вес не оценка — значит, источник называет открытую статистику (выборка Steam в logs/).
    let weight = |what: &str, source: &str, estimate: bool| {
        assert!(
            estimate || source.contains("steam-hwsurvey-2026-11.md"),
            "{what}: вес без статистики и без estimate"
        );
        assert!(
            !estimate || source.contains("estimate"),
            "{what}: оценка не названа в source"
        );
    };
    for v in catalog::vendors() {
        check(
            &format!("{:?}", v.vendor),
            &v.source,
            &v.date,
            v.unverified,
            &v.unverified_fields,
        );
        weight(&format!("{:?}", v.vendor), &v.source, v.estimate);
        if let Some(s) = &v.snapshot {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(s);
            assert!(path.is_file(), "{:?}: нет снимка {s}", v.vendor);
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    for m in catalog::gpu_models() {
        check(
            &m.id,
            &m.source,
            &m.date,
            m.unverified,
            &m.unverified_fields,
        );
        weight(&m.id, &m.source, m.estimate);
        assert!(ids.insert(m.id.clone()), "повтор id {}", m.id);
        assert!(
            m.device_id().is_some() && m.pci_device == m.pci_device.to_lowercase(),
            "{}",
            m.id
        );
        assert!(m.unmasked_renderer().is_some(), "{}", m.id);
        if let Some(t) = &m.threads {
            assert!(
                !t.is_empty() && m.threads_source.as_ref().is_some_and(|s| !s.is_empty()),
                "{}",
                m.id
            );
        }
    }
    for c in catalog::machine_classes() {
        let what = format!("{:?}", c.machine_class);
        check(
            &what,
            &c.source,
            &c.date,
            c.unverified,
            &c.unverified_fields,
        );
        for x in &c.hardware_concurrency {
            check(
                &format!("{what} ядра {}", x.value),
                &x.source,
                &x.date,
                x.unverified,
                &x.unverified_fields,
            );
            weight(&format!("{what} ядра {}", x.value), &x.source, x.estimate);
        }
        for x in &c.device_memory {
            check(
                &format!("{what} память {}", x.value),
                &x.source,
                &x.date,
                x.unverified,
                &x.unverified_fields,
            );
            weight(&format!("{what} память {}", x.value), &x.source, x.estimate);
            assert!(
                untra_profile::rules::DEVICE_MEMORY.contains(&x.value),
                "{what}: {}",
                x.value
            );
        }
        for s in &c.screens {
            check(
                &format!("{what} экран {}x{}", s.width, s.height),
                &s.source,
                &s.date,
                s.unverified,
                &s.unverified_fields,
            );
            weight(
                &format!("{what} экран {}x{}", s.width, s.height),
                &s.source,
                s.estimate,
            );
            let (w, h) = s.css_size();
            assert_eq!(
                (f64::from(w) * s.dpr, f64::from(h) * s.dpr),
                (f64::from(s.width), f64::from(s.height)),
                "делится нацело"
            );
            assert!(!s.refresh.is_empty());
        }
    }
    // Каждая модель стоит в классе, который есть в каталоге; у каждого вендора есть модели обоих классов.
    for v in catalog::vendors() {
        for c in [MachineClass::Desktop, MachineClass::Laptop] {
            assert!(
                catalog::gpu_models()
                    .iter()
                    .any(|m| m.vendor == v.vendor && m.machine_class == c),
                "{:?} {c:?}",
                v.vendor
            );
        }
    }
    // В сырых файлах нет полей, которых не знают типы (deny_unknown_fields), и всё разбирается.
    for (name, raw) in catalog::raw_files() {
        assert!(serde_json::from_str::<Value>(raw).is_ok(), "{name}");
    }
}

#[test]
fn measured_renderers_are_reproduced_exactly() {
    let base: Value = serde_json::from_str(BASE).unwrap();
    let nv = catalog::gpu_models()
        .iter()
        .find(|m| m.id == "nvidia-rtx-5070")
        .unwrap();
    assert_eq!(
        nv.unmasked_renderer().as_deref(),
        base["gpu"]["unmasked_renderer"].as_str()
    );
    assert_eq!(
        nv.unmasked_vendor().as_deref(),
        base["gpu"]["unmasked_vendor"].as_str()
    );
    assert_eq!(
        Some(nv.webgpu_architecture.as_deref().unwrap()),
        base["gpu"]["webgpu"]["adapters"]["default"]["info"]["architecture"].as_str()
    );
    let meta: Value =
        serde_json::from_str(
            &std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
                "../../reference/windows-x64/chrome-157.0.8103.78/gpu/amd-graphite/meta.json",
            ))
            .unwrap(),
        )
        .unwrap();
    let amd = catalog::gpu_models()
        .iter()
        .find(|m| m.id == "amd-radeon-graphics-granite-ridge")
        .unwrap();
    assert_eq!(
        amd.unmasked_renderer().as_deref(),
        meta["gl"]["GL_RENDERER"].as_str()
    );
    assert_eq!(
        amd.unmasked_vendor().as_deref(),
        meta["gl"]["GL_VENDOR"].as_str()
    );
    assert_eq!(
        catalog::vendor(GpuVendor::Amd).unwrap().gpu_class,
        meta["gpu_class"].as_str().unwrap()
    );
}

#[test]
fn gpu_machine_rule_rejects_mismatches() {
    let base: Value = serde_json::from_str(BASE).unwrap();
    assert!(validate(BASE, None).violations.is_empty());
    let set = |ptr: &str, v: Value| {
        let mut x = base.clone();
        *x.pointer_mut(ptr).unwrap() = v;
        validate(&x.to_string(), None)
    };
    // настольная RTX 5070: ядер 2 нет у класса desktop, памяти 2 (реже 1 % в Steam) — тоже
    assert!(has_rule(
        &set("/navigator/hardware_concurrency", 2.into()),
        "gpu-machine"
    ));
    assert!(has_rule(
        &set("/navigator/device_memory", 2.into()),
        "gpu-machine"
    ));
    // экран не из каталога; частота не из частот экрана
    assert!(has_rule(
        &set("/screen/refresh_rate", 59.into()),
        "gpu-machine"
    ));
    // класс растра другого вендора
    let mut x = base.clone();
    x["gpu_class"] = serde_json::json!({"name": "amd-graphite", "backend": "graphite"});
    assert!(has_rule(&validate(&x.to_string(), None), "gpu-machine"));
    // архитектура WebGPU не модели
    assert!(has_rule(
        &set(
            "/gpu/webgpu/adapters/default/info/architecture",
            "ampere".into()
        ),
        "gpu-machine"
    ));
    // ноутбучный Intel iGPU (Iris Xe Tiger Lake, 8 потоков) с 32 потоками настольного CPU
    let laptop = (0..2000)
        .map(|s| Opts { class: Some(MachineClass::Laptop), ..opts(s, GpuChoice::Intel) })
        .map(|o| generate(&o).unwrap())
        .find(|p| p.meta.generator.as_ref().unwrap().gpu_model == "intel-iris-xe-tgl")
        .unwrap();
    let mut p = serde_json::to_value(&laptop).unwrap();
    assert_eq!(p["navigator"]["hardware_concurrency"], 8);
    let r = validate(&p.to_string(), None);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    p["navigator"]["hardware_concurrency"] = 32.into();
    let r = validate(&p.to_string(), None);
    assert_eq!(r.violations.len(), 1, "{:?}", r.violations);
    assert!(has_rule(&r, "gpu-machine"));
    // тот же Intel со снимком WebGL от NVIDIA: 4095 векторов — вычет ANGLE только для NVIDIA
    // (`skipVSConstantRegisterZero`, `renderer11_utils.cpp`), у остальных 4096
    p["navigator"]["hardware_concurrency"] = 8.into();
    p["gpu"]["webgl"]["params"]["MAX_VERTEX_UNIFORM_VECTORS"] =
        base["gpu"]["webgl"]["params"]["MAX_VERTEX_UNIFORM_VECTORS"].clone();
    let r = validate(&p.to_string(), None);
    assert!(has_rule(&r, "gpu-snapshot"), "{:?}", r.violations);
    // строки UNMASKED в снимке WebGL расходятся с типизированными
    assert!(has_rule(
        &set(
            "/gpu/webgl2/params/UNMASKED_RENDERER_WEBGL",
            "ANGLE (AMD, x, D3D11)".into()
        ),
        "webgl-snapshot"
    ));
    // модели нет в каталоге — правило молчит; взять её генератору неоткуда, и об этом говорит `gpu-snapshot`
    let mut x = base.clone();
    let other =
        "ANGLE (NVIDIA, NVIDIA GeForce GT 710 (0x0000128B) Direct3D11 vs_5_0 ps_5_0, D3D11)";
    x["gpu"]["unmasked_renderer"] = other.into();
    for c in ["webgl", "webgl2"] {
        x["gpu"][c]["params"]["UNMASKED_RENDERER_WEBGL"] = other.into();
    }
    x["navigator"]["hardware_concurrency"] = 2.into();
    let r = validate(&x.to_string(), None);
    assert!(!has_rule(&r, "gpu-machine") && has_rule(&r, "gpu-snapshot"), "{:?}", r.violations);
    x["meta"]["source"] = "reference".into();
    let r = validate(&x.to_string(), None);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
}

#[test]
fn set_gpu_keeps_vendor_snapshot_and_checks_machine() {
    let base = untra_profile::load(BASE).unwrap();
    // внутри вендора со снимком: строки и архитектура WebGPU модели, профиль проходит check
    let mut p = base.clone();
    set_gpu(&mut p, "nvidia-rtx-3060").unwrap();
    let m = catalog::gpu_models()
        .iter()
        .find(|m| m.id == "nvidia-rtx-3060")
        .unwrap();
    assert_eq!(p.gpu.unmasked_renderer, m.unmasked_renderer());
    assert_eq!(
        p.gpu.webgl2.as_ref().unwrap().params["UNMASKED_RENDERER_WEBGL"],
        m.unmasked_renderer().unwrap().as_str()
    );
    assert_eq!(
        p.gpu
            .webgpu
            .as_ref()
            .unwrap()
            .adapters
            .default
            .as_ref()
            .unwrap()
            .info
            .architecture,
        m.webgpu_architecture.clone().unwrap()
    );
    assert!(validate(&to_text(&p).unwrap(), None).violations.is_empty());
    // другой вендор — карта целиком (tests/gpu_change.rs), неизвестная модель — отказ
    for id in ["amd-rx-6600", "intel-iris-xe-tgl"] {
        let mut p = base.clone();
        set_gpu(&mut p, id).unwrap();
        assert!(p.gpu.unmasked_vendor != base.gpu.unmasked_vendor && p.gpu.webgl != base.gpu.webgl, "{id}");
        assert_eq!((&p.screen, &p.navigator), (&base.screen, &base.navigator), "{id}");
    }
    let e = set_gpu(&mut base.clone(), "nvidia-gt-710").unwrap_err();
    assert!(e.contains("not in the catalog"), "{e}");
    // ноутбучная модель при экране 165 Гц основы — совет
    let mut q = base.clone();
    set_gpu(&mut q, "nvidia-rtx-4060-laptop").unwrap();
    assert!(untra_profile::lint(&q).iter().any(|v| v.rule == "gpu-machine"));
    // у сгенерированного профиля обновляется meta.generator
    let mut g = generate(&opts(11, GpuChoice::Nvidia)).unwrap();
    let id = g.meta.generator.as_ref().unwrap().gpu_model.clone();
    let other = catalog::gpu_models()
        .iter()
        .find(|m| {
            m.vendor == GpuVendor::Nvidia
                && m.id != id
                && Some(m.machine_class) == g.meta.generator.as_ref().map(|x| x.machine_class)
        })
        .unwrap();
    set_gpu(&mut g, &other.id).unwrap();
    assert_eq!(g.meta.generator.as_ref().unwrap().gpu_model, other.id);
}

#[test]
fn intel_msaa_rule_by_generation() {
    // Graphite без MSAA — Intel поколения < 11 (gpu_driver_bug_list 398); остальным — с MSAA.
    let single: Vec<&str> = catalog::gpu_models()
        .iter()
        .filter(|m| m.graphite_single_sample_msaa())
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        single,
        ["intel-uhd-630-cfl", "intel-uhd-630-cml", "intel-uhd-620"]
    );
}

#[test]
fn memory_respects_model_minimum() {
    // Связь «видеокарта × ОЗУ»: память не ниже `min_device_memory` модели — и в генераторе, и в правиле.
    for seed in 0..300 {
        let p = generate(&opts(seed, GpuChoice::Nvidia)).unwrap();
        let id = &p.meta.generator.as_ref().unwrap().gpu_model;
        let m = catalog::gpu_models().iter().find(|m| &m.id == id).unwrap();
        assert!(
            p.navigator.device_memory >= m.min_device_memory,
            "{seed} {id}"
        );
    }
    let mut p = untra_profile::load(BASE).unwrap();
    p.navigator.device_memory = 8.0;
    set_gpu(&mut p, "nvidia-rtx-4090").unwrap();
    let notes = untra_profile::lint(&p);
    assert!(
        notes.iter().any(|v| v.rule == "gpu-machine" && v.message.contains("lower bound")),
        "{notes:?}"
    );
    set_gpu(&mut p, "nvidia-rtx-4060").unwrap();
}
