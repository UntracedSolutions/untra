//! Генератор предзагруженного списка HSTS (ADR 136): `transport_security_state_static.json`
//! Chrome 157 (`third_party/chromium-data`) → `OUT_DIR/hsts_preload.br`.
//!
//! Перенос проверок `net/tools/transport_security_state_generator` Chromium
//! 157.0.8103.78 (BSD-3, © The Chromium Authors, `third_party/chromium-data/LICENSE`):
//! `input_file_parsers.cc` `ParseHstsJson` (ключи, политики, `mode`),
//! `transport_security_state_generator.cc` `CheckDuplicateEntries`,
//! `CheckNoopEntries`, `CheckHostname`. Вместо дерева Хаффмана Chrome — имена с
//! метками в обратном порядке (`com.google.accounts`) по возрастанию байтов, с
//! общим префиксом (front coding), сжатые brotli: декодер brotli уже в
//! бинарнике, так плотнее (ADR 136).
//!
//! Формат после распаковки, запись за записью: байт длины общего префикса с
//! предыдущим именем, остаток имени, байт флагов `FLAG_*` (все < 0x20, в имени
//! таких нет).

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::PathBuf;

/// `include_subdomains` и `force_https` — обычная запись списка.
const FLAG_BOTH: u8 = b'\n';
const FLAG_FORCE_ONLY: u8 = 1;
const FLAG_INCLUDE_ONLY: u8 = 2;
const FLAG_NONE: u8 = 3;

/// `kValidPolicies` (`input_file_parsers.cc:323`).
const POLICIES: [&str; 8] = [
    "test",
    "public-suffix",
    "google",
    "custom",
    "bulk-legacy",
    "bulk-18-weeks",
    "bulk-1-year",
    "public-suffix-requested",
];

/// `valid_hsts_keys` (`input_file_parsers.cc:312`).
const KEYS: [&str; 5] = ["name", "policy", "include_subdomains", "mode", "pins"];

pub(crate) fn run() -> Result<(), String> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let file = manifest_dir.join("../../third_party/chromium-data/net/http/transport_security_state_static.json");
    println!("cargo:rerun-if-changed={}", file.display());
    println!("cargo:rerun-if-changed=build_hsts.rs");
    let data = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let entries = parse(&data)?;
    let stream = encode(&entries);
    let mut out = Vec::new();
    {
        let mut w = brotli::CompressorWriter::new(&mut out, 1 << 16, 11, 24);
        w.write_all(&stream).map_err(|e| e.to_string())?;
        w.flush().map_err(|e| e.to_string())?;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
    std::fs::write(out_dir.join("hsts_preload.br"), out).map_err(|e| e.to_string())
}

/// Имя с обратным порядком меток → (`include_subdomains`, `force_https`).
fn parse(data: &str) -> Result<BTreeMap<String, (bool, bool)>, String> {
    // `JSON_PARSE_CHROMIUM_EXTENSIONS`: в файле только строчные комментарии `//`.
    let json: String = data
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(|l| [l, "\n"])
        .collect();
    let root: serde_json::Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let list = root.get("entries").and_then(|v| v.as_array()).ok_or("нет списка entries")?;
    let mut out = BTreeMap::new();
    for (i, e) in list.iter().enumerate() {
        let obj = e.as_object().ok_or(format!("запись {i} — не словарь"))?;
        let name = obj.get("name").and_then(|v| v.as_str()).ok_or(format!("запись {i} без name"))?;
        if name.is_empty() {
            return Err(format!("запись {i}: пустое имя"));
        }
        if let Some(k) = obj.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(format!("{name}: неизвестное поле {k}"));
        }
        let policy = obj.get("policy").and_then(|v| v.as_str());
        if !policy.is_some_and(|p| POLICIES.contains(&p)) {
            return Err(format!("{name}: недопустимая политика"));
        }
        let force_https = match obj.get("mode").and_then(|v| v.as_str()).unwrap_or("") {
            "force-https" => true,
            "" => false,
            m => return Err(format!("{name}: неизвестный mode {m}")),
        };
        let include_subdomains = obj.get("include_subdomains").and_then(|v| v.as_bool()).unwrap_or(false);
        // `CheckNoopEntries`: без `force-https` — только намеренное исключение.
        if !force_https && name != "learn.doubleclick.net" {
            return Err(format!("{name}: запись без mode"));
        }
        if !check_hostname(name) {
            return Err(format!("{name}: имя не в каноническом виде"));
        }
        let key: Vec<&str> = name.rsplit('.').collect();
        if out.insert(key.join("."), (include_subdomains, force_https)).is_some() {
            return Err(format!("{name}: повтор"));
        }
    }
    Ok(out)
}

/// `CheckHostname` (`transport_security_state_generator.cc:169`): непустые
/// метки из строчных латинских букв, цифр, `-` и `_`, последняя начинается с
/// буквы или цифры. Длина — для байта общего префикса (у DNS-имени ≤ 253).
fn check_hostname(host: &str) -> bool {
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut last_alnum = false;
    for label in host.split('.') {
        let b = label.as_bytes();
        if b.is_empty() || !b.iter().all(|&c| alnum(c) || c == b'-' || c == b'_') {
            return false;
        }
        last_alnum = alnum(b[0]);
    }
    last_alnum && host.len() <= 255
}

/// Front coding по возрастанию байтов имени.
fn encode(entries: &BTreeMap<String, (bool, bool)>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut prev: &[u8] = &[];
    for (name, &(include_subdomains, force_https)) in entries {
        let n = name.as_bytes();
        let common = prev.iter().zip(n).take_while(|(a, b)| a == b).count();
        // Имена не длиннее 253 — длина помещается в байт.
        out.push(common as u8);
        out.extend_from_slice(&n[common..]);
        out.push(match (include_subdomains, force_https) {
            (true, true) => FLAG_BOTH,
            (false, true) => FLAG_FORCE_ONLY,
            (true, false) => FLAG_INCLUDE_ONLY,
            (false, false) => FLAG_NONE,
        });
        prev = n;
    }
    out
}
