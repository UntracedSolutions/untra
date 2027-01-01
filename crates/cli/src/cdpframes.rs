//! Вложенные кадры в CDP (s/cdp-frames): дерево кадров (`Page.getFrameTree` с `childFrames`), события
//! `Page.frameAttached`/`frameStartedLoading`/`frameNavigated`/`frameDetached` подкадров, `DOM.getFrameOwner`,
//! `Page.createIsolatedWorld` в подкадре. Контексты подкадров объявляются `Runtime.executionContextCreated`
//! с `auxData.frameId` кадра (`CdpBackend::context_event`), их удалённые объекты — общим путём `Runtime.*`.
//! Источник — Blink `InspectorPageAgent::BuildObjectForFrame`/`BuildObjectForFrameTree`
//! (inspector_page_agent.cc:1491-1562), `FrameAttachedToParent`/`FrameDetachedFromParent`/`WillCommitLoad`
//! (:1116-1178), `InspectorDOMAgent::getFrameOwner` (inspector_dom_agent.cc:3475-3505).
//! Кадры одного сайта живут в процессе страницы (ADR 036); кадр другого сайта отдельной целью (OOPIF) — долг.

use serde_json::{Value, json};
use untra_cdp::{CdpError, PageReply};

use super::{CdpBackend, EVAL_WAIT, de_error, gone, id32, origin};
use crate::fullpage::{Committed, FrameEv, FrameInfo};
use crate::pageop as op;

pub(super) const MAIN: u64 = 0;

/// `loaderId` документа подкадра: номер кадра и номер его документа (у главного — счётчик вкладки, `id32`).
pub(super) fn sub_loader(frame: u64, document: u64) -> String {
    format!("{:032X}", 0x5A17_0001u128 << 96 | u128::from(frame) << 48 | u128::from(document))
}

/// Общая часть `Page.Frame`: URL без фрагмента, фрагмент — отдельно (`inspector_page_agent.cc:1491-1522`).
fn frame_json(id: &str, loader_id: &str, url: &str, mime: &str) -> Value {
    let (base, fragment) = url.split_once('#').map_or((url, None), |(u, f)| (u, Some(f)));
    let mut v = json!({"id": id, "loaderId": loader_id, "url": base, "domainAndRegistry": "", "securityOrigin": origin(base), "mimeType": mime,
        "secureContextType": "InsecureScheme", "crossOriginIsolatedContextType": "NotIsolated", "gatedAPIFeatures": []});
    if let Some(f) = fragment {
        v["urlFragment"] = json!(format!("#{f}"));
    }
    v
}

impl CdpBackend {
    /// Номер кадра по CDP `frameId` цели: главный — id цели, вложенный — `{target}.{n}` (`frame_name`).
    pub(super) fn frame_number(target: &str, id: &str) -> Option<u64> {
        if id == target {
            return Some(MAIN);
        }
        id.strip_prefix(target)?.strip_prefix('.')?.parse().ok().filter(|n| *n != MAIN)
    }

    /// `Page.Frame` подкадра (`BuildObjectForFrame`): URL без фрагмента и `urlFragment`, родитель, имя
    /// (`name` владельца, без него — `id`), MIME документа.
    pub(super) fn sub_frame_json(target: &str, f: &FrameInfo) -> Value {
        let mut v = frame_json(&Self::frame_name(target, f.id), &sub_loader(f.id, f.document), &f.url, &f.mime);
        v["parentId"] = json!(Self::frame_name(target, f.parent));
        v["name"] = json!(f.name);
        v
    }

    /// `Page.Frame` главного кадра (`BuildObjectForFrame`).
    pub(super) fn main_frame_json(target: &str, loader_id: &str, url: &str) -> Value {
        frame_json(target, loader_id, url, "text/html")
    }

    /// «init» документа подкадра (`DocumentLoader::StartLoading`): у начального пустого — сразу после `frameAttached`
    /// (`LocalFrame::Init`), у документа навигации — до `frameNavigated`.
    pub(super) fn frame_init(&self, target: &str, frame: u64, document: u64) -> (String, Value) {
        (
            "Page.lifecycleEvent".into(),
            json!({"frameId": Self::frame_name(target, frame), "loaderId": sub_loader(frame, document), "name": "init", "timestamp": self.now()}),
        )
    }

    /// CDP-событие кадра из журнала страницы.
    pub(super) fn frame_event(target: &str, e: FrameEv) -> (String, Value) {
        match e {
            FrameEv::Attached { frame, parent } => (
                "Page.frameAttached".into(),
                json!({"frameId": Self::frame_name(target, frame), "parentFrameId": Self::frame_name(target, parent)}),
            ),
            FrameEv::StartedLoading(f) => ("Page.frameStartedLoading".into(), json!({"frameId": Self::frame_name(target, f)})),
            FrameEv::Navigated(f) => ("Page.frameNavigated".into(), json!({"frame": Self::sub_frame_json(target, &f), "type": "Navigation"})),
            FrameEv::Detached(f) => ("Page.frameDetached".into(), json!({"frameId": Self::frame_name(target, f), "reason": "remove"})),
        }
    }

    /// `frameNavigated` начального документа кадра, добавленного скриптом (`iframe` без адреса или `about:blank`): Chrome
    /// фиксирует его сразу, до контекстов кадра. Кадр с начатой загрузкой фиксируется позже — событием из журнала.
    pub(super) fn blank_commit(&self, target: &str, frame: u64) -> Option<(String, Value)> {
        let tree = self.call(target, EVAL_WAIT, op::FrameTree {}).ok()?;
        let f = tree.iter().find(|f| f.id == frame).filter(|f| !f.navigating && f.document == 0)?;
        Some(("Page.frameNavigated".into(), json!({"frame": Self::sub_frame_json(target, f), "type": "Navigation"})))
    }

    /// Фиксация нового документа вкладки: после `frameNavigated` главного кадра — `executionContextsCleared` и
    /// контексты главного кадра (при `Runtime.enable`, `live`), затем подкадры документа в порядке дерева: каждый —
    /// `frameAttached`, `frameNavigated`, его контексты (Playwright не знает контекст кадра до `frameAttached`).
    pub(super) fn document_frames(&self, target: &str, doc: &Committed) -> Vec<(String, Value)> {
        let live = doc.contexts.as_deref();
        let mut out = Vec::new();
        if let Some(live) = live {
            out.push(("Runtime.executionContextsCleared".to_string(), json!({})));
            out.extend(live.iter().filter(|c| c.frame == MAIN).map(|c| ("Runtime.executionContextCreated".to_string(), Self::context_event(target, c))));
        }
        for f in &doc.frames {
            out.push(Self::frame_event(target, FrameEv::Attached { frame: f.id, parent: f.parent }));
            out.push(self.frame_init(target, f.id, 0));
            if f.document != 0 {
                out.push(self.frame_init(target, f.id, f.document));
            }
            // Начальный пустой документ кадра с начатой навигацией: `frameNavigated` — при её фиксации, из журнала.
            if f.document != 0 || !f.navigating {
                out.push(("Page.frameNavigated".to_string(), json!({"frame": Self::sub_frame_json(target, f), "type": "Navigation"})));
            }
            for c in live.unwrap_or_default().iter().filter(|c| c.frame == f.id) {
                out.push(("Runtime.executionContextCreated".to_string(), Self::context_event(target, c)));
            }
        }
        out
    }

    /// `Page.getFrameTree`, `Page.createIsolatedWorld`, `DOM.getFrameOwner`.
    pub(super) fn frames_command(&self, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        let mut r = PageReply { result: json!({}), ..Default::default() };
        match method {
            "Page.getFrameTree" => {
                self.flush_page(target);
                let tree = self.call(target, EVAL_WAIT, op::FrameTree {})?;
                let s = self.lock();
                let e = s.pages.get(target).ok_or_else(gone)?;
                let main = Self::main_frame_json(target, &id32(e.loaders), &e.url);
                r.result = json!({"frameTree": Self::frame_tree_json(target, main, MAIN, &tree)});
            }
            "Page.createIsolatedWorld" => {
                let id = p.get("frameId").and_then(Value::as_str).ok_or_else(|| de_error("frameId", "string value expected"))?;
                let frame = Self::frame_number(target, id).ok_or_else(|| CdpError::server("No frame for given id found"))?;
                let name = p.get("worldName").and_then(Value::as_str).unwrap_or("").to_string();
                let grant = p.get("grantUniveralAccess").and_then(Value::as_bool).unwrap_or(false);
                let id = self.call(target, EVAL_WAIT, op::CreateWorld { frame, name, grant })?.map_err(CdpError::server)?;
                self.flush_page(target);
                r.result = json!({"executionContextId": id});
            }
            "DOM.getFrameOwner" => {
                let id = p.get("frameId").and_then(Value::as_str).ok_or_else(|| de_error("frameId", "string value expected"))?;
                let frame = Self::frame_number(target, id).ok_or_else(|| CdpError::server("Frame with the given id was not found."))?;
                let backend = self.call(target, EVAL_WAIT, op::FrameOwner { frame })?.map_err(CdpError::server)?;
                r.result = json!({"backendNodeId": backend});
            }
            _ => return Err(CdpError::not_found(method)),
        }
        Ok(r)
    }

    /// `Page.FrameTree` кадра `id` (`BuildObjectForFrameTree`): `childFrames` — дети в порядке дерева, без детей — нет поля.
    pub(super) fn frame_tree_json(target: &str, frame: Value, id: u64, tree: &[FrameInfo]) -> Value {
        let kids: Vec<Value> =
            tree.iter().filter(|f| f.parent == id).map(|f| Self::frame_tree_json(target, Self::sub_frame_json(target, f), f.id, tree)).collect();
        let mut v = json!({"frame": frame});
        if !kids.is_empty() {
            v["childFrames"] = Value::Array(kids);
        }
        v
    }
}
