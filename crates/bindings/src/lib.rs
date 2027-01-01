//! untra-bindings: привязки Web API, сгенерированные из IDL Chromium.
//!
//! Генератор — `build.rs`; вход — `third_party/chromium-data/**/*.idl` и
//! манифест `implemented.toml`. Ручная часть — преобразования WebIDL (`conv`).
//!
//! Корень крейта — уровень 3 (ADR 014 п. 4): трейты `DomTypes` и
//! `<I>Methods` без типов `v8`. Установка в изолят (`install`, `expose`) —
//! в модуле `glue`, его видит только клей (`untra-page`).
#![forbid(unsafe_code)]

mod conv;
mod observable;
mod reflect;
mod shape;

pub use conv::{construct, downcast_interface, is_constructor, microtask_checkpoint, string_sequence, to_boolean};
pub use reflect::ContentAttributes;
/// Исход безымянного именованного сеттера (Blink `NamedPropertySetterResult`):
/// `DidNotIntercept` — обычная запись свойства объекта.
pub use untra_js_core::glue::Intercept;
pub use shape::{
    ContextInfo, FIELD_PLATFORMS, HTML_FALLBACK_INTERFACE, IterKind, Platform, async_iter_pair, async_iter_value,
    html_element_interface, mathml_element_interface, set_global_privacy_control, set_unimplemented_log, stub_hits, svg_element_interface,
    take_unimplemented,
};

pub use shape::CACHED_WINDOW_DOCUMENT;
/// Ворота признаков (ADR 023): JSON одной строкой — платформа статуса и для
/// каждого признака Blink с местами в форме окна его состояние по исходникам
/// (до полевого слоя) и места, которые зависят только от него. Для инструмента
/// сопровождающего; страница его не видит.
pub const FEATURE_GATES: &str = include_str!(concat!(env!("OUT_DIR"), "/feature_gates.json"));
/// Ворота признаков для каждой платформы эталона: `{"Mac": …, "Linux": …, "Win": …}`, у каждой —
/// тот же вид, что `FEATURE_GATES` (ADR 023 п. 5: сверка полевого слоя всех каталогов эталона).
pub const FEATURE_GATES_ALL: &str = include_str!(concat!(env!("OUT_DIR"), "/feature_gates_all.json"));
/// Имена атрибутов `PerformanceTiming` в порядке IDL Chromium (генератор, `build.rs`): User Timing
/// запрещает их как имена отметок и читает по ним время навигации.
pub const PERFORMANCE_TIMING_ATTRIBUTES: &[&str] =
    include!(concat!(env!("OUT_DIR"), "/performance_timing_attributes.rs"));

// Маски платформ (бит — `Platform as u8`), на которых признак Blink включён; по имени, без
// повторов, по возрастанию имён. Те же маски решают `[RuntimeEnabled]` в генераторе.
// Пул имён и массивы чисел без указателей: таблица в `.rodata`, а не в `.data.rel.ro`.
include!(concat!(env!("OUT_DIR"), "/feature_masks.rs"));

/// Имя признака с номером `i` в `FEATURE_POOL`.
fn feature_name(i: usize) -> &'static str {
    let start = if i == 0 { 0 } else { FEATURE_ENDS[i - 1] as usize };
    &FEATURE_POOL[start..FEATURE_ENDS[i] as usize]
}

/// Включён ли признак Blink (`runtime_enabled_features`) на платформе профиля
/// (та же `Platform`, что в установке привязок). От хоста не зависит.
/// Неизвестное имя — `false`.
pub fn runtime_enabled(name: &str, platform: Platform) -> bool {
    let (mut lo, mut hi) = (0, FEATURE_BITS.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match feature_name(mid).cmp(name) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return FEATURE_BITS[mid] & platform.bit() != 0,
        }
    }
    false
}

#[cfg(test)]
mod feature_masks_tests {
    use super::*;

    /// Все поля сжатой таблицы совпадают с парами «имя, маска» генератора, порядок тот же.
    #[test]
    fn compact_feature_masks_match_source() {
        const SOURCE: &[(&str, u8)] = include!(concat!(env!("OUT_DIR"), "/feature_masks_source.rs"));
        assert_eq!(FEATURE_BITS.len(), SOURCE.len());
        assert_eq!(FEATURE_ENDS.len(), SOURCE.len());
        assert!(!SOURCE.is_empty());
        for (i, (name, mask)) in SOURCE.iter().enumerate() {
            assert_eq!(feature_name(i), *name, "имя {i}");
            assert_eq!(FEATURE_BITS[i], *mask, "маска {name}");
        }
        assert_eq!(FEATURE_ENDS.last().map(|e| *e as usize), Some(FEATURE_POOL.len()));
        for (name, mask) in SOURCE {
            for p in [Platform::Mac, Platform::Linux, Platform::Win] {
                assert_eq!(runtime_enabled(name, p), mask & p.bit() != 0, "{name}");
            }
        }
        assert!(!runtime_enabled("NoSuchFeature", Platform::Linux));
        assert!(!runtime_enabled("", Platform::Linux));
    }
}

/// Возможность Permissions Policy (`permissions_policy_features.json5` Chromium 157).
#[derive(Debug)]
pub struct PolicyFeature {
    /// Имя в заголовке, атрибуте `allow` и `document.featurePolicy` (`permissions_policy_name`).
    pub name: &'static str,
    /// Умолчание `EnableForAll`; иначе `EnableForSelf` (`feature_default`).
    pub enable_for_all: bool,
    /// `visibility: "IsolatedContext"` — только в изолированном контексте.
    pub isolated_only: bool,
    /// Признаки Blink пробных версий из `depends_on` (`pp_origin_trial_dependency_map`).
    pub origin_trial: &'static [&'static str],
    /// Прочие признаки Blink из `depends_on` (`runtime_to_permissions_policy_map`).
    pub runtime: &'static [&'static str],
}

/// Все возможности Permissions Policy в порядке json5 (генератор; ADR 036 п. 3).
pub const PERMISSIONS_POLICY_FEATURES: &[PolicyFeature] =
    include!(concat!(env!("OUT_DIR"), "/permissions_policy.rs"));

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
