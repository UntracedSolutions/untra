//! CDP `DOM`/`CSS`/`Overlay` сессии (Blink `InspectorDOMAgent`, `InspectorCSSAgent`,
//! `InspectorOverlayAgent`): карта `nodeId` ↔ `backendNodeId` на пару (сессия, цель) — у Chrome агент
//! свой на сессию. Узлы, их дети и пути строит страница (`Page::cdp_*`, `untra_page::DomNode`) по
//! копии карты; номера раздаются здесь, как Blink `Bind`: с 1, монотонно, при сбросе карты не
//! начинаются заново. Сброс — новый документ (смена загрузчика: Blink `SetDocument`) и
//! `DOMContentLoaded` главного кадра (`DomContentLoadedEventFired`, с `DOM.documentUpdated`).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::{Map, Value, json};
use untra_cdp::{Backend, CdpError, PageReply};
use untra_page::{DomBackendRef, DomGroup, DomMaps, DomNode, DomPush, DomRel};

use super::cdpax::AxState;
use super::{CdpBackend, EVAL_WAIT, de_error, gone, int32, op, parse_object_id};

const NO_NODE: &str = "Could not find node with given id";

/// Агент сессии.
struct Agent {
    enabled: bool,
    /// `DOM.enable{includeWhitespace: "all"}`.
    whitespace: bool,
    css: bool,
    overlay: bool,
    /// Загрузчик документа (`Entry::loaders`), к которому относится карта.
    loaders: u64,
    /// Растёт с каждым сбросом: итог команды, начатой до сброса, не применяется.
    epoch: u64,
    last_id: i64,
    /// Карты: 0 — документа, прочие — отсоединённых узлов (Blink `dangling_node_to_id_maps_`).
    maps: Vec<HashMap<u32, i64>>,
    /// `nodeId` → `backendNodeId` и карта.
    nodes: HashMap<i64, (u32, usize)>,
    /// Узлы, чьи дети переданы клиенту (Blink `children_requested_`).
    requested: HashSet<i64>,
    /// Домен `Accessibility` (`cdpax.rs`).
    ax: AxState,
}

impl Agent {
    fn new(loaders: u64) -> Agent {
        Agent {
            enabled: false,
            whitespace: false,
            css: false,
            overlay: false,
            loaders,
            epoch: 0,
            last_id: 1,
            maps: vec![HashMap::new()],
            nodes: HashMap::new(),
            requested: HashSet::new(),
            ax: AxState::default(),
        }
    }

    /// Blink `DiscardFrontendBindings`: карты пусты, счётчик номеров сохраняется.
    fn discard(&mut self) {
        self.maps = vec![HashMap::new()];
        self.nodes.clear();
        self.requested.clear();
        self.epoch += 1;
    }

    fn copy(&self, map: usize) -> DomMaps {
        let bound = self.maps[map].keys().copied().collect();
        let requested = self.requested.iter().filter_map(|id| self.nodes.get(id).filter(|n| n.1 == map).map(|n| n.0)).collect();
        DomMaps { bound, requested, whitespace: self.whitespace }
    }

    /// Blink `Bind`.
    fn bind(&mut self, map: usize, backend: u32) -> i64 {
        if let Some(id) = self.maps[map].get(&backend) {
            return *id;
        }
        let id = self.last_id;
        self.last_id += 1;
        self.maps[map].insert(backend, id);
        self.nodes.insert(id, (backend, map));
        id
    }

    /// Номер карты выдачи страницы: 0 — переданная `base`, `k` — `k`-я новая.
    fn map_of(&mut self, base: usize, fresh: usize, k: u32) -> usize {
        if k == 0 {
            return base;
        }
        let i = fresh + k as usize - 1;
        while self.maps.len() <= i {
            self.maps.push(HashMap::new());
        }
        i
    }

    /// Узлы выдачи в JSON CDP `DOM.Node` верхнего уровня; `parent` — `parentId` узлов верхнего уровня,
    /// построенных как дети (`None` — без `parentId`).
    fn nodes_json(&mut self, target: &str, map: usize, nodes: &[DomNode], parent: Option<i64>) -> Vec<Value> {
        let ids: Vec<i64> = nodes.iter().map(|n| self.bind(map, n.backend)).collect();
        for (n, id) in nodes.iter().zip(&ids) {
            if n.children {
                self.requested.insert(*id);
            }
        }
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); nodes.len() + 1];
        for (i, n) in nodes.iter().enumerate() {
            kids[n.parent as usize].push(i);
        }
        let ctx = Tree { target, nodes, ids: &ids, kids: &kids };
        kids[0].iter().map(|&i| ctx.node(i, parent)).collect()
    }

    /// События `DOM.setChildNodes` по группам выдачи (карта `base` — переданная странице).
    fn groups(&mut self, target: &str, base: usize, groups: &[DomGroup]) -> (usize, Vec<(String, Value)>) {
        let fresh = self.maps.len();
        let mut events = Vec::new();
        for g in groups {
            let map = self.map_of(base, fresh, g.map);
            let parent = g.parent.map(|p| self.bind(map, p));
            if let Some(p) = parent {
                self.requested.insert(p);
            }
            let nodes = self.nodes_json(target, map, &g.nodes, parent);
            events.push(("DOM.setChildNodes".to_string(), json!({"parentId": parent.unwrap_or(0), "nodes": nodes})));
        }
        (fresh, events)
    }

    /// Итог проталкивания путей: события и `nodeId` каждого узла (0 — нет).
    fn push(&mut self, target: &str, r: &DomPush) -> (Vec<i64>, Vec<(String, Value)>) {
        let (fresh, events) = self.groups(target, 0, &r.groups);
        let ids = r
            .found
            .iter()
            .map(|f| match f {
                Some((k, backend)) => {
                    let map = self.map_of(0, fresh, *k);
                    self.maps[map].get(backend).copied().unwrap_or(0)
                }
                None => 0,
            })
            .collect();
        (ids, events)
    }
}

/// Узлы выдачи с номерами: сборка JSON по связям.
struct Tree<'a> {
    target: &'a str,
    nodes: &'a [DomNode],
    ids: &'a [i64],
    kids: &'a [Vec<usize>],
}

impl Tree<'_> {
    fn related(&self, i: usize, rel: DomRel) -> impl Iterator<Item = usize> + '_ {
        self.kids[i + 1].iter().copied().filter(move |&k| self.nodes[k].rel == rel)
    }

    fn node(&self, i: usize, top_parent: Option<i64>) -> Value {
        let n = &self.nodes[i];
        let mut o = Map::new();
        o.insert("nodeId".into(), json!(self.ids[i]));
        let parent = match (n.rel, n.parent) {
            (DomRel::Child, 0) => top_parent,
            (DomRel::Child, p) => Some(self.ids[p as usize - 1]),
            _ => None,
        };
        if let Some(p) = parent {
            o.insert("parentId".into(), json!(p));
        }
        o.insert("backendNodeId".into(), json!(n.backend));
        o.insert("nodeType".into(), json!(n.node_type));
        o.insert("nodeName".into(), json!(n.node_name));
        o.insert("localName".into(), json!(n.local_name));
        o.insert("nodeValue".into(), json!(n.node_value));
        if let Some(c) = n.child_node_count {
            o.insert("childNodeCount".into(), json!(c));
        }
        if n.children {
            let me = self.ids[i];
            let c: Vec<Value> = self.related(i, DomRel::Child).map(|k| self.node(k, Some(me))).collect();
            o.insert("children".into(), Value::Array(c));
        }
        if let Some(a) = &n.attributes {
            o.insert("attributes".into(), json!(a));
        }
        if let Some(d) = &n.document {
            o.insert("documentURL".into(), json!(d.url));
            o.insert("baseURL".into(), json!(d.base_url));
        }
        if let Some((public, system)) = &n.doctype {
            o.insert("publicId".into(), json!(public));
            o.insert("systemId".into(), json!(system));
        }
        if let Some(x) = &n.xml_version {
            o.insert("xmlVersion".into(), json!(x));
        }
        if let Some(t) = &n.shadow_root_type {
            o.insert("shadowRootType".into(), json!(t));
        }
        if let Some(f) = n.frame {
            o.insert("frameId".into(), json!(CdpBackend::frame_name(self.target, f)));
        }
        if let Some(k) = self.related(i, DomRel::ContentDocument).next() {
            o.insert("contentDocument".into(), self.node(k, None));
        }
        let roots: Vec<Value> = self.related(i, DomRel::ShadowRoot).map(|k| self.node(k, None)).collect();
        if !roots.is_empty() {
            o.insert("shadowRoots".into(), Value::Array(roots));
        }
        if let Some(k) = self.related(i, DomRel::TemplateContent).next() {
            o.insert("templateContent".into(), self.node(k, None));
        }
        if let Some(d) = &n.distributed_nodes {
            o.insert("distributedNodes".into(), Value::Array(d.iter().map(backend_node).collect()));
        }
        o.insert("isSVG".into(), json!(n.is_svg));
        if let Some(d) = &n.document {
            o.insert("compatibilityMode".into(), json!(d.compatibility_mode));
        }
        if let Some(s) = &n.assigned_slot {
            o.insert("assignedSlot".into(), backend_node(s));
        }
        Value::Object(o)
    }
}

/// CDP `DOM.BackendNode`.
fn backend_node(r: &DomBackendRef) -> Value {
    json!({"nodeType": r.node_type, "nodeName": r.node_name, "backendNodeId": r.backend})
}

/// Агенты всех сессий.
#[derive(Default)]
pub(super) struct Sessions(Mutex<HashMap<(String, String), Agent>>);

impl Sessions {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Agent>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Сессия закрыта: агенты её целей забываются.
    pub(super) fn close(&self, session: &str) {
        self.lock().retain(|k, _| k.0 != session);
    }

    /// `DOMContentLoaded` главного кадра цели (Blink `DomContentLoadedEventFired`): карты сессий цели
    /// сбрасываются.
    pub(super) fn document_loaded(&self, target: &str) {
        for (_, a) in self.lock().iter_mut().filter(|(k, _)| k.1 == target) {
            a.discard();
        }
    }
}

/// Агент сессии `session` у цели, чей документ — загрузчика `loaders`.
fn agent<R>(s: &Sessions, session: &str, target: &str, loaders: u64, f: impl FnOnce(&mut Agent) -> R) -> R {
    let mut g = s.lock();
    let a = g.entry((session.to_string(), target.to_string())).or_insert_with(|| Agent::new(loaders));
    if a.loaders != loaders {
        // Новый документ (Blink `SetDocument` при фиксации навигации главного кадра).
        a.loaders = loaders;
        a.discard();
        a.ax.forget();
    }
    f(a)
}

fn bool_param(p: &Value, k: &str) -> Result<Option<bool>, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| de_error(k, "boolean value expected")),
    }
}

fn reply(result: Value) -> PageReply {
    PageReply { result, ..Default::default() }
}

impl CdpBackend {
    pub(super) fn loaders(&self, target: &str) -> Result<u64, CdpError> {
        self.lock().pages.get(target).map(|e| e.loaders).ok_or_else(gone)
    }

    /// Состояние `Accessibility` сессии у цели.
    pub(super) fn ax_state<R>(&self, session: &str, target: &str, f: impl FnOnce(&mut AxState) -> R) -> Result<R, CdpError> {
        let loaders = self.loaders(target)?;
        Ok(agent(&self.dom, session, target, loaders, |a| f(&mut a.ax)))
    }

    /// Команда домена `DOM`/`CSS`/`Overlay`/`Accessibility` в сессии; `None` — не из перехватываемых.
    pub(super) fn dom_command(&self, session: &str, target: &str, method: &str, p: &Value) -> Option<Result<PageReply, CdpError>> {
        let r = match method {
            "DOM.enable" | "DOM.disable" | "DOM.getDocument" | "DOM.requestChildNodes" | "DOM.querySelector" | "DOM.querySelectorAll"
            | "DOM.getOuterHTML" | "DOM.requestNode" | "CSS.enable" | "CSS.disable" | "CSS.getComputedStyleForNode" | "Overlay.enable"
            | "Overlay.disable" | "Overlay.highlightNode" | "Overlay.hideHighlight" | "Overlay.setShowViewportSizeOnResize" => {
                self.dom_own(session, target, method, p)
            }
            "DOM.describeNode" | "DOM.resolveNode" | "DOM.scrollIntoViewIfNeeded" | "DOM.getContentQuads" | "DOM.getBoxModel" => {
                self.dom_by_node_id(session, target, method, p)
            }
            "Accessibility.enable" | "Accessibility.disable" | "Accessibility.getFullAXTree" | "Accessibility.getRootAXNode"
            | "Accessibility.queryAXTree" | "Accessibility.getPartialAXTree" | "Accessibility.getAXNodeAndAncestors"
            | "Accessibility.getChildAXNodes" => {
                self.ax_command(session, target, method, p)
            }
            "DOM.setFileInputFiles" => self.set_file_input_files(session, target, p),
            _ => return None,
        };
        Some(r)
    }

    /// Методы, принимающие узел по `backendNodeId`: `nodeId` переводится по карте сессии (Blink
    /// `AssertNode`: сначала `nodeId`); `describeNode` отдаёт `nodeId` узла в карте документа
    /// (Blink `BoundNodeId`).
    fn dom_by_node_id(&self, session: &str, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        let loaders = self.loaders(target)?;
        let mut q = p.clone();
        if let Some(id) = int32(p.get("nodeId"), "nodeId")? {
            let backend = agent(&self.dom, session, target, loaders, |a| a.nodes.get(&i64::from(id)).map(|n| n.0));
            let backend = backend.ok_or_else(|| CdpError::server(NO_NODE))?;
            if let Some(o) = q.as_object_mut() {
                o.remove("nodeId");
                o.insert("backendNodeId".into(), json!(backend));
            }
        }
        let mut r = self.page_session_command(target, method, &q)?;
        if method == "DOM.describeNode"
            && let Some(node) = r.result.get_mut("node").and_then(Value::as_object_mut)
            && let Some(backend) = node.get("backendNodeId").and_then(Value::as_u64).and_then(|b| u32::try_from(b).ok())
        {
            let id = agent(&self.dom, session, target, loaders, |a| a.maps[0].get(&backend).copied().unwrap_or(0));
            node.insert("nodeId".into(), json!(id));
        }
        Ok(r)
    }

    /// Blink `AssertNode(nodeId, backendNodeId, objectId)`: `backendNodeId` узла.
    pub(super) fn dom_assert_node(&self, session: &str, target: &str, loaders: u64, p: &Value) -> Result<u32, CdpError> {
        if let Some(id) = int32(p.get("nodeId"), "nodeId")? {
            return agent(&self.dom, session, target, loaders, |a| a.nodes.get(&i64::from(id)).map(|n| n.0)).ok_or_else(|| CdpError::server(NO_NODE));
        }
        if let Some(b) = int32(p.get("backendNodeId"), "backendNodeId")? {
            return Ok(u32::try_from(b).unwrap_or(0));
        }
        if let Some(id) = p.get("objectId").filter(|v| !v.is_null()) {
            let (context, handle) = parse_object_id(id)?;
            return self.call(target, EVAL_WAIT, op::BackendNodeId { context, handle })?.map_err(CdpError::server);
        }
        Err(CdpError::server("Either nodeId, backendNodeId or objectId must be specified"))
    }

    /// Обязательный `nodeId` (Blink `AssertNode(int)`): `backendNodeId` и карта узла.
    fn dom_node_id(&self, session: &str, target: &str, loaders: u64, p: &Value) -> Result<(u32, usize), CdpError> {
        let id = int32(p.get("nodeId"), "nodeId")?.ok_or_else(|| de_error("nodeId", "int32 value expected"))?;
        agent(&self.dom, session, target, loaders, |a| a.nodes.get(&i64::from(id)).copied()).ok_or_else(|| CdpError::server(NO_NODE))
    }

    fn dom_own(&self, session: &str, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        let loaders = self.loaders(target)?;
        let with = |f: &mut dyn FnMut(&mut Agent)| agent(&self.dom, session, target, loaders, |a| f(a));
        match method {
            "DOM.enable" => {
                let all = match p.get("includeWhitespace") {
                    None | Some(Value::Null) => false,
                    Some(v) => v.as_str().ok_or_else(|| de_error("includeWhitespace", "string value expected"))? == "all",
                };
                with(&mut |a| {
                    if !a.enabled {
                        a.enabled = true;
                        a.whitespace = all;
                    }
                });
                Ok(reply(json!({})))
            }
            "DOM.disable" => {
                let mut was = false;
                with(&mut |a| {
                    was = a.enabled;
                    if was {
                        a.enabled = false;
                        a.whitespace = false;
                        a.discard();
                    }
                });
                if !was {
                    return Err(CdpError::server("DOM agent hasn't been enabled"));
                }
                Ok(reply(json!({})))
            }
            "DOM.getDocument" => {
                let depth = int32(p.get("depth"), "depth")?.unwrap_or(2);
                let pierce = bool_param(p, "pierce")?.unwrap_or(false);
                // Blink: `getDocument` включает агент и сбрасывает карты.
                let (ws, epoch) = agent(&self.dom, session, target, loaders, |a| {
                    a.enabled = true;
                    a.discard();
                    (a.whitespace, a.epoch)
                });
                let nodes = self.call(target, EVAL_WAIT, op::DomGetDocument { depth, pierce, whitespace: ws })?.map_err(CdpError::server)?;
                let root = agent(&self.dom, session, target, loaders, |a| {
                    if a.epoch != epoch {
                        return None;
                    }
                    a.nodes_json(target, 0, &nodes, None).into_iter().next()
                });
                let root = root.ok_or_else(|| CdpError::server("Document is not available"))?;
                Ok(reply(json!({"root": root})))
            }
            "DOM.requestChildNodes" => {
                let id = int32(p.get("nodeId"), "nodeId")?.ok_or_else(|| de_error("nodeId", "int32 value expected"))?;
                let depth = int32(p.get("depth"), "depth")?.unwrap_or(1);
                if depth == 0 || depth < -1 {
                    return Err(CdpError::server("Please provide a positive integer as a depth or -1 for entire subtree"));
                }
                let pierce = bool_param(p, "pierce")?.unwrap_or(false);
                let found = agent(&self.dom, session, target, loaders, |a| a.nodes.get(&i64::from(id)).copied().map(|(b, m)| (b, m, a.copy(m), a.epoch)));
                // Неизвестный узел — успех без событий (Blink `PushChildNodesToFrontend`).
                let Some((backend, map, maps, epoch)) = found else { return Ok(reply(json!({}))) };
                let groups = self.call(target, EVAL_WAIT, op::DomChildNodes { backend, depth, pierce, maps })?.map_err(CdpError::server)?;
                let events = agent(&self.dom, session, target, loaders, |a| if a.epoch == epoch { a.groups(target, map, &groups).1 } else { Vec::new() });
                Ok(PageReply { result: json!({}), events, ..Default::default() })
            }
            "DOM.querySelector" | "DOM.querySelectorAll" => {
                let (root, _) = self.dom_node_id(session, target, loaders, p)?;
                let selectors = match p.get("selector") {
                    Some(Value::String(v)) => v.clone(),
                    Some(_) => return Err(de_error("selector", "string value expected")),
                    None => return Err(de_error("selector", "mandatory field missing")),
                };
                let all = method == "DOM.querySelectorAll";
                let (maps, epoch) = agent(&self.dom, session, target, loaders, |a| (a.copy(0), a.epoch));
                let r = self.call(target, EVAL_WAIT, op::DomQuery { root, selectors, all, maps })?.map_err(CdpError::server)?;
                let (ids, events) = self.dom_apply_push(session, target, loaders, epoch, &r);
                let result = if all { json!({"nodeIds": ids}) } else { json!({"nodeId": ids.first().copied().unwrap_or(0)}) };
                Ok(PageReply { result, events, ..Default::default() })
            }
            "DOM.requestNode" => {
                let id = p.get("objectId").ok_or_else(|| de_error("objectId", "string value expected"))?;
                let (context, handle) = parse_object_id(id)?;
                let backend = self.call(target, EVAL_WAIT, op::BackendNodeId { context, handle })?.map_err(CdpError::server)?;
                let (maps, epoch) = agent(&self.dom, session, target, loaders, |a| (a.copy(0), a.epoch));
                let r = self.call(target, EVAL_WAIT, op::DomPushNodes { targets: vec![backend], maps })?.map_err(CdpError::server)?;
                let (ids, events) = self.dom_apply_push(session, target, loaders, epoch, &r);
                Ok(PageReply { result: json!({"nodeId": ids.first().copied().unwrap_or(0)}), events, ..Default::default() })
            }
            "DOM.getOuterHTML" => {
                let shadow = bool_param(p, "includeShadowDOM")?.unwrap_or(false);
                let backend = self.dom_assert_node(session, target, loaders, p)?;
                let html = self.call(target, EVAL_WAIT, op::DomOuterHtml { backend, shadow })?.map_err(CdpError::server)?;
                Ok(reply(json!({"outerHTML": html})))
            }
            "CSS.enable" => {
                let mut ok = false;
                with(&mut |a| {
                    ok = a.enabled;
                    a.css |= ok;
                });
                if !ok {
                    return Err(CdpError::server("DOM agent needs to be enabled first."));
                }
                Ok(reply(json!({})))
            }
            "CSS.disable" => {
                with(&mut |a| a.css = false);
                Ok(reply(json!({})))
            }
            "CSS.getComputedStyleForNode" => {
                let id = int32(p.get("nodeId"), "nodeId")?.ok_or_else(|| de_error("nodeId", "int32 value expected"))?;
                if !agent(&self.dom, session, target, loaders, |a| a.css) {
                    return Err(CdpError::server("CSS agent was not enabled"));
                }
                let (backend, _) = self.dom_node_id(session, target, loaders, &json!({"nodeId": id}))?;
                let props = self.call(target, EVAL_WAIT, op::CssComputedStyle { backend })?.map_err(CdpError::server)?;
                let style: Vec<Value> = props.into_iter().map(|(name, value)| json!({"name": name, "value": value})).collect();
                Ok(reply(json!({"computedStyle": style, "extraFields": {"isAppearanceBase": false}})))
            }
            "Overlay.enable" => {
                let mut ok = false;
                with(&mut |a| {
                    ok = a.enabled;
                    a.overlay |= ok;
                });
                if !ok {
                    return Err(CdpError::server("DOM should be enabled first"));
                }
                Ok(reply(json!({})))
            }
            "Overlay.disable" => {
                with(&mut |a| a.overlay = false);
                Ok(reply(json!({})))
            }
            "Overlay.highlightNode" => {
                let config = match p.get("highlightConfig") {
                    None => return Err(de_error("highlightConfig", "mandatory field missing")),
                    Some(Value::Null) => None,
                    Some(v) => Some(v.as_object().ok_or_else(|| de_error("highlightConfig", "object expected"))?),
                };
                let backend = self.dom_assert_node(session, target, loaders, p)?;
                self.call(target, EVAL_WAIT, op::OverlayNodeCheck { backend })?.map_err(|e| {
                    if e == "The node's document is not active" { CdpError::new(-32600, e) } else { CdpError::server(e) }
                })?;
                let config = config.ok_or_else(|| CdpError::server("Internal error: highlight configuration parameter is missing"))?;
                let format = match config.get("colorFormat") {
                    None | Some(Value::Null) => "hex",
                    Some(v) => v.as_str().ok_or_else(|| de_error("highlightConfig.colorFormat", "string value expected"))?,
                };
                if !matches!(format, "rgb" | "hex" | "hsl" | "hwb") {
                    return Err(CdpError::new(-32602, "Unknown color format"));
                }
                if !agent(&self.dom, session, target, loaders, |a| a.overlay) {
                    return Err(CdpError::new(-32600, "Overlay must be enabled before a tool can be shown"));
                }
                // Подсветка не рисуется: у безголового браузера нет окна инструментов.
                Ok(reply(json!({})))
            }
            "Overlay.hideHighlight" => Ok(reply(json!({}))),
            "Overlay.setShowViewportSizeOnResize" => {
                bool_param(p, "show")?.ok_or_else(|| de_error("show", "boolean value expected"))?;
                Ok(reply(json!({})))
            }
            m => Err(CdpError::not_found(m)),
        }
    }

    fn dom_apply_push(&self, session: &str, target: &str, loaders: u64, epoch: u64, r: &DomPush) -> (Vec<i64>, Vec<(String, Value)>) {
        agent(&self.dom, session, target, loaders, |a| {
            if a.epoch != epoch {
                return (vec![0; r.found.len()], Vec::new());
            }
            a.push(target, r)
        })
    }
}
