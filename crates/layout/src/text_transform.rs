use untra_css::{PropertyId as P, ValueId as K};
use untra_style::ComputedStyle;

/// `text-transform` стиля, меняющий регистр (`uppercase`, `lowercase`, `capitalize`).
pub fn kind(style: &ComputedStyle) -> Option<K> {
    crate::convert::ident(style, P::TextTransform)
        .filter(|k| matches!(k, K::Uppercase | K::Lowercase | K::Capitalize))
}

/// Преобразованный текст без турецких правил (как в раскладке) и на каждый его символ — смещение
/// UTF-16 исходного символа в `s`, последним — длина `s` (Blink `TextOffsetMap`). Позиция внутри
/// расширения (`ß` → `S|S`) — начало исходного символа.
pub fn mapped(s: &str, tt: K, prev: char) -> (String, Vec<u32>) {
    let mut offsets = Vec::with_capacity(s.len() + 1);
    let mut at = 0;
    for c in s.chars() {
        let n = transform(c.encode_utf8(&mut [0; 4]), tt, false, prev).chars().count();
        offsets.extend(std::iter::repeat_n(at, n));
        at += c.len_utf16() as u32;
    }
    offsets.push(at);
    (transform(s, tt, false, prev), offsets)
}

/// `text-transform` (`uppercase`, `lowercase`, `capitalize`), Blink `ComputedStyle::ApplyTextTransform`
/// (core/style/computed_style.cc:1956); `prev` — символ перед текстом. Общее отображение раскладки и
/// `innerText`.
pub fn transform(s: &str, tt: K, turkic: bool, prev: char) -> String {
    match tt {
        // `DisableNewGeorgianCapitalLetters`: мтаврули в результате — обратно в мхедрули.
        K::Uppercase => s
            .chars()
            .flat_map(|c| if turkic && c == 'i' { 'İ'.to_uppercase() } else { c.to_uppercase() })
            .map(|c| match c {
                '\u{1C90}'..='\u{1CBF}' => char::from_u32(u32::from(c) - 0xBC0).unwrap_or(c),
                c => c,
            })
            .collect(),
        K::Lowercase => {
            let s: String = if turkic {
                s.chars().map(|c| match c {
                    'I' => 'ı',
                    'İ' => 'i',
                    c => c,
                }).collect()
            } else {
                s.to_string()
            };
            s.to_lowercase()
        }
        K::Capitalize => capitalize(s, turkic, prev),
        _ => s.to_string(),
    }
}

/// Blink `Capitalize` (platform/text/capitalize.cc:128): первый знак каждого слова — в заглавный
/// (`ToTitleCase`, один знак в один: `ß` остаётся). Границы слов ICU (UAX #29) — приближённо: буквы,
/// цифры, `_` и диакритика слитны; апостроф и точка внутри слова его не рвут.
fn capitalize(s: &str, turkic: bool, prev: char) -> String {
    let mut out = String::with_capacity(s.len());
    let (mut prev2, mut prev) = (' ', prev);
    for c in s.chars() {
        // Прозрачные для границ слов (WB4): диакритика, ZWNJ/ZWJ, мягкий перенос.
        if matches!(c, '\u{AD}' | '\u{300}'..='\u{36F}' | '\u{200C}' | '\u{200D}') {
            out.push(c);
            continue;
        }
        if joins(prev2, prev, c) {
            out.push(c);
        } else if turkic && c == 'i' {
            out.push('İ');
        } else {
            out.push(title_case(c));
        }
        (prev2, prev) = (prev, c);
    }
    out
}

/// Нет границы слова между `prev` и `c`.
fn joins(prev2: char, prev: char, c: char) -> bool {
    // Иероглиф и кана — отдельные слова ICU: латиница после них начинает новое.
    let word = |c: char| {
        (c.is_alphanumeric() || matches!(c, '_' | '\u{300}'..='\u{36F}'))
            && !matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
                | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
    };
    let letters = prev2.is_alphabetic() && c.is_alphabetic();
    let digits = prev2.is_numeric() && c.is_numeric();
    word(prev)
        || match prev {
            '\'' | '.' | '\u{2018}' | '\u{2019}' | '\u{2024}' | '\u{FF07}' | '\u{FF0E}' => letters || digits,
            '\u{B7}' | '\u{2027}' => letters,
            ',' | ';' => digits,
            _ => false,
        }
}

/// `u_totitle`: простое отображение в заглавный; грузинские мхедрули не меняются.
fn title_case(c: char) -> char {
    let same = |n: u32| char::from_u32(n).unwrap_or(c);
    match u32::from(c) {
        // Диграфы `Ǆ ǅ ǆ` и т. п. — в средний, «титульный» вид.
        n @ 0x1C4..=0x1CC => same((n - 0x1C4) / 3 * 3 + 0x1C5),
        0x1F1..=0x1F3 => '\u{1F2}',
        0x10D0..=0x10FF => c,
        // Греческие с подписной йотой: полное отображение из двух знаков, простое — из одного.
        n @ 0x1F80..=0x1FAF => same(n | 8),
        0x1FB3 => '\u{1FBC}',
        0x1FC3 => '\u{1FCC}',
        0x1FF3 => '\u{1FFC}',
        _ => {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        }
    }
}
