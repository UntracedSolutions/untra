//! Ворота `./x live` (не входят в ratchet): живой прогон `untra mcp` по открытым страницам из
//! `harness/live-pages.toml`. Открыть → snapshot → прокрутка → переход по ссылке → текст.
//! Отказ сервера и проверка «вы человек?» записываются как есть, без обхода и повторов.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::course::Mcp;
use crate::{Out, root};

const NAV_TIMEOUT: Duration = Duration::from_secs(75);
const STEP_TIMEOUT: Duration = Duration::from_secs(40);
const SCROLL_TIMEOUT: Duration = Duration::from_secs(130);
const MARKERS: &[&str] = &[
    "verify you are human",
    "are you a robot",
    "are you human",
    "captcha",
    "just a moment",
    "checking your browser",
    "unusual traffic",
    "access denied",
    "подтвердите, что вы не робот",
    "проверка безопасности",
];

struct Page {
    kind: String,
    url: String,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Pass(String),
    Step(&'static str, String),
    Refused(u64),
    Human,
}

impl Verdict {
    fn label(&self) -> String {
        match self {
            Verdict::Pass(s) => format!("прошло ({s})"),
            Verdict::Step(step, e) => format!("сломан шаг {step}: {e}"),
            Verdict::Refused(c) => format!("отказ сервера ({c})"),
            Verdict::Human => "проверка \"вы человек?\"".into(),
        }
    }
}

fn load_pages() -> Result<Vec<Page>, String> {
    let p = root().join("harness/live-pages.toml");
    let t = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let v: toml::Table = t.parse().map_err(|e| format!("live-pages.toml: {e}"))?;
    let arr = v.get("page").and_then(|a| a.as_array()).ok_or("live-pages.toml: нет [[page]]")?;
    let mut hosts = std::collections::HashSet::new();
    let mut pages = Vec::new();
    for e in arr {
        let url = e.get("url").and_then(|x| x.as_str()).ok_or("page: нет url")?.to_string();
        let kind = e.get("kind").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if !hosts.insert(host_of(&url).to_string()) {
            return Err(format!("два адреса на один хост: {url}"));
        }
        pages.push(Page { kind, url });
    }
    Ok(pages)
}

pub(crate) fn host_of(url: &str) -> &str {
    url.split("://").nth(1).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("")
}

pub(crate) fn origin_of(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
    format!("{scheme}://{}", rest.split(['/', '?', '#']).next().unwrap_or(""))
}

pub(crate) fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let p = rest.find(['/', '?']).map_or("/", |i| &rest[i..]);
    p.split('#').next().unwrap_or("/").to_string()
}

fn profile_path() -> PathBuf {
    let dir = root().join("crates/profile/examples");
    for n in ["windows-x64-chrome157-nogpu.json", "windows-x64-cft157-ref.json"] {
        if dir.join(n).exists() {
            return dir.join(n);
        }
    }
    dir.join("windows-x64-chrome157.json")
}

fn call(m: &mut Mcp, name: &str, args: Value, t: Duration) -> Result<(Value, String), String> {
    m.timeout = t;
    let r = m.rpc("tools/call", json!({"name": name, "arguments": args}))?;
    let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
    if r["isError"] == json!(true) {
        return Err(text.lines().next().unwrap_or("ошибка").chars().take(120).collect());
    }
    Ok((crate::course::fields(&r).clone(), text))
}

pub(crate) fn human_check(text: &str) -> bool {
    let low: String = text.chars().take(4000).collect::<String>().to_lowercase();
    MARKERS.iter().any(|k| low.contains(k))
}

/// Первая внутренняя ссылка aria-снимка: тот же хост, не якорь, не текущая страница.
fn first_internal_link(aria: &str, cur: &str) -> Option<String> {
    let host = host_of(cur);
    for l in aria.lines().filter(|l| l.trim_start().starts_with("- link")) {
        let Some(i) = l.find("[href=\"") else { continue };
        let h = l[i + 7..].split('"').next().unwrap_or("");
        if h.is_empty() || h.starts_with('#') || h.starts_with("mailto:") || h.starts_with("javascript:") {
            continue;
        }
        let abs = if h.starts_with("http://") || h.starts_with("https://") {
            h.to_string()
        } else if let Some(r) = h.strip_prefix("//") {
            format!("https://{r}")
        } else if h.starts_with('/') {
            format!("{}{h}", origin_of(cur))
        } else if h.contains(':') {
            continue;
        } else {
            let base = cur.split(['?', '#']).next().unwrap_or(cur);
            let dir = base.rfind('/').map_or(base, |i| &base[..=i]);
            format!("{dir}{h}")
        };
        let abs = abs.split('#').next().unwrap_or("").to_string();
        if host_of(&abs) == host && abs != cur.split('#').next().unwrap_or("") {
            return Some(abs);
        }
    }
    None
}

fn nav(m: &mut Mcp, url: &str, step: &'static str) -> Result<(String, u64, String), Verdict> {
    let (sc, text) = call(m, "navigate", json!({"url": url, "wait_ms": 3000}), NAV_TIMEOUT).map_err(|e| Verdict::Step(step, e))?;
    // без кода ответа отказ сайта сошёл бы за открытую страницу
    let (Some(status), Some(fin)) = (sc["status"].as_u64(), sc["url"].as_str()) else {
        return Err(Verdict::Step(step, format!("в ответе navigate нет status или url: {sc}")));
    };
    let fin = fin.to_string();
    if status >= 400 {
        let body = call(m, "snapshot", json!({"format": "text", "max_chars": 3000}), STEP_TIMEOUT).map(|r| r.1).unwrap_or_default();
        return Err(if human_check(&body) { Verdict::Human } else { Verdict::Refused(status) });
    }
    Ok((fin, status, text))
}

fn run_page(page: &Page, session: &std::path::Path) -> Verdict {
    let args = vec![
        "--profile".to_string(),
        profile_path().display().to_string(),
        "--session".to_string(),
        session.display().to_string(),
    ];
    let mut m = match Mcp::spawn(&args, None) {
        Ok(m) => m,
        Err(e) => return Verdict::Step("запуск", e),
    };
    let v = steps(&mut m, page);
    let _ = m.finish();
    v
}

fn steps(m: &mut Mcp, page: &Page) -> Verdict {
    m.timeout = STEP_TIMEOUT;
    if let Err(e) = m.init() {
        return Verdict::Step("запуск", e);
    }
    let (cur, _, _) = match nav(m, &page.url, "открыть") {
        Ok(r) => r,
        Err(v) => return v,
    };
    let t1 = match call(m, "snapshot", json!({"format": "text"}), STEP_TIMEOUT) {
        Ok(r) => r.1,
        Err(e) => return Verdict::Step("snapshot", e),
    };
    if human_check(&t1) {
        return Verdict::Human;
    }
    if t1.trim().is_empty() {
        return Verdict::Step("snapshot", "пустой текст".into());
    }
    let aria = match call(m, "snapshot", json!({"format": "aria", "max_chars": 100000}), STEP_TIMEOUT) {
        Ok(r) => r.1,
        Err(e) => return Verdict::Step("snapshot aria", e),
    };
    // сбой прокрутки не прерывает прогон: остальные шаги тоже надо проверить
    let scroll_err = call(m, "scroll", json!({"dy": 1500, "mode": "fast"}), SCROLL_TIMEOUT).err();
    let Some(link) = first_internal_link(&aria, &cur) else {
        return Verdict::Step("ссылка", "нет внутренней ссылки в snapshot".into());
    };
    let (cur2, _, _) = match nav(m, &link, "переход") {
        Ok(r) => r,
        Err(v) => return v,
    };
    let t2 = match call(m, "snapshot", json!({"format": "text"}), STEP_TIMEOUT) {
        Ok(r) => r.1,
        Err(e) => return Verdict::Step("текст", e),
    };
    if human_check(&t2) {
        return Verdict::Human;
    }
    let chars = t2.chars().count();
    if chars < 50 {
        return Verdict::Step("текст", format!("слишком мало ({chars} симв.) на {cur2}"));
    }
    if let Some(e) = scroll_err {
        return Verdict::Step("прокрутка", format!("{e}; ссылка и текст ок, {chars} симв."));
    }
    Verdict::Pass(format!("{chars} симв.; {}", path_of(&cur2).chars().take(30).collect::<String>()))
}

pub fn gate(out: &mut Out) -> bool {
    let pages = match load_pages() {
        Ok(p) => p,
        Err(e) => {
            out.line(format!("live: {e}"));
            return false;
        }
    };
    let session = PathBuf::from(crate::collect::TMP_BASE).join(format!("live-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&session);
    let (mut ok, mut broken, mut detail) = (0, 0, String::new());
    for p in &pages {
        let t = Instant::now();
        let v = run_page(p, &session);
        match v {
            Verdict::Pass(_) => ok += 1,
            Verdict::Step(..) => broken += 1,
            _ => {}
        }
        let l = format!("{:<30} {:>3} с  {}  [{}]", host_of(&p.url), t.elapsed().as_secs(), v.label(), p.kind);
        detail.push_str(&l);
        detail.push('\n');
        out.line(l);
    }
    let _ = std::fs::write(PathBuf::from(crate::collect::TMP_BASE).join("live-last.txt"), detail);
    let _ = std::fs::remove_dir_all(&session);
    let skipped = pages.len() - ok - broken;
    out.line(format!("прошло {ok}/{}, сломано {broken}, прочее (отказ, проверка) {skipped}", pages.len()));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let a = "- link \"x\" [href=\"#top\"]\n- link \"o\" [href=\"https://other.org/\"]\n- link \"y\" [href=\"sub/p\"]";
        assert_eq!(first_internal_link(a, "https://h.org/a/b").as_deref(), Some("https://h.org/a/sub/p"));
    }
}
