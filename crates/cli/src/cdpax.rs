//! CDP `Accessibility` (Blink `InspectorAccessibilityAgent`): дерево строит страница
//! (`Page::ax_tree`), здесь — JSON узлов, обходы и номера. `nodeId` узла DOM — его
//! `backendNodeId` (как `AXObject::AXObjectID` у узла с DOM). Частям без `backendDOMNodeId` номера
//! раздаёт сессия: отрицательные, в порядке обхода в глубину, постоянные до смены документа
//! (`AXObjectCacheImpl::GenerateAXID`).

use std::collections::{HashMap, VecDeque};

use serde_json::{Map, Value, json};
use untra_cdp::{CdpError, PageReply};
use untra_page::{AxNode, AxPart, AxProp, AxRelated, AxRoot, AxSource, AxValue};

use super::{CdpBackend, EVAL_WAIT, de_error, int32, op};
use crate::fullpage::FullPage;

const NO_FRAME: &str = "Frame with the given frameId is not found.";
const NOT_ENABLED: &str = "Accessibility has not been enabled.";
const DETACHED: &str = "Frame is detached.";
/// `nodeId` узла DOM, которого нет в дереве (`kIDForInspectedNodeWithNoAXNode`).
const ABSENT: &str = "0";

/// Первый номер части без узла DOM (`AXObjectCacheImpl`: последовательность вниз от -1000000002).
const FIRST_BARE: i64 = -1_000_000_002;
/// Первый номер части, у которой в Chrome есть узел тени браузера, а здесь его нет.
const FIRST_SHADOW: i64 = -2_000_000_002;

/// Состояние домена у сессии.
#[derive(Default)]
pub(super) struct AxState {
    enabled: bool,
    /// Номера частей последнего дерева каждого кадра; у документов без кадра — общие, под пустым именем.
    ids: HashMap<String, HashMap<String, i64>>,
    /// Сколько номеров роздано: частям без узла DOM и частям тени.
    given: (i64, i64),
}

impl AxState {
    /// Новый документ: номера частей начинаются заново.
    pub(super) fn forget(&mut self) {
        self.ids.clear();
        self.given = (0, 0);
    }

    fn next(&mut self, bare: bool) -> i64 {
        let (first, given) = if bare {
            (FIRST_BARE, &mut self.given.0)
        } else {
            (FIRST_SHADOW, &mut self.given.1)
        };
        let id = first - *given;
        *given += 1;
        id
    }
}

/// Исполнение [`op::AxTree`]: узлы дерева в глубину (`nodes`); для `node` ещё путь от него к корню (`path`),
/// кадр документа (`frame`) и признак теневого корня (`shadow`).
pub(crate) fn tree(f: &mut FullPage, frame: u64, node: Option<u32>) -> Result<Value, String> {
    let root = match (node, frame) {
        (Some(n), _) => AxRoot::Node(n),
        (None, 0) => AxRoot::Main,
        (None, frame) => AxRoot::Frame(f.frame_owner(frame).map_err(|_| NO_FRAME)?),
    };
    let path = match node {
        Some(n) => Some(f.with_page(|p| p.ax_path(n)).and_then(|r| r)?),
        None => None,
    };
    let nodes = f.with_page(|p| p.ax_tree(root)).and_then(|r| r)?;
    let mut out =
        json!({"nodes": nodes.iter().map(|n| node_json(&nodes, n)).collect::<Vec<_>>()});
    if let Some(path) = path {
        out["frame"] = json!(path.frame);
        out["shadow"] = json!(path.shadow_root);
        out["path"] = json!(path.nodes);
    }
    Ok(out)
}

/// `nodeId`: у частей без узла DOM — ключ, вместо которого [`Tree::new`] ставит номер.
fn key(n: &AxNode) -> String {
    match n.part {
        AxPart::Own => n.backend.to_string(),
        part => format!("{part:?}.{}", n.backend),
    }
}

/// Часть, у которой и в Chrome нет `backendDOMNodeId`.
fn is_bare(key: &str) -> bool {
    key.split_once('.').is_some_and(|(part, _)| {
        part.ends_with("Line") || matches!(part, "BeforeText" | "AfterText" | "MarkerText")
    })
}

fn ax_value(kind: &str, v: impl Into<Value>) -> Value {
    let v: Value = v.into();
    json!({"type": kind, "value": v})
}

/// CDP `AXRelatedNode`.
fn related_json(r: &AxRelated) -> Value {
    let mut o = Map::new();
    o.insert("backendDOMNodeId".into(), json!(r.backend));
    if let Some(id) = &r.idref {
        o.insert("idref".into(), json!(id));
    }
    if let Some(t) = &r.text {
        o.insert("text".into(), json!(t));
    }
    Value::Object(o)
}

/// CDP `AXValueSource` (`CreateValueSource`).
fn source_json(s: &AxSource) -> Value {
    let related = || s.related.iter().map(related_json).collect::<Vec<_>>();
    let mut o = Map::new();
    o.insert("type".into(), json!(s.kind));
    if let Some(v) = &s.value {
        o.insert("value".into(), ax_value("computedString", v.as_str()));
    }
    if let Some(a) = s.attribute {
        o.insert("attribute".into(), json!(a));
        if let Some(v) = &s.attribute_value {
            let by_id = !s.related.is_empty();
            let value = if by_id {
                json!({"type": "idrefList", "value": v, "relatedNodes": related()})
            } else {
                ax_value("string", v.as_str())
            };
            o.insert("attributeValue".into(), value);
        }
    }
    if s.superseded {
        o.insert("superseded".into(), json!(true));
    }
    if s.invalid {
        o.insert("invalid".into(), json!(true));
    }
    if let Some(n) = s.native {
        o.insert("nativeSource".into(), json!(n));
        if !s.related.is_empty() {
            o.insert(
                "nativeSourceValue".into(),
                json!({"type": "nodeList", "relatedNodes": related()}),
            );
        }
    }
    Value::Object(o)
}

/// Свойство узла (CDP `AXProperty`).
fn property_json((name, v): &(&'static str, AxProp)) -> Value {
    let value = match v {
        AxProp::Token(t) => ax_value("token", t.as_str()),
        AxProp::TokenList(t) => ax_value("tokenList", t.as_str()),
        AxProp::Text(t) => ax_value("string", t.as_str()),
        AxProp::Tristate(t) => ax_value("tristate", *t),
        AxProp::Integer(n) => ax_value("integer", *n),
        AxProp::Number(n) => ax_value("number", number_json(*n)),
        AxProp::Bool(b) => ax_value("boolean", *b),
        AxProp::Flag(b) => ax_value("booleanOrUndefined", *b),
        AxProp::Refs(kind, value, nodes) => {
            let nodes: Vec<_> = nodes.iter().map(related_json).collect();
            let mut o = json!({"type": kind, "relatedNodes": nodes});
            if let Some(v) = value {
                o["value"] = json!(v);
            }
            o
        }
    };
    json!({"name": name, "value": value})
}

/// Роль (`CreateRoleNameValue`): внутренняя — `internalRole`.
fn role_json(n: &AxNode) -> Value {
    let (name, internal) = n.role.name();
    ax_value(if internal { "internalRole" } else { "role" }, name)
}

/// Число значения: целое — без дробной части.
fn number_json(v: f32) -> Value {
    let v = f64::from(v);
    #[allow(clippy::cast_possible_truncation)]
    if v.fract() == 0.0 && v.abs() < 1e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

/// CDP `AXNode` (`BuildProtocolAXNodeForAXObject`). У пропущенного роль и имя, нужные
/// `queryAXTree`, лежат в `hidden` — наружу он не уходит.
fn node_json(all: &[AxNode], n: &AxNode) -> Value {
    let mut o = Map::new();
    o.insert("nodeId".into(), json!(key(n)));
    o.insert("ignored".into(), json!(n.ignored.is_some()));
    if let Some(reasons) = &n.ignored {
        o.insert("role".into(), ax_value("role", "none"));
        o.insert("chromeRole".into(), ax_value("internalRole", 0));
        let reasons = reasons.iter().map(|r| {
            let value = match &r.related {
                Some(n) => json!({"type": "idref", "relatedNodes": [related_json(n)]}),
                None => ax_value("boolean", true),
            };
            json!({"name": r.name, "value": value})
        });
        o.insert("ignoredReasons".into(), reasons.collect());
        o.insert(
            "hidden".into(),
            json!({"role": role_json(n), "number": n.role.number(), "name": n.name}),
        );
    } else {
        o.insert("role".into(), role_json(n));
        o.insert(
            "chromeRole".into(),
            ax_value("internalRole", n.role.number()),
        );
        let mut name = ax_value("computedString", n.name.as_str());
        if !n.sources.is_empty() {
            name["sources"] = n.sources.iter().map(source_json).collect();
        }
        o.insert("name".into(), name);
        if !n.description.is_empty() {
            o.insert(
                "description".into(),
                ax_value("computedString", n.description.as_str()),
            );
        }
        match &n.value {
            Some(AxValue::Number(v)) => {
                o.insert(
                    "value".into(),
                    json!({"type": "number", "value": number_json(*v)}),
                );
            }
            Some(AxValue::Text(t)) => {
                o.insert("value".into(), ax_value("string", t.as_str()));
            }
            None => {}
        }
        o.insert(
            "properties".into(),
            n.properties.iter().map(property_json).collect(),
        );
    }
    let id = |i: &u32| all.get(*i as usize).map(key);
    if let Some(p) = n.parent.as_ref().and_then(id) {
        o.insert("parentId".into(), json!(p));
    }
    o.insert(
        "childIds".into(),
        n.children.iter().filter_map(id).collect(),
    );
    if n.part == AxPart::Own {
        o.insert("backendDOMNodeId".into(), json!(n.backend));
    }
    Value::Object(o)
}

/// Дерево с готовыми номерами: узлы в глубину и место узла по `nodeId`.
struct Tree {
    nodes: Vec<Value>,
    index: HashMap<String, usize>,
}

impl Tree {
    /// `owner` — кадр, чьи номера частей продолжаются: номера частей, которых в дереве больше нет, забываются.
    fn new(nodes: Value, frame: &str, owner: &str, state: &mut AxState) -> Tree {
        let mut nodes = match nodes {
            Value::Array(v) => v,
            _ => Vec::new(),
        };
        let mut index = HashMap::new();
        let old = state.ids.remove(owner).unwrap_or_default();
        let mut ids: HashMap<String, i64> = HashMap::new();
        // Номера частей — в порядке глубины, поэтому сначала все `nodeId`.
        for (i, n) in nodes.iter_mut().enumerate() {
            let key = n["nodeId"].as_str().unwrap_or_default().to_string();
            let id = if key.contains('.') {
                let id = old
                    .get(&key)
                    .copied()
                    .unwrap_or_else(|| state.next(is_bare(&key)));
                ids.insert(key, id);
                id.to_string()
            } else {
                key
            };
            index.insert(id.clone(), i);
            n["nodeId"] = json!(id);
        }
        for n in &mut nodes {
            let kids = n
                .get_mut("childIds")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten();
            for id in kids {
                if let Some(given) = id.as_str().and_then(|k| ids.get(k)) {
                    *id = json!(given.to_string());
                }
            }
            if let Some(given) = n
                .get("parentId")
                .and_then(Value::as_str)
                .and_then(|k| ids.get(k))
            {
                n["parentId"] = json!(given.to_string());
            }
        }
        state.ids.insert(owner.to_string(), ids);
        if let Some(root) = nodes.first_mut() {
            root["frameId"] = json!(frame);
        }
        Tree { nodes, index }
    }

    /// Узел без узла DOM в Chrome (`!GetNode()`).
    fn nodeless(&self, i: usize) -> bool {
        let id = self.nodes[i]["nodeId"]
            .as_str()
            .and_then(|v| v.parse::<i64>().ok());
        id.is_some_and(|v| v <= FIRST_BARE && v > FIRST_SHADOW)
    }

    fn ignored(&self, i: usize) -> bool {
        self.nodes[i]["ignored"] == json!(true)
    }

    fn kids(&self, i: usize) -> Vec<usize> {
        let ids = self.nodes[i]["childIds"].as_array().into_iter().flatten();
        ids.filter_map(|id| self.index.get(id.as_str()?).copied())
            .collect()
    }

    /// Дети, на месте пропущенных — их дети (`UnignoredChildren`).
    fn unignored_kids(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = self.kids(i);
        stack.reverse();
        while let Some(c) = stack.pop() {
            if self.ignored(c) {
                stack.extend(self.kids(c).into_iter().rev());
            } else {
                out.push(c);
            }
        }
        out
    }

    /// Дети; под пропущенными и частями без узла DOM — и их дети (`AddChildren`).
    fn add_children(&self, i: usize, out: &mut Vec<usize>) {
        let mut stack = self.kids(i);
        stack.reverse();
        while let Some(c) = stack.pop() {
            out.push(c);
            if self.ignored(c) || self.nodeless(c) {
                stack.extend(self.kids(c).into_iter().rev());
            }
        }
    }

    /// Узел и его родители в дереве.
    fn ancestors(&self, i: usize) -> Vec<usize> {
        let mut out = vec![i];
        let mut at = i;
        while let Some(p) = self.nodes[at]["parentId"]
            .as_str()
            .and_then(|id| self.index.get(id))
        {
            out.push(*p);
            at = *p;
        }
        out
    }

    /// Узел `path[0]` и, если просят, его окружение (`getPartialAXTree`).
    fn partial(&self, path: &[String], relatives: bool) -> Value {
        let own = path.first().and_then(|id| self.index.get(id)).copied();
        let mut out = vec![match own {
            Some(i) => self.give(i),
            None => absent(path),
        }];
        if !relatives {
            return json!({ "nodes": out });
        }
        let shown = own.filter(|i| !self.ignored(*i));
        if let Some(i) = shown {
            let mut kids = Vec::new();
            self.add_children(i, &mut kids);
            out.extend(kids.into_iter().map(|k| self.give(k)));
        }
        // Родитель в дереве, а у отсутствующего — первый имеющийся там предок.
        let up = match own {
            Some(i) => self.ancestors(i).split_off(1),
            None => path
                .iter()
                .find_map(|id| self.index.get(id))
                .map_or(Vec::new(), |i| self.ancestors(*i)),
        };
        let first = out.len();
        out.extend(up.into_iter().map(|i| self.give(i)));
        // Пропущенного узла среди детей может не быть: он ставится первым.
        if shown.is_none() {
            let id = out[0]["nodeId"].clone();
            if let Some(kids) = out
                .get_mut(first)
                .and_then(|n| n["childIds"].as_array_mut())
            {
                kids.insert(0, id);
            }
        }
        json!({ "nodes": out })
    }

    /// Поддерево `i` в глубину с именем и ролью как заданы (`CompleteQuery`).
    fn query(&self, i: usize, name: Option<&str>, role: Option<&str>) -> Vec<Value> {
        let mut out = Vec::new();
        let mut stack = vec![i];
        while let Some(i) = stack.pop() {
            stack.extend(self.kids(i).into_iter().rev());
            let n = self.forced(i);
            if name.is_none_or(|v| n["name"]["value"] == v)
                && role.is_none_or(|v| n["role"]["value"] == v)
            {
                out.push(n);
            }
        }
        out
    }

    /// Узел с именем и ролью, даже если пропущен (`force_name_and_role`).
    fn forced(&self, i: usize) -> Value {
        let mut n = self.give(i);
        let hidden = &self.nodes[i]["hidden"];
        if hidden.is_object() {
            n["role"] = hidden["role"].clone();
            n["chromeRole"] = ax_value("internalRole", hidden["number"].clone());
            n["name"] = ax_value("computedString", hidden["name"].clone());
        }
        n
    }

    /// Узлы не глубже `depth` (`WalkAXNodesToDepth`); `-1` — без предела.
    fn walk(&self, depth: i32) -> Vec<usize> {
        if self.nodes.is_empty() {
            return Vec::new();
        }
        let mut out = vec![0];
        let mut queue = VecDeque::from([(0, 1)]);
        while let Some((n, at)) = queue.pop_front() {
            self.add_children(n, &mut out);
            if depth == -1 || at < depth {
                queue.extend(self.unignored_kids(n).into_iter().map(|c| (c, at + 1)));
            }
        }
        out
    }

    /// Узел для ответа.
    fn give(&self, i: usize) -> Value {
        let mut n = self.nodes[i].clone();
        if let Some(o) = n.as_object_mut() {
            o.remove("hidden");
        }
        n
    }

    fn reply(&self, picked: &[usize]) -> Value {
        json!({"nodes": picked.iter().map(|i| self.give(*i)).collect::<Vec<_>>()})
    }
}

/// Узел DOM, которого нет в дереве (`BuildProtocolAXNodeForDOMNodeWithNoAXNode`).
fn absent(path: &[String]) -> Value {
    let backend = path.first().and_then(|id| id.parse::<u32>().ok());
    json!({
        "nodeId": ABSENT,
        "ignored": true,
        "role": ax_value("role", "none"),
        "chromeRole": ax_value("internalRole", 0),
        "ignoredReasons": [{"name": "notRendered", "value": ax_value("boolean", true)}],
        "backendDOMNodeId": backend,
    })
}

/// `StringToIntLoose`: целое в начале строки; нет или не помещается в int32 — 0.
fn loose_int(v: &str) -> i32 {
    let v = v.trim_start();
    let digits = v.strip_prefix(['+', '-']).unwrap_or(v);
    let sign = v.len() - digits.len();
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    v[..sign + end].parse().unwrap_or(0)
}

/// Узел команды в дереве его документа.
struct At {
    tree: Tree,
    /// Документ без кадра.
    detached: bool,
    shadow: bool,
    /// `backendNodeId` узла и его родителей плоского дерева.
    path: Vec<String>,
}

/// Необязательный строковый параметр.
fn text<'p>(p: &'p Value, name: &str) -> Result<Option<&'p str>, CdpError> {
    match p.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| de_error(name, "string value expected")),
    }
}

impl CdpBackend {
    /// Номер кадра параметра `frameId`: главный — id цели, вложенный — `{target}.{n}`.
    fn ax_frame(target: &str, p: &Value) -> Result<(u64, String), CdpError> {
        let id = text(p, "frameId")?.unwrap_or(target);
        if id == target {
            return Ok((0, target.to_string()));
        }
        let n = id
            .strip_prefix(target)
            .and_then(|r| r.strip_prefix('.'))
            .and_then(|n| n.parse().ok())
            .filter(|n| *n != 0);
        n.map(|n| (n, id.to_string()))
            .ok_or_else(|| ax_error(NO_FRAME.into()))
    }

    /// Дерево документа узла, заданного `nodeId`, `backendNodeId` или `objectId`.
    fn ax_node(&self, session: &str, target: &str, p: &Value) -> Result<At, CdpError> {
        let loaders = self.loaders(target)?;
        let node = self.dom_assert_node(session, target, loaders, p)?;
        let mut r = self
            .call(
                target,
                EVAL_WAIT,
                op::AxTree {
                    frame: 0,
                    node: Some(node),
                },
            )?
            .map_err(ax_error)?;
        let frame = r["frame"].as_u64();
        let id = Self::frame_name(target, frame.unwrap_or(0));
        let path = r["path"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect();
        let nodes = r["nodes"].take();
        let owner = if frame.is_some() { &id } else { "" };
        Ok(At {
            tree: self.ax_state(session, target, |a| Tree::new(nodes, &id, owner, a))?,
            detached: frame.is_none(),
            shadow: r["shadow"] == json!(true),
            path,
        })
    }

    /// Команда домена `Accessibility`.
    pub(super) fn ax_command(
        &self,
        session: &str,
        target: &str,
        method: &str,
        p: &Value,
    ) -> Result<PageReply, CdpError> {
        let tree = |frame: u64, id: &str| -> Result<Tree, CdpError> {
            let mut r = self
                .call(target, EVAL_WAIT, op::AxTree { frame, node: None })?
                .map_err(ax_error)?;
            self.ax_state(session, target, |a| Tree::new(r["nodes"].take(), id, id, a))
        };
        let enabled = || -> Result<(), CdpError> {
            self.ax_state(session, target, |a| a.enabled)?
                .then_some(())
                .ok_or_else(|| CdpError::server(NOT_ENABLED))
        };
        let result = match method {
            "Accessibility.enable" | "Accessibility.disable" => {
                self.ax_state(session, target, |a| {
                    a.enabled = method == "Accessibility.enable"
                })?;
                json!({})
            }
            "Accessibility.getFullAXTree" => {
                let depth = int32(p.get("depth"), "depth")?.unwrap_or(-1);
                let (frame, id) = Self::ax_frame(target, p)?;
                let t = tree(frame, &id)?;
                t.reply(&t.walk(depth))
            }
            "Accessibility.getRootAXNode" => {
                let (frame, id) = Self::ax_frame(target, p)?;
                let t = tree(frame, &id)?;
                enabled()?;
                if t.nodes.is_empty() {
                    return Err(CdpError::server(DETACHED));
                }
                json!({"node": t.give(0)})
            }
            "Accessibility.queryAXTree" => {
                let (name, role) = (text(p, "accessibleName")?, text(p, "role")?);
                let at = self.ax_node(session, target, p)?;
                // У теневого корня своего узла нет: поиск — от хозяина.
                let from = at.path.get(usize::from(at.shadow));
                let Some(from) = from else {
                    return Err(CdpError::new(-32602, "Root DOM node could not be found"));
                };
                let found = at.tree.index.get(from);
                json!({"nodes": found.map_or(Vec::new(), |i| at.tree.query(*i, name, role))})
            }
            "Accessibility.getPartialAXTree" => {
                let relatives = match p.get("fetchRelatives") {
                    None | Some(Value::Null) => true,
                    Some(v) => v
                        .as_bool()
                        .ok_or_else(|| de_error("fetchRelatives", "bool value expected"))?,
                };
                let at = self.ax_node(session, target, p)?;
                if at.detached {
                    return Err(CdpError::server(DETACHED));
                }
                at.tree.partial(&at.path, relatives)
            }
            "Accessibility.getAXNodeAndAncestors" => {
                enabled()?;
                let at = self.ax_node(session, target, p)?;
                if at.detached {
                    return Err(CdpError::server(DETACHED));
                }
                match at.path.first().and_then(|id| at.tree.index.get(id)) {
                    Some(i) => at.tree.reply(&at.tree.ancestors(*i)),
                    None => json!({"nodes": [absent(&at.path)]}),
                }
            }
            "Accessibility.getChildAXNodes" => {
                let id = text(p, "id")?.ok_or_else(|| de_error("id", "mandatory field missing"))?;
                enabled()?;
                let (frame, name) = Self::ax_frame(target, p)?;
                let t = tree(frame, &name)?;
                let Some(i) = t.index.get(&loose_int(id).to_string()) else {
                    return Err(CdpError::new(-32602, "Invalid ID"));
                };
                let mut kids = Vec::new();
                t.add_children(*i, &mut kids);
                t.reply(&kids)
            }
            _ => return Err(CdpError::not_found(method)),
        };
        Ok(PageReply {
            result,
            ..Default::default()
        })
    }
}

/// Ошибка построения дерева: чужой кадр — неверный параметр.
fn ax_error(e: String) -> CdpError {
    if e == NO_FRAME {
        CdpError::new(-32602, NO_FRAME)
    } else {
        CdpError::server(e)
    }
}
