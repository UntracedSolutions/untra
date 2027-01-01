//! Дата HTTP: перенос `PR_ParseTimeString` (base/third_party/nspr/prtime.cc:428) с поясом GMT по умолчанию —
//! так её читает `Time::FromUTCString`. Строка идёт по словам; принимается всё, что принимает Chrome.

use super::MICROS;

const MONTHS: [&[u8; 3]; 12] = [b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov", b"dec"];

/// Пояса и смещение с летним временем, минуты (prtime.cc:1010-1034).
const ZONES: [(&[u8; 3], i64); 15] = [
    (b"pst", -8 * 60),
    (b"pdt", -7 * 60),
    (b"mst", -7 * 60),
    (b"mdt", -6 * 60),
    (b"cst", -6 * 60),
    (b"cdt", -5 * 60),
    (b"est", -5 * 60),
    (b"edt", -4 * 60),
    (b"ast", -4 * 60),
    (b"nst", -3 * 60 - 30),
    (b"gmt", 0),
    (b"bst", 60),
    (b"met", 60),
    (b"eet", 2 * 60),
    (b"jst", 9 * 60),
];

/// Дней до начала месяца в невисокосном году.
const DAYS_BEFORE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

/// Пояс, названный в строке.
#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Unknown,
    Gmt,
    /// Смещение, минуты.
    Named(i64),
}

/// Разобранное; `None` — поля в строке нет. Месяц — от нуля, `-1` у даты вида `16/0/95`.
struct Parts {
    zone: Zone,
    /// Числовое смещение, минуты; `-1` — нет (им же читается `-0001`, как у Chrome).
    offset: i64,
    month: Option<i64>,
    day: Option<i64>,
    year: Option<i64>,
    /// Час, минута, секунда, микросекунда.
    time: Option<[i64; 4]>,
}

/// Байт строки; за концом — ноль, как у строки C.
fn at(b: &[u8], i: usize) -> u8 {
    b.get(i).copied().unwrap_or(0)
}

/// Конец ряда цифр, начатого в `i`.
fn digits_end(b: &[u8], mut i: usize) -> usize {
    while at(b, i).is_ascii_digit() {
        i += 1;
    }
    i
}

/// Число из не более чем шести цифр.
fn number(digits: &[u8]) -> i64 {
    digits.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0'))
}

/// Двузначный год: до 70 — XXI век.
fn full_year(n: i64) -> i64 {
    match n {
        ..70 => n + 2000,
        70..100 => n + 1900,
        _ => n,
    }
}

/// Дата заголовка, мкс от эпохи Unix; не дата — `None`.
pub(crate) fn parse_date(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let mut p = Parts { zone: Zone::Unknown, offset: -1, month: None, day: None, year: None, time: None };
    let mut i = 0;
    let mut words = 0;
    while at(b, i) != 0 {
        if words > 1000 {
            return None;
        }
        words += 1;
        i = match at(b, i) {
            b'a'..=b'z' | b'A'..=b'Z' => {
                p.word(b, i);
                i
            }
            b'+' | b'-' => p.offset(b, i),
            b'0'..=b'9' => p.digits(b, i),
            _ => i,
        };
        i = next_word(b, i, p.year.is_some());
    }
    p.time_us()
}

/// Начало следующего слова: остаток нынешнего и разделители пропускаются (prtime.cc:974-1007).
fn next_word(b: &[u8], mut i: usize, has_year: bool) -> usize {
    let iso_time = |i: usize| at(b, i) == b'T' && at(b, i + 1).is_ascii_digit();
    while !matches!(at(b, i), 0 | b' ' | b'\t' | b',' | b';' | b'-' | b'+' | b'/' | b'(' | b')' | b'[' | b']') && !iso_time(i) {
        i += 1;
    }
    loop {
        while matches!(at(b, i), b' ' | b'\t' | b',' | b';' | b'/' | b'(' | b')' | b'[' | b']') {
            i += 1;
        }
        // `-` — разделитель после буквы, пока нет года (`30-AUG-1966`), и не перед цифрой.
        let after_letter = i > 0 && at(b, i - 1).is_ascii_alphabetic();
        if at(b, i) == b'-' && ((after_letter && !has_year) || !at(b, i + 1).is_ascii_digit()) {
            i += 1;
        } else {
            break;
        }
    }
    if iso_time(i) { i + 1 } else { i }
}

impl Parts {
    /// Месяц или пояс по первым трём буквам слова; берётся первый. `UTC` — не пояс, как и у Chrome.
    fn word(&mut self, b: &[u8], i: usize) {
        let w = [at(b, i), at(b, i + 1), at(b, i + 2)].map(|c| c.to_ascii_lowercase());
        if let Some(m) = (0..12).zip(MONTHS).find_map(|(n, m)| (*m == w).then_some(n)) {
            self.month.get_or_insert(m);
        } else if self.zone == Zone::Unknown {
            if w == *b"gmt" || (w.starts_with(b"ut") && !w[2].is_ascii_alphabetic()) {
                self.zone = Zone::Gmt;
            } else if let Some((_, offset)) = ZONES.iter().find(|(z, _)| **z == w) {
                self.zone = Zone::Named(*offset);
            }
        }
    }

    /// Числовое смещение: первое в строке, у названного пояса — только при GMT; одна, две или четыре цифры.
    fn offset(&mut self, b: &[u8], i: usize) -> usize {
        let start = i + 1;
        if self.offset != -1 || matches!(self.zone, Zone::Named(_)) {
            return start;
        }
        let digits = &b[start..digits_end(b, start)];
        let minutes = match digits.len() {
            1 | 2 => number(digits) * 60,
            4 => number(&digits[..2]) * 60 + number(&digits[2..]),
            _ => return start,
        };
        self.offset = if at(b, i) == b'-' { -minutes } else { minutes };
        self.zone = Zone::Gmt;
        start
    }

    /// Слово с цифры: время, дата числами, год или день. Возвращает место, до которого разобрано.
    fn digits(&mut self, b: &[u8], i: usize) -> usize {
        let end = digits_end(b, i);
        let digits = &b[i..end];
        match at(b, end) {
            b':' => return self.clock(b, i, end),
            b'/' | b'-' if at(b, end + 1).is_ascii_digit() => return self.numeric_date(b, i).unwrap_or(i),
            c if c.is_ascii_alphabetic() => return i,
            _ => {}
        }
        match digits.len() {
            4 | 5 => _ = self.year.get_or_insert(number(digits)),
            2 => {
                let n = number(digits);
                if self.day.is_none() && n < 32 {
                    self.day = Some(n);
                } else {
                    self.year.get_or_insert(full_year(n));
                }
            }
            1 => _ = self.day.get_or_insert(number(digits)),
            _ => {}
        }
        i
    }

    /// `H:MM[:SS[.доли]]`, за ним `Z` или `AM`/`PM` (prtime.cc:698-800).
    fn clock(&mut self, b: &[u8], i: usize, colon: usize) -> usize {
        if self.time.is_some() || colon - i > 2 {
            return i;
        }
        let mut hour = number(&b[i..colon]);
        let start = colon + 1;
        let end = digits_end(b, start);
        if !matches!(end - start, 1 | 2) {
            return start;
        }
        let min = number(&b[start..end]);
        let start = if at(b, end) == b':' { end + 1 } else { end };
        let mut end = digits_end(b, start);
        if end - start > 2 {
            return start;
        }
        let sec = number(&b[start..end]);
        let mut usec = 0;
        if at(b, end) == b'.' {
            let start = end + 1;
            end = digits_end(b, start);
            // Первые шесть цифр доли.
            usec = (0..6).fold(0, |n, k| n * 10 + if start + k < end { i64::from(b[start + k] - b'0') } else { 0 });
        }
        if at(b, end) == b'Z' {
            self.zone = Zone::Gmt;
        } else if hour <= 12 {
            let mut s = end;
            while matches!(at(b, s), b' ' | b'\t') {
                s += 1;
            }
            match [at(b, s), at(b, s + 1)].map(|c| c.to_ascii_lowercase()) {
                [b'p', b'm'] if hour < 12 => hour += 12,
                [b'a', b'm'] if hour == 12 => hour = 0,
                _ => {}
            }
        }
        self.time = Some([hour, min, sec, usec]);
        end
    }

    /// `ГГГГ-ММ-ДД`, `ММ/ДД/ГГ` или, если первое больше 12, `ДД/ММ/ГГ` (prtime.cc:803-918). `None` — не дата.
    fn numeric_date(&mut self, b: &[u8], i: usize) -> Option<usize> {
        if self.month.is_some() {
            return None;
        }
        // Число длиной из `lens`; конец — место первого байта за ним.
        let take = |i: usize, lens: &[usize]| {
            let end = digits_end(b, i);
            lens.contains(&(end - i)).then(|| (number(&b[i..end]), end))
        };
        let dash = |i: usize| matches!(at(b, i), b'/' | b'-').then_some(i + 1);
        let (n1, end) = take(i, &[1, 2, 4])?;
        let (n2, end) = take(dash(end)?, &[1, 2])?;
        let (n3, end) = take(dash(end)?, &[1, 2, 4, 5])?;
        if at(b, end).is_ascii_alphabetic() && !(at(b, end) == b'T' && at(b, end + 1).is_ascii_digit()) {
            return None;
        }
        let (year, month, day) = if n1 > 31 || n1 == 0 {
            if n2 > 12 || n3 > 31 {
                return None;
            }
            (n1, n2, n3)
        } else if n1 > 12 && n2 > 12 {
            return Some(end);
        } else if n1 > 12 {
            (n3, n2, n1)
        } else {
            (n3, n1, n2)
        };
        self.year = Some(full_year(year));
        self.month = Some(month - 1);
        self.day = Some(day);
        Some(end)
    }

    /// Микросекунды от эпохи (`PR_ImplodeTime`); день, час и секунда сверх обычных переходят дальше
    /// (`PR_NormalizeTime`). Год больше `PR_INT16_MAX` — не дата.
    fn time_us(&self) -> Option<i64> {
        let (mut month, day, mut year) = (self.month?, self.day?, self.year?);
        if year > 32767 {
            return None;
        }
        if month < 0 {
            month += 12;
            year -= 1;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        // `COUNT_DAYS`: деление к нулю, как в C.
        let count = |y: i64| (y - 1) * 365 + (y - 1) / 4 - (y - 1) / 100 + (y - 1) / 400;
        let before = DAYS_BEFORE.get(usize::try_from(month).ok()?)? + i64::from(leap && month > 1);
        let days = count(year) - count(1970) + before + day - 1;
        let offset = match self.zone {
            _ if self.offset != -1 => self.offset,
            Zone::Named(minutes) => minutes,
            Zone::Unknown | Zone::Gmt => 0,
        };
        let [hour, min, sec, usec] = self.time.unwrap_or_default();
        Some((days * 86_400 + hour * 3600 + (min - offset) * 60 + sec) * MICROS + usec)
    }
}
