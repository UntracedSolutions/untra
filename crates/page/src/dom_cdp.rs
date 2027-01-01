//! CDP `DOM`/`CSS` над деревом страницы (Blink `InspectorDOMAgent`, `InspectorCSSAgent`): узлы
//! описываются по `backendNodeId` (таблица ссылок страницы), `nodeId` раздаёт вызывающий по карте
//! сессии. Карта у вызывающего; здесь — её копия на одну команду ([`DomMaps`]): какие узлы уже
//! отданы клиенту и у каких запрошены дети, — по ней повторяются решения Blink (что строить и что
//! слать). Код страницы не исполняется, дескрипторы в мире страницы не создаются.

use crate::Page;
use crate::frames::Frames;
use crate::snapshot::NodeRefs;
use std::collections::HashSet;
use untra_dom::{Node, NodeKind, inspector};
use untra_js::{Gc, Scope};
use untra_js_core::glue;

const NO_BACKEND_NODE: &str = "No node found for given backend id";

/// Связь узла с родителем в выдаче: ребёнок (`children`), `contentDocument`, `shadowRoots`,
/// `templateContent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomRel {
    Child,
    ContentDocument,
    ShadowRoot,
    TemplateContent,
}

/// CDP `DOM.BackendNode`: узел без привязки (`assignedSlot`, `distributedNodes`).
#[derive(Debug, Clone, PartialEq)]
pub struct DomBackendRef {
    pub node_type: u16,
    pub node_name: String,
    pub backend: u32,
}

/// Поля документа CDP `DOM.Node`.
#[derive(Debug, Clone, PartialEq)]
pub struct DomDocument {
    pub url: String,
    pub base_url: String,
    pub xml_version: String,
    pub compatibility_mode: String,
}

/// CDP `DOM.Node` без `nodeId` (Blink `BuildObjectForNode`). Выдача — плоский список в порядке
/// привязки Blink (узел, `contentDocument`, теневой корень, содержимое шаблона, дети), то есть в
/// порядке выдачи номеров `nodeId`.
#[derive(Debug, Clone, PartialEq)]
pub struct DomNode {
    pub backend: u32,
    /// Номер родителя в том же списке, считая с 1; 0 — узел верхнего уровня выдачи.
    pub parent: u32,
    pub rel: DomRel,
    pub node_type: u16,
    pub node_name: String,
    pub local_name: String,
    pub node_value: String,
    pub is_svg: bool,
    pub attributes: Option<Vec<String>>,
    /// Номер кадра `frameId`: кадр содержимого `iframe`/`frame`, у элемента — ребёнка документа —
    /// кадр документа.
    pub frame: Option<u64>,
    pub xml_version: Option<String>,
    pub document: Option<DomDocument>,
    /// `publicId`, `systemId`.
    pub doctype: Option<(String, String)>,
    pub shadow_root_type: Option<String>,
    pub assigned_slot: Option<DomBackendRef>,
    pub distributed_nodes: Option<Vec<DomBackendRef>>,
    /// `childNodeCount` контейнера (без пробельных текстов, если они не включены).
    pub child_node_count: Option<u32>,
    /// Есть поле `children` (дети узла переданы — Blink `children_requested_`).
    pub children: bool,
}

/// CDP `DOM.setChildNodes`: `map` — карта (0 — переданная, `k` ≥ 1 — `k`-я новая карта
/// отсоединённых узлов), `parent` — `backendNodeId` родителя (`None` — `parentId` 0).
#[derive(Debug, Clone, PartialEq)]
pub struct DomGroup {
    pub map: u32,
    pub parent: Option<u32>,
    pub nodes: Vec<DomNode>,
}

/// Итог проталкивания путей к узлам (Blink `PushNodePathToFrontend`): события `setChildNodes` по
/// порядку и для каждого узла — карта и `backendNodeId`, по которым вызывающий находит `nodeId`
/// (`None` — 0).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DomPush {
    pub groups: Vec<DomGroup>,
    pub found: Vec<Option<(u32, u32)>>,
}

/// Копия карты сессии на команду: узлы карты и узлы с запрошенными детьми (`backendNodeId`), и
/// `includeWhitespace: all`.
#[derive(Debug, Clone, Default)]
pub struct DomMaps {
    pub bound: Vec<u32>,
    pub requested: Vec<u32>,
    pub whitespace: bool,
}

/// Повтор решений Blink `InspectorDOMAgent` над копией карт.
struct Sim<'r> {
    refs: &'r mut NodeRefs,
    frames: &'r Frames,
    whitespace: bool,
    bound: Vec<HashSet<u32>>,
    requested: Vec<HashSet<u32>>,
    groups: Vec<DomGroup>,
    /// `backendNodeId` документа главного кадра.
    doc: u32,
}

impl Sim<'_> {
    fn id<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> u32 {
        self.refs.id_of(cx, n)
    }

    fn bound<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, map: usize) -> Option<u32> {
        let b = self.id(cx, n);
        self.bound[map].contains(&b).then_some(b)
    }

    /// Blink `ShouldSkipNode`.
    fn skip<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        !self.whitespace && inspector::is_whitespace_text(cx, n)
    }

    /// Blink `InnerFirstChild`: первый непропускаемый ребёнок.
    fn inner_first<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        let c = n.first_child(cx)?;
        if self.skip(cx, c) { self.inner_next(cx, c) } else { Some(c) }
    }

    /// Blink `InnerNextSibling`: следующий непропускаемый сосед.
    fn inner_next<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        let mut c = n.next_sibling(cx);
        while let Some(ch) = c {
            if !self.skip(cx, ch) {
                return Some(ch);
            }
            c = ch.next_sibling(cx);
        }
        None
    }

    fn backend_ref<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> DomBackendRef {
        let f = inspector::facts(cx, n);
        DomBackendRef { node_type: f.node_type, node_name: f.node_name, backend: self.id(cx, n) }
    }

    /// Blink `BuildObjectForNode` с картой `map`: запись узла в `out` (родитель `parent`, считая с 1),
    /// затем связанные узлы и дети.
    #[allow(clippy::too_many_arguments)]
    fn build<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        n: Gc<'s, Node>,
        mut depth: i32,
        pierce: bool,
        map: usize,
        out: &mut Vec<DomNode>,
        parent: u32,
        rel: DomRel,
    ) {
        let backend = self.id(cx, n);
        self.bound[map].insert(backend);
        let f = inspector::facts(cx, n);
        let idx = out.len();
        let me = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        out.push(DomNode {
            backend,
            parent,
            rel,
            node_type: f.node_type,
            node_name: f.node_name,
            local_name: f.local_name,
            node_value: f.node_value,
            is_svg: f.is_svg,
            attributes: f.attributes,
            frame: None,
            xml_version: f.document.as_ref().map(|d| d.xml_version.clone()).or(f.element_xml_version),
            document: f.document.map(|d| DomDocument {
                url: d.url,
                base_url: d.base_url,
                xml_version: d.xml_version,
                compatibility_mode: d.compatibility_mode.into(),
            }),
            doctype: f.doctype,
            shadow_root_type: f.shadow_root_type.map(str::to_string),
            assigned_slot: None,
            distributed_nodes: None,
            child_node_count: None,
            children: false,
        });
        let mut force = false;
        if n.is_element() {
            out[idx].frame = element_frame(cx, self.frames, n);
            if let Some(doc) = inspector::content_document(cx, n) {
                self.build(cx, doc, if pierce { depth } else { 0 }, pierce, map, out, me, DomRel::ContentDocument);
            }
            if let Some(root) = inspector::shadow_root(cx, n) {
                self.build(cx, root, if pierce { depth } else { 0 }, pierce, map, out, me, DomRel::ShadowRoot);
                force = true;
            }
            if n.is_html_element("link") {
                force = true;
            }
            if let Some(content) = inspector::template_content(cx, n) {
                self.build(cx, content, 0, pierce, map, out, me, DomRel::TemplateContent);
                force = true;
            }
            if let Some(slot) = inspector::assigned_slot(cx, n) {
                out[idx].assigned_slot = Some(self.backend_ref(cx, slot));
            }
            if n.is_html_element("slot") && inspector::in_shadow_tree(cx, n) {
                let mut refs = Vec::new();
                let mut a = inspector::first_assigned(cx, n);
                while let Some(x) = a {
                    if !self.skip(cx, x) {
                        refs.push(self.backend_ref(cx, x));
                    }
                    a = inspector::next_assigned(cx, n, x);
                }
                out[idx].distributed_nodes = Some(refs);
                force = true;
            }
        }
        if inspector::is_container(&n) {
            let mut count = 0usize;
            let mut c = self.inner_first(cx, n);
            while let Some(ch) = c {
                count += 1;
                c = self.inner_next(cx, ch);
            }
            out[idx].child_node_count = Some(u32::try_from(count).unwrap_or(u32::MAX));
            if force && depth == 0 {
                depth = 1;
            }
            let added = self.build_children(cx, n, depth, pierce, map, out, me);
            out[idx].children = added > 0 || depth != 0;
        }
    }

    /// Blink `BuildArrayForContainerChildren`: дети `container` в `out` (родитель `parent`); число
    /// добавленных.
    #[allow(clippy::too_many_arguments)]
    fn build_children<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        container: Gc<'s, Node>,
        depth: i32,
        pierce: bool,
        map: usize,
        out: &mut Vec<DomNode>,
        parent: u32,
    ) -> usize {
        let cb = self.id(cx, container);
        if depth == 0 {
            // Единственный текстовый ребёнок — как если бы дети были запрошены.
            let Some(first) = container.first_child(cx) else { return 0 };
            if !matches!(first.kind(), NodeKind::Text) || first.next_sibling(cx).is_some() {
                return 0;
            }
            self.build(cx, first, 0, pierce, map, out, parent, DomRel::Child);
            self.requested[map].insert(cb);
            return 1;
        }
        self.requested[map].insert(cb);
        let mut added = 0;
        let mut c = self.inner_first(cx, container);
        while let Some(ch) = c {
            self.build(cx, ch, depth.saturating_sub(1), pierce, map, out, parent, DomRel::Child);
            added += 1;
            c = self.inner_next(cx, ch);
        }
        added
    }

    /// Blink `PushChildNodesToFrontend`.
    fn push_children<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, depth: i32, pierce: bool, map: usize) {
        if !inspector::is_container(&n) {
            return;
        }
        let b = self.id(cx, n);
        if self.requested[map].contains(&b) {
            if depth <= 1 {
                return;
            }
            let mut c = self.inner_first(cx, n);
            while let Some(ch) = c {
                // Ребёнок без номера (вставлен после выдачи) — Blink `NodeForId(0)`: пропуск.
                if self.bound(cx, ch, map).is_some() {
                    self.push_children(cx, ch, depth.saturating_sub(1), pierce, map);
                }
                c = self.inner_next(cx, ch);
            }
            return;
        }
        let mut nodes = Vec::new();
        self.build_children(cx, n, depth, pierce, map, &mut nodes, 0);
        self.groups.push(DomGroup { map: map as u32, parent: Some(b), nodes });
    }

    /// Blink `PushNodePathToFrontend(node, map)`.
    fn push_path_in<'s>(&mut self, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, map: usize) -> Option<u32> {
        if !self.bound[0].contains(&self.doc) {
            return None;
        }
        if let Some(b) = self.bound(cx, target, map) {
            return Some(b);
        }
        let mut path = Vec::new();
        let mut node = target;
        loop {
            let p = inspector::parent(cx, node)?;
            path.push(p);
            if self.bound(cx, p, map).is_some() {
                break;
            }
            node = p;
        }
        for p in path.into_iter().rev() {
            if self.bound(cx, p, map).is_some() {
                self.push_children(cx, p, 1, false, map);
            }
        }
        self.bound(cx, target, map)
    }

    /// Blink `PushNodePathToFrontend(node)`: путь в карте документа; не вышло — корень дерева узла в
    /// новую карту (`setChildNodes` с `parentId` 0) и путь в ней.
    fn push_path<'s>(&mut self, cx: &mut Scope<'s, '_>, target: Gc<'s, Node>) -> Option<(u32, u32)> {
        if let Some(b) = self.push_path_in(cx, target, 0) {
            return Some((0, b));
        }
        let mut root = target;
        while let Some(p) = inspector::parent(cx, root) {
            root = p;
        }
        let k = self.bound.len();
        self.bound.push(HashSet::new());
        self.requested.push(HashSet::new());
        let mut nodes = Vec::new();
        self.build(cx, root, 0, false, k, &mut nodes, 0, DomRel::Child);
        self.groups.push(DomGroup { map: k as u32, parent: None, nodes });
        self.push_path_in(cx, target, k).map(|b| (k as u32, b))
    }
}

/// CDP `depth`: −1 — всё поддерево.
fn depth_of(depth: i32) -> i32 {
    if depth == -1 { i32::MAX } else { depth }
}

/// Blink `BuildObjectForNode`: кадр содержимого `iframe`/`frame`, у элемента — ребёнка документа — кадр документа.
fn element_frame<'s>(cx: &mut Scope<'s, '_>, frames: &Frames, n: Gc<'s, Node>) -> Option<u64> {
    let (owner, content) = untra_dom::node_windows(cx, n);
    let top = n.parent(cx).is_some_and(|p| p.is_document());
    let window = if top { owner.or(content) } else { content };
    window.map(|w| frames.frame_of(cx, w).get())
}

impl Page {
    /// `f` над повтором Blink с копией карт `maps` (карта 0): узлы по `backendNodeId` — из таблицы
    /// ссылок страницы.
    fn with_sim<R>(
        &mut self,
        maps: &DomMaps,
        f: impl for<'s> FnOnce(&mut Scope<'s, '_>, &mut Sim<'_>, Gc<'s, Node>) -> Result<R, String>,
    ) -> Result<(R, Vec<DomGroup>), String> {
        let mut refs = std::mem::take(&mut self.refs);
        let frames = self.frames.clone();
        let r = self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let doc = window.get(cx).document(cx);
            let mut sim = Sim {
                refs: &mut refs,
                frames: &frames,
                whitespace: maps.whitespace,
                bound: vec![maps.bound.iter().copied().collect()],
                requested: vec![maps.requested.iter().copied().collect()],
                groups: Vec::new(),
                doc: 0,
            };
            sim.doc = sim.id(cx, doc);
            let r = f(cx, &mut sim, doc)?;
            Ok((r, sim.groups))
        });
        self.refs = refs;
        r
    }

    /// CDP `DOM.getDocument` (Blink `getDocument` → `BuildObjectForNode(document, depth, pierce)` в
    /// пустой карте): документ главного кадра и потомки до глубины `depth` (−1 — все).
    pub fn cdp_document(&mut self, depth: i32, pierce: bool, whitespace: bool) -> Result<Vec<DomNode>, String> {
        let maps = DomMaps { whitespace, ..DomMaps::default() };
        let (nodes, _) = self.with_sim(&maps, |cx, sim, doc| {
            let mut out = Vec::new();
            sim.build(cx, doc, depth_of(depth), pierce, 0, &mut out, 0, DomRel::Child);
            Ok(out)
        })?;
        Ok(nodes)
    }

    /// CDP `DOM.requestChildNodes` (Blink `PushChildNodesToFrontend`) у узла `backend` карты `maps`:
    /// события `setChildNodes` по порядку (дети уже переданы — по ним вглубь).
    pub fn cdp_child_nodes(&mut self, backend: u32, depth: i32, pierce: bool, maps: &DomMaps) -> Result<Vec<DomGroup>, String> {
        let (_, groups) = self.with_sim(maps, |cx, sim, _| {
            let n = sim.refs.get(cx, backend).ok_or_else(|| NO_BACKEND_NODE.to_string())?;
            sim.push_children(cx, n, depth_of(depth), pierce, 0);
            Ok(())
        })?;
        Ok(groups)
    }

    /// CDP `DOM.requestNode` (Blink `PushNodePathToFrontend`) для узлов `targets` по порядку; `maps` —
    /// карта документа.
    pub fn cdp_push_nodes(&mut self, targets: &[u32], maps: &DomMaps) -> Result<DomPush, String> {
        let (found, groups) = self.with_sim(maps, |cx, sim, _| {
            let mut found = Vec::new();
            for &t in targets {
                let n = sim.refs.get(cx, t).ok_or_else(|| NO_BACKEND_NODE.to_string())?;
                found.push(sim.push_path(cx, n));
            }
            Ok(found)
        })?;
        Ok(DomPush { groups, found })
    }

    /// CDP `DOM.querySelector`/`querySelectorAll` от узла `root` (Blink: «Not a container node»,
    /// ошибка селектора — «DOM Error while querying»): найденные проталкиваются в карту документа
    /// `maps` ([`Page::cdp_push_nodes`]).
    pub fn cdp_query(&mut self, root: u32, selectors: &str, all: bool, maps: &DomMaps) -> Result<DomPush, String> {
        let (found, groups) = self.with_sim(maps, |cx, sim, _| {
            let n = sim.refs.get(cx, root).ok_or_else(|| NO_BACKEND_NODE.to_string())?;
            if !inspector::is_container(&n) {
                return Err("Not a container node".into());
            }
            let mut found = Vec::new();
            if !inspector::query(cx, n, selectors, all, |cx, h| found.push(sim.push_path(cx, h))) {
                return Err("DOM Error while querying".into());
            }
            Ok(found)
        })?;
        Ok(DomPush { groups, found })
    }

    /// CDP `DOM.getOuterHTML` узла `backend` ([`untra_dom::inspector::outer_html`]).
    pub fn cdp_outer_html(&mut self, backend: u32, include_shadow_dom: bool) -> Result<String, String> {
        self.with_backend_node(backend, |cx, n, _| inspector::outer_html(cx, n, include_shadow_dom))
    }

    /// CDP `CSS.getComputedStyleForNode` узла `backend` ([`untra_dom::inspector::computed_style`]):
    /// пары «имя — значение».
    pub fn cdp_computed_style(&mut self, backend: u32) -> Result<Vec<(String, String)>, String> {
        self.with_backend_node(backend, |cx, n, _| inspector::computed_style(cx, n).map_err(|e| e.message().to_string()))?
    }

    /// `frameId` элемента `backend` для `DOM.describeNode` ([`DomNode::frame`]); не элемент — `None`.
    pub fn cdp_element_frame(&mut self, backend: u32) -> Result<Option<u64>, String> {
        self.with_backend_node(backend, |cx, n, frames| if n.is_element() { element_frame(cx, frames, n) } else { None })
    }

    /// Проверка узла CDP `Overlay.highlightNode` (Blink: документ узла активен — «The node's document
    /// is not active»). Подсветка не рисуется.
    pub fn cdp_highlight_check(&mut self, backend: u32) -> Result<(), String> {
        self.with_backend_node(backend, |cx, n, _| {
            if untra_dom::node_windows(cx, n).0.is_some() { Ok(()) } else { Err("The node's document is not active".to_string()) }
        })?
    }
}
