// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/svg/svg_path_string_source.cc (ParseSegment, MaybeImplicitCommand, ParseArcFlag)
//   core/svg/svg_parser_utilities.cc (GenericParseNumber для float)
//   core/svg/svg_path_string_builder.cc (EmitSegment)
//   core/svg/svg_path_parser.cc (SVGPathAbsolutizer)
//   platform/wtf/dtoa.cc (ToStringWithFixedPrecision)

//! Данные пути SVG в `path()`: проверка и запись, как `BuildStringFromByteStream`.
//!
//! Значение хранит путь текстом: команды и числа через пробел, числа — `f32` без потери точности
//! (вместо `SVGPathByteStream`). Шесть значащих цифр остаются только при записи (`css_text`).

struct Source<'a>(&'a [u8]);

impl<'a> Source<'a> {
    fn spaces(&mut self) {
        while let [b' ' | b'\t' | b'\n' | b'\r' | 0x0c, rest @ ..] = self.0 {
            self.0 = rest;
        }
    }

    /// `SkipOptionalSVGSpacesOrDelimiter`.
    fn delimiter(&mut self) {
        self.spaces();
        if let [b',', rest @ ..] = self.0 {
            self.0 = rest;
            self.spaces();
        }
    }

    fn digits(&mut self) -> &'a [u8] {
        let n = self.0.iter().take_while(|c| c.is_ascii_digit()).count();
        let (digits, rest) = self.0.split_at(n);
        self.0 = rest;
        digits
    }

    fn sign(&mut self) -> bool {
        let negative = self.0.first() == Some(&b'-');
        if let [b'+' | b'-', rest @ ..] = self.0 {
            self.0 = rest;
        }
        negative
    }

    /// `GenericParseNumber<float>`: порядок действий над `f32` тот же.
    fn number(&mut self) -> Option<f32> {
        self.spaces();
        let negative = self.sign();
        if !matches!(self.0.first(), Some(b'0'..=b'9' | b'.')) {
            return None;
        }
        let (mut integer, mut multiplier) = (0f32, 1f32);
        for c in self.digits().iter().rev() {
            integer += multiplier * f32::from(c - b'0');
            multiplier *= 10.0;
        }
        if !integer.is_finite() {
            return None;
        }
        let mut decimal = 0f32;
        if let [b'.', rest @ ..] = self.0 {
            self.0 = rest;
            let digits = self.digits();
            if digits.is_empty() {
                return None;
            }
            let mut frac = 1f32;
            for c in digits {
                frac *= 0.1;
                decimal += f32::from(c - b'0') * frac;
            }
        }
        let mut number = integer + decimal;
        if negative {
            number = -number;
        }
        if let [b'e' | b'E', next, ..] = self.0
            && !matches!(next, b'x' | b'm')
        {
            self.0 = &self.0[1..];
            let negative = self.sign();
            let digits = self.digits();
            if digits.is_empty() {
                return None;
            }
            let exponent = digits.iter().fold(0f32, |e, c| e * 10.0 + f32::from(c - b'0'));
            let exponent = if negative { -exponent } else { exponent };
            if exponent > f32::MAX_10_EXP as f32 {
                return None;
            }
            if exponent != 0.0 {
                number *= 10f64.powf(f64::from(exponent)) as f32;
            }
        }
        if !number.is_finite() {
            return None;
        }
        self.delimiter();
        Some(number)
    }

    /// `ParseArcFlag`: `0` или `1`, разделитель после него не обязателен.
    fn flag(&mut self) -> Option<bool> {
        let (&c @ (b'0' | b'1'), rest) = self.0.split_first()? else { return None };
        self.0 = rest;
        self.delimiter();
        Some(c == b'1')
    }
}

/// Путь в хранимой форме; `None` — ошибка в данных, пустая строка — путь без команд.
pub(super) fn normalized(data: &str) -> Option<String> {
    let mut s = Source(data.as_bytes());
    let mut out = String::new();
    let mut previous = None;
    s.spaces();
    while let Some(&c) = s.0.first() {
        let explicit = matches!(
            c.to_ascii_uppercase(),
            b'M' | b'L' | b'H' | b'V' | b'C' | b'S' | b'Q' | b'T' | b'A' | b'Z'
        );
        let command = if explicit {
            s.0 = &s.0[1..];
            // `kPathSegmentCharacter`: закрытие пути одно — `Z`.
            if c == b'z' { b'Z' } else { c }
        } else {
            if !matches!(c, b'0'..=b'9' | b'+' | b'-' | b'.') {
                return None;
            }
            match previous? {
                b'Z' => return None,
                b'M' => b'L',
                b'm' => b'l',
                other => other,
            }
        };
        if previous.is_none() && !matches!(command, b'M' | b'm') {
            return None;
        }
        previous = Some(command);
        if !out.is_empty() {
            out.push(' ');
        }
        out.push(char::from(command));
        let numbers = match command.to_ascii_uppercase() {
            b'C' => 6,
            b'S' | b'Q' => 4,
            b'H' | b'V' => 1,
            b'A' => 3,
            b'Z' => 0,
            _ => 2,
        };
        for _ in 0..numbers {
            store(&mut out, s.number()?);
        }
        if command.eq_ignore_ascii_case(&b'A') {
            for _ in 0..2 {
                out.push_str(if s.flag()? { " 1" } else { " 0" });
            }
            for _ in 0..2 {
                store(&mut out, s.number()?);
            }
        }
        if command == b'Z' {
            s.spaces();
        }
    }
    Some(out)
}

fn store(out: &mut String, v: f32) {
    out.push_str(&format!(" {v}"));
}

/// Запись хранимого пути в `CSSPathValue::CustomCSSText`.
pub(crate) fn css_text(stored: &str) -> String {
    let mut out = String::new();
    for token in stored.split_ascii_whitespace() {
        match token.parse() {
            Ok(v) => append(&mut out, v),
            Err(_) => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(token);
            }
        }
    }
    out
}

/// Хранимый путь в абсолютных командах (`SVGPathAbsolutizer`): таким `getComputedStyle` отдаёт
/// `d` и `path()` в `clip-path`.
pub fn absolute_path(stored: &str) -> String {
    let mut out = String::new();
    let (mut current, mut start) = ([0f32; 2], [0f32; 2]);
    let mut tokens = stored.split_ascii_whitespace().peekable();
    while let Some(command) = tokens.next() {
        let mut n: Vec<f32> = Vec::new();
        while let Some(v) = tokens.peek().and_then(|t| t.parse().ok()) {
            n.push(v);
            tokens.next();
        }
        let letter = command.to_ascii_uppercase();
        // Оси координат: у `H` и `V` — одна, у `A` — только конечная точка.
        let (from, axis) = match letter.as_str() {
            "A" => (5, 0),
            "V" => (0, 1),
            _ => (0, 0),
        };
        if command != letter {
            for (i, v) in n.iter_mut().enumerate().skip(from) {
                *v += current[(i - from + axis) % 2];
            }
        }
        match (letter.as_str(), &n[..]) {
            ("Z", _) => current = start,
            ("H", [x]) => current[0] = *x,
            ("V", [y]) => current[1] = *y,
            (_, [.., x, y]) => {
                current = [*x, *y];
                if letter == "M" {
                    start = current;
                }
            }
            _ => {}
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&letter);
        for v in n {
            store(&mut out, v);
        }
    }
    out
}

/// ` ` и `StringBuilder::AppendNumber(float)`: шесть значащих цифр; экспонента — при порядке
/// меньше −6 или от 6, нули перед ней остаются.
fn append(out: &mut String, v: f32) {
    out.push(' ');
    if v == 0.0 {
        out.push('0');
        return;
    }
    let scientific = format!("{:.5e}", f64::from(v));
    let Some((mantissa, exponent)) = scientific.split_once('e') else { return };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-6..6).contains(&exponent) {
        let fixed = format!("{:.*}", (5 - exponent) as usize, f64::from(v));
        out.push_str(if fixed.contains('.') { fixed.trim_end_matches('0').trim_end_matches('.') } else { &fixed });
    } else {
        out.push_str(&format!("{mantissa}e{exponent:+}"));
    }
}
