// Copyright (C) 2006, 2007 Apple Computer, Inc.
// Copyright (C) 2006, 2008 Apple Inc. All rights reserved.
// Copyright (C) 2007 Nicholas Shanks <webkit@nickshanks.com>
// Copyright (c) 2006, 2007, 2008, 2009, 2012 Google Inc. All rights reserved.
// Copyright (C) 2013 Google, Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

//! Подбор имени семейства как Blink на Windows: подстановки имён и суффиксы веса и ширины.
//! Применяется только для профиля Windows (`Fonts::windows_rules`).
//!
//! Источник: `third_party/blink/renderer/platform/fonts/alternate_font_family.h` (Chromium
//! 157.0.8103.78) и `win/font_cache_skia_win.cc`.

use crate::win_script_data as sd;

/// `AdjustFamilyNameToAvoidUnsupportedFonts` (alternate_font_family.h:50-69, `IS_WIN`), вызывается
/// `FontCache` до подбора (font_cache.cc:184, 204).
pub(crate) fn adjust(family: &str) -> &str {
    let is = |n: &str| family.eq_ignore_ascii_case(n);
    if is("Courier") {
        "Courier New"
    } else if is("MS Sans Serif") {
        "Microsoft Sans Serif"
    } else if is("MS Serif") || is("Times") {
        "Times New Roman"
    } else {
        family
    }
}

/// `AlternateFamilyName` (alternate_font_family.h:72-103; `Courier New` -> `Courier` только не на
/// Windows). Вызывается, когда семейство не найдено (font_platform_data_cache.cc:76-100).
pub(crate) fn alternate(family: &str) -> Option<&'static str> {
    let is = |n: &str| family.eq_ignore_ascii_case(n);
    if is("Courier") {
        Some("Courier New")
    } else if is("Times") {
        Some("Times New Roman")
    } else if is("Times New Roman") {
        Some("Times")
    } else if is("Arial") {
        Some("Helvetica")
    } else if is("Helvetica") {
        Some("Arial")
    } else {
        None
    }
}

/// `TypefacesHasWeightSuffix` (font_cache_skia_win.cc:332-368): имя без суффикса и вес.
pub(crate) fn weight_suffix(family: &str) -> Option<(&str, i32)> {
    const TABLE: [(&str, i32); 12] = [
        (" thin", 100),
        (" extralight", 200),
        (" ultralight", 200),
        (" light", 300),
        (" regular", 400),
        (" medium", 500),
        (" demibold", 600),
        (" semibold", 600),
        (" extrabold", 800),
        (" ultrabold", 800),
        (" black", 900),
        (" heavy", 900),
    ];
    strip(family, &TABLE)
}

/// `TypefacesHasStretchSuffix` (font_cache_skia_win.cc:370-404): имя без суффикса и ширина по
/// шкале `SkFontStyle::Width` (1 — ultra-condensed … 9 — ultra-expanded).
pub(crate) fn stretch_suffix(family: &str) -> Option<(&str, i32)> {
    const TABLE: [(&str, i32); 9] = [
        (" ultracondensed", 1),
        (" extracondensed", 2),
        (" condensed", 3),
        (" narrow", 3),
        (" semicondensed", 4),
        (" semiexpanded", 6),
        (" expanded", 7),
        (" extraexpanded", 8),
        (" ultraexpanded", 9),
    ];
    strip(family, &TABLE)
}

fn strip<'a>(family: &'a str, table: &[(&str, i32)]) -> Option<(&'a str, i32)> {
    let lower = family.to_ascii_lowercase();
    table.iter().find(|(suffix, _)| lower.ends_with(suffix)).map(|(suffix, v)| (&family[..family.len() - suffix.len()], *v))
}

/// Семейство по блоку Юникода (`GetFontBasedOnUnicodeBlock`, win/font_fallback_win.cc:410-446):
/// эмодзи и математика — первый установленный кандидат ([`first_available`]); `kSymbolFont`
/// (:426-428) возвращается без проверки наличия, как у Blink (нет шрифта — дальше `kCommonFonts`).
/// Блок проверяется раньше письменности. Цветной эмодзи Blink берёт только при эмодзи-представлении —
/// здесь текстовое (`GetMonoEmojiFont`, :386).
pub(crate) fn block_family(c: char, installed: &impl Fn(&str) -> bool) -> Option<&'static str> {
    match c as u32 {
        // UBLOCK_EMOTICONS, UBLOCK_ENCLOSED_ALPHANUMERIC_SUPPLEMENT (:413-417).
        0x1F600..=0x1F64F | 0x1F100..=0x1F1FF => first_available(sd::MONO_EMOJI_FONTS, installed),
        // UBLOCK_PLAYING_CARDS, MISCELLANEOUS_SYMBOLS, MISCELLANEOUS_SYMBOLS_AND_ARROWS,
        // MISCELLANEOUS_SYMBOLS_AND_PICTOGRAPHS, TRANSPORT_AND_MAP_SYMBOLS, ALCHEMICAL_SYMBOLS,
        // DINGBATS, GOTHIC (:418-428).
        0x1F0A0..=0x1F0FF | 0x2600..=0x26FF | 0x2B00..=0x2BFF | 0x1F300..=0x1F5FF | 0x1F680..=0x1F6FF
        | 0x1F700..=0x1F77F | 0x2700..=0x27BF | 0x10330..=0x1034F => Some("Segoe UI Symbol"),
        // UBLOCK_ARROWS, MATHEMATICAL_OPERATORS, MISCELLANEOUS_TECHNICAL, GEOMETRIC_SHAPES,
        // MISCELLANEOUS_MATHEMATICAL_SYMBOLS_A, SUPPLEMENTAL_ARROWS_A/B, MISCELLANEOUS_MATHEMATICAL_SYMBOLS_B,
        // SUPPLEMENTAL_MATHEMATICAL_OPERATORS, MATHEMATICAL_ALPHANUMERIC_SYMBOLS,
        // ARABIC_MATHEMATICAL_ALPHABETIC_SYMBOLS, GEOMETRIC_SHAPES_EXTENDED (:430-442): `GetMathFont`.
        0x2190..=0x23FF | 0x25A0..=0x25FF | 0x27C0..=0x27FF | 0x2900..=0x2AFF | 0x1D400..=0x1D7FF
        | 0x1EE00..=0x1EEFF | 0x1F780..=0x1F7FF => first_available(sd::MATH_FONTS, installed),
        _ => None,
    }
}

/// `unicode::IsEmoji` (character_emoji.cc:319): свойство Emoji.
fn is_emoji(u: u32) -> bool {
    let i = sd::EMOJI.partition_point(|e| e.1 < u);
    sd::EMOJI.get(i).is_some_and(|e| e.0 <= u)
}

/// Языки, из которых Blink выбирает язык для Han (`LayoutLocale::LocaleForHan`, layout_locale.cc:233)
/// и локаль ICU по умолчанию. Всё — из профиля (`locale.languages`, `locale.ui`), как задаёт вызывающий.
#[derive(Debug, Clone, Default)]
pub(crate) struct Locales {
    /// `current_accept_languages`, по порядку.
    pub accept: Vec<String>,
    /// UI-локаль браузера: `LayoutLocale::GetDefault()`, `GetSystem()` и `icu::Locale::getDefault()`.
    pub ui: String,
}

/// `FirstAvailableFont` (font_fallback_win.cc:62): первый кандидат, который есть в системе
/// (`installed`; у нас — профиль).
pub(crate) fn first_available(candidates: &'static [&'static str], installed: impl Fn(&str) -> bool) -> Option<&'static str> {
    candidates.iter().copied().find(|n| installed(n))
}

/// `Character::GetScriptBasedOnUnicodeBlock` (platform/text/character.cc:320-352).
fn script_by_block(u: u32) -> u8 {
    match u {
        0x3000..=0x303F => sd::HAN,
        0x3040..=0x30FF => sd::KATAKANA_OR_HIRAGANA,
        0x0600..=0x06FF => sd::ARABIC,
        0x0E00..=0x0E7F => sd::THAI,
        0x0370..=0x03FF => sd::GREEK,
        0x0900..=0x097F => sd::DEVANAGARI,
        0x0530..=0x058F => sd::ARMENIAN,
        0x10A0..=0x10FF => sd::GEORGIAN,
        0x0C80..=0x0CFF => sd::KANNADA,
        0x10330..=0x1034F => sd::GOTHIC,
        _ => sd::COMMON,
    }
}

/// `uscript_getScript`: Script символа из таблицы ICU; нет в таблице — Unknown (103), как у ICU.
fn script_of(u: u32) -> u8 {
    let i = sd::SCRIPTS.partition_point(|e| e.1 < u);
    sd::SCRIPTS.get(i).filter(|e| e.0 <= u).map_or(103, |e| e.2)
}

/// Письменность Han у языка (`LayoutLocale::GetScriptForHan` при `HasScriptForHan`): `ja`/`ko`/`zh`
/// по `lang_script`, иначе подтеги по порядку (`ScriptCodeForHanFromSubtags`,
/// locale_to_script_mapping.cc:494-520): регион (`ScriptCodeForHanFromRegion` :459) из двух букв,
/// письменность из четырёх букв, если она однозначная Han (`IsUnambiguousHanScript`).
fn han_script_for_lang(lang: &str) -> Option<u8> {
    if let Some(l) = lang_script(lang) {
        return Some(match l {
            "Jpan" => sd::KATAKANA_OR_HIRAGANA,
            "Kore" => sd::HANGUL,
            "Hant" => sd::TRADITIONAL_HAN,
            _ => sd::SIMPLIFIED_HAN,
        });
    }
    let l = lang.to_ascii_lowercase().replace('_', "-");
    l.split('-').skip(1).find_map(|p| match p {
        "hk" | "mo" | "tw" | "hant" => Some(sd::TRADITIONAL_HAN),
        "jp" | "hrkt" => Some(sd::KATAKANA_OR_HIRAGANA),
        "kr" | "hang" => Some(sd::HANGUL),
        "hans" => Some(sd::SIMPLIFIED_HAN),
        _ => None,
    })
}

/// `LayoutLocale::LocaleForHan` (layout_locale.cc:233-264): язык узла, затем языки приёма по
/// порядку, затем язык браузера и системы (оба — `locale.ui`), первый с письменностью Han.
/// Нет ни одного — `None`: Han остаётся `USCRIPT_HAN`.
fn locale_for_han(lang: Option<&str>, locales: &Locales) -> Option<u8> {
    lang.into_iter()
        .chain(locales.accept.iter().map(|s| s.trim()))
        .chain([locales.ui.as_str(); 2])
        .find_map(han_script_for_lang)
}

/// `GetFontFamilyForScript` (font_fallback_win.cc:465-496): первый установленный кандидат
/// письменности из `InitializeScriptFontMap`; Han — по письменности языка системы (упрощённая,
/// :299-305); для `monospace` Arabic и Hebrew — «courier new» без проверки наличия (:473, :55).
fn family_for_script(script: u8, monospace: bool, installed: &impl Fn(&str) -> bool) -> Option<&'static str> {
    if monospace && (script == sd::ARABIC || script == sd::HEBREW) {
        return Some("courier new");
    }
    let script = if script == sd::HAN { sd::SIMPLIFIED_HAN } else { script };
    let i = sd::SCRIPT_FAMILIES.binary_search_by_key(&script, |e| e.0).ok()?;
    first_available(sd::SCRIPT_FAMILIES[i].1, installed)
}

/// `GetFallbackFamily` (font_fallback_win.cc:506-613) для `kText`, с шагом
/// `PlatformFallbackFontForCharacter` (font_cache_skia_win.cc:279-283: текстовый символ со свойством
/// Emoji получает приоритет `kEmojiText`): имя семейства запасного шрифта и признак
/// `script_out == USCRIPT_HAN` (его читает `GetFallbackFamilyNameFromHardcodedChoices`: Han —
/// `kCjkFonts`, иначе `kCommonFonts`). `installed` — есть ли семейство в профиле; `monospace` —
/// родовое семейство описания; `lang` — язык узла; `locales` — языки профиля. Порядок: эмодзи
/// или блок -> письменность (BMP) -> имена по плоскости -> «lucida sans unicode».
pub(crate) fn fallback_family(
    c: char,
    monospace: bool,
    lang: Option<&str>,
    locales: &Locales,
    installed: impl Fn(&str) -> bool,
) -> (&'static str, bool) {
    let u = c as u32;
    let by_priority = if is_emoji(u) { first_available(sd::MONO_EMOJI_FONTS, &installed) } else { block_family(c, &installed) };
    if let Some(f) = by_priority {
        return (f, false);
    }
    // `GetScript`: Common, Inherited и ошибка — по блоку.
    let mut script = script_of(u);
    if script <= sd::INHERITED {
        script = script_by_block(u);
    }
    if 0xFF00 < u && u < 0xFF5F {
        script = sd::HAN;
    }
    if script == sd::COMMON {
        script = script_by_block(u);
    }
    if script == sd::HAN
        && let Some(h) = locale_for_han(lang, locales)
    {
        script = h;
    }
    let han = script == sd::HAN;
    if u <= 0xFFFF
        && let Some(f) = family_for_script(script, monospace, &installed)
    {
        return (f, han);
    }
    let plane = match u >> 16 {
        1 => "code2001",
        2 if (0x2EBF0..=0x2EE5F).contains(&u) => "simsun-extg",
        // `icu::Locale::getDefault() == icu::Locale::getTraditionalChinese()` (:591).
        2 if locales.ui.replace('_', "-").eq_ignore_ascii_case("zh-TW") => "pmingliu-extb",
        2 => "simsun-extb",
        3 => "simsun-extg",
        _ => "lucida sans unicode",
    };
    (plane, han)
}

/// `kCjkFonts` (font_cache_skia_win.cc:185): для Han, по порядку; глиф проверяется у каждого.
pub(crate) const CJK_FONTS: [&str; 10] = [
    "arial unicode ms", "ms pgothic", "simsun", "gulim", "pmingliu", "wenquanyi zen hei",
    "ar pl shanheisun uni", "ar pl zenkai uni", "han nom a", "code2000",
];

/// `kCommonFonts` (там же, :201; «dejavu sasns» — опечатка Blink, сохранена).
pub(crate) const COMMON_FONTS: [&str; 16] = [
    "tahoma", "arial unicode ms", "lucida sans unicode", "microsoft sans serif", "palatino linotype",
    "dejavu serif", "dejavu sasns", "freeserif", "freesans", "gentium", "gentiumalt", "ms pgothic",
    "simsun", "gulim", "pmingliu", "code2000",
];

/// `GetFallbackFamilyNameFromHardcodedChoices` (font_cache_skia_win.cc:159-224): семейство
/// `GetFallbackFamily`, если в нём есть глиф (`has`); иначе первое с глифом из `kCjkFonts`
/// (`script_out == Han`) или `kCommonFonts`.
pub(crate) fn fallback_choice(
    c: char,
    monospace: bool,
    lang: Option<&str>,
    locales: &Locales,
    installed: impl Fn(&str) -> bool,
    has: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    let (family, han) = fallback_family(c, monospace, lang, locales, installed);
    if has(family) {
        return Some(family);
    }
    let hardcoded: &[&'static str] = if han { &CJK_FONTS } else { &COMMON_FONTS };
    hardcoded.iter().copied().find(|n| has(n))
}

/// Han по блокам (ICU `uscript_getScript`), включая полноширинный ASCII U+FF01..U+FF5E
/// (`GetFallbackFamily`: «use the font for Han»).
pub(crate) fn is_han(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x2FDF | 0x3005 | 0x3007 | 0x3021..=0x3029 | 0x3038..=0x303B | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF01..=0xFF5E | 0x20000..=0x323AF)
}

/// Ключ письменности (ISO 15924) символа в `fonts.fallback`: приближение по блокам Юникода
/// (ICU `uscript_getScript` в крейте нет), как `script_fonts`. Общие знаки, цифры, стрелки и
/// письменности вне перечисленных — `None`: эталон записи для них не снимал.
pub(crate) fn script_key(c: char) -> Option<&'static str> {
    Some(match c as u32 {
        0x00D7 | 0x00F7 => return None,
        0x0041..=0x005A | 0x0061..=0x007A | 0x00C0..=0x024F | 0x1E00..=0x1EFF => "Latn",
        0x0370..=0x03FF | 0x1F00..=0x1FFF => "Grek",
        0x0400..=0x052F => "Cyrl",
        0x0530..=0x058F => "Armn",
        0x0590..=0x05FF => "Hebr",
        0x0600..=0x06FF | 0x0750..=0x077F => "Arab",
        0x0700..=0x074F => "Syrc",
        0x0780..=0x07BF => "Thaa",
        0x0900..=0x097F => "Deva",
        0x0980..=0x09FF => "Beng",
        0x0A00..=0x0A7F => "Guru",
        0x0A80..=0x0AFF => "Gujr",
        0x0B80..=0x0BFF => "Taml",
        0x0C00..=0x0C7F => "Telu",
        0x0C80..=0x0CFF => "Knda",
        0x0D00..=0x0D7F => "Mlym",
        0x0D80..=0x0DFF => "Sinh",
        0x0E00..=0x0E7F => "Thai",
        0x0E80..=0x0EFF => "Laoo",
        0x0F00..=0x0FFF => "Tibt",
        0x1000..=0x109F => "Mymr",
        0x10A0..=0x10FF => "Geor",
        0x1200..=0x137F => "Ethi",
        0x1780..=0x17FF => "Khmr",
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF => "Hang",
        // Знаки CJK (Common по ICU, включая повторы кана U+3031–3035): как у Blink
        // `GetScriptBasedOnUnicodeBlock` — весь блок Han.
        0x3000..=0x303F => "Hani",
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => "Hira",
        0x1F300..=0x1F64F | 0x1F680..=0x1F6FF | 0x1F900..=0x1F9FF | 0x1FA70..=0x1FAFF => "Zsye",
        _ if is_han(c) => "Hani",
        _ => return None,
    })
}

/// Язык текста -> письменность пробы с `lang` (`Hani:Jpan|Kore|Hans|Hant`): `ja`, `ko`,
/// `zh` (по умолчанию упрощённая, как `LayoutLocale`), `zh-Hans`/`-CN`/`-SG`, `zh-Hant`/`-TW`/`-HK`/`-MO`.
pub(crate) fn lang_script(lang: &str) -> Option<&'static str> {
    let l = lang.to_ascii_lowercase().replace('_', "-");
    let mut parts = l.split('-');
    match parts.next()? {
        "ja" => Some("Jpan"),
        "ko" => Some("Kore"),
        "zh" => {
            let rest: Vec<&str> = parts.collect();
            if rest.contains(&"hant") || rest.iter().any(|p| matches!(*p, "tw" | "hk" | "mo")) {
                Some("Hant")
            } else {
                Some("Hans")
            }
        }
        _ => None,
    }
}

/// Блоки Юникода (имена ICU, `UCHAR_BLOCK`, длинные) для ключей `block:<имя>`: по возрастанию.
const BLOCKS: &[(u32, u32, &str)] = &[
    (0x0000, 0x007F, "Basic_Latin"), (0x0080, 0x00FF, "Latin_1_Supplement"),
    (0x0100, 0x017F, "Latin_Extended_A"), (0x0180, 0x024F, "Latin_Extended_B"),
    (0x0250, 0x02AF, "IPA_Extensions"), (0x02B0, 0x02FF, "Spacing_Modifier_Letters"),
    (0x0300, 0x036F, "Combining_Diacritical_Marks"), (0x0370, 0x03FF, "Greek_And_Coptic"),
    (0x0400, 0x04FF, "Cyrillic"), (0x0500, 0x052F, "Cyrillic_Supplement"),
    (0x0530, 0x058F, "Armenian"), (0x0590, 0x05FF, "Hebrew"), (0x0600, 0x06FF, "Arabic"),
    (0x0700, 0x074F, "Syriac"), (0x0750, 0x077F, "Arabic_Supplement"), (0x0780, 0x07BF, "Thaana"),
    (0x0900, 0x097F, "Devanagari"), (0x0980, 0x09FF, "Bengali"), (0x0A00, 0x0A7F, "Gurmukhi"),
    (0x0A80, 0x0AFF, "Gujarati"), (0x0B00, 0x0B7F, "Oriya"), (0x0B80, 0x0BFF, "Tamil"),
    (0x0C00, 0x0C7F, "Telugu"), (0x0C80, 0x0CFF, "Kannada"), (0x0D00, 0x0D7F, "Malayalam"),
    (0x0D80, 0x0DFF, "Sinhala"), (0x0E00, 0x0E7F, "Thai"), (0x0E80, 0x0EFF, "Lao"),
    (0x0F00, 0x0FFF, "Tibetan"), (0x1000, 0x109F, "Myanmar"), (0x10A0, 0x10FF, "Georgian"),
    (0x1100, 0x11FF, "Hangul_Jamo"), (0x1200, 0x137F, "Ethiopic"), (0x13A0, 0x13FF, "Cherokee"),
    (0x1400, 0x167F, "Unified_Canadian_Aboriginal_Syllabics"), (0x1680, 0x169F, "Ogham"),
    (0x16A0, 0x16FF, "Runic"), (0x1780, 0x17FF, "Khmer"), (0x1800, 0x18AF, "Mongolian"),
    (0x1D00, 0x1D7F, "Phonetic_Extensions"), (0x1E00, 0x1EFF, "Latin_Extended_Additional"),
    (0x1F00, 0x1FFF, "Greek_Extended"), (0x2000, 0x206F, "General_Punctuation"),
    (0x2070, 0x209F, "Superscripts_And_Subscripts"), (0x20A0, 0x20CF, "Currency_Symbols"),
    (0x20D0, 0x20FF, "Combining_Diacritical_Marks_For_Symbols"), (0x2100, 0x214F, "Letterlike_Symbols"),
    (0x2150, 0x218F, "Number_Forms"), (0x2190, 0x21FF, "Arrows"), (0x2200, 0x22FF, "Mathematical_Operators"),
    (0x2300, 0x23FF, "Miscellaneous_Technical"), (0x2400, 0x243F, "Control_Pictures"),
    (0x2440, 0x245F, "Optical_Character_Recognition"), (0x2460, 0x24FF, "Enclosed_Alphanumerics"),
    (0x2500, 0x257F, "Box_Drawing"), (0x2580, 0x259F, "Block_Elements"), (0x25A0, 0x25FF, "Geometric_Shapes"),
    (0x2600, 0x26FF, "Miscellaneous_Symbols"), (0x2700, 0x27BF, "Dingbats"),
    (0x27C0, 0x27EF, "Miscellaneous_Mathematical_Symbols_A"), (0x27F0, 0x27FF, "Supplemental_Arrows_A"),
    (0x2800, 0x28FF, "Braille_Patterns"), (0x2900, 0x297F, "Supplemental_Arrows_B"),
    (0x2980, 0x29FF, "Miscellaneous_Mathematical_Symbols_B"), (0x2A00, 0x2AFF, "Supplemental_Mathematical_Operators"),
    (0x2B00, 0x2BFF, "Miscellaneous_Symbols_And_Arrows"), (0x2C00, 0x2C5F, "Glagolitic"),
    (0x2C60, 0x2C7F, "Latin_Extended_C"), (0x2C80, 0x2CFF, "Coptic"), (0x2E00, 0x2E7F, "Supplemental_Punctuation"),
    (0x2E80, 0x2EFF, "CJK_Radicals_Supplement"), (0x2F00, 0x2FDF, "Kangxi_Radicals"),
    (0x3000, 0x303F, "CJK_Symbols_And_Punctuation"), (0x3040, 0x309F, "Hiragana"), (0x30A0, 0x30FF, "Katakana"),
    (0x3100, 0x312F, "Bopomofo"), (0x3130, 0x318F, "Hangul_Compatibility_Jamo"), (0x3190, 0x319F, "Kanbun"),
    (0x31A0, 0x31BF, "Bopomofo_Extended"), (0x31C0, 0x31EF, "CJK_Strokes"),
    (0x31F0, 0x31FF, "Katakana_Phonetic_Extensions"), (0x3200, 0x32FF, "Enclosed_CJK_Letters_And_Months"),
    (0x3300, 0x33FF, "CJK_Compatibility"), (0x3400, 0x4DBF, "CJK_Unified_Ideographs_Extension_A"),
    (0x4DC0, 0x4DFF, "Yijing_Hexagram_Symbols"), (0x4E00, 0x9FFF, "CJK_Unified_Ideographs"),
    (0xA000, 0xA48F, "Yi_Syllables"), (0xA490, 0xA4CF, "Yi_Radicals"), (0xA720, 0xA7FF, "Latin_Extended_D"),
    (0xAC00, 0xD7AF, "Hangul_Syllables"), (0xE000, 0xF8FF, "Private_Use_Area"),
    (0xF900, 0xFAFF, "CJK_Compatibility_Ideographs"), (0xFB00, 0xFB4F, "Alphabetic_Presentation_Forms"),
    (0xFB50, 0xFDFF, "Arabic_Presentation_Forms_A"), (0xFE00, 0xFE0F, "Variation_Selectors"),
    (0xFE10, 0xFE1F, "Vertical_Forms"), (0xFE20, 0xFE2F, "Combining_Half_Marks"),
    (0xFE30, 0xFE4F, "CJK_Compatibility_Forms"), (0xFE50, 0xFE6F, "Small_Form_Variants"),
    (0xFE70, 0xFEFF, "Arabic_Presentation_Forms_B"), (0xFF00, 0xFFEF, "Halfwidth_And_Fullwidth_Forms"),
    (0xFFF0, 0xFFFF, "Specials"), (0x10330, 0x1034F, "Gothic"),
    (0x1D400, 0x1D7FF, "Mathematical_Alphanumeric_Symbols"), (0x1EE00, 0x1EEFF, "Arabic_Mathematical_Alphabetic_Symbols"),
    (0x1F000, 0x1F02F, "Mahjong_Tiles"), (0x1F030, 0x1F09F, "Domino_Tiles"), (0x1F0A0, 0x1F0FF, "Playing_Cards"),
    (0x1F100, 0x1F1FF, "Enclosed_Alphanumeric_Supplement"), (0x1F200, 0x1F2FF, "Enclosed_Ideographic_Supplement"),
    (0x1F300, 0x1F5FF, "Miscellaneous_Symbols_And_Pictographs"), (0x1F600, 0x1F64F, "Emoticons"),
    (0x1F650, 0x1F67F, "Ornamental_Dingbats"), (0x1F680, 0x1F6FF, "Transport_And_Map_Symbols"),
    (0x1F700, 0x1F77F, "Alchemical_Symbols"), (0x1F780, 0x1F7FF, "Geometric_Shapes_Extended"),
    (0x1F800, 0x1F8FF, "Supplemental_Arrows_C"), (0x1F900, 0x1F9FF, "Supplemental_Symbols_And_Pictographs"),
    (0x1FA00, 0x1FA6F, "Chess_Symbols"), (0x1FA70, 0x1FAFF, "Symbols_And_Pictographs_Extended_A"),
    (0x20000, 0x2A6DF, "CJK_Unified_Ideographs_Extension_B"), (0x2A700, 0x2B73F, "CJK_Unified_Ideographs_Extension_C"),
    (0x2B740, 0x2B81F, "CJK_Unified_Ideographs_Extension_D"), (0x2B820, 0x2CEAF, "CJK_Unified_Ideographs_Extension_E"),
    (0x2CEB0, 0x2EBEF, "CJK_Unified_Ideographs_Extension_F"), (0x2F800, 0x2FA1F, "CJK_Compatibility_Ideographs_Supplement"),
    (0x30000, 0x3134F, "CJK_Unified_Ideographs_Extension_G"), (0x31350, 0x323AF, "CJK_Unified_Ideographs_Extension_H"),
];

/// Ключ `block:<имя ICU>` блока символа; блока нет в таблице — `None`.
pub(crate) fn block_key(c: char) -> Option<String> {
    let u = c as u32;
    let i = BLOCKS.partition_point(|b| b.1 < u);
    BLOCKS.get(i).filter(|b| b.0 <= u).map(|b| format!("block:{}", b.2))
}

/// Ключ плоскости пробы: `plane:U+10330` (SMP), `U+20000` (SIP), `U+30000` (TIP).
pub(crate) fn plane_key(c: char) -> Option<&'static str> {
    match c as u32 {
        0x1_0000..=0x1_FFFF => Some("plane:U+10330"),
        0x2_0000..=0x2_FFFF => Some("plane:U+20000"),
        0x3_0000..=0x3_FFFF => Some("plane:U+30000"),
        _ => None,
    }
}

/// Ключи записи `fonts.fallback[<generic>]` для символа по порядку: `char:` -> `block:` ->
/// письменность (для Han/Kana/Hangul с известным языком — сперва `<ISO>:<Jpan|Kore|Hans|Hant>`,
/// затем голая) -> `plane:`. Новые шаги добавляются сюда.
pub(crate) fn fallback_keys(c: char, lang: Option<&str>) -> Vec<String> {
    let mut keys = vec![format!("char:U+{:04X}", c as u32)];
    keys.extend(block_key(c));
    if let Some(script) = script_key(c) {
        if matches!(script, "Hani" | "Hira" | "Hang")
            && let Some(l) = lang.and_then(lang_script)
        {
            keys.push(format!("{script}:{l}"));
        }
        keys.push(script.to_string());
    }
    keys.extend(plane_key(c).map(str::to_string));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_and_aliases_as_blink() {
        assert_eq!(weight_suffix("Segoe UI Light"), Some(("Segoe UI", 300)));
        assert_eq!(weight_suffix("Franklin Gothic MEDIUM"), Some(("Franklin Gothic", 500)));
        assert_eq!(weight_suffix("Arial"), None);
        assert_eq!(stretch_suffix("Arial Narrow"), Some(("Arial", 3)));
        assert_eq!(adjust("times"), "Times New Roman");
        assert_eq!(alternate("Helvetica"), Some("Arial"));
        assert_eq!(alternate("Courier New"), None);
    }

    /// Семейства профиля Windows эталона: установленность кандидатов Blink — только из него.
    fn reference_families() -> Vec<String> {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json")).unwrap();
        untra_profile::load(&text).unwrap().fonts.families
    }

    fn in_profile(families: &[String]) -> impl Fn(&str) -> bool + '_ {
        |n| families.iter().any(|f| f.eq_ignore_ascii_case(n))
    }

    fn locales(accept: &[&str], ui: &str) -> Locales {
        Locales { accept: accept.iter().map(|s| s.to_string()).collect(), ui: ui.to_string() }
    }

    /// Выбор по символу при профиле эталона; ожидания выписаны из таблиц `font_fallback_win.cc:133-306`
    /// вручную (кандидаты, которых в профиле нет — Noto Sans JP, Meiryo, David, Tunga, Nyala, —
    /// пропускаются).
    #[test]
    fn script_candidates_as_blink() {
        let families = reference_families();
        let installed = in_profile(&families);
        let l = Locales::default();
        let pick = |c: char| fallback_family(c, false, None, &l, &installed);
        for (c, want) in [
            ('Ж', "Times New Roman"), ('α', "Times New Roman"), ('a', "Times New Roman"),
            ('\u{0627}', "Tahoma"), ('\u{05D0}', "Segoe UI"), ('\u{0E01}', "Tahoma"),
            ('\u{AC00}', "Malgun Gothic"), ('\u{3042}', "Yu Gothic"), ('\u{30A2}', "Yu Gothic"),
            ('\u{0915}', "Nirmala UI"), ('\u{0BA4}', "Nirmala UI"), ('\u{0C95}', "Nirmala UI"),
            ('\u{0985}', "Nirmala UI"), ('\u{10D0}', "Sylfaen"), ('\u{0531}', "Segoe UI"),
            ('\u{1780}', "Leelawadee UI"), ('\u{1820}', "Mongolian Baiti"), ('\u{1000}', "Myanmar Text"),
            ('\u{A9B2}', "Javanese Text"), ('\u{1200}', "Ebrima"), ('\u{0F40}', "Microsoft Himalaya"),
            ('\u{16A0}', "Segoe UI Historic"), ('\u{13A3}', "Gadugi"), ('\u{1401}', "Gadugi"),
            ('\u{0780}', "MV Boli"), ('\u{A000}', "Microsoft Yi Baiti"), ('\u{1950}', "Microsoft Tai Le"),
            ('\u{1A00}', "Leelawadee UI"), ('\u{1980}', "Microsoft New Tai Lue"),
            ('\u{A840}', "Microsoft PhagsPa"), ('\u{07CA}', "Ebrima"), ('\u{2D30}', "Ebrima"),
            ('\u{2801}', "Segoe UI Symbol"),
            // Сирийский: ни один из кандидатов не установлен — «lucida sans unicode» (:610).
            ('\u{0710}', "lucida sans unicode"),
        ] {
            assert_eq!(pick(c), (want, false), "U+{:04X}", c as u32);
        }
        // Общие и наследуемые знаки (Common, Inherited) идут по блоку, а не по письменности (:326-333):
        // U+0300 — блок Combining Diacritical Marks, таблицы нет — «lucida sans unicode»;
        // U+0964 (Common) — блок Devanagari — Nirmala UI; U+0605 (Arabic) — Tahoma.
        assert_eq!(pick('\u{0300}'), ("lucida sans unicode", false));
        assert_eq!(pick('\u{0964}'), ("Nirmala UI", false));
        assert_eq!(pick('\u{3001}'), ("Microsoft YaHei", true));
    }

    /// Han: язык узла, затем языки приёма по порядку, затем язык браузера (`LocaleForHan`);
    /// без языка в профиле — упрощённая письменность системы и `script_out == Han` (`kCjkFonts`).
    #[test]
    fn han_follows_locale_chain() {
        let families = reference_families();
        let installed = in_profile(&families);
        let han = |lang: Option<&str>, l: &Locales| fallback_family('日', false, lang, l, &installed);
        let none = Locales::default();
        assert_eq!(han(None, &none), ("Microsoft YaHei", true));
        assert_eq!(fallback_family('\u{FF21}', false, None, &none, &installed), ("Microsoft YaHei", true));
        assert_eq!(han(Some("zh-CN"), &none), ("Microsoft YaHei", false));
        assert_eq!(han(Some("zh-TW"), &none), ("Microsoft JhengHei", false));
        assert_eq!(han(Some("ja"), &none), ("Yu Gothic", false));
        assert_eq!(han(Some("ko"), &none), ("Malgun Gothic", false));
        // Подтеги (`ScriptCodeForHanFromSubtags`): регион и письменность у не-китайского языка.
        assert_eq!(han(Some("en-JP"), &none), ("Yu Gothic", false));
        assert_eq!(han(Some("en-Hant"), &none), ("Microsoft JhengHei", false));
        assert_eq!(han(Some("en-KR"), &none), ("Malgun Gothic", false));
        // Язык узла без Han (`en`) уступает языкам профиля.
        assert_eq!(han(Some("en"), &locales(&["ja", "en"], "en-US")), ("Yu Gothic", false));
        assert_eq!(han(None, &locales(&["ru-RU", "ru", "zh-TW", "ja"], "ru")), ("Microsoft JhengHei", false));
        assert_eq!(han(None, &locales(&["ko-KR", "en-US"], "en-US")), ("Malgun Gothic", false));
        // Языки приёма без Han: язык браузера.
        assert_eq!(han(None, &locales(&["en-US", "en"], "ja")), ("Yu Gothic", false));
        // Нигде нет Han: упрощённая письменность системы, Han остаётся (`kCjkFonts`).
        assert_eq!(han(None, &locales(&["ru-RU", "ru", "en-US", "en"], "ru")), ("Microsoft YaHei", true));
    }

    /// Путь `GetFallbackFamilyNameFromHardcodedChoices`: у семейства Blink нет глифа — Han идёт в
    /// `kCjkFonts`, прочее в `kCommonFonts`.
    #[test]
    fn han_flag_selects_hardcoded_list() {
        let families = reference_families();
        let installed = in_profile(&families);
        let none = Locales::default();
        let ja = locales(&["ja"], "ja");
        // «wenquanyi zen hei» только в kCjkFonts, «tahoma» только в kCommonFonts.
        let only = |name: &'static str| move |n: &str| n == name;
        assert_eq!(fallback_choice('日', false, None, &none, &installed, only("wenquanyi zen hei")), Some("wenquanyi zen hei"));
        assert_eq!(fallback_choice('日', false, None, &none, &installed, only("tahoma")), None);
        assert_eq!(fallback_choice('日', false, None, &ja, &installed, only("wenquanyi zen hei")), None);
        assert_eq!(fallback_choice('日', false, None, &ja, &installed, only("tahoma")), Some("tahoma"));
        // Есть глиф у семейства Blink — оно и берётся.
        assert_eq!(fallback_choice('日', false, None, &none, &installed, only("Microsoft YaHei")), Some("Microsoft YaHei"));
        // Нет глифа нигде.
        assert_eq!(fallback_choice('日', false, None, &none, &installed, |_: &str| false), None);
    }

    /// Кандидат не установлен — следующий; Arabic и Hebrew для `monospace` — «courier new»;
    /// имена плоскостей и последний запасной (:567-612).
    #[test]
    fn next_candidate_courier_and_planes() {
        let families = reference_families();
        let all = in_profile(&families);
        let l = Locales::default();
        let no_tahoma = |n: &str| all(n) && n != "Tahoma";
        assert_eq!(fallback_family('\u{0627}', false, None, &l, no_tahoma).0, "Segoe UI");
        assert_eq!(fallback_family('\u{0627}', true, None, &l, &all).0, "courier new");
        assert_eq!(fallback_family('\u{05D0}', true, None, &l, &all).0, "courier new");
        assert_eq!(fallback_family('\u{0E01}', true, None, &l, &all).0, "Tahoma");
        assert_eq!(fallback_family('\u{20000}', false, None, &l, &all), ("simsun-extb", true));
        assert_eq!(fallback_family('\u{20000}', false, None, &locales(&[], "zh-TW"), &all), ("pmingliu-extb", false));
        assert_eq!(fallback_family('\u{2EBF0}', false, None, &locales(&[], "zh-TW"), &all).0, "simsun-extg");
        assert_eq!(fallback_family('\u{30000}', false, None, &l, &all).0, "simsun-extg");
        assert_eq!(fallback_family('\u{10300}', false, None, &l, &all).0, "code2001");
        assert_eq!(fallback_family('\u{0710}', false, None, &l, |_: &str| false).0, "lucida sans unicode");
        // Нет Cambria Math — второй кандидат таблицы математики.
        let no_cambria = |n: &str| all(n) && n != "Cambria Math";
        assert_eq!(fallback_family('→', false, None, &l, &all).0, "Cambria Math");
        assert_eq!(fallback_family('→', false, None, &l, no_cambria).0, "Segoe UI Symbol");
    }

    /// `kSymbolFont` возвращается без проверки наличия (:426-428): нет «Segoe UI Symbol» — семейство
    /// всё равно названо, глифа у него нет, дальше `kCommonFonts`.
    #[test]
    fn symbol_font_is_not_checked() {
        let l = Locales::default();
        assert_eq!(fallback_family('\u{2610}', false, None, &l, |_: &str| false), ("Segoe UI Symbol", false));
        assert_eq!(fallback_choice('\u{2610}', false, None, &l, |_: &str| false, |n: &str| n == "tahoma"), Some("tahoma"));
    }

    /// Эмодзи: цветной — первый установленный `kEmojiFonts` (Segoe UI Emoji), текстовый
    /// (блок Emoticons) — Segoe UI Symbol; нет первого — второй. Текстовые символы со свойством
    /// Emoji получают `kEmojiText` -> моно-шрифт (font_cache_skia_win.cc:279-283).
    #[test]
    fn emoji_candidates_from_table() {
        let families = reference_families();
        let all = in_profile(&families);
        let l = Locales::default();
        assert_eq!(first_available(sd::COLOR_EMOJI_FONTS, &all), Some("Segoe UI Emoji"));
        assert_eq!(first_available(sd::MONO_EMOJI_FONTS, &all), Some("Segoe UI Symbol"));
        let no_emoji = |n: &str| all(n) && n != "Segoe UI Emoji";
        assert_eq!(first_available(sd::COLOR_EMOJI_FONTS, no_emoji), Some("Segoe UI Symbol"));
        assert_eq!(first_available(sd::COLOR_EMOJI_FONTS, |_: &str| false), None);
        assert_eq!(fallback_family('\u{1F600}', false, None, &l, &all), ("Segoe UI Symbol", false));
        assert_eq!(fallback_family('\u{1F100}', false, None, &l, no_emoji).0, "Segoe UI Symbol");
        assert_eq!(fallback_family('\u{1F300}', false, None, &l, &all).0, "Segoe UI Symbol");
        // U+2194 (блок Arrows -> Cambria Math без шага эмодзи), U+2122 (Common) — у Chrome оба Segoe UI Symbol.
        assert_eq!(fallback_family('\u{2194}', false, None, &l, &all).0, "Segoe UI Symbol");
        assert_eq!(fallback_family('\u{2122}', false, None, &l, &all).0, "Segoe UI Symbol");
        // Нет моно-шрифта эмодзи: шаг блока пропущен (else-if), дальше письменность.
        let no_mono = |n: &str| all(n) && n != "Segoe UI Symbol" && n != "Segoe UI Emoji";
        assert_eq!(fallback_family('\u{2194}', false, None, &l, no_mono).0, "lucida sans unicode");
    }

    /// `GetFontBasedOnUnicodeBlock`: стрелки, математика, геометрические фигуры — Cambria Math,
    /// затем Segoe UI Symbol; символы, дингбаты — Segoe UI Symbol; псевдографика — таблицы нет.
    #[test]
    fn block_family_as_blink() {
        let all = |_: &str| true;
        let nothing = |_: &str| false;
        for c in ['∑', '⌘', '■', '⟦', '⟶', '⤴', '⦀', '⨀'] {
            assert_eq!(block_family(c, &all), Some("Cambria Math"), "{c}");
        }
        for c in ['☀', '✓', '⬆'] {
            assert_eq!(block_family(c, &nothing), Some("Segoe UI Symbol"), "{c}");
        }
        assert!(block_family('─', &all).is_none() && block_family('█', &all).is_none());
        assert!(is_han('日') && is_han('Ａ') && !is_han('a'));
    }

    /// Границы блоков письменности (`script_key`), блоки ICU, плоскости, язык.
    #[test]
    fn fallback_keys_by_block_script_plane() {
        assert_eq!(script_key('\u{3040}'), Some("Hira"));
        assert_eq!(script_key('\u{30FF}'), Some("Hira"));
        assert_eq!(script_key('\u{4E00}'), Some("Hani"));
        assert_eq!(script_key('\u{20000}'), Some("Hani"));
        assert_eq!(script_key('\u{AC00}'), Some("Hang"));
        assert_eq!(script_key('\u{0041}'), Some("Latn"));
        assert_eq!(script_key('\u{0400}'), Some("Cyrl"));
        assert_eq!(script_key('\u{1F600}'), Some("Zsye"));
        assert_eq!(script_key('\u{2190}'), None);
        assert_eq!(script_key('\u{D7}'), None);
        assert_eq!(script_key('\u{F7}'), None);
        for c in ['、', '。', '「', '\u{3000}'] {
            assert_eq!(script_key(c), Some("Hani"), "{c}");
        }
        assert_eq!(script_key('1'), None);
        assert_eq!(block_key('\u{2190}').as_deref(), Some("block:Arrows"));
        assert_eq!(block_key('\u{21FF}').as_deref(), Some("block:Arrows"));
        assert_eq!(block_key('\u{2200}').as_deref(), Some("block:Mathematical_Operators"));
        assert_eq!(block_key('\u{1F680}').as_deref(), Some("block:Transport_And_Map_Symbols"));
        assert_eq!(block_key('\u{0870}'), None);
        assert_eq!(plane_key('\u{10330}'), Some("plane:U+10330"));
        assert_eq!(plane_key('\u{2FFFF}'), Some("plane:U+20000"));
        assert_eq!(plane_key('\u{FFFF}'), None);
        assert_eq!(lang_script("ja-JP"), Some("Jpan"));
        assert_eq!(lang_script("zh-TW"), Some("Hant"));
        assert_eq!(lang_script("zh"), Some("Hans"));
        assert_eq!(lang_script("zh-Hant-HK"), Some("Hant"));
        assert_eq!(lang_script("en"), None);
        assert_eq!(fallback_keys('\u{4E2D}', Some("ja")), ["char:U+4E2D", "block:CJK_Unified_Ideographs", "Hani:Jpan", "Hani"]);
        assert_eq!(script_key('\u{3031}'), Some("Hani"));
        assert_eq!(fallback_keys('、', None), ["char:U+3001", "block:CJK_Symbols_And_Punctuation", "Hani"]);
        assert_eq!(fallback_keys('「', Some("ja")).last().map(String::as_str), Some("Hani"));
        assert_eq!(fallback_keys('\u{263A}', None), ["char:U+263A", "block:Miscellaneous_Symbols"]);
        assert_eq!(fallback_keys('\u{20000}', None).last().map(String::as_str), Some("plane:U+20000"));
    }
}
