//! Представление значения счётчика стилем счётчика — для `counter()`, `counters()` и текста
//! `::marker`. Написано по CSS Counter Styles 3: алгоритмы систем — §3.1 (`cyclic`, `numeric`,
//! `alphabetic`, `additive`), `range` — §3.5, знак — §3.3, `pad` — §3.6, запасной стиль
//! `decimal` — §1; предопределённые стили — §6.1–6.3, суффиксы маркеров — §3.4 и §6.
//! `counter_style.cc` Blink — LGPL (ADR 010 п. 3, ADR 040): не переносится. Стили сверх
//! перечисленных (`@counter-style`, языковые из §7) — долг (`SPEC.md`); неизвестное имя —
//! `decimal`.

/// Предел длины представления у Chrome (больше — запасной стиль); CSS Counter Styles 3 §3.1
/// разрешает предел не меньше 60.
const LENGTH_LIMIT: usize = 120;

#[derive(Clone, Copy)]
enum System {
    Cyclic,
    Numeric,
    Alphabetic,
    Additive,
}

struct Style {
    system: System,
    symbols: &'static [&'static str],
    /// Веса `additive-symbols` по убыванию (у `Additive`, парами с `symbols`).
    weights: &'static [u32],
    /// `range: a b`; `None` — `auto`.
    range: Option<(i32, i32)>,
    /// `pad: n '<символ>'`.
    pad: Option<(usize, &'static str)>,
}

const DIGITS: &[&str] = &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const LOWER: &[&str] = &[
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z",
];
const UPPER: &[&str] = &[
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];
const GREEK: &[&str] = &[
    "\u{3B1}", "\u{3B2}", "\u{3B3}", "\u{3B4}", "\u{3B5}", "\u{3B6}", "\u{3B7}", "\u{3B8}",
    "\u{3B9}", "\u{3BA}", "\u{3BB}", "\u{3BC}", "\u{3BD}", "\u{3BE}", "\u{3BF}", "\u{3C0}",
    "\u{3C1}", "\u{3C3}", "\u{3C4}", "\u{3C5}", "\u{3C6}", "\u{3C7}", "\u{3C8}", "\u{3C9}",
];
const ROMAN_WEIGHTS: &[u32] = &[1000, 900, 500, 400, 100, 90, 50, 40, 10, 9, 5, 4, 1];
const LOWER_ROMAN: &[&str] = &[
    "m", "cm", "d", "cd", "c", "xc", "l", "xl", "x", "ix", "v", "iv", "i",
];
const UPPER_ROMAN: &[&str] = &[
    "M", "CM", "D", "CD", "C", "XC", "L", "XL", "X", "IX", "V", "IV", "I",
];

const fn style(system: System, symbols: &'static [&'static str]) -> Style {
    Style {
        system,
        symbols,
        weights: &[],
        range: None,
        pad: None,
    }
}

const DECIMAL: Style = style(System::Numeric, DIGITS);

/// Предопределённый стиль по имени; `None` — имени нет среди поддержанных.
fn lookup(name: &str) -> Option<Style> {
    Some(match name {
        "decimal" => DECIMAL,
        "decimal-leading-zero" => Style {
            pad: Some((2, "0")),
            ..DECIMAL
        },
        "lower-alpha" | "lower-latin" => style(System::Alphabetic, LOWER),
        "upper-alpha" | "upper-latin" => style(System::Alphabetic, UPPER),
        "lower-greek" => style(System::Alphabetic, GREEK),
        "lower-roman" | "upper-roman" => Style {
            system: System::Additive,
            symbols: if name == "lower-roman" {
                LOWER_ROMAN
            } else {
                UPPER_ROMAN
            },
            weights: ROMAN_WEIGHTS,
            range: Some((1, 3999)),
            pad: None,
        },
        "disc" => style(System::Cyclic, &["\u{2022}"]),
        "circle" => style(System::Cyclic, &["\u{25E6}"]),
        "square" => style(System::Cyclic, &["\u{25AA}"]),
        "disclosure-open" => style(System::Cyclic, &["\u{25BE}"]),
        "disclosure-closed" => style(System::Cyclic, &["\u{25B8}"]),
        _ => return None,
    })
}

/// Текст значения `value` стилем `name` без `prefix`/`suffix` (CSS Counter Styles 3 §3,
/// «generate a counter representation»); `none` — пустая строка (CSS Lists 3 §4.3).
pub(crate) fn represent(name: &str, value: i32) -> String {
    if name == "none" {
        return String::new();
    }
    let s = lookup(name).unwrap_or(DECIMAL);
    match initial(&s, value) {
        Some(text) => with_sign_and_pad(&s, value, text),
        // Запасной стиль по умолчанию — `decimal`.
        None => with_sign_and_pad(
            &DECIMAL,
            value,
            initial(&DECIMAL, value).unwrap_or_default(),
        ),
    }
}

/// Стиль рисуется символом маркера (`disc`, `circle`, `square`, `disclosure-*`): у маркера
/// значение не важно, суффикс — пробел (§6.2).
pub(crate) fn symbol(name: &str) -> bool {
    matches!(
        name,
        "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed"
    )
}

/// Текст маркера пункта списка с суффиксом (CSS Lists 3 §3.1, CSS Counter Styles 3 §3.4):
/// `suffix` — `". "`, у символьных — `" "`; символьные — без значения.
pub(crate) fn marker(name: &str, value: i32) -> String {
    if name == "none" {
        return String::new();
    }
    if symbol(name) {
        return represent(name, 0) + " ";
    }
    represent(name, value) + ". "
}

/// Знак `-` (§3.3) и дополнение `pad` (§3.6; длина — в символах).
fn with_sign_and_pad(s: &Style, value: i32, text: String) -> String {
    let negative = value < 0 && !matches!(s.system, System::Cyclic);
    let mut len = text.chars().count();
    if negative {
        len += 1;
    }
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if let Some((n, sym)) = s.pad
        && n > len
    {
        for _ in 0..(n - len) {
            out.push_str(sym);
        }
    }
    out.push_str(&text);
    out
}

/// Представление без знака и дополнения; `None` — вне `range` (§3.5) или алгоритм не дал
/// символов.
fn initial(s: &Style, value: i32) -> Option<String> {
    let in_range = match s.range {
        Some((a, b)) => value >= a && value <= b,
        None => match s.system {
            System::Cyclic | System::Numeric => true,
            System::Alphabetic => value >= 1,
            System::Additive => value >= 0,
        },
    };
    if !in_range {
        return None;
    }
    let abs = value.unsigned_abs();
    let n = s.symbols.len();
    let idx: Vec<usize> = match s.system {
        System::Cyclic => {
            let mut v = value % n as i32 - 1;
            if v < 0 {
                v += n as i32;
            }
            vec![v as usize]
        }
        System::Numeric => {
            let mut v = abs;
            let mut r = Vec::new();
            if v == 0 {
                r.push(0);
            }
            while v > 0 {
                r.push((v % n as u32) as usize);
                v /= n as u32;
            }
            r.reverse();
            r
        }
        System::Alphabetic => {
            let mut v = abs;
            let mut r = Vec::new();
            while v > 0 {
                v -= 1;
                r.push((v % n as u32) as usize);
                v /= n as u32;
            }
            r.reverse();
            r
        }
        System::Additive => additive(abs, s.weights)?,
    };
    if idx.is_empty() {
        return None;
    }
    Some(idx.iter().map(|&i| s.symbols[i]).collect())
}

/// Аддитивная система (§3.1.6).
fn additive(mut value: u32, weights: &[u32]) -> Option<Vec<usize>> {
    if value == 0 {
        return (weights.last() == Some(&0)).then(|| vec![weights.len() - 1]);
    }
    let mut r = Vec::new();
    for (i, &w) in weights.iter().enumerate() {
        if value == 0 || w == 0 {
            break;
        }
        let rep = (value / w) as usize;
        if r.len() + rep > LENGTH_LIMIT {
            return None;
        }
        r.extend(std::iter::repeat_n(i, rep));
        value %= w;
    }
    (value == 0).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::{marker, represent, symbol};

    // Ожидания — web_tests/external/wpt/css/css-counter-styles (predefined styles) и
    // алгоритмы CSS Counter Styles 3 §3.1.
    #[test]
    fn predefined() {
        assert_eq!(represent("decimal", 0), "0");
        assert_eq!(represent("decimal", -12), "-12");
        assert_eq!(represent("decimal-leading-zero", 7), "07");
        assert_eq!(represent("decimal-leading-zero", -7), "-7");
        assert_eq!(represent("lower-alpha", 1), "a");
        assert_eq!(represent("lower-alpha", 27), "aa");
        assert_eq!(represent("upper-latin", 52), "AZ");
        // Вне диапазона — запасной `decimal`.
        assert_eq!(represent("lower-alpha", 0), "0");
        assert_eq!(represent("upper-roman", 1994), "MCMXCIV");
        assert_eq!(represent("lower-roman", 4000), "4000");
        assert_eq!(represent("lower-greek", 25), "\u{3B1}\u{3B1}");
        assert_eq!(represent("disc", 5), "\u{2022}");
        assert_eq!(represent("square", -3), "\u{25AA}");
        assert_eq!(marker("disc", 4), "\u{2022} ");
        assert_eq!(marker("upper-alpha", 2), "B. ");
        assert!(symbol("circle") && !symbol("decimal"));
        assert_eq!(represent("none", 3), "");
        assert_eq!(represent("no-such-style", 3), "3");
    }
}
