//! Признаки `[RuntimeEnabled]` по `runtime_enabled_features.json5` (ADR 018 п. 4–5):
//! для каждой платформы — включён ли признак по умолчанию.

use super::json5::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Платформы статуса в порядке битов маски.
pub const PLATFORMS: &[&str] = &["Android", "Win", "ChromeOS", "Mac", "Linux", "iOS", "Fuchsia"];
pub const ALL: u8 = (1 << PLATFORMS.len()) - 1;

/// Платформа статуса по умолчанию для `target_os` (как `Platform::host` в `src/shape.rs`).
/// Хост macOS — `Win`: профиля macOS нет, Mac строит то, что видит сайт (ADR 148).
pub fn platform_of_os(os: &str) -> &'static str {
    match os {
        "android" => "Android",
        "windows" | "macos" => "Win",
        "ios" => "iOS",
        "fuchsia" => "Fuchsia",
        _ => "Linux",
    }
}

/// Бит платформы в масках.
pub fn bit_of(platform: &str) -> Option<u8> {
    PLATFORMS.iter().position(|p| *p == platform).map(|i| 1 << i)
}

struct Feature {
    status: BTreeMap<String, String>,
    default_status: String,
    base_enabled: bool,
    /// Имя `base::Feature`, который json5 порождает в `blink::features`
    /// (`features_generated.cc`), и его `base_feature_status`.
    base_name: Option<String>,
    base_status: String,
    implied_by: Vec<String>,
    depends_on: Vec<String>,
}

/// Признаки с пробной версией (`origin_trial_feature_name`).
pub fn origin_trials(v: &Value) -> BTreeSet<String> {
    v.get("data")
        .map(Value::as_arr)
        .unwrap_or_default()
        .iter()
        .filter(|f| f.get("origin_trial_feature_name").is_some())
        .filter_map(|f| f.get("name").and_then(Value::as_str).map(String::from))
        .collect()
}

/// Признаки json5. Флаг признака (`raw`) включён на платформе, если статус
/// `stable`, или `base::Feature` json5 включён по умолчанию
/// (`base_feature_status: "enabled"`) и копируется в признак Blink
/// (`copied_from_base_feature_if` не `overridden`); дальше флаги меняет
/// `content/child/runtime_features.cc` (`gen/runtime.rs`). Признак включён,
/// если включён флаг или признак из `implied_by`, — при включённых `depends_on`
/// (как `RuntimeEnabledFeatures::…Enabled()`).
pub struct Features {
    fs: BTreeMap<String, Feature>,
}

impl Features {
    pub fn parse(v: &Value) -> Result<Features, String> {
        let mut fs: BTreeMap<String, Feature> = BTreeMap::new();
        for f in v.get("data").ok_or("нет раздела data")?.as_arr() {
            let name = f
                .get("name")
                .and_then(Value::as_str)
                .ok_or("признак без имени")?
                .to_string();
            let (status, default_status) = match f.get("status") {
                Some(Value::Str(s)) => (BTreeMap::new(), s.clone()),
                Some(Value::Obj(m)) => {
                    let mut st = BTreeMap::new();
                    let mut def = String::new();
                    for (k, v) in m {
                        let v = v.as_str().unwrap_or("").to_string();
                        if k == "default" {
                            def = v;
                        } else if PLATFORMS.contains(&k.as_str()) {
                            st.insert(k.clone(), v);
                        } else {
                            return Err(format!("{name}: неизвестная платформа {k}"));
                        }
                    }
                    (st, def)
                }
                None => (BTreeMap::new(), String::new()),
                Some(_) => return Err(format!("{name}: status не строка и не объект")),
            };
            let s = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("");
            let base_enabled = s("base_feature") != "none"
                && s("base_feature_status") == "enabled"
                && s("copied_from_base_feature_if") != "overridden";
            let list = |k: &str| -> Vec<String> {
                f.get(k)
                    .map(|x| {
                        x.as_arr()
                            .iter()
                            .filter_map(|y| y.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            fs.insert(
                name.clone(),
                Feature {
                    status,
                    default_status,
                    base_enabled,
                    base_name: match s("base_feature") {
                        "none" => None,
                        "" => Some(name.clone()),
                        b => Some(b.to_string()),
                    },
                    base_status: s("base_feature_status").to_string(),
                    implied_by: list("implied_by"),
                    depends_on: list("depends_on"),
                },
            );
        }
        Ok(Features { fs })
    }

    /// `base::Feature`, порождённые json5 в `blink::features` (`features_generated.cc`):
    /// полное имя → включён ли по умолчанию. По описанию поля `base_feature`
    /// в json5: `base_feature_status`, а без него — включён, если `status` —
    /// `stable`. Статус по платформам без `base_feature_status` — `None`:
    /// правило генератора Chromium для этого случая в выборке не описано.
    pub fn base_decls(&self) -> Vec<(String, Option<bool>)> {
        self.fs
            .values()
            .filter_map(|f| {
                let b = f.base_name.as_ref()?;
                let on = match f.base_status.as_str() {
                    "enabled" => Some(true),
                    "disabled" => Some(false),
                    _ if f.status.is_empty() => Some(f.default_status == "stable"),
                    _ => None,
                };
                Some((format!("blink::features::k{b}"), on))
            })
            .collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.fs.contains_key(name)
    }

    /// Флаги до `content/child/runtime_features.cc`: маска платформ, где
    /// статус `stable` или флаг скопирован из включённого `base::Feature` json5.
    pub fn raw(&self) -> BTreeMap<String, u8> {
        self.fs
            .iter()
            .map(|(name, f)| {
                let mut m = 0u8;
                for (bit, p) in PLATFORMS.iter().enumerate() {
                    if f.status.get(*p).unwrap_or(&f.default_status) == "stable" || f.base_enabled {
                        m |= 1 << bit;
                    }
                }
                (name.clone(), m)
            })
            .collect()
    }

    /// Включён ли признак на платформе `bit` при флагах `raw`.
    pub fn enabled(&self, raw: &BTreeMap<String, u8>, name: &str, bit: u8) -> Result<bool, String> {
        self.enabled_at(raw, name, bit, 0)
    }

    fn enabled_at(&self, raw: &BTreeMap<String, u8>, name: &str, bit: u8, depth: u32) -> Result<bool, String> {
        if depth > 32 {
            return Err(format!("цикл признаков через {name}"));
        }
        let f = self.fs.get(name).ok_or_else(|| format!("неизвестный признак {name}"))?;
        for d in &f.depends_on {
            if !self.enabled_at(raw, d, bit, depth + 1)? {
                return Ok(false);
            }
        }
        if raw.get(name).is_some_and(|m| m & bit != 0) {
            return Ok(true);
        }
        for i in &f.implied_by {
            if self.enabled_at(raw, i, bit, depth + 1)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Маски платформ, на которых признаки включены, при флагах `raw`
    /// (то же, что `enabled`, сразу по всем платформам).
    pub fn masks(&self, raw: &BTreeMap<String, u8>) -> Result<BTreeMap<String, u8>, String> {
        let mut memo: BTreeMap<&str, u8> = BTreeMap::new();
        for name in self.fs.keys() {
            self.mask_of(raw, name, &mut memo, 0)?;
        }
        Ok(memo.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn mask_of<'s>(
        &'s self,
        raw: &BTreeMap<String, u8>,
        name: &str,
        memo: &mut BTreeMap<&'s str, u8>,
        depth: u32,
    ) -> Result<u8, String> {
        if let Some(m) = memo.get(name) {
            return Ok(*m);
        }
        if depth > 32 {
            return Err(format!("цикл признаков через {name}"));
        }
        let (key, f) = self
            .fs
            .get_key_value(name)
            .ok_or_else(|| format!("неизвестный признак {name}"))?;
        let mut dep = ALL;
        for d in &f.depends_on {
            dep &= self.mask_of(raw, d, memo, depth + 1)?;
        }
        let mut m = raw.get(name).copied().unwrap_or(0);
        for i in &f.implied_by {
            m |= self.mask_of(raw, i, memo, depth + 1)?;
        }
        memo.insert(key, m & dep);
        Ok(m & dep)
    }
}
