//! Генератор: разбор `BASE_FEATURE` и `content/child/runtime_features.cc`
//! (`gen/cpp.rs`, `gen/runtime.rs`) на встроенных образцах.
#![forbid(unsafe_code)]

use crate::cpp;
use crate::features;
use crate::json5;
use crate::runtime;

use features::{ALL, PLATFORMS};
use std::collections::{BTreeMap, BTreeSet};

fn bit(p: &str) -> u8 {
    1 << PLATFORMS.iter().position(|x| *x == p).unwrap()
}

fn decls(src: &str) -> Result<BTreeMap<String, cpp::Decl>, String> {
    cpp::base_features(&cpp::lex(src)?)
}

#[test]
fn base_feature_forms() {
    let d = decls(
        r#"
namespace blink::features {
namespace {
BASE_FEATURE(kHidden, base::FEATURE_ENABLED_BY_DEFAULT);
}  // namespace
// Трёхаргументная форма.
BASE_FEATURE(kThree, "Three", base::FEATURE_ENABLED_BY_DEFAULT);
// Двухаргументная форма, перенос строки.
BASE_FEATURE(kTwo,
             base::FEATURE_DISABLED_BY_DEFAULT);
BASE_FEATURE(kState, base::FeatureState::FEATURE_DISABLED_BY_DEFAULT);
const base::FeatureParam<int> kParam{&kTwo, "p", 1};
// Объявление под условием платформы.
#if BUILDFLAG(IS_MAC)
BASE_FEATURE(kMac, base::FEATURE_ENABLED_BY_DEFAULT);
#else
BASE_FEATURE(kMac, "Mac", base::FEATURE_DISABLED_BY_DEFAULT);
#endif
// Состояние под условием, `)` — в ветках.
BASE_FEATURE(kSplit,
#if BUILDFLAG(IS_ANDROID) || BUILDFLAG(IS_WIN)
             base::FEATURE_ENABLED_BY_DEFAULT);
#elif BUILDFLAG(IS_APPLE)
             base::FEATURE_ENABLED_BY_DEFAULT);
#else
             base::FEATURE_DISABLED_BY_DEFAULT);
#endif
// Условие вне модели платформ.
BASE_FEATURE(kCfm,
#if BUILDFLAG(PLATFORM_CFM)
             base::FEATURE_ENABLED_BY_DEFAULT
#else
             base::FEATURE_DISABLED_BY_DEFAULT
#endif
);
// Неизвестное условие, которое известная часть делает ложным вне Android.
BASE_FEATURE(kAndroidOnly,
#if BUILDFLAG(IS_ANDROID) && !BUILDFLAG(IS_DESKTOP_ANDROID)
             base::FEATURE_ENABLED_BY_DEFAULT
#else
             base::FEATURE_DISABLED_BY_DEFAULT
#endif
);
}  // namespace blink::features
namespace network {
namespace features {
BASE_FEATURE(kNet, base::FEATURE_ENABLED_BY_DEFAULT);
}
}
"#,
    )
    .unwrap();
    let st = |k: &str| {
        let d = &d[k];
        (d.known, d.enabled)
    };
    assert_eq!(st("blink::features::kHidden"), (ALL, ALL));
    assert_eq!(st("blink::features::kThree"), (ALL, ALL));
    assert_eq!(st("blink::features::kTwo"), (ALL, 0));
    assert_eq!(st("blink::features::kState"), (ALL, 0));
    assert_eq!(st("blink::features::kMac"), (ALL, bit("Mac")));
    assert_eq!(
        st("blink::features::kSplit"),
        (ALL, bit("Android") | bit("Win") | bit("Mac") | bit("iOS"))
    );
    assert_eq!(st("blink::features::kCfm"), (0, 0));
    assert_eq!(d["blink::features::kCfm"].unknown_at.as_ref().map(|x| x.0), Some(30));
    assert_eq!(st("blink::features::kAndroidOnly"), (ALL & !bit("Android"), 0));
    assert_eq!(st("network::features::kNet"), (ALL, ALL));
    assert_eq!(d.len(), 9);

    assert!(decls("BASE_FEATURE(kX, base::FEATURE_ENABLED_BY_DEFAULT);\nBASE_FEATURE(kX, base::FEATURE_ENABLED_BY_DEFAULT);").is_err());
    let e = decls("\n\nBASE_FEATURE(kX, kXDefault);").unwrap_err();
    assert!(e.starts_with("3: "), "{e}");
}

const JSON5: &str = r#"{
  data: [
    { name: "Stable", status: "stable" },
    { name: "Test", status: "test", base_feature: "none" },
    { name: "Overridden", status: "test", base_feature: "none" },
    { name: "Legacy", status: "stable", base_feature: "none" },
    { name: "Gated", status: "test", base_feature: "none" },
    { name: "Implied", status: "test", implied_by: ["Test"] },
    { name: "Vr", status: "test", base_feature: "none" },
  ],
}"#;

const RUNTIME: &str = r#"
namespace {
enum RuntimeFeatureEnableOptions {
  kDefault,
  kSetOnlyIfOverridden,
};
template <typename T>
struct RuntimeFeatureToChromiumFeatureMap {
  T feature_enabler;
};
void SetRuntimeFeaturesFromChromiumFeatures() {
  using wf = WebRuntimeFeatures;
  const RuntimeFeatureToChromiumFeatureMap<void (*)(bool)> a[] = {
      {wf::EnableTest, features::kOn},
      {wf::EnableOverridden, features::kOn, kSetOnlyIfOverridden},
#if BUILDFLAG(IS_ANDROID)
      {wf::EnableGated, features::kOn},
#endif
#if BUILDFLAG(ENABLE_VR)
      {wf::EnableVr, device::kVr},
#endif
  };
  for (const auto& m : a) {
    SetRuntimeFeatureFromChromiumFeature(m.chromium_feature, m.option, m.feature_enabler);
  }
  const RuntimeFeatureToChromiumFeatureMap<const char*> b[] = {
      {"Gated", features::kMissing}};
}
void ResolveInvalidConfigurations() {
  if (command_line.HasSwitch(switches::kX)) {
    WebRuntimeFeatures::EnableStable(false);
  }
  WebRuntimeFeatures::EnableFeatureFromString(
      "Legacy", !WebRuntimeFeatures::IsImpliedEnabled());
  if (!base::FeatureList::IsEnabled(features::kOff)) {
    LOG(WARNING) << "x";
    WebRuntimeFeatures::EnableStable(false);
  }
}
}  // namespace
"#;

/// Маски признаков, встреченные неизвестные, разобранный файл.
type Run = (BTreeMap<String, u8>, BTreeSet<runtime::Unk>, runtime::Program);

fn run(src: &str, decl_src: &str) -> Result<Run, String> {
    let f = features::Features::parse(&json5::parse(JSON5)?)?;
    let prog = runtime::parse(&cpp::lex(src)?, &f)?;
    let decls = decls(decl_src)?;
    let ev = runtime::Eval { f: &f, decls: &decls };
    let mut seen = BTreeSet::new();
    let m = prog.run(&ev, &[], &mut seen)?;
    Ok((m, seen, prog))
}

const DECLS: &str = "namespace features {\nBASE_FEATURE(kOn, base::FEATURE_ENABLED_BY_DEFAULT);\nBASE_FEATURE(kOff, base::FEATURE_DISABLED_BY_DEFAULT);\n}";

#[test]
fn runtime_features_rules() {
    let (m, seen, prog) = run(RUNTIME, DECLS).unwrap();
    // Таблицы: 5 записей, `ENABLE_VR` — вне модели платформ.
    assert_eq!(prog.tables.len(), 5);
    assert_eq!(prog.tables.values().filter(|m| **m == ALL).count(), 4);
    // `kDefault` с включённым `base::Feature` включает; `implied_by` — следом.
    assert_eq!(m["Test"], ALL);
    assert_eq!(m["Implied"], ALL);
    // `kSetOnlyIfOverridden` без переопределения — без изменений.
    assert_eq!(m["Overridden"], 0);
    // Запись под `#if BUILDFLAG(IS_ANDROID)`.
    assert_eq!(m["Gated"], bit("Android"));
    // Правило без `base::Feature`: строгая инверсия.
    assert_eq!(m["Legacy"], 0);
    // `if` по выключенному `base::Feature`; условие командной строки пропущено.
    assert_eq!(m["Stable"], 0);
    assert_eq!(m["Vr"], 0);
    assert!(seen.contains(&runtime::Unk::Base("features::kMissing".into())));
    assert!(seen.contains(&runtime::Unk::Base("device::kVr".into())));
    assert_eq!(prog.rules.len(), 1);
    assert_eq!(prog.base_rules.len(), 1);

    // Без объявлений — всё по json5, кроме правила без `base::Feature`.
    let (m, seen, _) = run(RUNTIME, "").unwrap();
    assert_eq!((m["Test"], m["Gated"], m["Stable"], m["Legacy"]), (0, 0, ALL, ALL));
    assert!(seen.contains(&runtime::Unk::Base("features::kOn".into())));
}

#[test]
fn runtime_features_format_errors() {
    let bad = |from: &str, to: &str| run(&RUNTIME.replace(from, to), DECLS).map(|_| ()).unwrap_err();
    let line = |e: &str| e.split(':').next().unwrap().parse::<u32>().unwrap();
    // Неизвестный режим, поле записи, признак, новый режим в `enum`.
    let e = bad("kSetOnlyIfOverridden}", "kAlways}");
    assert_eq!(line(&e), 15, "{e}");
    let e = bad("{wf::EnableTest, features::kOn}", "{wf::EnableTest, features::kOn(), 1}");
    assert_eq!(line(&e), 14, "{e}");
    let e = bad("{\"Gated\", features::kMissing}", "{\"Nope\", features::kMissing}");
    assert_eq!(line(&e), 27, "{e}");
    assert!(bad("  kSetOnlyIfOverridden,\n};", "  kSetOnlyIfOverridden,\n  kNew,\n};").contains("режимы"));
    assert!(bad("\"Legacy\", !", "\"Nope\", !").contains("Nope"));
}
