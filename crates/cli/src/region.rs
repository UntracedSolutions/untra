//! Пояс, языки и координаты профиля на один запуск: `--timezone` (`--tz`), `--lang`, `--geo` у `run`, `fetch`, `mcp`,
//! `cdp` и у создания профиля (`identity add`, `profile new`). Значения накладываются на текст профиля в памяти кодом
//! `profile set` (`untra_profile::edit`): файл не меняется, проверка формата та же. Без флагов текст остаётся как был.

use serde_json::json;

pub const FLAGS: [&str; 4] = ["--timezone", "--tz", "--lang", "--geo"];

/// Точность `--geo` без третьего числа, метры: о ней печатается строка.
const ACCURACY_M: f64 = 150.0;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Region {
    pub timezone: Option<String>,
    pub lang: Option<String>,
    pub geo: Option<String>,
}

impl Region {
    /// Ключ `flag`, если он отсюда; значение даёт `value`.
    pub fn take<E>(&mut self, flag: &str, value: &mut dyn FnMut() -> Result<String, E>) -> Result<bool, E> {
        let slot = match flag {
            "--timezone" | "--tz" => &mut self.timezone,
            "--lang" => &mut self.lang,
            "--geo" => &mut self.geo,
            _ => return Ok(false),
        };
        *slot = Some(value()?);
        Ok(true)
    }

    pub fn any(&self) -> bool {
        *self != Region::default()
    }

    /// Текст профиля с этими значениями. Точность, которой не было в `--geo`, называется в stderr.
    pub fn apply(&self, text: String) -> Result<String, String> {
        if !self.any() {
            return Ok(text);
        }
        let out = self.edit(&text)?;
        if self.geo.as_deref().is_some_and(|g| g.split(',').count() == 2) {
            eprintln!("untra: --geo: no accuracy given, {ACCURACY_M} m is used");
        }
        Ok(out)
    }

    /// Годятся ли значения — на профиле генератора, ничего не печатая и не записывая.
    pub fn check(&self) -> Result<(), String> {
        if !self.any() {
            return Ok(());
        }
        use untra_profile::r#gen::{GpuChoice, Opts, generate, to_text};
        let p = generate(&Opts { seed: 0, gpu: GpuChoice::Any, lang: None, tz: None, screen: None, class: None })?;
        self.edit(&to_text(&p)?).map(drop)
    }

    /// По одному флагу: ошибка называет свой.
    fn edit(&self, text: &str) -> Result<String, String> {
        let mut out = text.to_string();
        for (flag, key, raw) in [("--lang", "locale.languages", &self.lang), ("--timezone", "locale.timezone", &self.timezone), ("--geo", "geolocation", &self.geo)] {
            let Some(raw) = raw else { continue };
            // `auto` — правильный по форме тег языка: без отказа он молча стал бы языком.
            if raw.trim().eq_ignore_ascii_case("auto") {
                return Err(format!("{flag}: there is no auto mode yet, specify the value"));
            }
            let value = if key == "geolocation" { point(raw)? } else { raw.clone() };
            // Вместо значения могли передать адрес с логином и паролем: такое не повторяется.
            out = untra_profile::edit::apply(&out, &[(key.to_string(), value)]).map_err(|e| match crate::shown(raw) == *raw {
                true => format!("{flag}: {e}"),
                false => format!("{flag}: the value is not valid"),
            })?;
        }
        Ok(out)
    }
}

/// `широта,долгота[,точность]` — раздел `geolocation` целиком; пределы проверяет схема профиля.
fn point(raw: &str) -> Result<String, String> {
    let numbers: Option<Vec<f64>> = raw.split(',').map(|x| x.trim().parse().ok().filter(|x: &f64| x.is_finite())).collect();
    let (latitude, longitude, accuracy) = match numbers.as_deref() {
        Some([lat, lon]) => (lat, lon, ACCURACY_M),
        Some([lat, lon, acc]) => (lat, lon, *acc),
        _ => return Err(format!("--geo: \"{}\", expected <latitude>,<longitude>[,<accuracy in meters>], for example 52.52,13.405,30", crate::shown(raw))),
    };
    Ok(json!({ "latitude": latitude, "longitude": longitude, "accuracy": accuracy }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: &str = include_str!("../../profile/examples/windows-x64-chrome157.json");

    fn region(pairs: &[(&str, &str)]) -> Region {
        let mut r = Region::default();
        for (k, v) in pairs {
            assert_eq!(r.take::<()>(k, &mut || Ok(v.to_string())), Ok(true), "{k}");
        }
        r
    }

    #[test]
    fn without_flags_the_text_is_the_same() {
        let r = Region::default();
        assert!(!r.any());
        assert_eq!(r.apply(WIN.to_string()).unwrap(), WIN);
        assert_eq!(Region::default().take::<()>("--profile", &mut || panic!("чужой ключ")), Ok(false));
    }

    #[test]
    fn values_reach_the_profile() {
        for tz in ["--timezone", "--tz"] {
            let r = region(&[(tz, "Asia/Tokyo"), ("--lang", "ja-JP,en-US"), ("--geo", "35.68, 139.69, 12.5")]);
            r.check().unwrap();
            let p = untra_profile::load(&r.apply(WIN.to_string()).unwrap()).unwrap();
            assert_eq!(p.locale.timezone, "Asia/Tokyo");
            assert_eq!(p.locale.languages, ["ja-JP", "en-US"]);
            assert_eq!((p.locale.ui.as_str(), p.net.accept_language.as_str()), ("ja", "ja-JP,ja;q=0.9,en-US;q=0.8,en;q=0.7"));
            let g = p.geolocation.unwrap();
            assert_eq!((g.latitude, g.longitude, g.accuracy), (35.68, 139.69, 12.5));
        }
    }

    /// Раздел заменяется целиком: высота прежнего места к новому не относится.
    #[test]
    fn a_new_point_drops_the_details_of_the_old_one() {
        let old = r#"{"latitude":1,"longitude":2,"accuracy":3,"altitude":4,"speed":5}"#;
        let text = untra_profile::edit::apply(WIN, &[("geolocation".into(), old.into())]).unwrap();
        let g = untra_profile::load(&region(&[("--geo", "-33.86,151.2")]).apply(text).unwrap()).unwrap().geolocation.unwrap();
        assert_eq!((g.latitude, g.longitude, g.accuracy, g.altitude, g.speed), (-33.86, 151.2, ACCURACY_M, None, None));
    }

    #[test]
    fn a_wrong_value_names_its_flag() {
        for (flag, value) in [
            ("--timezone", "Mars/Olympus"),
            ("--timezone", "auto"),
            ("--timezone", ""),
            ("--lang", "ru_RU"),
            ("--lang", "auto"),
            ("--lang", ""),
            ("--geo", "auto"),
            ("--geo", "52.52"),
            ("--geo", "1,2,3,4"),
            ("--geo", "91,0"),
            ("--geo", "0,181"),
            ("--geo", "0,0,-1"),
            ("--geo", "NaN,0"),
            ("--geo", "inf,0"),
            ("--geo", "Berlin,0"),
        ] {
            let r = region(&[(flag, value)]);
            for e in [r.apply(WIN.to_string()).map(drop).expect_err(value), r.check().expect_err(value)] {
                assert!(e.starts_with(&format!("{flag}: ")), "{flag} {value}: {e}");
            }
        }
    }

    #[test]
    fn a_login_in_place_of_a_value_is_not_repeated() {
        for flag in ["--timezone", "--lang", "--geo"] {
            for value in ["http://bob:Zq7-pw@h.test:1", "bob:Zq7-pw@h.test", "h.test:1:bob:Zq7-pw", "--proxy=http://bob:Zq7-pw@h.test:1", "de,http://bob:Zq7-pw@h.test:1"] {
                let e = region(&[(flag, value)]).check().expect_err(value);
                assert!(e.starts_with(&format!("{flag}: ")) && !e.contains("Zq7") && !e.contains("bob"), "{flag} {value}: {e}");
            }
        }
    }
}
