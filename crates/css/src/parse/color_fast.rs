// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/parser/
// css_parser_fast_paths.cc): FastParseColorInternal, ParseColorNumberOrPercentage, ParsePercentage,
// ParseAlphaValue, ParseFloatWithMaxValue, ParsePositiveDouble, ParseSimpleAngle, SkipToTerminator.

//! Быстрый путь разбора цвета (`CSSParserFastPaths::ParseColor`): `rgb()`/`rgba()`/`hsl()`/`hsla()`
//! в устаревшей и пробельной записи целиком. Альфа квантуется до 8 бит, каналы RGB — до целых.
//! Всё, что быстрый путь не принимает, уходит в полный разбор (`color.rs`) без изменений.

use super::color::hsl_to_rgb;
use crate::value::Rgba;

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

#[derive(Clone, Copy, PartialEq)]
enum Term {
    Whitespace,
    Character,
    Could,
}

#[derive(Clone, Copy, PartialEq)]
enum Expect {
    Unknown,
    Number,
    Percent,
}

fn skip_to_terminator(s: &mut &[u8], term: u8, st: &mut Term) -> bool {
    let mut cur = *s;
    while let [c, rest @ ..] = cur
        && is_space(*c)
    {
        cur = rest;
    }
    match *st {
        Term::Could => {
            if cur.first() == Some(&term) {
                *st = Term::Character;
                cur = &cur[1..];
            } else {
                *st = Term::Whitespace;
                if cur.len() == s.len() {
                    return false;
                }
            }
        }
        Term::Whitespace => {
            if cur.len() == s.len() {
                return false;
            }
        }
        Term::Character => {
            if cur.first() != Some(&term) {
                return false;
            }
            cur = &cur[1..];
        }
    }
    *s = cur;
    true
}

/// `FindLengthOfValidDouble`: цифры и не более одной точки; точка в конце не считается.
fn valid_double_len(s: &[u8]) -> usize {
    let mut mark = false;
    let mut n = 0;
    while n < s.len() {
        if s[n].is_ascii_digit() {
        } else if !mark && s[n] == b'.' {
            mark = true;
        } else {
            break;
        }
        n += 1;
    }
    if n > 0 && s[n - 1] == b'.' { 0 } else { n }
}

/// `ParsePositiveDouble`: целая часть целиком, не больше семи знаков дроби.
fn positive_double(s: &[u8]) -> Option<(f64, usize)> {
    let len = valid_double_len(s);
    if len == 0 {
        return None;
    }
    let mut v = 0.0;
    let mut pos = 0;
    while pos < len && s[pos] != b'.' {
        v = v * 10.0 + f64::from(s[pos] - b'0');
        pos += 1;
    }
    pos += 1;
    if pos >= len {
        return Some((v, len));
    }
    let n = (len - pos).min(7);
    let (mut frac, mut scale) = (0.0, 1.0);
    for &d in &s[pos..pos + n] {
        frac = frac * 10.0 + f64::from(d - b'0');
        scale *= 10.0;
    }
    Some((v + frac / scale, len))
}

/// `ParseFloatWithMaxValue`: `(значение, отрицательное)`.
fn float_with_max(s: &mut &[u8], max: f64) -> Option<(f64, bool)> {
    let mut cur = *s;
    while let [c, rest @ ..] = cur
        && is_space(*c)
    {
        cur = rest;
    }
    let negative = cur.first() == Some(&b'-');
    if negative {
        cur = &cur[1..];
    }
    if !cur.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut v = 0.0;
    while let Some(&c) = cur.first()
        && c.is_ascii_digit()
    {
        let nv = v * 10.0 + f64::from(c - b'0');
        cur = &cur[1..];
        if nv >= max {
            v = max;
            while cur.first().is_some_and(u8::is_ascii_digit) {
                cur = &cur[1..];
            }
            break;
        }
        v = nv;
    }
    if cur.first() == Some(&b'.') {
        let (f, n) = positive_double(cur)?;
        cur = &cur[n..];
        v += f;
    }
    *s = cur;
    Some((v, negative))
}

fn channel(s: &mut &[u8], term: u8, st: &mut Term, expect: &mut Expect) -> Option<u32> {
    let mut cur = *s;
    let (mut v, negative) = float_with_max(&mut cur, 255.0)?;
    let first = *cur.first()?;
    if *expect == Expect::Percent && first != b'%' {
        return None;
    }
    if *expect == Expect::Number && first == b'%' {
        return None;
    }
    if first == b'%' {
        *expect = Expect::Percent;
        v = (v / 100.0 * 255.0).min(255.0);
        cur = &cur[1..];
    } else {
        *expect = Expect::Number;
    }
    if !skip_to_terminator(&mut cur, term, st) {
        return None;
    }
    *s = cur;
    // `lround`; `Color::FromRGB` держит канал в 0–255.
    Some(if negative { 0 } else { (v.round() as u32).min(255) })
}

fn percentage(s: &mut &[u8], term: u8, st: &mut Term) -> Option<f64> {
    let mut cur = *s;
    let (v, negative) = float_with_max(&mut cur, 100.0)?;
    if cur.first() != Some(&b'%') {
        return None;
    }
    cur = &cur[1..];
    let v = if negative { 0.0 } else { (v * 0.01).min(1.0) };
    if !skip_to_terminator(&mut cur, term, st) {
        return None;
    }
    *s = cur;
    Some(v)
}

/// `ParseAlphaValue`: альфа в байтах; `s` должна заканчиваться на `terminator` (последним).
fn alpha_byte(s: &mut &[u8], terminator: u8) -> Option<u32> {
    let mut cur = *s;
    while let [c, rest @ ..] = cur
        && is_space(*c)
    {
        cur = rest;
    }
    let negative = cur.first() == Some(&b'-');
    if negative {
        cur = &cur[1..];
    }
    let len = cur.len();
    if len < 2 || cur[len - 1] != terminator || !cur[len - 2].is_ascii_digit() {
        return None;
    }
    let at = |n: usize| cur.get(n) == Some(&terminator);
    if !matches!(cur[0], b'0' | b'1' | b'.') {
        let n = valid_double_len(cur);
        if n > 0 && at(n) {
            *s = &[];
            return Some(if negative { 0 } else { 255 });
        }
        return None;
    }
    if len == 2 && cur[0] != b'.' {
        *s = &[];
        return Some(if !negative && cur[0] == b'1' { 255 } else { 0 });
    }
    let body = &cur[..len - 1];
    let tenth = (body.len() == 3 && body[0] == b'0' && body[1] == b'.' && body[2].is_ascii_digit())
        || (body.len() == 2 && body[0] == b'.' && body[1].is_ascii_digit());
    if tenth {
        const TENTH: [u32; 10] = [0, 26, 51, 77, 102, 128, 153, 179, 204, 230];
        *s = &[];
        return Some(if negative { 0 } else { TENTH[usize::from(cur[len - 2] - b'0')] });
    }
    let (a, n) = positive_double(cur)?;
    if !at(n) {
        return None;
    }
    *s = &[];
    Some(if negative { 0 } else { (a.min(1.0) * 255.0).round() as u32 })
}

/// `ParseSimpleAngle` + перевод в градусы и свёртка в [0, 360].
fn hue(s: &mut &[u8]) -> Option<f64> {
    let neg = s.first() == Some(&b'-');
    let body = if neg { &s[1..] } else { &**s };
    let (n, mut len) = positive_double(body)?;
    let n = n.min(f64::from(f32::MAX));
    if neg {
        len += 1;
    }
    let mut h = if neg { -n } else { n };
    let rest = &s[len..];
    let ci = |i: usize, c: u8| rest.get(i).is_some_and(|b| b | 0x20 == c);
    if ci(0, b'd') && ci(1, b'e') && ci(2, b'g') {
        len += 3;
    } else if ci(0, b'g') && ci(1, b'r') && ci(2, b'a') && ci(3, b'd') {
        h *= 0.9;
        len += 4;
    } else if ci(0, b'r') && ci(1, b'a') && ci(2, b'd') {
        h = h.to_degrees();
        len += 3;
    } else if ci(0, b't') && ci(1, b'u') && ci(2, b'r') && ci(3, b'n') {
        h *= 360.0;
        len += 4;
    }
    if h < 0.0 {
        h = h % 360.0 + 360.0;
    } else if h > 360.0 {
        h %= 360.0;
    }
    *s = &s[len..];
    Some(h)
}

/// `FastParseColorInternal` без hex и ключевых слов (их разбирает полный путь с тем же итогом).
pub(super) fn fast_color(text: &str) -> Option<Rgba> {
    let t = text;
    if !t.is_ascii() {
        return None;
    }
    let b = t.as_bytes();
    if b.len() < 5 {
        return None;
    }
    let legacy = |p: &[u8; 3]| &b[..3] == p && (b[3] == b'(' || (b[3] == b'a' && b[4] == b'('));
    let mut cur = &b[if b[3] == b'a' { 5 } else { 4 }..];
    if legacy(b"rgb") {
        let (mut st, mut expect) = (Term::Could, Expect::Unknown);
        let r = channel(&mut cur, b',', &mut st, &mut expect)?;
        let g = channel(&mut cur, b',', &mut st, &mut expect)?;
        let mut nw = Term::Character;
        let (bl, has_alpha) = if let Some(v) = channel(&mut cur, b',', &mut nw, &mut expect) {
            if st != Term::Character {
                return None;
            }
            (v, true)
        } else if let Some(v) = channel(&mut cur, b'/', &mut nw, &mut expect) {
            if st != Term::Whitespace {
                return None;
            }
            (v, true)
        } else {
            (channel(&mut cur, b')', &mut nw, &mut expect)?, false)
        };
        let a = if has_alpha {
            alpha_byte(&mut cur, b')')?
        } else {
            if !cur.is_empty() {
                return None;
            }
            255
        };
        return Some(Rgba {
            r: f64::from(r),
            g: f64::from(g),
            b: f64::from(bl),
            a: f64::from(a) / 255.0,
        });
    }
    if legacy(b"hsl") {
        while let [c, rest @ ..] = cur
            && is_space(*c)
        {
            cur = rest;
        }
        let h = hue(&mut cur)?;
        let mut st = Term::Could;
        if !skip_to_terminator(&mut cur, b',', &mut st) {
            return None;
        }
        let s = percentage(&mut cur, b',', &mut st)?;
        let mut nw = Term::Character;
        let (l, has_alpha) = if let Some(v) = percentage(&mut cur, b',', &mut nw) {
            if st != Term::Character {
                return None;
            }
            (v, true)
        } else if let Some(v) = percentage(&mut cur, b'/', &mut nw) {
            if st != Term::Whitespace {
                return None;
            }
            (v, true)
        } else {
            (percentage(&mut cur, b')', &mut nw)?, false)
        };
        let a = if has_alpha { alpha_byte(&mut cur, b')')? } else { 255 };
        if !cur.is_empty() {
            return None;
        }
        // Как `finish` в `color.rs`: эпсилон `SerializeLegacyColorAsCSSColor`.
        let (r, g, bl) = hsl_to_rgb(h, s, l);
        let e = 1e-7;
        return Some(Rgba {
            r: (r + e) * 255.0,
            g: (g + e) * 255.0,
            b: (bl + e) * 255.0,
            a: f64::from(a) / 255.0,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a8(t: &str) -> Option<f64> {
        fast_color(t).map(|c| (c.a * 255.0).round())
    }

    #[test]
    fn alpha_quantized() {
        assert_eq!(a8("rgba(0, 0, 0, 0.9)"), Some(230.0));
        assert_eq!(a8("rgba(0,0,0,.5)"), Some(128.0));
        assert_eq!(a8("rgba(0, 0, 0, 0.1)"), Some(26.0));
        assert_eq!(a8("rgba(0, 0, 0, 0.35)"), Some(89.0));
        assert_eq!(a8("rgba(0, 0, 0, 5)"), Some(255.0));
        assert_eq!(a8("rgba(0, 0, 0, -1)"), Some(0.0));
        assert_eq!(a8("rgb(0 0 0 / 0.9)"), Some(230.0));
        assert_eq!(a8("hsla(120, 100%, 50%, 0.9)"), Some(230.0));
        assert_eq!(a8("rgba(10%, 20%, 30%, 0.5)"), Some(128.0));
        let c = fast_color("rgba(0, 0, 0, 0.9)").unwrap();
        assert_eq!(c.a, 230.0 / 255.0);
    }

    #[test]
    fn channels() {
        let c = fast_color("rgb(10%, 20%, 100%)").unwrap();
        assert_eq!((c.r, c.g, c.b), (26.0, 51.0, 255.0));
        let c = fast_color("rgb(300, -5, 127.5)").unwrap();
        assert_eq!((c.r, c.g, c.b, c.a), (255.0, 0.0, 128.0, 1.0));
        let c = fast_color("hsl(120, 100%, 50%)").unwrap();
        assert_eq!((c.r.round(), c.g.round(), c.b.round()), (0.0, 255.0, 0.0));
    }

    #[test]
    fn not_fast() {
        for t in [
            "rgb(10, 20%, 30)",
            "rgba(0, 0, 0, 1e-1)",
            "rgb(1 2, 3)",
            "rgb(1, 2, 3 / 0.5)",
            "RGBA(0,0,0,0.9)",
            "rgba(0, 0, none, 0.9)",
            "rgba(0, 0, 0, 50%)",
            "rgba(0, 0, 0, 0.9) x",
            " rgba(0, 0, 0, 0.9)",
            "rgba(0, 0, 0, 0.9) ",
            "hsl(120deg 100% 50% / 0.5, 1)",
            "#fff",
            "red",
        ] {
            assert!(fast_color(t).is_none(), "{t}");
        }
    }

    fn alpha_of(v: Option<crate::parse::Parsed>) -> f64 {
        match v.unwrap().remove(0).1 {
            crate::Value::Color(c) => (c.a * 255.0).round(),
            crate::Value::List(_, l) => match &l[0] {
                crate::Value::Color(c) => (c.a * 255.0).round(),
                _ => panic!(),
            },
            _ => panic!(),
        }
    }

    #[test]
    fn entry_points() {
        use crate::{Context, PropertyId as P, parse_value, parse_value_fast};
        let enabled = |_: &str| false;
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        // Полный путь (таблицы, `style=""`, `var()`) и быстрый (`setProperty`, canvas) дают один байт.
        for (t, byte) in [(".9", 230.0), (".35", 89.0), (".5", 128.0), ("0.1", 26.0)] {
            let text = format!("rgba(0,0,0,{t})");
            assert_eq!(alpha_of(parse_value(P::Color, &text, &ctx)), byte, "{t}");
            assert_eq!(alpha_of(parse_value_fast(P::Color, &text, &ctx)), byte, "{t}");
        }
        assert_eq!(alpha_of(parse_value_fast(P::ColumnRuleColor, "rgba(0,0,0,.9)", &ctx)), 230.0);
        // Пробелы по краям и свойство вне списка — полный путь (тот же байт).
        assert_eq!(alpha_of(parse_value_fast(P::Color, " rgba(0,0,0,.9) ", &ctx)), 230.0);
        assert_eq!(alpha_of(parse_value_fast(P::WebkitTapHighlightColor, "rgba(0,0,0,.9)", &ctx)), 230.0);
    }

    #[test]
    fn serialization_in_sheets() {
        use crate::{Context, PropertyId as P, parse_value};
        let enabled = |_: &str| false;
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        for (t, s) in [(".9", "0.9"), (".35", "0.35"), (".5", "0.5")] {
            let v = parse_value(P::Color, &format!("rgba(0,0,0,{t})"), &ctx).unwrap().remove(0).1;
            assert_eq!(v.css_text(), format!("rgba(0, 0, 0, {s})"));
        }
    }
}
