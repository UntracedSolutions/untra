#![forbid(unsafe_code)]
//! Примеры Windows: каждый файл — ровно сборка из эталона, а `media.*` и `features.permissions` — ответы
//! Chrome того же класса GPU. Пересобрать примеры: `UNTRA_WRITE_EXAMPLES=1`.

use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use untra_profile::catalog;
use untra_profile::from_ref::{build, load_ref, nogpu_from, put_gpu, put_media};
use untra_profile::r#gen::{GpuChoice, Opts, generate};
use untra_profile::types::{CanvasBackend, GpuClass};

const REF: &str = "windows-x64/chrome-157.0.8103.78";
const NVIDIA: &str = "values.json";
const AMD: &str = "gpu/amd-graphite/values.json";
const NOGPU: &str = "gpu/nogpu/values.json";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn reference(file: &str) -> Value {
    read(&root().join("../../reference").join(REF).join(file))
}

fn example(file: &str) -> Value {
    read(&root().join("examples").join(file))
}

fn with_class(mut p: Value, class: &str) -> Value {
    p["gpu_class"] = serde_json::to_value(GpuClass::measured(class, CanvasBackend::Graphite)).unwrap();
    p
}

/// Модель `id` каталога вместо снятой: строки WebGL и архитектура WebGPU.
fn with_model(mut p: Value, id: &str) -> Value {
    let m = catalog::gpu_models().iter().find(|m| m.id == id).unwrap();
    let (renderer, vendor) = (json!(m.unmasked_renderer()), json!(m.unmasked_vendor()));
    p["gpu"]["unmasked_renderer"] = renderer.clone();
    p["gpu"]["unmasked_vendor"] = vendor.clone();
    for ctx in ["webgl", "webgl2"] {
        p["gpu"][ctx]["params"]["UNMASKED_RENDERER_WEBGL"] = renderer.clone();
        p["gpu"][ctx]["params"]["UNMASKED_VENDOR_WEBGL"] = vendor.clone();
    }
    for a in p["gpu"]["webgpu"]["adapters"].as_object_mut().unwrap().values_mut() {
        if !a.is_null() {
            a["info"]["architecture"] = json!(m.webgpu_architecture);
        }
    }
    p
}

/// Примеры Windows из эталона: файл и содержимое.
fn built() -> Vec<(&'static str, Value)> {
    let r = load_ref(&root().join("../../reference"), REF).unwrap();
    let cft = build(&r, Some(&example("linux-chrome157-draft.json"))).unwrap().profile;
    let mut branded = cft.clone();
    for (ptr, v) in [
        ("/meta/id", json!("windows-x64-chrome-157.0.8103.79")),
        ("/meta/chrome_version", json!("157.0.8103.79")),
        ("/meta/browser/brand", json!("Google Chrome")),
        ("/meta/source", json!("generator")),
        ("/media/drm/widevine", json!(true)),
        ("/media/drm/key_systems", json!(["com.widevine.alpha", "org.w3.clearkey"])),
    ] {
        *branded.pointer_mut(ptr).unwrap() = v;
    }
    let nogpu = nogpu_from(&cft, &reference("gpu/nogpu/meta.json"), &reference(NOGPU)).unwrap();
    let mut amd = cft.clone();
    put_gpu(&mut amd, &reference(AMD));
    put_media(&mut amd, &reference(AMD));
    vec![
        (
            "windows-x64-cft157-ref-amd-graphite.json",
            with_class(with_model(amd, "amd-rx-7600"), "amd-graphite"),
        ),
        ("windows-x64-cft157-ref-nvidia-graphite.json", with_class(cft.clone(), "nvidia-graphite")),
        ("windows-x64-cft157-ref.json", cft),
        ("windows-x64-chrome157.json", branded),
        ("windows-x64-chrome157-nogpu.json", nogpu),
    ]
}

#[test]
fn windows_examples_are_built_from_the_reference() {
    for (file, v) in built() {
        let text = serde_json::to_string_pretty(&v).unwrap() + "\n";
        let path = root().join("examples").join(file);
        if std::env::var_os("UNTRA_WRITE_EXAMPLES").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert!(std::fs::read_to_string(&path).unwrap() == text, "{file} не совпадает со сборкой из эталона");
    }
}

/// Расхождения профиля `p` с `mediaSupport` и `permissions` снимка `snap` (в обе стороны). Не сверяются
/// `mediaSupport.decoding` (в схеме профиля нет) и, при `branded`, DRM (Widevine бренда, ADR 115).
fn mismatches(p: &Value, snap: &Value, branded: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut check = |what: &str, got: Vec<(String, Value)>, want: Vec<(String, Value)>| {
        let names: BTreeSet<&String> = got.iter().chain(&want).map(|(n, _)| n).collect();
        for n in names {
            let of = |l: &[(String, Value)]| l.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
            if of(&got) != of(&want) {
                out.push(format!("{what} {n}: профиль {:?}, Chrome {:?}", of(&got), of(&want)));
            }
        }
    };
    let pairs = |v: &Value, k: &str, x: &str| -> Vec<(String, Value)> {
        let l = v.as_array().unwrap().iter();
        l.map(|e| (e[k].as_str().unwrap().to_string(), e[x].clone())).collect()
    };
    let list = |v: &Value| -> Vec<(String, Value)> {
        let l = v.as_array().unwrap().iter();
        l.map(|e| (e.as_str().unwrap().to_string(), json!(true))).collect()
    };
    let object = |v: &Value| -> Vec<(String, Value)> {
        v.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let yes = |v: &Value| -> Vec<(String, Value)> {
        object(v).into_iter().filter(|(_, r)| *r == json!(true)).collect()
    };
    let (m, ms) = (&p["media"], &snap["mediaSupport"]);
    check("canPlayType", pairs(&m["codecs"], "type", "can_play"), object(&ms["canPlayType"]));
    check("isTypeSupported", list(&m["media_source_types"]), yes(&ms["mediaSource"]));
    let devices = [("audio_inputs", "audioinput"), ("audio_outputs", "audiooutput"), ("video_inputs", "videoinput")];
    let devices = devices.map(|(k, n)| (n.to_string(), m["devices"][k].clone())).to_vec();
    check("devices", devices, object(&ms["devices"]));
    if !branded {
        check("keySystems", list(&m["drm"]["key_systems"]), yes(&ms["keySystems"]));
    }
    // Ответ `error:*` — имени в профиле быть не должно: `query` отклоняется до профиля.
    let states = object(&snap["permissions"])
        .into_iter()
        .filter(|(_, s)| !s.as_str().unwrap().starts_with("error:"))
        .collect();
    check("permissions", pairs(&p["features"]["permissions"], "name", "state"), states);
    out
}

/// Имя, профиль, фирменная ли сборка.
type Named = (String, Value, bool);
/// Название порчи и сама порча.
type Spoil = (&'static str, fn(&mut Value));

/// Класс, снимок, профили: примеры и вывод генератора.
fn classes() -> Vec<(&'static str, Value, Vec<Named>)> {
    let file = |f: &str, branded: bool| (f.to_string(), example(f), branded);
    let made = |gpu: GpuChoice| {
        let o = Opts { seed: 1, gpu, lang: None, tz: None, screen: None, class: None };
        (format!("генератор {gpu:?}"), serde_json::to_value(generate(&o).unwrap()).unwrap(), true)
    };
    vec![
        (
            "nvidia-graphite",
            reference(NVIDIA),
            vec![
                file("windows-x64-cft157-ref.json", false),
                file("windows-x64-cft157-ref-nvidia-graphite.json", false),
                file("windows-x64-chrome157.json", true),
                made(GpuChoice::Nvidia),
            ],
        ),
        (
            "amd-graphite",
            reference(AMD),
            vec![file("windows-x64-cft157-ref-amd-graphite.json", false), made(GpuChoice::Amd)],
        ),
        ("nogpu", reference(NOGPU), vec![file("windows-x64-chrome157-nogpu.json", false)]),
    ]
}

#[test]
fn media_and_permissions_equal_the_reference_of_each_class() {
    let mut bad = Vec::new();
    for (class, snap, profiles) in classes() {
        for (name, p, branded) in profiles {
            let m = mismatches(&p, &snap, branded);
            let perm = m.iter().filter(|x| x.starts_with("permissions ")).count();
            println!("{class}: {name}: mediaSupport {}, permissions {perm}", m.len() - perm);
            bad.extend(m.into_iter().map(|x| format!("{class}: {name}: {x}")));
        }
    }
    assert!(bad.is_empty(), "расхождений {}:\n{}", bad.len(), bad.join("\n"));
}

/// Порча одного значения профиля — ровно одно расхождение: сверка видит каждый раздел.
#[test]
fn one_spoiled_value_is_one_mismatch() {
    for (class, snap, profiles) in classes() {
        let (name, good, branded) = &profiles[0];
        let clean = mismatches(good, &snap, *branded).len();
        let spoil: [Spoil; 6] = [
            ("canPlayType", |p| {
                let c = p["media"]["codecs"].as_array_mut().unwrap();
                let c = c.iter_mut().find(|c| c["type"] == "audio/mp4; codecs=\"mp4a.40.42\"").unwrap();
                c["can_play"] = "".into();
            }),
            ("isTypeSupported", |p| {
                let l = p["media"]["media_source_types"].as_array_mut().unwrap();
                l.retain(|t| t != "audio/mp4; codecs=\"mp4a.40.42\"");
            }),
            ("devices", |p| p["media"]["devices"]["audio_inputs"] = 7.into()),
            ("keySystems", |p| p["media"]["drm"]["key_systems"] = json!([])),
            ("permissions", |p| {
                let l = p["features"]["permissions"].as_array_mut().unwrap();
                l.iter_mut().find(|e| e["name"] == "top-level-storage-access").unwrap()["state"] = "denied".into();
            }),
            ("permissions", |p| {
                let l = p["features"]["permissions"].as_array_mut().unwrap();
                l.push(json!({ "name": "web-app-installation", "state": "prompt" }));
            }),
        ];
        for (what, f) in spoil {
            let mut p = good.clone();
            f(&mut p);
            assert_eq!(mismatches(&p, &snap, *branded).len(), clean + 1, "{class}: {name}: {what}");
        }
    }
}
