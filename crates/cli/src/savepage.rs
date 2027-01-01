//! `--save-page <каталог>`: документ как пришёл и после скриптов, каждый ответ страницы своим файлом и `manifest.json`
//! (URL → файл). Имена файлов — наши (номер запроса и очищенный конец пути URL), поэтому из каталога не выходят и не совпадают.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{Value, json};
use untra_page::{Body, Evaluated, NetRecord, NetSource, Page, Unread};

use crate::capture::unread_download;
use crate::collect::{cut, error, mime, private_dir, private_file, put_url_size, resource_type, same_url, settled};
use crate::when::iso;

/// Символов в имени файла до расширения.
const NAME_CHARS: usize = 60;

/// Разметка документа после скриптов; `None` — документ не HTML. Читает изолированный мир: страница этого не видит.
pub(crate) fn rendered(page: &mut Page) -> Result<Option<String>, String> {
    if !matches!(page.content_type(), "text/html" | "application/xhtml+xml") {
        return Ok(None);
    }
    let frame = page.main_frame();
    let world = page.create_isolated_world(frame, "untra-internal", false)?;
    let src = "(()=>{const d=document,t=d.doctype;return (t?'<!DOCTYPE '+t.name+'>':'')+(d.documentElement?d.documentElement.outerHTML:'')})()";
    match page.evaluate_json_in_world(world, src, false)? {
        Evaluated::Json(j) => serde_json::from_str(&j).map(Some).map_err(|e| e.to_string()),
        Evaluated::Opaque(d) => Err(d),
    }
}

/// Имя файла ответа: `<номер>-<конец пути>`.
fn file_name(id: u64, url: &str) -> String {
    let safe = crate::netloader::suggested_filename(None, url);
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && e.len() <= 10 => (s, format!(".{e}")),
        _ => (safe.as_str(), String::new()),
    };
    format!("{id}-{}{ext}", stem.chars().take(NAME_CHARS).collect::<String>())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    private_file(path).and_then(|mut f| f.write_all(bytes)).map_err(|e| format!("{}: {e}", path.display()))
}

/// Пишет тело; `Err` внутри — почему тела нет.
fn write_body(path: &Path, body: &Body) -> Result<Result<(), &'static str>, String> {
    Ok(match body {
        Body::Mem(d) => Ok(write(path, d)?),
        Body::Truncated { kept, .. } => Ok(write(path, kept)?),
        Body::File { path: from, .. } => {
            let copy = || std::io::copy(&mut std::fs::File::open(from)?, &mut private_file(path)?);
            copy().map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(())
        }
        Body::None => Err("no body"),
        Body::Off => Err("the body was not captured"),
        Body::Unread(Unread::Redirect) => Err("a redirect"),
        Body::Unread(Unread::Pending) => Err("the response was not read to its end"),
        Body::Unread(Unread::Evicted) => Err("the body is over the limit of the session"),
        Body::Unread(Unread::Spill(_)) => Err("the body could not be written to disk"),
    })
}

/// Сохраняет страницу `url` и записи её сеанса. `original` — ответ документа, если его знает сама страница; иначе он берётся из журнала.
pub(crate) fn save(dir: &Path, records: Vec<Arc<NetRecord>>, url: &str, original: Option<&[u8]>, rendered: Option<&str>) -> Result<(), String> {
    let resources = dir.join("resources");
    private_dir(&resources).map_err(|e| format!("{}: {e}", resources.display()))?;
    let mut records: Vec<_> = records.into_iter().map(settled).collect();
    records.sort_by_key(|r| r.id);
    // Номера журнала идут подряд с 1: пропавшие вытеснены.
    let dropped = records.last().map_or(0, |r| r.id - records.len() as u64);
    let main = records.iter().rev().find(|r| r.source == NetSource::Page && r.resource_type == "document" && same_url(&r.url, url)).map(|r| r.id);
    let ext = if rendered.is_some() { "html" } else { "bin" };
    let (first, after) = (format!("document.original.{ext}"), "document.rendered.html");
    let mut document = json!({"original": null, "rendered": null});
    if let Some(b) = original {
        write(&dir.join(&first), b)?;
        document["original"] = json!(first);
    }
    if let Some(h) = rendered {
        write(&dir.join(after), h.as_bytes())?;
        document["rendered"] = json!(after);
    }
    let mut list = Vec::new();
    for r in &records {
        let is_main = main == Some(r.id);
        let (file, missing) = if is_main && original.is_some() {
            (Some(first.clone()), None)
        } else {
            let name = if is_main { first.clone() } else { format!("resources/{}", file_name(r.id, &r.url)) };
            let written = match unread_download(r) {
                Some(why) => Err(why),
                None => write_body(&dir.join(&name), &r.response_body)?,
            };
            match written {
                Ok(()) => (Some(name), None),
                Err(why) => (None, Some(why)),
            }
        };
        if is_main && let Some(f) = &file {
            document["original"] = json!(f);
        }
        list.push(entry(r, file, missing));
    }
    let manifest = json!({"url": url, "savedDateTime": iso(SystemTime::now()), "document": document, "resources": list, "dropped": dropped});
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    write(&dir.join("manifest.json"), text.as_bytes())
}

fn entry(r: &NetRecord, file: Option<String>, missing: Option<&str>) -> Value {
    let part = matches!(r.response_body, Body::Truncated { .. }) || cut(r);
    let mut v = json!({
        "id": r.id,
        "redirectFrom": r.redirect_from,
        "url": r.url,
        "method": r.method,
        "resourceType": resource_type(r.resource_type),
        "status": r.response.as_ref().map(|a| a.status),
        "mimeType": r.response.as_ref().map(|a| mime(&a.headers)),
        "file": file,
        "truncated": part,
        "missing": missing,
        "error": error(r),
    });
    put_url_size(&mut v, Some(&r.url));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::tests::record;

    #[test]
    fn file_names_stay_in_the_directory() {
        for url in ["http://h/../../etc/passwd", "http://h/..", "http://h/a/..%2f..%2fx", "http://h/..\\..\\x", "http://h/", "http://h/%00", "http://h/C:", "x:../../y", "http://h/con"] {
            let n = file_name(7, url);
            assert!(n.starts_with("7-") && !n.contains(['/', '\\', '\0', ':']), "{url}: {n}");
        }
        let long = file_name(7, &format!("http://h/{}.css", "я".repeat(400)));
        assert!(long.ends_with(".css") && long.chars().count() <= NAME_CHARS + 6 && long.len() < 255, "{long}");
    }

    #[test]
    fn the_manifest_maps_urls_to_files() {
        let dir = tempfile::tempdir().unwrap();
        let body = |s: &str| Body::Mem(Arc::new(s.as_bytes().to_vec()));
        let r = |id, url: &str, kind, b| Arc::new(NetRecord { id, url: url.into(), resource_type: kind, response_body: b, redirect_from: None, ..record() });
        let records = vec![
            r(3, "http://h/s.css", "style", body("b{}")),
            r(2, "http://h/", "document", body("<p>")),
            r(1, "http://h/go", "document", Body::Unread(Unread::Redirect)),
            r(4, "http://h/s.css", "style", body("i{}")),
        ];
        let to = dir.path().join("page");
        save(&to, records, "http://h/#x", None, Some("<html>")).unwrap();
        let read = |n: &str| std::fs::read_to_string(to.join(n)).unwrap();
        let m: Value = serde_json::from_str(&read("manifest.json")).unwrap();
        assert_eq!(m["document"], json!({"original": "document.original.html", "rendered": "document.rendered.html"}));
        assert_eq!((read("document.original.html"), read("document.rendered.html")), ("<p>".into(), "<html>".into()));
        let list = m["resources"].as_array().unwrap();
        assert_eq!(list.iter().map(|r| r["id"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!((&list[0]["file"], &list[0]["missing"]), (&Value::Null, &json!("a redirect")));
        assert_eq!((read(list[2]["file"].as_str().unwrap()), read(list[3]["file"].as_str().unwrap())), ("b{}".into(), "i{}".into()), "ответы одного адреса не затирают друг друга");
        #[cfg(unix)]
        for n in ["manifest.json", list[2]["file"].as_str().unwrap()] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(to.join(n)).unwrap().permissions().mode() & 0o777, 0o600, "{n}");
        }
    }

    /// Недокачанный файл отменённого не сохраняется, как и у ещё идущего; пришедшая часть упавшего — с пометкой.
    #[test]
    fn the_manifest_marks_cut_bodies() {
        use untra_page::{NetReply, NetState};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part");
        std::fs::write(&path, "part").unwrap();
        let file = || Body::File { path: path.clone(), len: 4 };
        let failed = || NetState::Failed("net::ERR_CONNECTION_RESET".into());
        let r = |id, state, response_body| NetRecord { id, state, response_body, ..record() };
        let socket = |id, state| NetRecord { resource_type: "websocket", response: Some(NetReply { status: 101, ..Default::default() }), ..r(id, state, Body::None) };
        let records = vec![
            r(1, NetState::Cancelled, file()),
            r(2, NetState::Pending, Body::Unread(Unread::Pending)),
            r(3, failed(), file()),
            r(4, NetState::Finished, file()),
            socket(5, NetState::Cancelled),
            socket(6, failed()),
            NetRecord { method: "HEAD".into(), ..r(7, NetState::Pending, Body::Unread(Unread::Pending)) },
        ];
        let to = dir.path().join("page");
        save(&to, records.into_iter().map(Arc::new).collect(), "http://h/", None, None).unwrap();
        let m: Value = serde_json::from_slice(&std::fs::read(to.join("manifest.json")).unwrap()).unwrap();
        let got: Vec<_> = m["resources"].as_array().unwrap().iter().map(|r| (r["file"].is_string(), r["truncated"] == true, r["missing"].as_str())).collect();
        let unread = (false, true, Some("the response was not read to its end"));
        let none = (false, false, Some("no body"));
        assert_eq!(got, [unread, unread, (true, true, None), (true, false, None), none, none, none]);
    }

    /// Документ с длинным адресом `data:` находится и по обрезанному адресу записи, а опись говорит, что адрес неполон.
    #[test]
    fn a_long_data_document_is_the_main_one() {
        let dir = tempfile::tempdir().unwrap();
        let full = format!("data:text/html,{}", "a".repeat(3000));
        let cut = format!("{}…{}", &full[..1024], full.len());
        let r = NetRecord { url: cut, resource_type: "document", response_body: Body::Mem(Arc::new(b"<p>".to_vec())), ..record() };
        save(dir.path(), vec![Arc::new(r)], &full, None, Some("<p>")).unwrap();
        let m: Value = serde_json::from_slice(&std::fs::read(dir.path().join("manifest.json")).unwrap()).unwrap();
        assert_eq!((&m["url"], &m["document"]["original"], &m["resources"][0]["urlSize"]), (&json!(full), &json!("document.original.html"), &json!(3015)));
    }

    /// Вытесненные из журнала ответы не сохранены: их число — в описи.
    #[test]
    fn the_manifest_counts_dropped_responses() {
        let dir = tempfile::tempdir().unwrap();
        let records = [5, 2, 3].map(|id| Arc::new(NetRecord { id, ..record() })).to_vec();
        save(dir.path(), records, "http://h/", None, None).unwrap();
        let m: Value = serde_json::from_slice(&std::fs::read(dir.path().join("manifest.json")).unwrap()).unwrap();
        assert_eq!((&m["dropped"], m["resources"].as_array().unwrap().len()), (&json!(2), 3));
    }

    /// Документ из файла: в журнале его нет, байты знает команда.
    #[test]
    fn a_document_outside_the_journal_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), Vec::new(), "file:///a.html", Some(b"raw"), None).unwrap();
        assert_eq!(std::fs::read(dir.path().join("document.original.bin")).unwrap(), b"raw");
    }
}
