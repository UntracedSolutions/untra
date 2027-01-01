//! UI-локаль Chrome (`locale.ui`, ADR 117): локаль ресурсов браузера, которую рендерер берёт как
//! ICU default (`content/renderer/renderer_main.cc` `SetDefaultIcuLocale`) и по которой отвечает
//! `Intl.*.resolvedOptions().locale`. Она не равна `navigator.language` (первый из accept-languages).
//!
//! Перенос `l10n_util::GetApplicationLocaleInternal` (`ui/base/l10n/l10n_util.cc:210-242`):
//! точное совпадение с локалью, для которой есть pak, иначе ближайшая по графу
//! `LanguageTagMatcher` (`base/i18n/language_tag_matcher.cc`, `ui/base/l10n/chromium_language_matcher.cc`),
//! иначе `en-US`. Цепочки отката ICU4X (`LocaleFallbacker`) в проекте недоступны: ниже их результат для
//! языков со специальными рёбрами (en, es, pt, zh) задан таблицами CLDR `parentLocales`, остальные языки
//! сводятся к языку без региона; ожидания проверены по `ui/base/l10n/l10n_util_unittest.cc:305-470`.

/// Локали Chrome 157 для Windows/desktop: `all_chrome_locales` минус `extended_locales`
/// (`build/config/locales.gni:36-109` и `:146-173`; `platform_pak_locales -= extended_locales` на `:187`;
/// у Windows своих добавок нет, псевдолокали `ar-XB`/`en-XA` не входят — `enable_pseudolocales` выключен).
pub const UI_LOCALES: &[&str] = &[
    "af", "am", "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "en-GB", "en-US", "es", "es-419",
    "et", "fa", "fi", "fil", "fr", "gu", "he", "hi", "hr", "hu", "id", "it", "ja", "kn", "ko", "lt",
    "lv", "ml", "mr", "ms", "nb", "nl", "pl", "pt-BR", "pt-PT", "ro", "ru", "sk", "sl", "sr", "sv",
    "sw", "ta", "te", "th", "tr", "uk", "ur", "vi", "zh-CN", "zh-TW",
];

/// Запасная локаль (`l10n_util.cc:241`).
pub const FALLBACK: &str = "en-US";

/// Дети `en-001` и `en-150` в `parentLocales` CLDR (ревизия ICU из DEPS 157,
/// `icu/source/data/misc/supplementalData.txt:19100-19260`: `en_001`, `en_150`; `en_IN{hi_Latn}`) и ручное
/// ребро `en-CA → en-GB` (`language_tag_matcher.cc:134`). Цепочка `en-XX → en-001 → en` приводит к `en-GB`
/// (`en-001 → en-GB` 0,8); все остальные регионы — к `en → en-US` (0,8 против 0,9 у `en-GB`, `:92-100`).
const EN_GB: &[&str] = &[
    "001", "150", "AG", "AI", "AU", "BB", "BM", "BS", "BW", "BZ", "CA", "CC", "CK", "CM", "CX", "CY",
    "DG", "DM", "ER", "FJ", "FK", "FM", "GB", "GD", "GG", "GH", "GI", "GM", "GS", "GY", "HK", "ID",
    "IE", "IL", "IM", "IN", "IO", "JE", "JM", "KE", "KI", "KN", "KY", "LC", "LS", "MG", "MO", "MS",
    "MT", "MU", "MV", "MW", "MY", "NA", "NF", "NG", "NR", "NU", "NZ", "PG", "PK", "PN", "PW", "RW",
    "SB", "SC", "SD", "SG", "SH", "SL", "SS", "SX", "SZ", "TC", "TK", "TO", "TT", "TV", "TZ", "UG",
    "VC", "VG", "VU", "WS", "ZA", "ZM", "ZW",
    // en_150
    "AT", "BE", "CH", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GE", "HU", "IT", "LT", "LV", "NL",
    "NO", "PL", "PT", "RO", "SE", "SI", "SK", "UA",
];
/// Ручные рёбра `en-PH`, `en-LR → en-US` (`language_tag_matcher.cc:130-131`); `en-LR` входит и в `en_001`,
/// но ребро ручное и берётся первым (`closest_supported_tag` находит узел до отката).
const EN_US_MANUAL: &[&str] = &["PH", "LR"];
/// Дети `es_419` (`supplementalData.txt`, `es_419{…}`); остальные `es-XX` → `es`.
const ES_419: &[&str] = &[
    "419", "AR", "BO", "BR", "BZ", "CL", "CO", "CR", "CU", "DO", "EC", "GT", "HN", "JP", "MX", "NI",
    "PA", "PE", "PR", "PY", "SV", "US", "UY", "VE",
];
/// Дети `pt_PT` (`pt_PT{…}`) и сама `pt-PT`; остальные `pt-XX` → `pt` → `pt-BR` (0,8).
const PT_PT: &[&str] = &[
    "AO", "CH", "CV", "FR", "GQ", "GW", "LU", "MO", "MZ", "PT", "ST", "TL",
];
/// Основное письмо языков из `UI_LOCALES` (CLDR likelySubtags); у остальных — `Latn`.
const SCRIPTS: &[(&str, &str)] = &[
    ("am", "ethi"), ("ar", "arab"), ("bg", "cyrl"), ("bn", "beng"), ("el", "grek"), ("fa", "arab"),
    ("gu", "gujr"), ("he", "hebr"), ("hi", "deva"), ("ja", "jpan"), ("kn", "knda"), ("ko", "kore"),
    ("ml", "mlym"), ("mr", "deva"), ("ru", "cyrl"), ("sr", "cyrl"), ("ta", "taml"), ("te", "telu"),
    ("th", "thai"), ("uk", "cyrl"), ("ur", "arab"),
];
/// Регионы с традиционным письмом у китайского без явного письма (родитель `zh-Hant`).
const ZH_HANT: &[&str] = &["HK", "MO", "TW"];

/// Канонические языки ICU (`iw`→`he`, `in`→`id`, `tl`→`fil`, `no`→`nb`; тесты `l10n_util_unittest.cc:431-465`).
fn language_alias(l: &str) -> &str {
    match l {
        "iw" => "he",
        "in" => "id",
        "tl" => "fil",
        "no" | "nn" => "nb",
        "ht" => "fr",
        other => other,
    }
}

/// UI-локаль Chrome для языка пользователя (`locale.languages[0]`).
pub fn ui_locale(lang: &str) -> String {
    let norm = lang.replace('_', "-");
    let mut parts = norm.split('-');
    let language = parts.next().unwrap_or("").to_ascii_lowercase();
    let language = language_alias(&language).to_string();
    let mut script = None;
    let mut region = None;
    for p in parts {
        if p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic()) && script.is_none() {
            script = Some(p.to_ascii_lowercase());
        } else if (p.len() == 2 && p.bytes().all(|b| b.is_ascii_alphabetic()))
            || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
        {
            region.get_or_insert(p.to_ascii_uppercase());
        }
    }
    let region = region.as_deref();
    let exact = |s: &str| UI_LOCALES.contains(&s).then(|| s.to_string());
    let hit = |r: &[&str]| region.is_some_and(|x| r.contains(&x));
    // Письмо, неосновное для языка, обрывает цепочку отката ICU4X в `und` (→ `en-US`); исключения —
    // `zh` (письмо задаёт `Hans`/`Hant`) и `hi-Latn` (`en_IN{hi_Latn}` → `en-IN` → `en-001` → `en-GB`).
    let default_script = SCRIPTS
        .iter()
        .find(|(l, _)| *l == language)
        .map_or("latn", |(_, sc)| sc);
    let found = match language.as_str() {
        "hi" if script.as_deref() == Some("latn") => Some("en-GB"),
        "zh" => match script.as_deref() {
            Some("hant") => Some("zh-TW"),
            Some("hans") => Some("zh-CN"),
            Some(_) => None,
            None if hit(ZH_HANT) => Some("zh-TW"),
            None => Some("zh-CN"),
        },
        _ if script.as_deref().is_some_and(|sc| sc != default_script) => {
            return FALLBACK.to_string();
        }
        "en" => match region {
            Some("GB") => Some("en-GB"),
            Some(r) if EN_US_MANUAL.contains(&r) => Some("en-US"),
            Some(r) if EN_GB.contains(&r) => Some("en-GB"),
            _ => Some("en-US"),
        },
        "es" if hit(ES_419) => Some("es-419"),
        "es" => Some("es"),
        "pt" if hit(PT_PT) => Some("pt-PT"),
        "pt" => Some("pt-BR"),
        _ => None,
    };
    found
        .map(str::to_string)
        .or_else(|| exact(&language))
        .unwrap_or_else(|| FALLBACK.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_chromium_l10n_util_unittest() {
        // (ввод, ожидание) — `ui/base/l10n/l10n_util_unittest.cc`.
        let cases = [
            ("ru-RU", "ru"),
            ("en-US", "en-US"),
            ("en-GB", "en-GB"),
            ("de-DE", "de"),
            ("pt-BR", "pt-BR"),
            ("es-MX", "es-419"),
            ("zh-HK", "zh-TW"),
            ("fr-CA", "fr"),
            ("es-AR", "es-419"),
            ("es-ES", "es"),
            ("es", "es"),
            ("pt-PT", "pt-PT"),
            ("pt-AO", "pt-PT"),
            ("pt", "pt-BR"),
            ("zh-MO", "zh-TW"),
            ("zh-SG", "zh-CN"),
            ("zh", "zh-CN"),
            ("en-CA", "en-GB"),
            ("en-AU", "en-GB"),
            ("en-NZ", "en-GB"),
            ("en-ZA", "en-GB"),
            ("en-LR", "en-US"),
            ("en-PH", "en-US"),
            ("iw", "he"),
            ("tl", "fil"),
            ("no", "nb"),
            ("ca-ES", "ca"),
            ("xx", "en-US"),
            ("en", "en-US"),
            // регионы без родителя en-001: en → en-US; дети en-001/en-150 → en-GB
            ("en-JP", "en-US"),
            ("en-FR", "en-GB"),
            ("en-IN", "en-GB"),
            ("en-DE", "en-GB"),
            ("en-AS", "en-US"),
            ("en-001", "en-GB"),
            // неосновное письмо → und → en-US; hi_Latn → en_IN → en_001 → en-GB
            ("sr-Latn-RS", "en-US"),
            ("ms-Arab", "en-US"),
            ("hi-Latn", "en-GB"),
            ("sr-Cyrl-RS", "sr"),
            ("zh-Hant-HK", "zh-TW"),
            ("zh-Hans-SG", "zh-CN"),
            ("es-JP", "es-419"),
            ("pt-FR", "pt-PT"),
            ("nn", "nb"),
        ];
        for (lang, want) in cases {
            assert_eq!(ui_locale(lang), want, "{lang}");
        }
    }

    #[test]
    fn result_is_always_in_list() {
        for l in [
            "ru-RU", "ja", "ko-KR", "ar-EG", "uz-UZ", "sr-Latn-RS", "zh-Hant-TW", "xx-YY", "",
        ] {
            assert!(UI_LOCALES.contains(&ui_locale(l).as_str()), "{l}");
        }
    }

    #[test]
    fn list_is_sorted_unique_without_extended() {
        let mut v = UI_LOCALES.to_vec();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), UI_LOCALES.len());
        for x in ["zh-HK", "fr-CA", "sr-Latn", "cy", "en-XA"] {
            assert!(!UI_LOCALES.contains(&x), "{x}");
        }
    }
}
