//! `Page.getResourceTree` и `Page.getResourceContent`. Chrome 157: `inspector_page_agent.cc:719-810,1565-1620`; формы ответов
//! сверены со съёмкой.
//!
//! Ресурсы и их тела берутся из журнала запросов страницы: тела он держит при `Network.enable`. Долги — в SPEC.

use serde_json::{Value, json};
use untra_cdp::{CdpError, PageReply};
use untra_page::NetEntry;

use super::cdpframes::MAIN;
use super::{CdpBackend, EVAL_WAIT, de_error, gone, id32, op};
use crate::cdpnet::{base64, cdp_type, error_text, header, mime_charset, response_body};

/// Запросы, которых нет среди ресурсов документа: сам документ и `ResourceType::kRaw` (`CachedResourcesForDocument`).
fn is_resource(e: &NetEntry) -> bool {
    !matches!(e.resource_type, "document" | "fetch" | "xhr" | "ping" | "websocket" | "eventsource")
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Ресурсы журнала: по одному на адрес, последняя загрузка — на месте первой.
fn resources(entries: &[NetEntry]) -> Vec<&NetEntry> {
    let mut out: Vec<&NetEntry> = Vec::new();
    for e in entries.iter().filter(|e| is_resource(e)) {
        match out.iter_mut().find(|x| without_fragment(&x.url) == without_fragment(&e.url)) {
            Some(x) => *x = e,
            None => out.push(e),
        }
    }
    out
}

/// `Page.FrameResource`.
fn resource_json(e: &NetEntry) -> Value {
    let headers = e.response.as_ref().map_or(&[][..], |r| &r.headers);
    let mut v = json!({"url": without_fragment(&e.url), "type": cdp_type(e.resource_type), "mimeType": mime_charset(headers).0, "contentSize": e.bytes});
    if let Some(t) = header(headers, "last-modified").and_then(untra_net::obstacle::parse_http_date) {
        v["lastModified"] = json!(t);
    }
    match &e.failed {
        Some(text) if error_text(text) == "net::ERR_ABORTED" => v["canceled"] = json!(true),
        Some(_) => v["failed"] = json!(true),
        // `Resource::ShouldIgnoreHTTPStatusCodeErrors`: ответ с кодом ошибки годится только картинке.
        None if e.status.is_some_and(|s| s >= 400) && e.resource_type != "image" => v["failed"] = json!(true),
        None => {}
    }
    v
}

/// Содержимое ресурса для `getResourceContent` (`CachedResourceContent`): текст — у документа, стилей и скриптов, `importScripts` тоже.
fn content(e: &NetEntry) -> Option<(String, bool)> {
    match e.resource_type {
        "document" | "stylesheet" | "script" => response_body(e, None),
        // `kRaw` — тоже текст (`HasTextContent`, `inspector_page_agent.cc:258`).
        _ if e.import_scripts => response_body(e, None),
        _ => Some((base64(e.response.as_ref()?.body.as_ref()?), true)),
    }
}

impl CdpBackend {
    pub(super) fn resources_command(&self, session: &str, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        let result = match method {
            "Page.getResourceTree" => {
                self.flush_page(target);
                let tree = self.call(target, EVAL_WAIT, op::FrameTree {})?;
                let (_, entries) = self.net_entries(target)?;
                let main = {
                    let s = self.lock();
                    let e = s.pages.get(target).ok_or_else(gone)?;
                    Self::main_frame_json(target, &id32(e.loaders), &e.url)
                };
                let mut root = Self::frame_tree_json(target, main, MAIN, &tree);
                empty_resources(&mut root);
                root["resources"] = resources(&entries).into_iter().map(resource_json).collect();
                json!({"frameTree": root})
            }
            "Page.getResourceContent" => {
                let get = |k: &str| match p.get(k) {
                    Some(Value::String(s)) => Ok(s.as_str()),
                    None => Err(de_error(k, "mandatory field missing")),
                    Some(_) => Err(de_error(k, "string value expected")),
                };
                let (frame, url) = (get("frameId")?, get("url")?);
                if !self.files.page_enabled(target, session) {
                    return Err(CdpError::server("Agent is not enabled."));
                }
                let known = Self::frame_number(target, frame)
                    .map(|n| Ok::<_, CdpError>(n == MAIN || self.call(target, EVAL_WAIT, op::FrameTree {})?.iter().any(|f| f.id == n)))
                    .transpose()?;
                if known != Some(true) {
                    return Err(CdpError::server("No frame for given id found"));
                }
                let (_, entries) = self.net_entries(target)?;
                let e = entries.iter().rev().find(|e| (is_resource(e) || e.resource_type == "document") && without_fragment(&e.url) == without_fragment(url));
                let e = e.ok_or_else(|| CdpError::server("No resource with given URL found"))?;
                let (body, b64) = content(e).ok_or_else(|| CdpError::server("Content unavailable. Resource was not cached"))?;
                json!({"content": body, "base64Encoded": b64})
            }
            _ => return Err(CdpError::not_found(method)),
        };
        Ok(PageReply { result, ..Default::default() })
    }
}

/// `resources` обязательно у каждого кадра; кадр запроса журнал не называет, поэтому все они числятся у главного.
fn empty_resources(tree: &mut Value) {
    tree["resources"] = json!([]);
    if let Some(kids) = tree.get_mut("childFrames").and_then(Value::as_array_mut) {
        kids.iter_mut().for_each(empty_resources);
    }
}
