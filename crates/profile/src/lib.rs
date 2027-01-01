#![forbid(unsafe_code)]
//! Профиль устройства: схема, загрузка без умолчаний, производные значения и проверка
//! согласованности (ADR 005). Подробности — `SPEC.md`.

pub mod agent;
pub mod catalog;
pub mod corpus;
pub mod derive;
pub mod edit;
pub mod fields;
pub mod from_ref;
pub mod r#gen;
pub mod gpu_custom;
mod intel_gpu;
pub mod keyboard;
pub mod pack;
pub mod rules;
mod schema;
pub mod short;
pub mod types;
pub mod ui_locale;
mod unique;
pub mod user_agent;

use sha2::{Digest, Sha256};
pub use types::Profile;

/// Схема JSON — источник правды о форме профиля.
pub const SCHEMA_JSON: &str = include_str!("../schema/profile.schema.json");

/// Поддерживаемая версия схемы.
pub const SCHEMA_VERSION: u32 = 4;

/// Нарушение: идентификатор правила (`schema`, `load`, правила из `rules`) и сообщение.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub rule: String,
    pub message: String,
}

impl Violation {
    fn new(rule: &str, message: impl Into<String>) -> Self {
        Violation {
            rule: rule.to_string(),
            message: message.into(),
        }
    }
}

/// Отказ профилю macOS (ADR 148). Проверяется до разбора в типы: иначе пользователь старого файла видел бы
/// `unknown variant` без причины и выхода.
fn removed_family(text: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct File {
        meta: Meta,
    }
    #[derive(serde::Deserialize)]
    struct Meta {
        os: Os,
    }
    #[derive(serde::Deserialize)]
    struct Os {
        family: String,
    }
    let f: File = serde_json::from_str(text).ok()?;
    (f.meta.os.family == "macos").then(|| {
        "macOS profiles were removed (ADR 148); use a Windows profile, it runs on a Mac host".to_string()
    })
}

/// Загрузка в типы, полный файл или короткий (`short`, ADR 138): пропуск или лишнее поле, неверный тип, `schema != 4` — ошибка.
pub fn load(text: &str) -> Result<Profile, String> {
    if let Some(e) = removed_family(text) {
        return Err(e);
    }
    let p: Profile = match serde_json::from_str(text) {
        Ok(p) => p,
        Err(e) => match short::parse_file(text) {
            Some(f) => {
                return serde_json::from_value(f?.expand()?).map_err(|e| format!("short profile: {e}"));
            }
            None => return Err(e.to_string()),
        },
    };
    supported_version(p)
}

fn supported_version(p: Profile) -> Result<Profile, String> {
    if p.schema != SCHEMA_VERSION {
        return Err(format!(
            "schema = {}, supported: {SCHEMA_VERSION}",
            p.schema
        ));
    }
    Ok(p)
}

/// Ошибки проверки по JSON Schema (пусто — профиль соответствует схеме).
pub fn schema_errors(value: &serde_json::Value) -> Vec<String> {
    let schema: serde_json::Value = match serde_json::from_str(SCHEMA_JSON) {
        Ok(s) => s,
        Err(e) => return vec![format!("schema cannot be parsed: {e}")],
    };
    schema::errors(&schema, value)
}

/// Хост для правила 5: архитектура машины и флаг отключения. `None` — правило не проверяется.
#[derive(Debug, Clone, Copy)]
pub struct Host {
    pub arch: types::Arch,
    pub allow_arch_mismatch: bool,
}

/// Итог проверки текста профиля.
#[derive(Debug)]
pub struct Report {
    pub profile: Option<Profile>,
    pub violations: Vec<Violation>,
}

fn add_schema_errors(v: &serde_json::Value, out: &mut Vec<Violation>) {
    out.extend(schema_errors(v).into_iter().map(|m| Violation::new("schema", m)));
}

/// Какие правила судят загруженный профиль.
#[derive(Clone, Copy, PartialEq)]
enum Rules {
    /// Только формат: с нарушением движок не работает.
    Format,
    /// Формат и согласованность.
    All,
}

/// Схема, загрузка и все правила (`rules::RULES` и `rules::FORMAT`): так судят эталоны, генератор и корпус.
pub fn validate(text: &str, host: Option<Host>) -> Report {
    check(text, host, Rules::All)
}

/// Схема, загрузка и `rules::FORMAT`: годится ли профиль движку. Так судят запуск и `set`; чужие для Chrome
/// сочетания значений — не ошибка, их называет [`lint`].
pub fn check_format(text: &str, host: Option<Host>) -> Report {
    check(text, host, Rules::Format)
}

/// Советы профилю, прошедшему [`check_format`]: чего у настоящего Chrome не бывает. Ничего не запрещают.
pub fn lint(p: &Profile) -> Vec<Violation> {
    violated(p, rules::RULES)
}

fn violated(p: &Profile, rules: &[(&str, rules::RuleFn)]) -> Vec<Violation> {
    rules
        .iter()
        .filter_map(|(id, rule)| rule(p).err().map(|m| Violation::new(id, m)))
        .collect()
}

fn check(text: &str, host: Option<Host>, set: Rules) -> Report {
    let mut violations = Vec::new();
    if let Some(e) = removed_family(text) {
        violations.push(Violation::new("load", e));
        return Report {
            profile: None,
            violations,
        };
    }
    let loaded = match unique::parse(text) {
        Err(e) => {
            violations.push(Violation::new("load", format!("not JSON: {e}")));
            return Report {
                profile: None,
                violations,
            };
        }
        Ok((v, dup)) => match short::is_short(&v).then(|| short::from_value(text, &v)?.expand()) {
            Some(Ok(v)) => {
                add_schema_errors(&v, &mut violations);
                serde_json::from_value(v).map_err(|e| format!("short profile: {e}"))
            }
            Some(Err(e)) => Err(e),
            None => {
                add_schema_errors(&v, &mut violations);
                // Второй разбор текста — только там, где он может отказать: `Value` теряет повтор ключа,
                // а текст ошибки типов содержит строку и столбец.
                if dup || !violations.is_empty() {
                    load(text)
                } else {
                    serde_json::from_value(v).map_or_else(|_| load(text), supported_version)
                }
            }
        },
    };
    let profile = match loaded {
        Ok(p) => Some(p),
        Err(e) => {
            violations.push(Violation::new("load", e));
            None
        }
    };
    if let Some(p) = &profile {
        let mut found = if set == Rules::All { violated(p, rules::RULES) } else { Vec::new() };
        for v in violated(p, rules::FORMAT) {
            if !found.iter().any(|x| x.rule == v.rule) {
                found.push(v);
            }
        }
        violations.extend(found);
        if let Some(h) = host
            && let Err(m) = rules::check_host_arch(p, h.arch, h.allow_arch_mismatch)
        {
            violations.push(Violation::new(rules::RULE_ARCH_HOST, m));
        }
    }
    Report {
        profile,
        violations,
    }
}

impl Profile {
    /// SHA-256 канонической сериализации профиля (hex); сессия хранит его вместе со ссылкой (правило 6).
    pub fn hash(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}
