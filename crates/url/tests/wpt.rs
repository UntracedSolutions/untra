//! Прогон данных WPT (`url/resources/*.json`) через `untra-url`.
//!
//! Каждый подтест WPT воспроизводится на Rust с тем же исходом, что дал бы
//! testharness: `PASS` или `FAIL` с текстом сообщения. Исход сверяется с
//! замером Chrome 157 (`data/chrome.json`): цель — совпасть с Chrome, включая
//! его ошибки, а не пройти WPT. Несовпадения допускаются только из списка
//! `data/known_gaps.txt` с причиной.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use untra_url::{Url, url_utils as u};

type Outcome = (String, String);

fn data(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name);
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// `format_value` из testharness.js для строк.
fn format_value(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\0' => out.push_str("\\0"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{b}' => out.push_str("\\v"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '\u{1}'..='\u{1f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            '\u{fffd}'..='\u{ffff}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn assert_equals(got: &str, expected: &str, desc: &str) -> Result<(), String> {
    if got == expected {
        return Ok(());
    }
    let desc = if desc.is_empty() { String::new() } else { format!("{desc} ") };
    Err(format!(
        "assert_equals: {desc}expected {} but got {}",
        format_value(expected),
        format_value(got)
    ))
}

/// Замер Chrome хранит не больше `MSG_LIMIT` символов сообщения.
const MSG_LIMIT: usize = 300;

fn outcome(r: Result<(), String>) -> Outcome {
    match r {
        Ok(()) => ("PASS".into(), String::new()),
        Err(msg) => ("FAIL".into(), msg.chars().take(MSG_LIMIT).collect()),
    }
}

/// `new URL(input, base)` (`blink::URL::Create`).
fn construct(input: &str, base: Option<&str>) -> Result<Url, String> {
    let base_url = match base {
        Some(b) => {
            let b = Url::parse(b);
            if !b.is_valid() {
                return Err("Failed to construct 'URL': Invalid base URL".into());
            }
            b
        }
        None => Url::null(),
    };
    let url = Url::join(&base_url, input);
    if url.is_valid() { Ok(url) } else { Err("Failed to construct 'URL': Invalid URL".into()) }
}

fn search_params(url: &Url) -> String {
    let query = url.query().unwrap_or_default();
    let mut ser = form_urlencoded::Serializer::new(String::new());
    ser.extend_pairs(form_urlencoded::parse(query.as_bytes()));
    ser.finish()
}

fn get(url: &Url, prop: &str) -> String {
    match prop {
        "href" => u::href(url, url.as_str()),
        "origin" => u::origin(url),
        "protocol" => u::protocol(url),
        "username" => u::username(url),
        "password" => u::password(url),
        "host" => u::host(url),
        "hostname" => u::hostname(url),
        "port" => u::port(url),
        "pathname" => u::pathname(url),
        "search" => u::search(url),
        "searchParams" => search_params(url),
        "hash" => u::hash(url),
        _ => panic!("неизвестное свойство {prop}"),
    }
}

/// `url[prop] = value` у объекта `URL`.
fn set(url: &Url, prop: &str, value: &str) -> Result<Url, String> {
    let next = match prop {
        "href" => {
            let parsed = Url::parse(value);
            if !parsed.is_valid() {
                return Err("Failed to set the 'href' property on 'URL': Invalid URL".into());
            }
            Some(parsed)
        }
        "protocol" => u::set_protocol(url, value),
        "username" => u::set_username(url, value),
        "password" => u::set_password(url, value),
        "host" => u::set_host(url, value),
        "hostname" => u::set_hostname(url, value),
        "port" => u::set_port(url, value),
        "pathname" => u::set_pathname(url, value),
        "search" => u::set_search(url, value),
        "hash" => u::set_hash(url, value),
        _ => panic!("неизвестное свойство {prop}"),
    };
    Ok(next.unwrap_or_else(|| url.clone()))
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_else(|| panic!("нет строки {key} в {v}"))
}

fn url_rows() -> Vec<Value> {
    let mut rows = Vec::new();
    for file in ["urltestdata.json", "urltestdata-javascript-only.json"] {
        rows.extend(data(file).as_array().unwrap().iter().filter(|r| r.is_object()).cloned());
    }
    rows
}

fn row_name(prefix: &str, row: &Value) -> String {
    let input = s(row, "input");
    match row["base"].as_str() {
        Some(base) if !base.is_empty() => format!("{prefix}<{input}> against <{base}>"),
        _ => format!("{prefix}<{input}> without base"),
    }
}

fn constructor() -> Vec<(String, Outcome)> {
    const NO_THROW: &str = "assert_throws_js: function \"function() {\n          new URL(expected.input, base);\n        }\" did not throw";
    url_rows()
        .iter()
        .map(|row| {
            let base = row["base"].as_str();
            let result = construct(s(row, "input"), base);
            let r = if row.get("failure").is_some_and(|f| f.as_bool() == Some(true)) {
                match result {
                    Ok(_) => Err(NO_THROW.to_owned()),
                    Err(_) => Ok(()),
                }
            } else {
                result.and_then(|url| {
                    for prop in [
                        "href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search",
                        "searchParams", "hash",
                    ] {
                        if row.get(prop).is_some() {
                            assert_equals(&get(&url, prop), s(row, prop), prop)?;
                        }
                    }
                    Ok(())
                })
            };
            (row_name("Parsing: ", row), outcome(r))
        })
        .collect()
}

fn origin() -> Vec<(String, Outcome)> {
    url_rows()
        .iter()
        .filter(|row| row.get("origin").is_some())
        .map(|row| {
            let r = construct(s(row, "input"), row["base"].as_str())
                .and_then(|url| assert_equals(&get(&url, "origin"), s(row, "origin"), "origin"));
            (row_name("Origin parsing: ", row), outcome(r))
        })
        .collect()
}

fn setters() -> Vec<(String, Outcome)> {
    let all = data("setters_tests.json");
    let mut out = Vec::new();
    for (prop, cases) in all.as_object().unwrap() {
        if prop == "comment" {
            continue;
        }
        for case in cases.as_array().unwrap() {
            let href = s(case, "href");
            let value = s(case, "new_value");
            let comment = case["comment"].as_str().filter(|c| !c.is_empty());
            let name = match comment {
                Some(c) => format!("URL: Setting <{href}>.{prop} = '{value}' {c}"),
                None => format!("URL: Setting <{href}>.{prop} = '{value}'"),
            };
            let r = construct(href, None).and_then(|url| set(&url, prop, value)).and_then(|url| {
                for pair in case["expected"].as_array().unwrap() {
                    assert_equals(&get(&url, s_at(pair, 0)), s_at(pair, 1), "")?;
                }
                Ok(())
            });
            out.push((name, outcome(r)));
        }
    }
    out
}

fn toascii() -> Vec<(String, Outcome)> {
    const NO_THROW: &str = "assert_throws_js: function \"() => makeURL(\"url\", hostTest.input)\" did not throw";
    let mut out = Vec::new();
    for row in data("toascii.json").as_array().unwrap().iter().filter(|r| r.is_object()) {
        let input = s(row, "input");
        let output = row["output"].as_str();
        let made = construct(&format!("https://{input}/x"), None);
        let r = match output {
            Some(o) => made.and_then(|url| {
                assert_equals(&get(&url, "host"), o, "")?;
                assert_equals(&get(&url, "hostname"), o, "")?;
                assert_equals(&get(&url, "pathname"), "/x", "")?;
                assert_equals(&get(&url, "href"), &format!("https://{o}/x"), "")
            }),
            None => match made {
                Ok(_) => Err(NO_THROW.to_owned()),
                Err(_) => Ok(()),
            },
        };
        out.push((format!("{input} (using URL)"), outcome(r)));
        for prop in ["host", "hostname"] {
            let r = construct("https://x/x", None).and_then(|url| set(&url, prop, input)).and_then(|url| {
                assert_equals(&get(&url, prop), output.unwrap_or("x"), "")
            });
            out.push((format!("{input} (using URL.{prop})"), outcome(r)));
        }
    }
    out
}

#[test]
fn wpt_matches_chrome() {
    let chrome = data("chrome.json");
    let gaps_text = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/known_gaps.txt"))
        .unwrap();
    let known: BTreeSet<(String, String)> = gaps_text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut parts = l.splitn(3, '\t');
            (parts.next().unwrap().to_owned(), parts.next().unwrap().to_owned())
        })
        .collect();

    let suites: [(&str, Vec<(String, Outcome)>); 4] = [
        ("constructor", constructor()),
        ("origin", origin()),
        ("setters", setters()),
        ("toascii", toascii()),
    ];
    let mut unexpected = Vec::new();
    let mut stale = Vec::new();
    for (suite, results) in suites {
        let expected = chrome[suite].as_object().unwrap();
        let mut unique = BTreeSet::new();
        for (name, _) in &results {
            assert!(unique.insert(name.as_str()), "{suite}: имя подтеста повторяется: {name:?}");
        }
        // Замер Chrome хранит имена подтестов обрезанными по краям, поэтому
        // разные подтесты (`lookout.net` и `\u{1680}lookout.net` в toascii)
        // делят одну запись замера: каждый из них обязан совпасть с ней.
        let mut by_name: BTreeMap<&str, Vec<&Outcome>> = BTreeMap::new();
        for (name, o) in &results {
            by_name.entry(name.trim()).or_default().push(o);
        }
        let (mut agree, mut pass) = (0, 0);
        for (name, ours) in &by_name {
            let theirs = expected.get(*name).unwrap_or_else(|| panic!("{suite}: нет замера Chrome для {name:?}"));
            let theirs = (s_at(theirs, 0), s_at(theirs, 1));
            let same = ours.iter().all(|o| o.0 == theirs.0 && o.1 == theirs.1);
            if ours.iter().all(|o| o.0 == "PASS") {
                pass += 1;
            }
            let key = (suite.to_owned(), (*name).to_owned());
            match (same, known.contains(&key)) {
                (true, false) | (false, true) => {}
                (true, true) => stale.push(format!("{suite}\t{name}")),
                (false, false) => unexpected.push(format!(
                    "{suite}\t{name:?}\n  chrome: {theirs:?}\n  ours:   {:?}",
                    ours.iter().map(|o| (&o.0, &o.1)).collect::<Vec<_>>()
                )),
            }
            if same {
                agree += 1;
            }
        }
        assert_eq!(by_name.len(), expected.len(), "{suite}: число подтестов расходится с замером Chrome");
        println!("{suite}: совпадает с Chrome {agree}/{}, проходит WPT {pass}/{}", by_name.len(), by_name.len());
    }
    assert!(stale.is_empty(), "известные расхождения устранены, убрать из known_gaps.txt:\n{}", stale.join("\n"));
    assert!(unexpected.is_empty(), "{} расхождений с Chrome:\n{}", unexpected.len(), unexpected.join("\n"));
}

fn s_at(v: &Value, i: usize) -> &str {
    v[i].as_str().unwrap()
}
