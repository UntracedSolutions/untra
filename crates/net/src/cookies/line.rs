//! Разбор строки `Set-Cookie` и `document.cookie` (`net/cookies/parsed_cookie.cc`; RFC 6265bis,
//! разделы о разборе `Set-Cookie` и дат).

use super::{CookiePriority, MAX_COOKIE_ATTRIBUTE_VALUE_SIZE, MAX_COOKIE_NAME_PLUS_VALUE_SIZE, store::SameSite};

const DAY_S: i64 = 24 * 60 * 60;
const SECOND_US: i64 = 1_000_000;
/// Самый дальний срок cookie от её создания (`CanonicalCookie::ValidateAndAdjustExpiryDate`).
const MAX_LIFETIME_US: i64 = 400 * DAY_S * SECOND_US;
/// Последняя секунда 9999 года: более поздние даты сводятся к ней.
const LAST_DATE_S: i64 = 253_402_300_799;

/// Строка, разобранная на имя, значение и атрибуты. У повторённого атрибута — последнее значение.
#[derive(Default)]
pub(super) struct Line<'a> {
    pub name: &'a str,
    pub value: &'a str,
    /// Значения `Domain` и `Path`; пусто — атрибута нет или он пуст.
    pub domain: &'a str,
    pub path: &'a str,
    pub secure: bool,
    pub http_only: bool,
    pub partitioned: bool,
    pub same_site: SameSite,
    pub priority: CookiePriority,
    expires: &'a str,
    max_age: &'a str,
}

impl<'a> Line<'a> {
    /// `None` — строка отвергнута целиком (`ParsedCookie::ParseTokenValuePairs`).
    pub fn parse(line: &'a str) -> Option<Self> {
        // Эти знаки оборвали бы строку, где бы ни стояли.
        if line.contains(['\n', '\r', '\0']) {
            return None;
        }
        let mut parts = line.split(';');
        let first = parts.next().unwrap_or_default();
        // Без `=` вся пара — значение cookie без имени.
        let (name, value) = first.split_once('=').unwrap_or(("", first));
        let (name, value) = (trim(name), trim(value));
        let size = name.len() + value.len();
        if size == 0 || size > MAX_COOKIE_NAME_PLUS_VALUE_SIZE || has_control(name) || has_control(value) {
            return None;
        }
        let mut parsed = Self { name, value, ..Self::default() };
        for part in parts {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let (name, value) = (trim(name), trim(value));
            if has_control(name) || has_control(value) {
                return None;
            }
            if value.len() <= MAX_COOKIE_ATTRIBUTE_VALUE_SIZE {
                parsed.set_attribute(name, value);
            }
        }
        Some(parsed)
    }

    fn set_attribute(&mut self, name: &str, value: &'a str) {
        match name.to_ascii_lowercase().as_str() {
            "path" => self.path = value,
            "domain" => self.domain = value,
            "expires" => self.expires = value,
            "max-age" => self.max_age = value,
            "secure" => self.secure = true,
            "httponly" => self.http_only = true,
            "partitioned" => self.partitioned = true,
            "samesite" => self.same_site = SameSite::from_attribute(value).unwrap_or_default(),
            "priority" => self.priority = priority(value),
            _ => {}
        }
    }

    /// Срок, микросекунды эпохи; `None` — до конца сеанса (`CanonicalCookie::ParseExpiration`,
    /// `ValidateAndAdjustExpiryDate`). `now` — время создания, `server_time` — часы сервера (`Date`
    /// ответа): на их отставание сдвигается `Expires`, но не `Max-Age`.
    pub fn expires(&self, now: i64, server_time: Option<i64>) -> Option<i64> {
        let at = match parse_seconds(self.max_age) {
            Some(age) if age <= 0 => i64::MIN,
            Some(age) => now.saturating_add(age.saturating_mul(SECOND_US)),
            None => (parse_date(self.expires)? * SECOND_US).saturating_add(now.saturating_sub(server_time.unwrap_or(now))),
        };
        Some(capped_expiry(at, now))
    }
}

/// Срок не дальше предельного от создания (`CanonicalCookie::ValidateAndAdjustExpiryDate`).
pub(super) fn capped_expiry(at: i64, now: i64) -> i64 {
    at.min(now.saturating_add(MAX_LIFETIME_US))
}

fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

/// Дал бы разбор строки `имя=значение` ровно эту пару, не считая предела длины.
pub(super) fn is_canonical_pair(name: &str, value: &str) -> bool {
    let fits = |s: &str| !s.contains(';') && !has_control(s) && trim(s) == s;
    let nameless = name.is_empty() && (value.is_empty() || value.contains('='));
    fits(name) && fits(value) && !name.contains('=') && !nameless
}

/// Оставил бы разбор значение атрибута как есть (`ParseValueString(value) == value`).
pub(super) fn is_attribute_value(s: &str) -> bool {
    !s.contains([';', '\n', '\r', '\0']) && trim(s) == s
}

pub(super) fn has_control(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_control())
}

/// `StringToCookiePriority`.
fn priority(value: &str) -> CookiePriority {
    [CookiePriority::Low, CookiePriority::Medium, CookiePriority::High]
        .into_iter()
        .find(|p| value.eq_ignore_ascii_case(p.as_str()))
        .unwrap_or_default()
}

/// Целое со знаком, как у `base::StringToInt64` в `ParseExpiration`: число вне `i64` — ближайшая
/// граница, даже если за ним мусор.
fn parse_seconds(s: &str) -> Option<i64> {
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value = 0i64;
    for b in digits.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        let digit = i64::from(b - b'0');
        let next = value.checked_mul(10).and_then(|v| if negative { v.checked_sub(digit) } else { v.checked_add(digit) });
        match next {
            Some(next) => value = next,
            None => return Some(if negative { i64::MIN } else { i64::MAX }),
        }
    }
    Some(value)
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Поля даты до проверки (`base::Time::Exploded`).
struct Fields {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

/// Дата `Expires`, секунды эпохи; `None` — не дата (`cookie_util::ParseCookieExpirationTime`).
pub(super) fn parse_date(text: &str) -> Option<i64> {
    let (mut day, mut month, mut year, mut time) = (None, None, None, None);
    // Разделители — вся пунктуация ASCII, кроме двоеточия: оно держит время вместе.
    for token in text.split(|c: char| c == '\t' || c == ' ' || (c.is_ascii_punctuation() && c != ':')) {
        if !token.starts_with(|c: char| c.is_ascii_digit()) {
            month = month.or_else(|| month_number(token));
        } else if token.contains(':') {
            time = time.or_else(|| parse_time(token));
        } else if day.is_none() && token.len() <= 2 {
            day = parse_number(token);
        } else if year.is_none() && token.len() <= 5 {
            year = parse_number(token);
        }
    }
    let (hour, minute, second) = time?;
    let year = match year? {
        y @ 70..=99 => y + 1900,
        y @ 0..=69 => y + 2000,
        y => y,
    };
    seconds_of(&Fields { year, month: month?, day: day?, hour, minute, second })
}

/// Число из одних цифр.
fn parse_number(token: &str) -> Option<i64> {
    if !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse::<u32>().ok().map(i64::from)
}

/// Месяц по первым трём буквам слова, с единицы.
fn month_number(word: &str) -> Option<i64> {
    let head = word.get(..3)?;
    MONTHS.iter().zip(1..).find(|(m, _)| head.eq_ignore_ascii_case(m)).map(|(_, n)| n)
}

/// `чч:мм:сс`.
fn parse_time(token: &str) -> Option<(i64, i64, i64)> {
    let mut parts = token.split(':').map(parse_number);
    let time = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(time)
}

/// `SaturatedTimeFromUTCExploded` на Windows: `FromUTCExploded` понимает годы 1601–30827 и требует
/// настоящей даты, а вне их — ближайшая граница при допустимых полях (`HasValidValues`).
fn seconds_of(f: &Fields) -> Option<i64> {
    let valid = (1..=31).contains(&f.day) && f.hour <= 23 && f.minute <= 59 && f.second <= 60;
    if !valid {
        return None;
    }
    if f.year < 1601 {
        return Some(0);
    }
    if f.year > 30827 {
        return Some(LAST_DATE_S);
    }
    if f.day > days_in_month(f.year, f.month) || f.second > 59 {
        return None;
    }
    let days = days_since_epoch(f.year, f.month, f.day);
    Some((days * DAY_S + f.hour * 3600 + f.minute * 60 + f.second).clamp(0, LAST_DATE_S))
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Дней от 1 января 1970 по григорианскому календарю, без перебора лет.
fn days_since_epoch(year: i64, month: i64, day: i64) -> i64 {
    /// Дней от начала 1 года до начала 1970.
    const TO_EPOCH: i64 = 719_162;
    let past = year - 1;
    let years = past * 365 + past / 4 - past / 100 + past / 400;
    let months: i64 = (1..month).map(|m| days_in_month(year, m)).sum();
    years + months + day - 1 - TO_EPOCH
}
