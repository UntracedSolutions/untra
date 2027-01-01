//! `./x sites probe <сайт> <селектор>… [--style <свойство>]… [--js <выражение>]…`: один и тот же замер
//! (ректы, computed-стили, выражения) в Chrome и в untra по записанному архиву сайта. Инструмент разбора,
//! не ворота: различия — находки, а не ошибка.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{BASE, OBSERVE_JS, SETTLE_DEFAULT_MS, Site, observe_chrome_expr, observe_untra_expr, pick, short};
use crate::Out;
use crate::collect;

const PROBE_JS: &str = include_str!("../../sites/probe.js");
/// Сколько первых совпавших узлов селектора измеряется (число зашито и в `probe.js`).
const MAX_NODES: usize = 8;
/// Различие ректа, начиная с которого строка попадает в таблицу, px.
const RECT_TOLERANCE: f64 = 0.5;
const SCREEN_LINES: usize = 44;

struct Request {
    site: String,
    sels: Vec<String>,
    styles: Vec<String>,
    js: Vec<String>,
}

fn parse(args: &[String]) -> Result<Request, String> {
    let (mut site, mut sels, mut styles, mut js) = (None, Vec::new(), Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--style" => styles.push(it.next().ok_or("--style без свойства")?.clone()),
            "--js" => js.push(it.next().ok_or("--js без выражения")?.clone()),
            _ if site.is_none() => site = Some(a.clone()),
            _ => sels.push(a.clone()),
        }
    }
    let site = site.ok_or("использование: ./x sites probe <сайт> <селектор>… [--style <свойство>]… [--js <выражение>]…")?;
    if sels.is_empty() && js.is_empty() {
        return Err("нужен хотя бы один селектор или --js".into());
    }
    Ok(Request { site, sels, styles, js })
}

/// Выражение страницы: обычное наблюдение сайта (тот же сценарий и ожидания), а замер — сразу после сценария
/// в той же странице; его результат кладётся в поле `probe` наблюдения.
fn expr(site: &Site, req: &Request) -> String {
    let spec = json!({"sels": req.sels, "styles": req.styles, "js": req.js});
    format!(
        "(async function(){{var probe;var o=JSON.parse(await ({OBSERVE_JS})({}, async function(waitFor){{try{{return await (async function(waitFor){{ {} }})(waitFor)}}finally{{probe=({PROBE_JS})({spec})}}}}));o.probe=probe;return JSON.stringify(o)}})()",
        json!(site.selectors),
        site.scenario
    )
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn rect_text(r: &Value) -> String {
    r.as_array().map_or("-".into(), |a| a.iter().map(|v| num(v).to_string()).collect::<Vec<_>>().join(" "))
}

fn rect_differs(a: &Value, b: &Value) -> bool {
    match (a.as_array(), b.as_array()) {
        (Some(x), Some(y)) if x.len() == y.len() => x.iter().zip(y).any(|(p, q)| (num(p) - num(q)).abs() > RECT_TOLERANCE),
        (None, None) => false,
        _ => true,
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        o => o.to_string(),
    }
}

fn keys<'a>(a: &'a Value, b: &'a Value) -> BTreeSet<&'a String> {
    a.as_object().into_iter().chain(b.as_object()).flat_map(|m| m.keys()).collect()
}

/// Строки различий «метка, Chrome, Untra» и число совпавших значений.
fn compare(c: &Value, u: &Value) -> (Vec<(String, String, String)>, usize) {
    let (mut rows, mut same) = (Vec::new(), 0);
    let mut put = |label: String, a: String, b: String, equal: bool| {
        if equal {
            same += 1;
        } else {
            rows.push((label, a, b));
        }
    };
    for s in keys(&c["sel"], &u["sel"]) {
        let (a, b) = (&c["sel"][s.as_str()], &u["sel"][s.as_str()]);
        if a["error"].is_string() || b["error"].is_string() || a.is_null() || b.is_null() {
            let side = |v: &Value| if v.is_null() { "нет".to_string() } else if v["error"].is_string() { text(&v["error"]) } else { "ok".to_string() };
            put(s.clone(), side(a), side(b), a["error"].is_string() && a["error"] == b["error"]);
            continue;
        }
        put(format!("{s} (найдено)"), text(&a["count"]), text(&b["count"]), a["count"] == b["count"]);
        let n = a["items"].as_array().map_or(0, Vec::len).min(b["items"].as_array().map_or(0, Vec::len)).min(MAX_NODES);
        for i in 0..n {
            let (x, y) = (&a["items"][i], &b["items"][i]);
            put(format!("{s}[{i}] rect"), rect_text(&x["rect"]), rect_text(&y["rect"]), !rect_differs(&x["rect"], &y["rect"]));
            for p in keys(&x["style"], &y["style"]) {
                let (l, r) = (&x["style"][p.as_str()], &y["style"][p.as_str()]);
                put(format!("{s}[{i}] {p}"), text(l), text(r), l == r);
            }
        }
    }
    for j in keys(&c["js"], &u["js"]) {
        let (l, r) = (&c["js"][j.as_str()], &u["js"][j.as_str()]);
        put(format!("js: {j}"), text(l), text(r), l == r);
    }
    (rows, same)
}

fn measure(site: &Site, dir: &Path, req: &Request) -> Result<(Value, Value), String> {
    let e = expr(site, req);
    let c = observe_chrome_expr(site, dir, &e).map_err(|x| format!("Chrome: {x}"))?;
    if c["probe"].is_null() {
        return Err(format!("Chrome не отдал замер (сценарий: {})", c["scenario"].as_str().unwrap_or("?")));
    }
    let settle = c["settle_ms"].as_u64().unwrap_or(SETTLE_DEFAULT_MS);
    let u = observe_untra_expr(site, dir, settle, &e).map_err(|x| format!("untra: {x}"))?;
    if u["probe"].is_null() {
        return Err(format!("untra не отдал замер (выход {}, {})", u["exit"].as_str().unwrap_or("?"), short(&u["stderr"].to_string(), 200)));
    }
    Ok((c["probe"].clone(), u["probe"].clone()))
}

pub(super) fn run(out: &mut Out, all: &[Site], args: &[String]) -> bool {
    let req = match parse(args) {
        Ok(r) => r,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let site = match pick(all, std::slice::from_ref(&req.site)) {
        Ok(s) => s[0],
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let file = PathBuf::from(BASE).join(format!("probe-{}{}.json", site.name, super::plat_suffix()));
    match report(out, site, &site.arch_dir(), &req, &file) {
        Ok(()) => true,
        Err(e) => {
            out.line(format!("{}: проба не снята: {e}", site.name));
            false
        }
    }
}

fn report(out: &mut Out, site: &Site, dir: &Path, req: &Request, file: &Path) -> Result<(), String> {
    let (c, u) = measure(site, dir, req)?;
    let (rows, same) = compare(&c, &u);
    std::fs::write(file, collect::pretty(&json!({"site": site.name, "chrome": c, "untra": u}))).map_err(|e| format!("{}: {e}", file.display()))?;
    out.line(format!("{}: различий {}, совпало {same}; полный замер: {}", site.name, rows.len(), file.display()));
    if !rows.is_empty() {
        out.line("значение | Chrome | Untra");
    }
    for (l, a, b) in rows.iter().take(SCREEN_LINES) {
        out.line(format!("{} | {} | {}", short(l, 70), short(a, 50), short(b, 50)));
    }
    if rows.len() > SCREEN_LINES {
        out.line(format!("ещё {} строк, см. файл", rows.len() - SCREEN_LINES));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_probe_arguments() {
        let r = parse(&args(&["s", ".a", "--style", "height", "p", "--js", "1+1", "--style", "color"])).unwrap();
        assert_eq!((r.site.as_str(), r.sels, r.styles, r.js), ("s", args(&[".a", "p"]), args(&["height", "color"]), args(&["1+1"])));
        assert!(parse(&args(&["s"])).is_err());
        assert!(parse(&args(&["s", ".a", "--style"])).is_err());
    }

    #[test]
    fn compares_rects_styles_and_js() {
        let c = json!({"sel": {".a": {"count": 1, "items": [{"rect": [0, 0, 100, 20.2], "style": {"height": "20px", "color": "red"}}]},
                               ".b": {"count": 2, "items": []}}, "js": {"1": "1", "2": "throw: x"}});
        let u = json!({"sel": {".a": {"count": 1, "items": [{"rect": [0, 0, 100.4, 21], "style": {"height": "21px", "color": "red"}}]},
                               ".b": {"count": 1, "items": []}}, "js": {"1": "1", "2": "2"}});
        let (rows, same) = compare(&c, &u);
        let labels: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(labels, [".a[0] rect", ".a[0] height", ".b (найдено)", "js: 2"]);
        assert_eq!(same, 3);
    }

    /// Локальный блок с известным размером: обе стороны снимают одинаковые ректы и стили. Без сети: страницу отдаёт прокси воспроизведения.
    #[test]
    fn local_block_measures_the_same() {
        use super::super::{Archive, Entry};
        if !crate::untra_bin().exists() {
            eprintln!("untra не собран ({}): проба сторон не проверена", crate::untra_bin().display());
            return;
        }
        // untra не ходит на частные адреса, поэтому страница — запись под тестовым именем, а отдаёт её прокси воспроизведения
        let body = "<!doctype html><body style=\"margin:0\"><div id=b style=\"width:120px;height:30px;padding:3px;line-height:18px\">x</div></body>";
        let entry = Entry {
            method: "GET".into(),
            url: "https://probe.test/".into(),
            status: 200,
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.as_bytes().to_vec(),
            error: None,
            by: String::new(),
        };
        let site = Site { name: "local-probe".into(), url: "https://probe.test/".into(), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = Path::new(collect::TMP_BASE).join(format!("sites-test-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Archive { main: "https://probe.test/".into(), entries: vec![entry], volatile: Vec::new(), seen: Vec::new() }.save(&d).unwrap();
        let req = Request { site: site.name.clone(), sels: args(&["#b", ".none"]), styles: args(&["line-height", "padding-top"]), js: args(&["document.querySelectorAll('div').length"]) };
        let (c, u) = measure(&site, &d, &req).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(c["sel"]["#b"]["items"][0]["rect"], json!([0, 0, 126, 36]));
        let (rows, same) = compare(&c, &u);
        assert!(rows.is_empty(), "{rows:?}");
        assert_eq!(same, 6);
        assert_eq!(c["js"], u["js"]);
    }
}
