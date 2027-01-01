//! `./x why sites [<сайт>…]`: по наблюдениям `./x sites` (`chrome.json`, `untra.json`,
//! `archive.json` в `/Volumes/Untra/tmp/sites/<сайт>/`) — запросы «не сделан» и «лишний», первый
//! из них по порядку записи и его инициатор, если он есть в записи; иначе — чего в записи нет.
//! Только чтение; сравнение запросов — как у `./x sites` (без запросов браузера и промахов эталона,
//! изменчивые параметры заменены на `~`).

use crate::Out;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const BASE: &str = "/Volumes/Untra/tmp/sites";
/// Те же изменчивые параметры, что у `./x sites` (`harness/src/sites.rs`, `VOLATILE_PARAMS`).
const VOLATILE_PARAMS: &[&str] = &["_", "_t", "_r", "_z", "z", "ts", "timestamp", "rnd", "rand", "random", "cb", "nocache", "cachebust"];

/// «МЕТОД url» с изменчивыми значениями запроса, заменёнными на `~` (как у `./x sites`).
fn norm_req(r: &str) -> String {
    let Some((head, q)) = r.split_once('?') else { return r.to_string() };
    let (q, frag) = q.split_once('#').map_or((q, ""), |(a, b)| (a, b));
    let ps: Vec<String> = q
        .split('&')
        .map(|p| match p.split_once('=') {
            Some((k, v)) if VOLATILE_PARAMS.contains(&k) || (v.len() >= 10 && v.bytes().all(|b| b.is_ascii_digit())) => format!("{k}=~"),
            _ => p.to_string(),
        })
        .collect();
    format!("{head}?{}{}", ps.join("&"), if frag.is_empty() { String::new() } else { format!("#{frag}") })
}

/// Запрос записи: строка «МЕТОД url» или объект с `request` (и, может быть, `initiator`).
fn req_name(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string).or_else(|| v["request"].as_str().map(str::to_string))
}

fn set(v: &Value) -> BTreeSet<String> {
    v.as_array().into_iter().flatten().filter_map(req_name).map(|r| norm_req(&r)).collect()
}

/// Инициатор запроса `r` в записи, если он там есть.
fn initiator(obs: &Value, r: &str) -> Option<String> {
    let e = obs["requests"]["all"].as_array()?.iter().find(|e| req_name(e).is_some_and(|n| norm_req(&n) == r))?;
    let i = e.get("initiator").filter(|i| i.is_object())?;
    let at = i["url"].as_str().map(|u| format!(" {u}:{}", i["lineNumber"])).unwrap_or_default();
    Some(format!("{}{at}", i["type"].as_str().unwrap_or("?")))
}

/// Разбор одного сайта: строки вывода и найден ли в записи хоть один инициатор.
pub(crate) fn site_why(name: &str, c: &Value, u: &Value, archive: Option<&Value>) -> (Vec<String>, bool) {
    let browser: BTreeSet<String> = set(&c["requests"]["browser"]).union(&set(&u["requests"]["browser"])).cloned().collect();
    let miss = set(&c["requests"]["miss"]);
    let (cr, ur) = (set(&c["requests"]["all"]), set(&u["requests"]["all"]));
    let not_made: Vec<&String> = cr.difference(&ur).filter(|r| !miss.contains(*r) && !browser.contains(*r)).collect();
    let extra: Vec<&String> = ur.difference(&cr).filter(|r| !browser.contains(*r)).collect();
    if not_made.is_empty() && extra.is_empty() {
        return (vec![format!("{name}: запросы совпали")], false);
    }
    // порядок: записи Chrome в архиве идут по завершению загрузки — ближайшее, что есть, к порядку запросов
    let order: Vec<String> = archive
        .and_then(|a| a["entries"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| Some(norm_req(&format!("{} {}", e["method"].as_str()?, e["url"].as_str()?))))
        .collect();
    let first = |v: &[&String]| -> Option<(String, Option<usize>)> {
        let by_order = v.iter().filter_map(|r| order.iter().position(|o| o == *r).map(|i| ((*r).clone(), Some(i)))).min_by_key(|x| x.1);
        by_order.or_else(|| v.first().map(|r| ((*r).clone(), None)))
    };
    let mut lines = vec![format!("{name}: не сделано {}, лишних {}", not_made.len(), extra.len())];
    let mut any_init = false;
    for (what, v, obs) in [("не сделан", &not_made, c), ("лишний", &extra, u)] {
        let Some((r, pos)) = first(v) else { continue };
        let at = pos.map_or("порядка нет (в записи — множество)".to_string(), |i| format!("#{i} в архиве Chrome"));
        let init = initiator(obs, &r);
        any_init |= init.is_some();
        let init = init.map_or("инициатора нет в записи".to_string(), |i| format!("инициатор {i}"));
        lines.push(format!("  первый {what}: {} — {at}; {init}", crate::geom::short(&r, 90)));
    }
    (lines, any_init)
}

fn read(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    if args.first().map(String::as_str) != Some("sites") {
        out.line("why sites [<сайт>…]");
        return false;
    }
    let names = &args[1..];
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(BASE) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join("chrome.json").exists()).collect(),
        Err(e) => {
            out.line(format!("{BASE}: {e}"));
            return false;
        }
    };
    dirs.sort();
    dirs.retain(|d| names.is_empty() || d.file_name().and_then(|n| n.to_str()).is_some_and(|n| names.iter().any(|x| x == n)));
    let (mut n, mut any_init) = (0, false);
    for d in &dirs {
        let name = d.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        let (Some(c), Some(u)) = (read(&d.join("chrome.json")), read(&d.join("untra.json"))) else {
            out.line(format!("{name}: нет chrome.json или untra.json"));
            continue;
        };
        let (lines, init) = site_why(name, &c, &u, read(&d.join("archive.json")).as_ref());
        n += 1;
        any_init |= init;
        if lines.len() > 1 || names.len() == 1 {
            for l in lines {
                out.line(l);
            }
        }
    }
    if n == 0 {
        out.line("нет наблюдений: ./x sites run");
        return false;
    }
    if !any_init {
        out.line("чего не хватает для инициатора: Chrome — sites.rs не сохраняет Network.requestWillBeSent.initiator и время,");
        out.line("  requests.all — множество (порядок потерян); untra — запросы видны только прокси (без инициатора),");
        out.line("  инициатор есть в CDP untra (crates/cli/src/cdpnet.rs), но `untra run` его не пишет.");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn first_differing_request_by_archive_order_and_initiator() {
        let c = json!({"requests": {
            "all": ["GET https://a/", "GET https://a/x.js", {"request": "GET https://a/y.css", "initiator": {"type": "parser", "url": "https://a/", "lineNumber": 3}}, "GET https://a/f.ico"],
            "browser": ["GET https://a/f.ico"], "miss": []}});
        let u = json!({"requests": {"all": ["GET https://a/", "GET https://a/z.js?_=123"], "browser": [], "miss": []}});
        let arch = json!({"entries": [{"method": "GET", "url": "https://a/"}, {"method": "GET", "url": "https://a/y.css"}, {"method": "GET", "url": "https://a/x.js"}]});
        let (l, init) = site_why("a", &c, &u, Some(&arch));
        assert!(init);
        assert_eq!(l[0], "a: не сделано 2, лишних 1");
        assert_eq!(l[1], "  первый не сделан: GET https://a/y.css — #1 в архиве Chrome; инициатор parser https://a/:3");
        assert_eq!(l[2], "  первый лишний: GET https://a/z.js?_=~ — порядка нет (в записи — множество); инициатора нет в записи");
    }

    #[test]
    fn equal_requests() {
        let c = json!({"requests": {"all": ["GET https://a/?ts=1"], "browser": [], "miss": []}});
        let u = json!({"requests": {"all": ["GET https://a/?ts=2"], "browser": [], "miss": []}});
        assert_eq!(site_why("a", &c, &u, None), (vec!["a: запросы совпали".to_string()], false));
    }
}
