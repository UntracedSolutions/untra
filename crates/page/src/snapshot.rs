//! Снимок живого дерева документа для чтения вне страницы (инструмент MCP
//! `snapshot`): обход — нативный, через публичный интерфейс `untra-dom`
//! (`Node`), без исполнения JS страницы — страница могла подменить прототипы.

use std::collections::HashSet;

use crate::{Page, Url, glue};
use untra_dom::{ContentOf, Node, NodeKind, inspector};
use untra_js::{Gc, Root, Scope};

/// Узлы глубже не берутся (дерево обрезается; защита стека и размера).
pub const SNAPSHOT_MAX_DEPTH: usize = 256;
/// Предел числа узлов снимка.
pub const SNAPSHOT_MAX_NODES: usize = 200_000;

/// Атрибуты, которые читает снимок: то, что нужно, чтобы показать страницу модели
/// (ссылки, картинки, поля форм, скрытие, нумерация списков).
const ATTRS: &[&str] = &[
    "href", "src", "alt", "title", "name", "type", "value", "placeholder", "checked", "selected",
    "disabled", "hidden", "aria-hidden", "aria-label", "start", "action", "method", "for", "label",
    "multiple", "colspan", "rowspan", "id", "role", "open",
    "aria-labelledby", "aria-valuetext", "aria-valuenow",
];

/// Атрибут снимка «элемент не виден»: вычисленная `visibility` не `visible` (Blink
/// `AXObject::ComputeIsHiddenViaStyle`, Playwright `isElementHiddenForAria`; кроме
/// `display: contents` и `option` в `select`). Скрыт сам элемент и его текст; потомки со своей
/// `visibility: visible` видны. Пробел в начале — такого имени у атрибута разметки не бывает.
pub const SNAPSHOT_INVISIBLE: &str = untra_readable::INVISIBLE;

/// Атрибут снимка: вычисленный `display` отрисованного элемента, если он не `inline` (Playwright
/// `innerAccumulatedElementText`: блочный ребёнок в имени из содержимого — с пробелами по краям).
pub const SNAPSHOT_DISPLAY: &str = " display";
/// Атрибуты снимка: текст `content` псевдоэлементов `::before`/`::after` и альтернативный текст
/// `content` самого элемента для имени из содержимого (`untra_dom::css_content_text`; у
/// не строчного псевдоэлемента — уже с пробелами по краям).
pub const SNAPSHOT_BEFORE: &str = " ::before";
pub const SNAPSHOT_AFTER: &str = " ::after";
pub const SNAPSHOT_CONTENT: &str = " content";

/// Атрибут снимка у каждого элемента теневого дерева и документа кадра: номер его дерева, с 1 по
/// порядку обхода, уникален в пределах снимка; у элементов документа страницы его нет. `for` и
/// `aria-labelledby` ищут `id` только в своём дереве (DOM `TreeScope`), а снимок плоский. У узла
/// в слоте — дерево хозяина, а не тени.
pub const SNAPSHOT_TREE: &str = " tree";

/// Атрибут снимка: у самого элемента есть слушатель `click` (`addEventListener`, свойство или
/// атрибут `onclick`; `untra_dom::node_has_listener`). У `html` и `body` не ставится, потомкам не
/// передаётся: делегированный слушатель не делает нажимаемым всё под ним. Пробел в начале —
/// разметкой признак не задать.
pub const SNAPSHOT_CLICK: &str = " click";

/// Узел снимка.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapNode {
    Text(String),
    Element {
        /// Локальное имя тега.
        tag: String,
        /// Атрибуты из набора снимка, значения как в разметке, а у `input`/`textarea`/
        /// `select`/`option` — текущее состояние из `untra_dom::field_state` (`value`,
        /// `checked`, `selected`, `disabled`, `readonly`, `required`; `invalid` — если поле
        /// не проходит проверку; из разметки не читается).
        attrs: Vec<(String, String)>,
        children: Vec<SnapNode>,
    },
}

/// Снимок документа: корни — дети документа (включая `head`, комментарии и
/// содержимое `script`/`style`/`template` не включены).
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub url: Url,
    pub title: String,
    pub nodes: Vec<SnapNode>,
    /// Дерево обрезано пределами ([`SNAPSHOT_MAX_DEPTH`], [`SNAPSHOT_MAX_NODES`]).
    pub truncated: bool,
}

/// Узел снимка со ссылками ([`Page::snapshot_refs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefNode {
    Text(String),
    Element {
        /// Ссылка на элемент: стабильна, пока узел в документе ([`Page::node_exists`]).
        ref_id: u32,
        tag: String,
        /// Как у [`SnapNode::Element`].
        attrs: Vec<(String, String)>,
        children: Vec<RefNode>,
    },
}

/// Снимок со ссылками на элементы: как [`Snapshot`].
#[derive(Clone, Debug)]
pub struct RefSnapshot {
    pub url: Url,
    pub title: String,
    pub nodes: Vec<RefNode>,
    pub truncated: bool,
    /// Идентичность документа страницы ([`Page::document_id`]).
    pub document: u64,
}

/// Ссылки страницы на элементы снимка: корень узла и номер. Номера — с 1 по счётчику, не
/// переиспользуются; запись уходит, когда узел не в документе. Записи упорядочены по
/// адресу узла в куче (`Gc::ptr_cmp`, устойчив, пока узел жив: корень держит его).
/// Новые ссылки обхода: вливаются в [`NodeRefs`] после него.
type Fresh = Vec<(Root<Node>, u32)>;

#[derive(Default)]
pub(crate) struct NodeRefs {
    next: u32,
    by_node: Vec<(Root<Node>, u32)>,
    /// Номера, розданные только перечнем ([`NodeRefs::id_listed`]): отдельно их не запрашивали.
    listed: HashSet<u32>,
}

impl NodeRefs {
    /// Убирает ссылки на узлы вне документа `doc`.
    fn prune<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
        let doc = Root::new(doc);
        self.by_node.retain(|(r, id)| {
            let stays = held_in(cx, r, &doc);
            if !stays {
                self.listed.remove(id);
            }
            stays
        });
    }

    /// Убирает ссылки, которые роздал только перечень ([`NodeRefs::id_listed`]) и которых нет ни в последнем
    /// (`shown`), ни в документе `doc`. Запрошенные отдельно остаются: у Chrome номер живёт, пока жив узел.
    pub(crate) fn drop_unlisted<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, shown: &HashSet<u32>) {
        let doc = Root::new(doc);
        self.by_node.retain(|(r, id)| {
            let stays = !self.listed.contains(id) || shown.contains(id) || held_in(cx, r, &doc);
            if !stays {
                self.listed.remove(id);
            }
            stays
        });
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by_node.len()
    }

    /// Место узла в таблице: `Err` — куда его вставить.
    fn place<'s>(&self, cx: &Scope<'s, '_>, n: Gc<'s, Node>) -> Result<usize, usize> {
        self.by_node.binary_search_by(|(r, _)| Gc::ptr_cmp(r.get(cx), n))
    }

    /// Номер узла, если ссылка уже есть.
    fn find<'s>(&self, cx: &Scope<'s, '_>, n: Gc<'s, Node>) -> Option<u32> {
        self.place(cx, n).ok().map(|i| self.by_node[i].1)
    }

    /// Новый номер узла без ссылки; запись — в `fresh` (вливается [`NodeRefs::merge`]).
    fn issue(&mut self, n: Gc<'_, Node>, fresh: &mut Fresh) -> u32 {
        self.next += 1;
        fresh.push((Root::new(n), self.next));
        self.next
    }

    /// Номер узла: существующий или новый (для `DOM.describeNode`: стабилен на узел). Новый встаёт на своё место
    /// без пересортировки: каждое сравнение кладёт корень в стек области, а номера просят на каждый узел дерева.
    pub(crate) fn id_of<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> u32 {
        let (id, _) = self.id_at(cx, n);
        self.listed.remove(&id);
        id
    }

    /// Как [`NodeRefs::id_of`], но узел только перечислен среди прочих: см. [`NodeRefs::drop_unlisted`].
    pub(crate) fn id_listed<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> u32 {
        let (id, new) = self.id_at(cx, n);
        if new {
            self.listed.insert(id);
        }
        id
    }

    /// Номер узла и новый ли он.
    fn id_at<'s>(&mut self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> (u32, bool) {
        match self.place(cx, n) {
            Ok(i) => (self.by_node[i].1, false),
            Err(i) => {
                self.next += 1;
                self.by_node.insert(i, (Root::new(n), self.next));
                (self.next, true)
            }
        }
    }

    /// Узел по номеру без проверки присутствия в документе.
    pub(crate) fn get<'s>(&mut self, cx: &mut Scope<'s, '_>, id: u32) -> Option<Gc<'s, Node>> {
        self.listed.remove(&id);
        self.by_node.iter().find(|(_, i)| *i == id).map(|(r, _)| r.get(cx))
    }

    fn merge(&mut self, cx: &Scope<'_, '_>, fresh: Fresh) {
        if fresh.is_empty() {
            return;
        }
        self.by_node.extend(fresh);
        self.by_node.sort_by(|(a, _), (b, _)| Gc::ptr_cmp(a.get(cx), b.get(cx)));
    }

    /// Узел ссылки `id`, если он в документе `doc`; ссылки узлов вне документа снимаются
    /// (корни не держат отсоединённые узлы дольше обращения к таблице).
    pub(crate) fn node<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, id: u32) -> Option<Gc<'s, Node>> {
        self.prune(cx, doc);
        let (r, _) = self.by_node.iter().find(|(_, i)| *i == id)?;
        Some(r.get(cx))
    }
}

/// [`in_document`] для ссылки: путь к корню не копится в стеке корней области.
fn held_in(cx: &mut Scope<'_, '_>, r: &Root<Node>, doc: &Root<Node>) -> bool {
    untra_js::nested(cx, |cx| {
        let (n, doc) = (r.get(cx), doc.get(cx));
        in_document(cx, n, doc)
    })
}

/// Узел в дереве документа `doc`, в его теневых деревьях или в документах его кадров (в том, что
/// у кадра сейчас: документ до навигации кадра — нет).
fn in_document<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, doc: Gc<'s, Node>) -> bool {
    let mut x = n;
    while !Gc::ptr_eq(x, doc) {
        if let Some(p) = x.parent(cx) {
            x = p;
            continue;
        }
        let Some(up) = inspector::parent(cx, x) else { return false };
        if x.is_document() && !inspector::content_document(cx, up).is_some_and(|d| Gc::ptr_eq(d, x)) {
            return false;
        }
        x = up;
    }
    true
}

/// Что отрисовано из детей узла.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Under {
    /// Судит собственный стиль ребёнка.
    Shown,
    /// Узел не виден и сам отмечен `hidden`: дети — тоже `hidden`, стиль не вычисляется.
    Hidden,
    /// Узел виден, содержимое — нет (замок отображения): дети-элементы — `hidden`, текст
    /// отметить нечем — его нет.
    Locked,
    /// Закрытый `details`: первый `summary` — как при `Shown`, остальное — как при `Locked`.
    Closed,
}

/// Дети узла в порядке плоского дерева Blink (`FlatTreeTraversal`, `HTMLDetailsElement::
/// DidAddUserAgentShadowRoot`). Вид выбирается один раз на узел: обход обычных детей стоит столько
/// же, сколько по дереву документа.
enum Kids<'s> {
    /// Дети узла, теневого корня хозяина или документа кадра.
    Tree,
    /// Дети теневого корня: другое дерево.
    Shadow,
    /// Назначенные слоту узлы.
    Assigned(Gc<'s, Node>),
    /// Дети `details` с `summary`: первый `summary` (слот заголовка), затем остальные.
    Details { summary: Gc<'s, Node>, first: Option<Gc<'s, Node>> },
}

impl<'s> Kids<'s> {
    /// Первый ребёнок и порядок остальных. Содержимое кадра — [`frame_kids`].
    fn of(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> (Option<Gc<'s, Node>>, Self) {
        if let Some(root) = inspector::shadow_root(cx, n) {
            return (root.first_child(cx), Kids::Shadow);
        }
        if let Some(a) = inspector::first_assigned(cx, n) {
            return (Some(a), Kids::Assigned(n));
        }
        let first = n.first_child(cx);
        if let Some(summary) = main_summary(cx, n) {
            return (Some(summary), Kids::Details { summary, first });
        }
        (first, Kids::Tree)
    }

    fn after(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        match *self {
            Kids::Tree | Kids::Shadow => n.next_sibling(cx),
            Kids::Assigned(slot) => inspector::next_assigned(cx, slot, n),
            Kids::Details { summary, first } => {
                let next = if Gc::ptr_eq(n, summary) { first } else { n.next_sibling(cx) };
                match next {
                    Some(c) if Gc::ptr_eq(c, summary) => c.next_sibling(cx),
                    c => c,
                }
            }
        }
    }
}

/// Первый ребёнок `summary` у `details` (Blink `HTMLDetailsElement::MainSummary`).
fn main_summary<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !n.is_html_element("details") {
        return None;
    }
    let mut c = n.first_child(cx);
    while let Some(x) = c.filter(|x| !x.is_html_element("summary")) {
        c = x.next_sibling(cx);
    }
    c
}

struct Walk<'r> {
    budget: usize,
    truncated: bool,
    /// Ссылки и новые записи (у [`Page::snapshot`] — нет, номер 0).
    refs: Option<(&'r mut NodeRefs, Fresh)>,
    /// База ссылок документа кадра, чьи узлы обходятся; у документа страницы — нет.
    base: Option<Url>,
    /// Номер дерева обходимых узлов ([`SNAPSHOT_TREE`]); 0 — документ страницы.
    tree: usize,
    /// Для каждого дерева — номер дерева его хозяина.
    hosts: Vec<usize>,
}

impl Walk<'_> {
    /// Новое дерево, чей хозяин — в текущем.
    fn new_tree(&mut self) -> usize {
        self.hosts.push(self.tree);
        self.hosts.len() - 1
    }
}

/// Ссылки узла кадра — абсолютные: читатель снимка разрешает их относительно страницы. Фрагмент
/// своего документа остаётся как в разметке.
fn absolutize(attrs: &mut [(String, String)], base: &Url) {
    for (k, v) in attrs {
        if matches!(k.as_str(), "href" | "src" | "action")
            && !v.trim_start().starts_with('#')
            && let Ok(u) = base.join(v)
        {
            *v = u.into();
        }
    }
}

/// Содержимое кадра с документом `doc`. Происхождение не важно, как для дерева доступности
/// Chrome: снимок читает не страница.
fn frame_kids<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, depth: usize, under: Under, w: &mut Walk<'_>) -> Vec<RefNode> {
    let base = untra_dom::node_windows(cx, doc).0.map(|win| untra_dom::document_base_url(cx, win));
    let outer = std::mem::replace(&mut w.base, base);
    let tree = w.new_tree();
    let outer_tree = std::mem::replace(&mut w.tree, tree);
    let first = doc.first_child(cx);
    let out = children(cx, (first, Kids::Tree), depth, under, w);
    w.base = outer;
    w.tree = outer_tree;
    out
}

/// Текущее состояние поля вместо разметки: `value`, `checked`, `selected`, `disabled`,
/// `readonly`, `required` берутся из `field_state` (булевы — атрибут с пустым значением,
/// если истинно). `invalid` — отдельный канал: имени нет в [`ATTRS`], поэтому из разметки
/// он не читается и подделать его нельзя; ставится только при `valid == Some(false)`.
fn apply_state(attrs: &mut Vec<(String, String)>, st: &untra_dom::FieldState) {
    const OWN: &[&str] = &["value", "checked", "selected", "disabled", "readonly", "required", "invalid"];
    attrs.retain(|(k, _)| !OWN.contains(&k.as_str()));
    // Значение пароля в снимок не попадает вовсе (флаги состояния — остаются).
    let password = attrs.iter().any(|(k, v)| k == "type" && v.trim().eq_ignore_ascii_case("password"));
    if let Some(v) = st.value.as_ref().filter(|_| !password) {
        attrs.push(("value".into(), v.clone()));
    }
    let flags = [
        ("checked", st.checked),
        ("selected", st.selected),
        ("disabled", st.disabled),
        ("readonly", st.readonly),
        ("required", st.required),
    ];
    for (name, on) in flags {
        if on == Some(true) {
            attrs.push((name.into(), String::new()));
        }
    }
    if st.valid == Some(false) {
        attrs.push(("invalid".into(), String::new()));
    }
}

fn children<'s>(cx: &mut Scope<'s, '_>, (first, kids): (Option<Gc<'s, Node>>, Kids<'s>), depth: usize, under: Under, w: &mut Walk<'_>) -> Vec<RefNode> {
    let mut out = Vec::new();
    let mut c = first;
    while let Some(n) = c {
        c = kids.after(cx, n);
        let under = match (under, &kids) {
            (Under::Closed, Kids::Details { summary, .. }) if Gc::ptr_eq(*summary, n) => Under::Shown,
            (Under::Closed, _) => Under::Locked,
            (u, _) => u,
        };
        let in_none = under != Under::Shown;
        if w.budget == 0 {
            w.truncated = true;
            break;
        }
        match n.kind() {
            NodeKind::Text if under == Under::Locked => {}
            NodeKind::Text => {
                w.budget -= 1;
                out.push(RefNode::Text(n.data(cx)));
            }
            NodeKind::Element { name, .. } => {
                w.budget -= 1;
                let ref_id = match &mut w.refs {
                    None => 0,
                    Some((refs, fresh)) => match refs.find(cx, n) {
                        Some(id) => id,
                        None => refs.issue(n, fresh),
                    },
                };
                let tag = name.local.to_string();
                let mut attrs: Vec<(String, String)> = ATTRS
                    .iter()
                    .filter_map(|a| n.attribute(cx, a).map(|v| ((*a).to_string(), v)))
                    .collect();
                if let Some(base) = &w.base {
                    absolutize(&mut attrs, base);
                }
                if untra_dom::node_has_listener(cx, n, "click", false) && !n.is_html_element("body") && !n.is_html_element("html") {
                    attrs.push((SNAPSHOT_CLICK.into(), String::new()));
                }
                if w.tree != 0 {
                    attrs.push((SNAPSHOT_TREE.into(), w.tree.to_string()));
                }
                if let Some(st) = untra_dom::field_state(cx, n) {
                    apply_state(&mut attrs, &st);
                }
                // Скрытость — по отрисовке, как у Chrome: `hidden` — вычисленный `display: none`
                // (таблица агента: `[hidden]`, `dialog:not([open])`; стили автора), а не атрибут
                // разметки. Без вычисленного стиля (страница без профиля) — атрибут как есть.
                // В поддереве `display: none` и под замком `content-visibility: hidden` не
                // отрисовано ничего — стиль не вычисляется.
                let style = if in_none { None } else { untra_dom::computed_style(cx, n) };
                let none = if in_none {
                    Some(true)
                } else {
                    style.as_ref().map(|v| v.value("display").as_deref() == Some("none"))
                };
                if let Some(none) = none {
                    attrs.retain(|(k, _)| k != "hidden");
                    if none {
                        attrs.push(("hidden".into(), String::new()));
                    }
                }
                let shown = style.as_ref().filter(|_| none == Some(false));
                // Как Playwright `isElementHiddenForAria`: `visibility` не судит ни элемент с
                // `display: contents` (своей рамки нет, судятся потомки), ни `option` в `select`.
                let invisible = shown.is_some_and(|v| {
                    matches!(v.value("visibility").as_deref(), Some("hidden" | "collapse")) && v.value("display").as_deref() != Some("contents")
                }) && !(n.is_html_element("option") && inside_select(cx, n));
                if invisible {
                    attrs.push((SNAPSHOT_INVISIBLE.into(), String::new()));
                }
                if let Some(v) = shown {
                    // Живые факты для выбора основного содержимого (`untra-readable`): политика
                    // видимости — в `untra-dom`, здесь только запись; геометрию dom зовёт сам и
                    // лишь после отсева по стилю.
                    if let Some(reason) = untra_dom::unseen(cx, n, v) {
                        attrs.push((untra_readable::UNSEEN.into(), reason.into()));
                    }
                    if let Some((w, h)) = untra_dom::rendered_size(cx, n) {
                        attrs.push((untra_readable::SIZE.into(), format!("{w}x{h}")));
                    }
                    if matches!(v.value("position").as_deref(), Some("fixed" | "sticky")) {
                        attrs.push((untra_readable::FIXED.into(), String::new()));
                    }
                    if let Some(d) = v.value("display").filter(|d| d != "inline") {
                        attrs.push((SNAPSHOT_DISPLAY.into(), d));
                    }
                    let own = !matches!(v.value("content").as_deref(), None | Some("normal" | "none"));
                    for (of, key) in [(ContentOf::Before, SNAPSHOT_BEFORE), (ContentOf::After, SNAPSHOT_AFTER), (ContentOf::Element, SNAPSHOT_CONTENT)] {
                        if (of != ContentOf::Element || own)
                            && let Some(t) = untra_dom::css_content_text(cx, n, of)
                        {
                            attrs.push((key.into(), t));
                        }
                    }
                }
                let frame = inspector::content_document(cx, n);
                // Без вычисленного стиля скрытость содержимого решает атрибут `hidden` предка.
                let below = if none == Some(true) {
                    Under::Hidden
                } else if shown.is_some_and(locks_contents) {
                    Under::Locked
                } else if n.is_html_element("details") && n.attribute(cx, "open").is_none() {
                    Under::Closed
                } else if frame.is_some() && invisible {
                    // `visibility` внутри кадра начинается с начального значения, но невидимый
                    // владелец не рисует кадр целиком.
                    Under::Hidden
                } else {
                    Under::Shown
                };
                // `head` кадра читателю снимка — чужие `title` и `base`.
                let empty = matches!(tag.as_str(), "script" | "style" | "template") || (w.base.is_some() && n.is_html_element("head"));
                let kids = if empty {
                    Vec::new()
                } else if depth >= SNAPSHOT_MAX_DEPTH {
                    w.truncated = true;
                    Vec::new()
                } else if let Some(doc) = frame {
                    frame_kids(cx, doc, depth + 1, below, w)
                } else if n.is_html_element("iframe") {
                    // Запасная разметка `iframe` не отрисовывается никогда.
                    Vec::new()
                } else {
                    let kids = Kids::of(cx, n);
                    let tree = match kids.1 {
                        Kids::Shadow => w.new_tree(),
                        // Назначенные узлы — дети хозяина той тени, где стоит слот.
                        Kids::Assigned(_) => w.hosts[w.tree],
                        _ => w.tree,
                    };
                    let outer = std::mem::replace(&mut w.tree, tree);
                    let out = children(cx, kids, depth + 1, below, w);
                    w.tree = outer;
                    out
                };
                out.push(RefNode::Element { ref_id, tag, attrs, children: kids });
            }
            _ => {}
        }
    }
    out
}

/// Предок — `select` (Playwright: `element.closest('select')`).
fn inside_select<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let mut p = n.parent(cx);
    while let Some(e) = p {
        if e.is_html_element("select") {
            return true;
        }
        p = e.parent(cx);
    }
    false
}

/// Замок отображения `content-visibility: hidden` держится (содержимое не отрисовано, у Chrome
/// его нет ни в дереве доступности, ни в `checkVisibility`): Blink
/// `DisplayLockContext::ShouldForceUnlock` снимает его у `display: contents`, у табличных типов,
/// кроме `table-cell`, у `ruby-text` и у не атомарных строчных (`inline`, `inline list-item`, `ruby`).
fn locks_contents(v: &untra_dom::ComputedStyleView) -> bool {
    if v.value("content-visibility").as_deref() != Some("hidden") {
        return false;
    }
    let d = v.value("display").unwrap_or_default();
    let table = matches!(d.as_str(), "table" | "inline-table" | "table-row-group" | "table-header-group" | "table-footer-group" | "table-row" | "table-column-group" | "table-column" | "table-caption");
    let inline = matches!(d.as_str(), "inline" | "inline list-item" | "inline flow list-item" | "ruby");
    !(table || inline || d == "contents" || d == "ruby-text")
}

fn strip(n: RefNode) -> SnapNode {
    match n {
        RefNode::Text(t) => SnapNode::Text(t),
        RefNode::Element { tag, attrs, children, .. } => SnapNode::Element {
            tag,
            attrs,
            children: children.into_iter().map(strip).collect(),
        },
    }
}

impl Page {
    /// Снимок дерева документа (нативный обход, SPEC «Снимок»).
    pub fn snapshot(&mut self) -> Snapshot {
        let s = self.walk(None);
        Snapshot {
            url: s.url,
            title: s.title,
            nodes: s.nodes.into_iter().map(strip).collect(),
            truncated: s.truncated,
        }
    }

    /// Снимок со ссылками на элементы (SPEC «Снимок»): ссылка узла не меняется, пока узел в
    /// документе; ссылки узлов вне документа снимаются.
    pub fn snapshot_refs(&mut self) -> RefSnapshot {
        let mut refs = std::mem::take(&mut self.refs);
        let s = self.walk(Some(&mut refs));
        self.refs = refs;
        s
    }

    /// Идентичность документа: своя у каждой загрузки документа (`navigate`, перезагрузка, переход
    /// скриптом), одна при `pushState`/`replaceState` и смене фрагмента; растёт в пределах процесса.
    pub fn document_id(&self) -> u64 {
        self.document
    }

    /// Есть ли в документе элемент ссылки `ref_id` из [`Page::snapshot_refs`].
    pub fn node_exists(&mut self, ref_id: u32) -> bool {
        let mut refs = std::mem::take(&mut self.refs);
        let found = self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let doc = window.get(cx).document(cx);
            refs.node(cx, doc, ref_id).is_some()
        });
        self.refs = refs;
        found
    }

    fn walk(&mut self, refs: Option<&mut NodeRefs>) -> RefSnapshot {
        let url = self.url.clone();
        let document = self.document;
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let doc = w.document(cx);
            let title = untra_dom::document_title(cx, doc);
            let refs = refs.map(|r| {
                r.prune(cx, doc);
                (r, Vec::new())
            });
            let mut walk = Walk {
                budget: SNAPSHOT_MAX_NODES,
                truncated: false,
                refs,
                base: None,
                tree: 0,
                hosts: vec![0],
            };
            let first = doc.first_child(cx);
            let nodes = children(cx, (first, Kids::Tree), 0, Under::Shown, &mut walk);
            if let Some((refs, fresh)) = walk.refs {
                refs.merge(cx, fresh);
            }
            RefSnapshot {
                url,
                title,
                nodes,
                truncated: walk.truncated,
                document,
            }
        })
    }
}
