//! Подсказки `Sec-CH-UA*` и `userAgentData` по строке User-Agent (`ua=` в `profile set`, ключ `--user-agent`).
//! Разбирается только то, что шлют Chrome и Edge; у любой другой строки подсказок нет, как нет их у Firefox и Safari.
//! Чего строка не называет, остаётся пустым и называется в замечании: значение не подставляется (ADR 005).

use crate::derive;
use crate::edit::{self, EditError};
use crate::types::Profile;
use serde_json::{Value, json};

/// Первая версия Chrome с `Sec-CH-UA` в каждом запросе.
const FIRST_MAJOR: u32 = 89;

const EDGE: &str = "Microsoft Edge";

/// Правки `pairs`, затем User-Agent `ua` и подсказки по нему; поле, названное в `pairs`, остаётся как задано.
/// Возвращает текст профиля и замечание одной строкой.
pub fn edit(text: &str, pairs: &[(String, String)], ua: &str) -> Result<(String, Option<String>), EditError> {
    let text = edit::apply(text, pairs)?;
    let profile = crate::load(&text).map_err(EditError::Key)?;
    let given = |key: &str| pairs.iter().any(|(k, _)| k == key || edit::inside(key, k));
    let (hints, notes) = hints(&profile, ua, &given);
    let mut all = vec![("net.user_agent".to_string(), json!(ua).to_string())];
    all.extend(hints);
    let text = edit::apply(&text, &all)?;
    Ok((text, (!notes.is_empty()).then(|| notes.join("; "))))
}

/// Что строка Chrome или Edge говорит о браузере и устройстве. Пустое — в строке этого нет.
struct Parsed<'a> {
    platform: &'static str,
    architecture: &'static str,
    bitness: &'static str,
    wow64: bool,
    mobile: bool,
    major: u32,
    chrome: &'a str,
    edge: Option<&'a str>,
}

/// Четыре числа через точку.
fn version(s: &str) -> Option<&str> {
    let parts: Vec<_> = s.split('.').map(|n| n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok()).collect();
    (parts == [true; 4]).then_some(s)
}

fn parse(ua: &str) -> Option<Parsed<'_>> {
    let (os, rest) = ua.strip_prefix("Mozilla/5.0 (")?.split_once(") AppleWebKit/537.36 (KHTML, like Gecko) Chrome/")?;
    let mut tokens = rest.split(' ').peekable();
    let chrome = version(tokens.next()?)?;
    let major = derive::chrome_major(chrome).filter(|m| *m >= FIRST_MAJOR)?;
    let mobile = tokens.next_if_eq(&"Mobile").is_some();
    tokens.next_if_eq(&"Safari/537.36")?;
    let edge = match tokens.next() {
        Some(t) => Some(version(t.strip_prefix("Edg/").or_else(|| t.strip_prefix("EdgA/"))?)?),
        None => None,
    };
    if tokens.next().is_some() {
        return None;
    }
    let cpu = [("x86_64", "x86", "64"), ("aarch64", "arm", "64"), ("i686", "x86", "32"), ("armv7l", "arm", "32")];
    let cpu = cpu.iter().find(|(name, ..)| os.contains(name)).map_or(("", ""), |(_, a, b)| (*a, *b));
    let (platform, (architecture, bitness)) = if os.starts_with("Windows NT ") {
        ("Windows", ("x86", if os.contains("; Win64") { "64" } else { "32" }))
    } else if os.starts_with("Macintosh; ") {
        ("macOS", ("", ""))
    } else if os.starts_with("X11; CrOS ") {
        ("Chrome OS", cpu)
    } else if os.starts_with("X11; Linux ") {
        ("Linux", cpu)
    } else if os.starts_with("Linux; Android ") {
        ("Android", ("", ""))
    } else {
        return None;
    };
    let wow64 = platform == "Windows" && os.contains("; WOW64");
    Some(Parsed { platform, architecture, bitness, wow64, mobile, major, chrome, edge })
}

/// Поля `net.client_hints`, которые строка меняет (кроме заданных отдельно, `given`), и замечания.
fn hints(p: &Profile, ua: &str, given: &dyn Fn(&str) -> bool) -> (Vec<(String, String)>, Vec<String>) {
    let ch = &p.net.client_hints;
    let now = json!(ch);
    let mut out = Vec::new();
    let mut set = |field: &str, value: Value| {
        let key = format!("net.client_hints.{field}");
        if !given(&key) && now.get(field).unwrap_or(&Value::Null) != &value {
            out.push((key, value.to_string()));
        }
    };
    let Some(u) = parse(ua) else {
        set("sent", json!(false));
        let note = "the user agent is not that of Chrome or Edge: no Sec-CH-UA headers are sent and navigator.userAgentData is empty";
        return (out, if given("net.client_hints.sent") { Vec::new() } else { vec![note.into()] });
    };
    let mut notes = Vec::new();
    set("sent", Value::Null);
    set("mobile", json!(u.mobile));

    // Сокращённая строка версии профиля полную версию не называет, но она известна: это версия профиля.
    let reduced = |v: &str| v.ends_with(".0.0.0");
    let own = derive::chrome_major(&p.meta.chrome_version) == Some(u.major);
    let chrome = if own && reduced(u.chrome) { p.meta.chrome_version.as_str() } else { u.chrome };
    if u.edge.is_none() && chrome == p.meta.chrome_version {
        for field in ["brands", "full_version_list", "full_version"] {
            set(field, Value::Null);
        }
    } else {
        let brand = if u.edge.is_some() { Some(EDGE) } else { p.meta.browser.brand.as_deref() };
        let list = |full: Option<&str>| -> Value {
            let version = |brand: &str, v: String| match u.edge.filter(|_| brand == EDGE) {
                Some(e) if full.is_some() => e.to_string(),
                Some(e) => e.split('.').next().unwrap_or(e).to_string(),
                None => v,
            };
            let pairs = derive::brand_pairs(u.major, brand, full).into_iter();
            pairs.map(|(b, v)| json!({ "brand": b, "version": version(&b, v) })).collect()
        };
        set("brands", list(None));
        set("full_version_list", list(Some(chrome)));
        let full = u.edge.unwrap_or(chrome);
        set("full_version", json!(full));
        if reduced(full) && !given("net.client_hints.full_version") {
            notes.push(format!("the user agent does not tell the full version, {full} is sent: set net.client_hints.full_version and full_version_list"));
        }
    }

    let other = u.platform != ch.platform;
    if other || u.wow64 {
        set("architecture", json!(u.architecture));
        set("bitness", json!(u.bitness));
        set("wow64", json!(u.wow64));
    }
    if other {
        set("platform", json!(u.platform));
        set("platform_version", json!(""));
        set("model", json!(""));
        // Chrome на Linux сам отдаёт пустую версию системы, на Android — пустые архитектуру и разрядность.
        let unknown: &[&str] = match u.platform {
            "Linux" => &[],
            "Android" => &["net.client_hints.platform_version", "net.client_hints.model"],
            _ if u.architecture.is_empty() => &["net.client_hints.platform_version", "net.client_hints.architecture", "net.client_hints.bitness"],
            _ => &["net.client_hints.platform_version"],
        };
        let mut unknown: Vec<&str> = unknown.iter().copied().filter(|k| !given(k)).collect();
        if !given("navigator.platform") {
            unknown.insert(0, "navigator.platform");
        }
        if !unknown.is_empty() {
            notes.push(format!("the user agent is for {}, the profile for {}: the string does not tell {}, set them", u.platform, ch.platform, unknown.join(", ")));
        }
    }
    (out, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: &str = include_str!("../examples/windows-x64-chrome157.json");

    fn with(ua: &str) -> (Profile, Option<String>) {
        let (text, note) = edit(WIN, &[], ua).unwrap();
        (crate::load(&text).unwrap(), note)
    }

    fn chrome(os: &str, tail: &str) -> String {
        format!("Mozilla/5.0 ({os}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{tail}")
    }

    /// Не Chrome и не Edge, в том числе похожие на них: подсказок нет, причина названа.
    #[test]
    fn a_string_of_another_browser_turns_the_hints_off() {
        let win = "Windows NT 10.0; Win64; x64";
        for ua in [
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:150.0) Gecko/20100101 Firefox/150.0".to_string(),
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15".into(),
            "curl/8.5.0".into(),
            chrome(win, "157.0.0.0 Safari/537.36 OPR/140.0.0.0"),
            chrome(win, "157.0.0.0 Safari/537.36 Edg/157.0.0.0 Extra/1"),
            chrome(win, "157.0.0.0"),
            chrome(win, "157 Safari/537.36"),
            chrome(win, "157.0.0. Safari/537.36"),
            chrome(win, "88.0.4324.150 Safari/537.36"),
            chrome("Plan 9", "157.0.0.0 Safari/537.36"),
        ] {
            let (p, note) = with(&ua);
            assert_eq!((p.net.client_hints.sent, &p.net.user_agent), (Some(false), &ua));
            assert!(note.unwrap().contains("not that of Chrome or Edge"), "{ua}");
        }
    }

    /// Строка самого профиля ничего не меняет и отменяет прежнюю.
    #[test]
    fn the_string_of_the_profile_restores_it() {
        let before = crate::load(WIN).unwrap();
        assert_eq!(with(&before.net.user_agent), (before.clone(), None));
        for ua in ["curl/8.5.0".to_string(), chrome("Windows NT 10.0; Win64; x64", "140.0.7339.81 Safari/537.36 Edg/140.0.3485.54")] {
            let (text, _) = edit(WIN, &[], &ua).unwrap();
            assert_ne!(crate::load(&text).unwrap(), before);
            let (text, note) = edit(&text, &[], &before.net.user_agent).unwrap();
            assert_eq!((crate::load(&text).unwrap(), note), (before.clone(), None));
        }
    }

    /// Edge: свой бренд со своей версией, у `Chromium` — версия Chromium; полная версия — Edge.
    #[test]
    fn edge_has_its_own_brand_and_version() {
        let (p, note) = with(&chrome("Windows NT 10.0; Win64; x64", "157.0.0.0 Safari/537.36 Edg/157.0.3900.12"));
        let d = derive::ua_data(&p).unwrap();
        let find = |l: &[(String, String)], b: &str| l.iter().find(|x| x.0 == b).unwrap().1.clone();
        assert_eq!((find(&d.brands, EDGE), find(&d.brands, "Chromium")), ("157".into(), "157".into()));
        assert_eq!((find(&d.full_version_list, EDGE), find(&d.full_version_list, "Chromium")), ("157.0.3900.12".into(), p.meta.chrome_version.clone()));
        assert_eq!((d.full_version.as_str(), d.brands.len(), note), ("157.0.3900.12", 3, None));
    }

    /// Другая версия и другая система: известное — из строки, неизвестное пусто и названо.
    #[test]
    fn another_version_and_system_come_from_the_string() {
        let (p, note) = with(&chrome("Linux; Android 10; K", "140.0.0.0 Mobile Safari/537.36"));
        let d = derive::ua_data(&p).unwrap();
        assert_eq!(d.brands, derive::user_agent_data_brands(140, p.meta.browser.brand.as_deref()));
        assert_eq!((d.platform.as_str(), d.mobile, d.full_version.as_str()), ("Android", true, "140.0.0.0"));
        assert_eq!((d.architecture.as_str(), d.bitness.as_str(), d.platform_version.as_str()), ("", "", ""));
        let note = note.unwrap();
        for part in ["full_version", "navigator.platform", "platform_version", "model"] {
            assert!(note.contains(part), "{note}");
        }
        assert!(!note.contains('\n') && !note.contains("bitness"), "{note}");
        let (p, _) = with(&chrome("X11; Linux aarch64", "157.0.0.0 Safari/537.36"));
        let ch = &p.net.client_hints;
        assert_eq!((ch.platform.as_str(), ch.architecture.as_str(), ch.bitness.as_str()), ("Linux", "arm", "64"));
        let (p, _) = with(&chrome("Windows NT 10.0; WOW64", "157.0.0.0 Safari/537.36"));
        let ch = &p.net.client_hints;
        assert_eq!((ch.platform_version.as_str(), ch.bitness.as_str(), ch.wow64), ("19.0.0", "32", true));
    }

    /// Поле, заданное рядом (и целым разделом), строка не перебивает и о нём не говорит.
    #[test]
    fn a_field_given_beside_the_string_wins() {
        let given = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
        let (text, note) = edit(WIN, &given("net.client_hints.sent", "true"), "curl/8.5.0").unwrap();
        assert_eq!((crate::load(&text).unwrap().net.client_hints.sent, note), (Some(true), None));
        let section = json!(crate::load(WIN).unwrap().net.client_hints).to_string();
        let mac = chrome("Macintosh; Intel Mac OS X 10_15_7", "157.0.0.0 Safari/537.36");
        let (text, _) = edit(WIN, &given("net.client_hints", &section), &mac).unwrap();
        assert_eq!(crate::load(&text).unwrap().net.client_hints, crate::load(WIN).unwrap().net.client_hints);
        let (text, note) = edit(WIN, &given("net.client_hints.architecture", "arm"), &mac).unwrap();
        let ch = crate::load(&text).unwrap().net.client_hints;
        assert_eq!((ch.platform.as_str(), ch.architecture.as_str()), ("macOS", "arm"));
        assert!(!note.unwrap().contains("client_hints.architecture"));
    }

    #[test]
    fn a_string_a_header_cannot_carry_is_refused() {
        assert!(matches!(edit(WIN, &[], "a\nb"), Err(EditError::Rules(_))));
    }
}
