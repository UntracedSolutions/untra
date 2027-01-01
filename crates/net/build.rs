//! Генератор таблицы публичных суффиксов (ADR 065): `effective_tld_names.dat`
//! Chrome 157 (`third_party/chromium-data`) → `OUT_DIR/effective_tld_names.rs`
//! по правилам `net/tools/tld_cleanup/tld_cleanup_util.cc` (`NormalizeRule`,
//! `NormalizeDataToRuleMap`): то же множество правил и те же метки, что в
//! `effective_tld_names.gperf`, из которого Chrome собирает DAFSA.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Метки правила — `DomainRuleTags::ToEnumBitmask`
/// (`net/base/registry_controlled_domain_constants.h`).
const EXCEPTION: u8 = 1;
const WILDCARD: u8 = 2;
const PRIVATE: u8 = 4;

fn main() {
    if let Err(e) = run() {
        eprintln!("генератор таблицы публичных суффиксов: {e}");
        std::process::exit(1);
    }
    if let Err(e) = hsts::run() {
        eprintln!("генератор списка HSTS: {e}");
        std::process::exit(1);
    }
}

#[path = "build_hsts.rs"]
mod hsts;

fn run() -> Result<(), String> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let file = manifest_dir
        .join("../../third_party/chromium-data/net/base/registry_controlled_domains/effective_tld_names.dat");
    println!("cargo:rerun-if-changed={}", file.display());
    println!("cargo:rerun-if-changed=build.rs");
    let data = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let rules = rule_map(&data)?;
    // Без указателей: ключи подряд одним байтовым массивом, смещения и метки —
    // отдельными массивами; всё попадает в `.rodata`, без перемещений.
    let mut keys = String::new();
    let mut offsets = String::new();
    let mut tags_out = String::new();
    for (domain, tags) in &rules {
        write!(offsets, "{},", keys.len()).map_err(|e| e.to_string())?;
        keys.push_str(domain);
        write!(tags_out, "{tags},").map_err(|e| e.to_string())?;
    }
    write!(offsets, "{}", keys.len()).map_err(|e| e.to_string())?;
    let mut out = String::from("// Создано build.rs крейта untra-net из effective_tld_names.dat Chrome 157. Не править.\n");
    writeln!(
        out,
        "/// Ключи правил по возрастанию байтов домена, подряд.\n\
         static KEYS: [u8; {}] = *b{keys:?};\n\
         /// Начало каждого ключа в `KEYS` и конец последнего.\n\
         static OFFSETS: [u32; {}] = [{offsets}];\n\
         /// Метки каждого правила.\n\
         static TAGS: [u8; {}] = [{tags_out}];\n\
         pub(super) fn rules() -> super::Rules<'static> {{\n    super::Rules::new(&KEYS, &OFFSETS, &TAGS)\n}}",
        keys.len(),
        rules.len() + 1,
        rules.len()
    )
    .map_err(|e| e.to_string())?;
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
    std::fs::write(out_dir.join("effective_tld_names.rs"), out).map_err(|e| e.to_string())
}

/// `NormalizeDataToRuleMap`: правила файла и «настоящие» TLD многоуровневых
/// правил (частный, только если все его правила из частного раздела).
fn rule_map(data: &str) -> Result<BTreeMap<String, u8>, String> {
    let mut rules = BTreeMap::new();
    let mut extra: BTreeMap<String, u8> = BTreeMap::new();
    let mut in_private = false;
    for line in data.split('\n') {
        if line.starts_with("// ===BEGIN PRIVATE DOMAINS===") {
            in_private = true;
            continue;
        }
        if line.starts_with("// ===END PRIVATE DOMAINS===") {
            in_private = false;
            continue;
        }
        if line.starts_with("//") || line.is_empty() {
            continue;
        }
        let line = line.split(['\r', '\n', ' ', '\t']).next().unwrap_or_default();
        let Some((domain, tags)) = normalize(line, if in_private { PRIVATE } else { 0 })? else {
            continue;
        };
        if rules.contains_key(&domain) {
            return Err(format!("правило {domain} повторяется"));
        }
        if let Some(dot) = domain.rfind('.')
            && dot + 1 < domain.len()
        {
            let tld = &domain[dot + 1..];
            let private = in_private && extra.get(tld).is_none_or(|t| t & PRIVATE != 0);
            extra.insert(tld.to_string(), if private { PRIVATE } else { 0 });
        }
        rules.insert(domain, tags);
    }
    for (tld, tags) in extra {
        rules.entry(tld).or_insert(tags);
    }
    Ok(rules)
}

/// `NormalizeRule`: одна ведущая и одна конечная точка снимаются, ведущие
/// `!` (исключение) и `*.` (wildcard) — в метки, остальное — хост
/// `GURL("http://" + domain)`. `None` — правило отброшено (пустое или
/// хост не разобран); правило вне ASCII — ошибка (DAFSA его не примет).
fn normalize(line: &str, mut tags: u8) -> Result<Option<(String, u8)>, String> {
    let mut domain = line.strip_prefix('.').unwrap_or(line);
    domain = domain.strip_suffix('.').unwrap_or(domain);
    if let Some(d) = domain.strip_prefix('!') {
        domain = d;
        tags |= EXCEPTION;
    } else if let Some(d) = domain.strip_prefix("*.") {
        domain = d;
        tags |= WILDCARD;
    }
    if domain.is_empty() {
        return Ok(None);
    }
    let url = untra_url::Url::parse(&format!("http://{domain}"));
    let host = url.host();
    if host.is_empty() {
        return Err(format!("правило {line}: хост не разобран"));
    }
    if !host.is_ascii() {
        return Err(format!("правило {line}: хост {host} вне ASCII"));
    }
    Ok(Some((host.to_string(), tags)))
}
