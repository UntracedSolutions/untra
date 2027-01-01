//! Генератор: ворота признаков на реальной выборке и полевой слой
//! `features.json` (`gen/gates.rs`, ADR 023).
#![forbid(unsafe_code)]

use crate::features;
use crate::gates;
use crate::idl;
use crate::json5;
use crate::model;

use features::bit_of;
use idl::{DefKind, MemberKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn data() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/chromium-data")
}

fn real_features() -> features::Features {
    let p = data().join("third_party/blink/renderer/platform/runtime_enabled_features.json5");
    let v = json5::parse(&std::fs::read_to_string(p).unwrap()).unwrap();
    features::Features::parse(&v).unwrap()
}

/// Модель всей выборки; места не зависят от состояния признаков.
fn real_model() -> model::Model {
    let f = real_features();
    let masks = f.masks(&f.raw()).unwrap();
    let ot = BTreeSet::new();
    let cx = model::Ctx {
        features: &masks,
        used: Default::default(),
        origin_trials: &ot,
        snapshot: &std::collections::BTreeSet::new(),
    };
    let mut paths = Vec::new();
    model::collect(&data(), "idl", &mut paths);
    let files: Vec<(String, Vec<idl::Def>)> = paths
        .iter()
        .map(|p| {
            let rel = p.strip_prefix(data()).unwrap().to_string_lossy().into_owned();
            let defs = idl::parse(&std::fs::read_to_string(p).unwrap()).unwrap();
            (rel, defs)
        })
        .collect();
    model::build(&files, &cx).unwrap()
}

#[test]
fn gates_on_real_sample() {
    let m = real_model();
    let items = gates::items(&m);
    let all: BTreeMap<&gates::Place, &String> =
        items.iter().flat_map(|(f, ps)| ps.iter().map(move |p| (p, f))).collect();
    // Место — ровно у одного признака.
    assert_eq!(all.len(), items.values().map(BTreeSet::len).sum::<usize>());
    let mut closed = 0;
    let mut inner = 0;
    let mut two = 0;
    for i in m.ifaces.values() {
        let plain = i.kind == DefKind::Interface && !i.ext.has("LegacyNoInterfaceObject") && !i.testing();
        let Some(ig) = i.gate.as_ref().filter(|_| plain) else { continue };
        // Интерфейс, закрытый одним признаком: объект на глобальном — его место.
        if ig.len() == 1 && !m.ifaces.values().any(|o| o.ext.list("LegacyWindowAlias").contains(&i.name)) {
            let f = ig.iter().next().unwrap();
            assert_eq!(all.get(&("globalThis".into(), i.name.clone())), Some(&f), "{}", i.name);
            closed += 1;
        }
        if i.ext.has("Global") {
            continue;
        }
        // Атрибут прототипа: свой единственный признак, которого нет у
        // интерфейса, — место этого признака; два своих признака — ни в одних.
        for mem in &i.members {
            let Some(mg) = &mem.gate else { continue };
            let own: BTreeSet<&String> = mg.difference(ig).collect();
            let attr = matches!(mem.m.kind, MemberKind::Attr { is_static: false, .. });
            let unique = i.members.iter().filter(|x| x.m.name == mem.m.name).count() == 1;
            if !(attr && unique) || mem.unforgeable || mem.m.ext.has("LegacyUnforgeable") {
                continue;
            }
            let place = (format!("{}.prototype", i.name), mem.m.name.clone());
            if own.len() == 1 && !ig.is_empty() {
                assert_eq!(all.get(&place).copied(), own.first().copied(), "{place:?}");
                inner += 1;
            } else if own.len() >= 2 {
                assert!(!all.contains_key(&place), "{place:?}");
                two += 1;
            }
        }
    }
    assert!(closed > 0 && inner > 0 && two > 0, "{closed} {inner} {two}");
}

#[test]
fn gates_json_is_ordered() {
    let mut items: BTreeMap<String, BTreeSet<gates::Place>> = BTreeMap::new();
    items.entry("B".into()).or_default().insert(("globalThis".into(), "Y".into()));
    let a = items.entry("A".into()).or_default();
    a.insert(("X.prototype".into(), "q\"".into()));
    a.insert(("X".into(), "k".into()));
    let s = gates::json("Mac", &items, |f| (f == "A").then_some(true));
    assert_eq!(
        s,
        r#"{"platform":"Mac","features":{"A":{"source":true,"items":[["X","k"],["X.prototype","q\""]]},"B":{"source":null,"items":[["globalThis","Y"]]}}}"#
    );
}

#[test]
fn embedded_gates_parse() {
    let v = json5::parse(untra_bindings::FEATURE_GATES).unwrap();
    // Генератор и `Platform::host` выбирают одну платформу.
    let host = format!("{:?}", untra_bindings::Platform::host());
    assert_eq!(v.get("platform").and_then(json5::Value::as_str), Some(host.as_str()));
    let Some(json5::Value::Obj(fs)) = v.get("features") else { panic!("features") };
    assert!(!fs.is_empty());
    assert!(!untra_bindings::FEATURE_GATES.contains('\n'));
}

/// Платформа без `UNTRA_GATE_PLATFORM`: хост macOS — как Windows (ADR 148), остальные — свои.
#[test]
fn default_platform_of_host() {
    for (os, p) in [("macos", "Win"), ("windows", "Win"), ("linux", "Linux"), ("android", "Android")] {
        assert_eq!(features::platform_of_os(os), p, "{os}");
    }
}

const JSON5: &str = r#"{ data: [
  { name: "On", status: "stable" },
  { name: "Off" },
  { name: "Other", status: "stable" },
]}"#;

/// Состояние образца по исходникам на Mac: `On` включён, `Off` выключен,
/// `Other` — неизвестно.
fn mac_source(f: &str) -> Option<bool> {
    match f {
        "On" => Some(true),
        "Off" => Some(false),
        _ => None,
    }
}

#[test]
fn field_layer_replaces_state() {
    let f = features::Features::parse(&json5::parse(JSON5).unwrap()).unwrap();
    let mut masks = f.masks(&f.raw()).unwrap();
    let mac = bit_of("Mac").unwrap();
    assert_eq!((masks["On"] & mac, masks["Off"] & mac), (mac, 0));
    let text = r#"{"platform":"Mac","features":{"Off":{"state":true,"source":false,"present":3,"total":3},"On":{"state":false,"source":true,"present":0,"total":2},"Other":{"state":false,"source":null,"present":0,"total":1}}}"#;
    let layer = gates::field_layer(text, "Mac", &f, mac_source).unwrap();
    assert_eq!(
        layer,
        vec![("Off".to_string(), true), ("On".to_string(), false), ("Other".to_string(), false)]
    );
    let field: Vec<(String, &str, bool)> = layer.into_iter().map(|(n, s)| (n, "Mac", s)).collect();
    gates::apply(&mut masks, &field).unwrap();
    assert_eq!((masks["On"] & mac, masks["Off"] & mac, masks["Other"] & mac), (0, mac, 0));
    // Другие платформы — без изменений.
    let linux = bit_of("Linux").unwrap();
    assert_eq!((masks["On"] & linux, masks["Off"] & linux, masks["Other"] & linux), (linux, 0, linux));

    let err = |t: &str| gates::field_layer(t, "Mac", &f, mac_source).unwrap_err();
    assert!(err(&text.replace("\"Off\"", "\"Nope\"")).contains("Nope"));
    assert!(err(&text.replace("\"Mac\"", "\"Linux\"")).contains("Linux"));
    assert!(err(&text.replace(",\"total\":3", "")).contains("Off"));
    assert!(err(&text.replace("\"state\":true", "\"state\":1")).contains("Off"));
    assert!(err(&text.replace("\"source\":false", "\"source\":0")).contains("Off"));
    assert!(err(&text.replace("{\"platform\"", "{\"x\":1,\"platform\"")).contains("platform"));
    assert!(err("[]").contains("объект"));
    // Старый формат (без `source`) и `source` не как сейчас — файл устарел.
    let stale = |e: String| e.contains("Off") && e.contains(gates::STALE);
    assert!(stale(err(&text.replace("\"source\":false,", ""))));
    assert!(stale(err(&text.replace("\"source\":false", "\"source\":true"))));
    assert!(stale(err(&text.replace("\"source\":false", "\"source\":null"))));
    assert!(err(&text.replace("\"source\":null", "\"source\":true")).contains(gates::STALE));
    // `state` равен состоянию по исходникам — лишняя запись.
    let extra = err(&text.replace("\"state\":true,\"source\":false", "\"state\":false,\"source\":false"));
    assert!(extra.contains("Off") && extra.contains("лишняя"), "{extra}");
    assert_eq!(gates::platform_of_dir("macos-arm64"), Some("Mac"));
    assert_eq!(gates::platform_of_dir("windows-x64"), Some("Win"));
    assert_eq!(gates::platform_of_dir("other"), None);
}

#[test]
fn field_dirs_unambiguous() {
    let dirs: Vec<String> = ["linux-x64", "macos-arm64", "macos-x64", "other"].map(String::from).into();
    let ok = gates::field_dirs(&dirs, |d| d != "macos-x64").unwrap();
    assert_eq!(ok, vec![("linux-x64".to_string(), "Linux"), ("macos-arm64".to_string(), "Mac")]);
    let e = gates::field_dirs(&dirs, |_| true).unwrap_err();
    assert!(e.contains("macos-arm64") && e.contains("macos-x64") && e.contains("Mac"), "{e}");
}
