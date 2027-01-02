//! Живые коллекции DOM: `NodeList` (`childNodes`), `HTMLCollection`
//! (`children`, `getElementsBy…`), `NamedNodeMap` (`attributes`),
//! `DOMTokenList` (`classList`), `DOMImplementation`. Коллекция держит корень
//! и при обращении обходит дерево (живая) от последнего места, начала или конца; один объект на (корень, вид)
//! — в редких данных корня.

use crate::{Dom, Window};
use crate::element::{self, class_tokens};
use crate::node::{ListDep, Node, NodeKind, dom_err, next_in_tree, plain_name, qname};
use html5ever::ns;
use selectors::attr::CaseSensitivity;
use untra_bindings::{
    DOMImplementationMethods, DOMTokenListMethods, HTMLCollectionMethods, NamedNodeMapMethods,
    NodeListMethods,
};
use untra_js::{Error, Fallible, Gc, GcCell, Member, MemberVec, Scope, Trace, WeakMember, Wrappable, WrapperSlot};

thread_local! {
    static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Число узлов, пройденных живыми списками на потоке (переходы к соседнему узлу вперёд и назад).
pub fn collection_steps_for_testing() -> u64 {
    STEPS.with(std::cell::Cell::get)
}

fn count_step() {
    STEPS.with(|s| s.set(s.get().wrapping_add(1)));
}

/// Самый глубокий последний потомок `n` (сам `n`, если детей нет).
fn last_within<'s>(cx: &mut Scope<'s, '_>, mut n: Gc<'s, Node>) -> Gc<'s, Node> {
    while let Some(c) = n.last_child(cx) {
        count_step();
        n = c;
    }
    n
}

/// Предыдущий узел в порядке дерева среди потомков `root`; `None` в `cur` — последний потомок.
fn prev_in_tree<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, cur: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    let from = match cur {
        None => root.last_child(cx),
        Some(c) => match c.prev_sibling(cx) {
            None => return c.parent(cx).filter(|p| !Gc::ptr_eq(*p, root)),
            s => s,
        },
    };
    from.map(|n| last_within(cx, n))
}

fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

macro_rules! wrappable {
    ($t:ty, $name:literal) => {
        impl Wrappable for $t {
            fn wrapper_slot(&self) -> &WrapperSlot {
                &self.wrapper
            }
            fn interface_name(&self) -> &'static str {
                $name
            }
        }
    };
}

pub(crate) mod form_names;
pub use form_names::{RadioNodeList, form_name_steps_for_testing, form_walks_for_testing};
pub(crate) use form_names::{past_name_removed_next, past_names_removed, removed_one_by_one};
use form_names::{FormNames, PastName, RadioSlot, View};

/// Квалифицированное имя элемента (`prefix:local`) равно `q`, у HTML — ASCII-нижнему
/// регистру `q` (DOM «list of elements with qualified name»), без сборки строк.
fn qname_matches(name: &html5ever::QualName, q: &str, lower: bool) -> bool {
    let local: &str = &name.local;
    let mut it = q.chars();
    let mut eat = |part: &str| {
        part.chars().all(|c| it.next().is_some_and(|x| if lower { x.to_ascii_lowercase() == c } else { x == c }))
    };
    let ok = match &name.prefix {
        Some(p) => eat(p) && eat(":") && eat(local),
        None => eat(local),
    };
    ok && it.next().is_none()
}

// --- NodeList ---

/// `NodeList` дочерних узлов (`childNodes`).
#[derive(Trace)]
pub struct NodeList {
    wrapper: WrapperSlot,
    root: Member<Node>,
    /// Статический список (`MutationRecord.addedNodes`): узлы здесь, `root` пуст.
    items: MemberVec<Node>,
    #[no_trace]
    stat: bool,
    /// Живой список `document.getElementsByName`: элементы HTML с `name` равным значению.
    #[no_trace]
    by_name: Option<String>,
    /// Живой список `labels` элемента `root` (Blink `LabelsNodeList`): метки `label`,
    /// чей `control` — этот элемент, в его дереве.
    #[no_trace]
    labels: bool,
    /// Кэш живого списка (Blink `CollectionIndexCache`): последний узел и его номер,
    /// версия и длина; сбрасывается при смене версии ([`NodeList::validate`]).
    cache_node: Member<Node>,
    cache_idx: GcCell<u32>,
    #[no_trace]
    cache: GcCell<(u64, Option<u32>)>,
}
wrappable!(NodeList, "NodeList");

impl NodeList {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Gc<'s, NodeList> {
        let l = Gc::new(
            cx,
            NodeList { wrapper: WrapperSlot::new(), root: Member::empty(), items: MemberVec::new(), stat: false, by_name: None, labels: false, cache_node: Member::empty(), cache_idx: GcCell::new(0), cache: GcCell::new((0, None)) },
        );
        l.root.set(cx, Some(root));
        l
    }

    pub(crate) fn new_by_name<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, name: String) -> Gc<'s, NodeList> {
        let l = Gc::new(
            cx,
            NodeList { wrapper: WrapperSlot::new(), root: Member::empty(), items: MemberVec::new(), stat: false, by_name: Some(name), labels: false, cache_node: Member::empty(), cache_idx: GcCell::new(0), cache: GcCell::new((0, None)) },
        );
        l.root.set(cx, Some(root));
        l
    }

    /// `labels` элемента `owner` (HTML «labelable element»; один объект на элемент).
    pub(crate) fn labels_of<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>) -> Gc<'s, NodeList> {
        let rare = owner.ensure_rare(cx);
        if let Some(l) = rare.labels.get(cx) {
            return l;
        }
        let l = Gc::new(
            cx,
            NodeList { wrapper: WrapperSlot::new(), root: Member::empty(), items: MemberVec::new(), stat: false, by_name: None, labels: true, cache_node: Member::empty(), cache_idx: GcCell::new(0), cache: GcCell::new((0, None)) },
        );
        l.root.set(cx, Some(owner));
        rare.labels.set(cx, Some(l));
        l
    }

    /// Корень обхода: у `labels` — корень дерева элемента, если он в документе или в теневом
    /// дереве, а пока элемент — цель `referenceTarget` хозяина, корень дерева хозяина (Blink
    /// `LabelsNodeList::RootNode`); иначе сам элемент; у прочих — `root`.
    fn search_root<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Gc<'s, Node> {
        if !self.labels {
            return root;
        }
        let mut top = crate::node::root_of(cx, root);
        if !top.is_document() && !top.is_shadow_root() {
            return root;
        }
        let mut host = crate::shadow::host_of(cx, top);
        while let Some(h) = host
            && targets(cx, h, root)
        {
            top = crate::shadow::tree_scope_root(cx, h);
            host = crate::shadow::host_of(cx, top);
        }
        top
    }

    /// Следующий элемент с `name` после `cur` (порядок документа).
    fn next_named<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, cur: Option<Gc<'s, Node>>, name: &str) -> Option<Gc<'s, Node>> {
        let mut n = cur.unwrap_or(root);
        loop {
            count_step();
            n = next_in_tree(cx, n, root)?;
            if is_named(cx, n, name) {
                return Some(n);
            }
        }
    }

    pub(crate) fn new_static<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, NodeList> {
        Gc::new(
            cx,
            NodeList { wrapper: WrapperSlot::new(), root: Member::empty(), items: MemberVec::new(), stat: true, by_name: None, labels: false, cache_node: Member::empty(), cache_idx: GcCell::new(0), cache: GcCell::new((0, None)) },
        )
    }

    pub(crate) fn push_static<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
        self.items.push(cx, n);
    }

    /// Следующий узел живого списка после `cur` (`None` — первый).
    fn step<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, cur: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
        if self.labels {
            let owner = self.root.get(cx)?;
            let mut n = cur.unwrap_or(root);
            loop {
                count_step();
                n = next_through_targets(cx, owner, n, root)?;
                if n.is_html_element("label") && crate::forms::label_target(cx, n).is_some_and(|c| Gc::ptr_eq(c, owner)) {
                    return Some(n);
                }
            }
        }
        match &self.by_name {
            Some(name) => self.next_named(cx, root, cur, name),
            None => {
                count_step();
                match cur {
                    Some(c) => c.next_sibling(cx),
                    None => root.first_child(cx),
                }
            }
        }
    }

    /// Список `childNodes`.
    fn is_children(&self) -> bool {
        self.by_name.is_none() && !self.labels
    }

    /// Вставка или отсоединение ребёнка: место забывается, известная длина меняется на единицу
    /// (Blink `ChildNodeList::ChildrenChanged`).
    pub(crate) fn children_changed(&self, cx: &mut Scope<'_, '_>, inserted: bool) {
        self.cache_node.set(cx, None);
        self.cache.with(cx, |c| c.1 = c.1.map(|n| if inserted { n + 1 } else { n - 1 }));
    }

    /// Сбрасывает кэш, если менялось то, от чего зависит список. Кэш `childNodes` правит
    /// [`Self::children_changed`]; `labels` смотрят атрибуты и `referenceTarget` — им версия
    /// всего дерева.
    fn validate<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) {
        if self.is_children() {
            return;
        }
        let v = if self.labels {
            crate::node::tree_version()
        } else {
            crate::node::list_version(cx, root, ListDep::Name)
        };
        if self.cache.get(cx).0 != v {
            self.cache.set(cx, (v, None));
            self.cache_node.set(cx, None);
        }
    }

    /// Длина живого списка (кэш до смены дерева).
    fn live_len<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> u32 {
        self.validate(cx, root);
        if let (_, Some(n)) = self.cache.get(cx) {
            return n;
        }
        let mut n = 0usize;
        let mut cur = self.step(cx, root, None);
        while let Some(c) = cur {
            n += 1;
            cur = self.step(cx, root, Some(c));
        }
        let n = len32(n);
        self.cache.with(cx, |c| c.1 = Some(n));
        n
    }

    /// Предыдущий узел списка перед `cur` (`None` — с конца); не для `labels`.
    fn step_back<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, cur: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
        let mut n = cur;
        loop {
            count_step();
            let Some(name) = &self.by_name else {
                return match n {
                    Some(c) => c.prev_sibling(cx),
                    None => root.last_child(cx),
                };
            };
            let x = prev_in_tree(cx, root, n)?;
            if is_named(cx, x, name) {
                return Some(x);
            }
            n = Some(x);
        }
    }

    /// Узел `index` живого списка — от начала, последнего места или конца, что ближе (как
    /// [`HtmlCollection::nth`]).
    fn nth<'s>(&self, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, index: u32) -> Option<Gc<'s, Node>> {
        self.validate(cx, root);
        let len = self.cache.get(cx).1;
        if len.is_some_and(|n| index >= n) {
            return None;
        }
        // Путь `labels` идёт через цели `referenceTarget`: назад не ходим.
        let back = !self.labels;
        let near = self
            .cache_node
            .get(cx)
            .map(|n| (n, self.cache_idx.get(cx)))
            .filter(|&(_, at)| at <= index || (back && at - index <= index));
        let ahead = index - near.map_or(0, |(_, at)| at.min(index));
        let (mut cur, mut at) = match (near, len) {
            (_, Some(n)) if back && n - index < ahead => (self.step_back(cx, root, None)?, n - 1),
            (Some(c), _) => c,
            (None, _) => (self.step(cx, root, None)?, 0),
        };
        while at > index {
            cur = self.step_back(cx, root, Some(cur))?;
            at -= 1;
        }
        while at < index {
            cur = self.step(cx, root, Some(cur))?;
            at += 1;
        }
        self.cache_node.set(cx, Some(cur));
        self.cache_idx.set(cx, index);
        Some(cur)
    }
}

/// Элемент HTML с атрибутом `name`, равным `name`.
fn is_named<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, name: &str) -> bool {
    n.is_html_element_any_ns() && n.with_attribute(cx, "name", |v| v == Some(name))
}

impl NodeListMethods<Dom> for NodeList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if this.stat {
            return len32(this.items.len(cx));
        }
        let Some(root) = this.root.get(cx) else { return 0 };
        let root = this.search_root(cx, root);
        this.live_len(cx, root)
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        if this.stat {
            return this.items.get(cx, index as usize);
        }
        let root = this.root.get(cx)?;
        let root = this.search_root(cx, root);
        this.nth(cx, root, index)
    }
}

// --- HTMLCollection ---

/// Вид живой `HTMLCollection`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum CollKind {
    Children,
    TagName(String),
    /// `None` — пространство `null`, `"*"` — любое.
    TagNameNs { ns: Option<String>, local: String },
    ClassName(Vec<String>),
    /// `document.forms`, `images`, `links`, `anchors`, `embeds`/`plugins`, `scripts`.
    Doc(DocKind),
    /// `form.elements` (корень — форма, обход — всё дерево формы).
    FormControls,
    /// `fieldset.elements` (корень — `fieldset`, обход — его потомки).
    FieldsetControls,
    /// `select.options` (корень — `select`).
    Options,
    /// `select.selectedOptions` (корень — `select`; Blink `kSelectedOptions`).
    SelectedOptions,
    /// HTML «named access on the Window object» (Blink `WindowNameCollection`): элементы с
    /// этим `id` и `img`, `form`, `embed`, `object` с этим `name`.
    WindowNamed(String),
    /// `rows`, `tBodies`, `cells` таблицы ([`crate::table`]).
    Table(crate::table::TablePart),
}

/// Вид коллекции документа (HTML «document.forms» и др.).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum DocKind {
    Forms,
    Images,
    Links,
    Anchors,
    Embeds,
    Scripts,
}

/// Слабая ячейка `getElementsByName`-списка в кэше документа.
#[derive(Trace)]
pub struct ListSlot {
    l: WeakMember<NodeList>,
}

/// Индекс кэша списков по имени (как `CollIndex`).
pub(crate) struct ListIndex {
    map: std::collections::HashMap<String, usize>,
    free: Vec<usize>,
    limit: usize,
}

impl Default for ListIndex {
    fn default() -> Self {
        ListIndex { map: Default::default(), free: Vec::new(), limit: 64 }
    }
}

impl NodeList {
    /// Список `getElementsByName(name)` документа `doc`: один объект на имя, пока жив.
    pub(crate) fn by_name<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: String) -> Gc<'s, NodeList> {
        let rare = doc.ensure_rare(cx);
        let known = rare.list_index.with(cx, |ix| ix.map.get(&name).copied());
        if let Some(i) = known
            && let Some(slot) = rare.lists.get(cx, i)
                && let Some(l) = slot.l.get(cx) {
                    return l;
                }
        let l = NodeList::new_by_name(cx, doc, name.clone());
        let index = match known {
            Some(i) => i,
            None => {
                if rare.list_index.with(cx, |ix| ix.map.len() >= ix.limit) {
                    let entries: Vec<(String, usize)> =
                        rare.list_index.with(cx, |ix| ix.map.iter().map(|(k, v)| (k.clone(), *v)).collect());
                    let mut dead = Vec::new();
                    for (k, i) in entries {
                        if !rare.lists.get(cx, i).is_some_and(|s| s.l.get(cx).is_some()) {
                            dead.push((k, i));
                        }
                    }
                    rare.list_index.with(cx, |ix| {
                        for (k, i) in dead {
                            ix.map.remove(&k);
                            ix.free.push(i);
                        }
                        ix.limit = (ix.map.len() * 2).max(64);
                    });
                }
                let free = rare.list_index.with(cx, |ix| ix.free.pop());
                let i = match free {
                    Some(i) => i,
                    None => {
                        let slot = Gc::new(cx, ListSlot { l: WeakMember::empty() });
                        rare.lists.push(cx, slot);
                        rare.lists.len(cx) - 1
                    }
                };
                rare.list_index.with(cx, |ix| ix.map.insert(name, i));
                i
            }
        };
        if let Some(slot) = rare.lists.get(cx, index) {
            slot.l.set(cx, Some(l));
        }
        l
    }
}

/// Слабая ячейка коллекции в кэше корня.
#[derive(Trace)]
pub struct CollSlot {
    c: WeakMember<HtmlCollection>,
    /// `form.elements` живёт вместе с формой (Blink `NodeListsNodeData` держит списки сильными
    /// ссылками): в ней поля вне формы и карта прошлых имён ([`HtmlCollection::past`]).
    keep: Member<HtmlCollection>,
}

/// Индекс кэша: вид → номер ячейки; `free` — номера мёртвых ячеек для повторного
/// использования; `limit` — размер, с которого нужна чистка.
pub(crate) struct CollIndex {
    map: std::collections::HashMap<CollKind, usize>,
    free: Vec<usize>,
    limit: usize,
}

impl Default for CollIndex {
    fn default() -> Self {
        CollIndex { map: Default::default(), free: Vec::new(), limit: 64 }
    }
}

/// Живая `HTMLCollection`.
#[derive(Trace)]
pub struct HtmlCollection {
    wrapper: WrapperSlot,
    root: Member<Node>,
    #[no_trace]
    kind: CollKind,
    /// Кэш последнего обращения (как Chrome): элемент, его номер, версия ([`HtmlCollection::version`])
    /// и длина.
    cache_node: Member<Node>,
    cache_idx: GcCell<u32>,
    #[no_trace]
    cache: GcCell<(u64, Option<u32>)>,
    /// У `form.elements`: нынешние поля формы и при каких `form_names::{VERSION, UNSEEN}` собраны.
    listed: Member<FormNames>,
    #[no_trace]
    listed_at: GcCell<(u64, u64)>,
    /// У `form.elements`: поля, какими их видят элементы ([`View::Items`]) и имена ([`View::Names`])
    /// коллекции, и `form_names::{VERSION, RESETS}` их последнего чтения.
    items: Member<FormNames>,
    #[no_trace]
    items_read: GcCell<(u64, u64)>,
    named: Member<FormNames>,
    #[no_trace]
    named_read: GcCell<(u64, u64)>,
    /// У `form.elements`: Blink `past_names_map_` формы.
    past: MemberVec<PastName>,
    #[no_trace]
    past_index: form_names::NameIndex,
    /// У `form.elements`: выданные `RadioNodeList` (один объект на имя, пока жив).
    radios: MemberVec<RadioSlot>,
    #[no_trace]
    radio_index: form_names::NameIndex,
}

impl Wrappable for HtmlCollection {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        match self.kind {
            CollKind::FormControls => "HTMLFormControlsCollection",
            CollKind::Options => "HTMLOptionsCollection",
            _ => "HTMLCollection",
        }
    }
}

impl HtmlCollection {
    /// Коллекция корня `root` вида `kind` (один объект на пару, пока он жив).
    pub(crate) fn get<'s>(
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        kind: CollKind,
    ) -> Gc<'s, HtmlCollection> {
        if let Some(c) = Self::known(cx, root, &kind) {
            return c;
        }
        let rare = root.ensure_rare(cx);
        let known = rare.coll_index.with(cx, |ix| ix.map.get(&kind).copied());
        let c = Gc::new(
            cx,
            HtmlCollection {
                wrapper: WrapperSlot::new(),
                root: Member::empty(),
                kind: kind.clone(),
                cache_node: Member::empty(),
                cache_idx: GcCell::new(0),
                cache: GcCell::new((0, None)),
                named: Member::empty(),
                named_read: GcCell::new((0, 0)),
                listed: Member::empty(),
                listed_at: GcCell::new((0, 0)),
                items: Member::empty(),
                items_read: GcCell::new((0, 0)),
                past: MemberVec::new(),
                past_index: GcCell::new(None),
                radios: MemberVec::new(),
                radio_index: GcCell::new(None),
            },
        );
        c.root.set(cx, Some(root));
        let index = match known {
            Some(i) => i,
            None => {
                // Чистка мёртвых ячеек, когда записей вдвое больше, чем после прошлой.
                let sweep = rare.coll_index.with(cx, |ix| ix.map.len() >= ix.limit);
                if sweep {
                    let entries: Vec<(CollKind, usize)> =
                        rare.coll_index.with(cx, |ix| ix.map.iter().map(|(k, v)| (k.clone(), *v)).collect());
                    let mut dead = Vec::new();
                    for (k, i) in entries {
                        let alive = rare.collections.get(cx, i).is_some_and(|s| s.c.get(cx).is_some());
                        if !alive {
                            dead.push((k, i));
                        }
                    }
                    rare.coll_index.with(cx, |ix| {
                        for (k, i) in dead {
                            ix.map.remove(&k);
                            ix.free.push(i);
                        }
                        ix.limit = (ix.map.len() * 2).max(64);
                    });
                }
                let free = rare.coll_index.with(cx, |ix| ix.free.pop());
                let i = match free {
                    Some(i) => i,
                    None => {
                        let slot = Gc::new(cx, CollSlot { c: WeakMember::empty(), keep: Member::empty() });
                        rare.collections.push(cx, slot);
                        rare.collections.len(cx) - 1
                    }
                };
                rare.coll_index.with(cx, |ix| ix.map.insert(kind, i));
                i
            }
        };
        if let Some(slot) = rare.collections.get(cx, index) {
            slot.c.set(cx, Some(c));
            if c.kind == CollKind::FormControls {
                slot.keep.set(cx, Some(c));
            }
        }
        c
    }

    /// Живая коллекция корня `root` вида `kind`, если её уже выдавали.
    fn known<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, kind: &CollKind) -> Option<Gc<'s, HtmlCollection>> {
        let rare = root.rare(cx)?;
        let i = rare.coll_index.with(cx, |ix| ix.map.get(kind).copied())?;
        rare.collections.get(cx, i)?.c.get(cx)
    }

    fn matches<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        let NodeKind::Element { name, .. } = &n.kind else { return false };
        match &self.kind {
            CollKind::Children => true,
            // Blink `ElementMatches(kFormControls)`: и `input type=image`.
            CollKind::FieldsetControls => crate::forms::listed_any(cx, n),
            CollKind::FormControls => {
                let Some(form) = self.root.get(cx) else { return false };
                crate::forms::is_form_control_of(cx, form, n)
            }
            CollKind::Options => {
                let Some(sel) = self.root.get(cx) else { return false };
                &*name.local == "option"
                    && name.ns == ns!(html)
                    && crate::forms::option_select(cx, n).is_some_and(|s| Gc::ptr_eq(s, sel))
            }
            CollKind::SelectedOptions => {
                let Some(sel) = self.root.get(cx) else { return false };
                &*name.local == "option"
                    && name.ns == ns!(html)
                    && crate::forms::option_selected(cx, n)
                    && crate::forms::option_select(cx, n).is_some_and(|s| Gc::ptr_eq(s, sel))
            }
            CollKind::Doc(k) => {
                name.ns == ns!(html)
                    && match k {
                        DocKind::Forms => &*name.local == "form",
                        DocKind::Images => &*name.local == "img",
                        DocKind::Embeds => &*name.local == "embed",
                        DocKind::Scripts => &*name.local == "script",
                        DocKind::Links => {
                            matches!(&*name.local, "a" | "area") && n.attribute(cx, "href").is_some()
                        }
                        DocKind::Anchors => &*name.local == "a" && n.attribute(cx, "name").is_some(),
                    }
            }
            CollKind::WindowNamed(v) => window_named_matches(cx, n, v),
            // Отбор уже сделан в `step`.
            CollKind::Table(_) => true,
            CollKind::TagName(q) => q == "*" || qname_matches(name, q, name.ns == ns!(html)),
            CollKind::TagNameNs { ns, local } => {
                let ns_ok = match ns.as_deref() {
                    Some("*") => true,
                    None | Some("") => name.ns == ns!(),
                    Some(u) => &*name.ns == u,
                };
                ns_ok && (local == "*" || &*name.local == local.as_str())
            }
            // Все токены есть среди токенов `class` (без разбора в список на каждый элемент).
            CollKind::ClassName(tokens) => {
                !tokens.is_empty()
                    && n.with_attrs(cx, |a| tokens.iter().all(|t| a.has_class(t, CaseSensitivity::CaseSensitive)))
            }
        }
    }

    /// Следующий элемент коллекции после `cur` (`None` — с начала).
    fn step<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        cur: Option<Gc<'s, Node>>,
    ) -> Option<Gc<'s, Node>> {
        let mut n = cur;
        loop {
            count_step();
            n = match (&self.kind, n) {
                (CollKind::Children, None) => root.first_child(cx),
                (CollKind::Children, Some(c)) => c.next_sibling(cx),
                (CollKind::FormControls, c) => crate::forms::next_listed_node(cx, root, c),
                (CollKind::Table(p), c) => crate::table::next(cx, root, *p, c),
                (_, None) => next_in_tree(cx, root, root),
                (_, Some(c)) => next_in_tree(cx, c, root),
            };
            let x = n?;
            if self.matches(cx, x) {
                return Some(x);
            }
        }
    }

    /// Предыдущий элемент коллекции перед `cur` (`None` — с конца); только при
    /// [`Self::can_step_back`].
    fn step_back<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        cur: Option<Gc<'s, Node>>,
    ) -> Option<Gc<'s, Node>> {
        let mut n = cur;
        loop {
            count_step();
            n = match (&self.kind, n) {
                (CollKind::Children, None) => root.last_child(cx),
                (CollKind::Children, Some(c)) => c.prev_sibling(cx),
                (_, c) => prev_in_tree(cx, root, c),
            };
            let x = n?;
            if self.matches(cx, x) {
                return Some(x);
            }
        }
    }

    /// Blink `HTMLCollection::CanTraverseBackward`: у списков со своим порядком обхода хода
    /// назад нет.
    fn can_step_back(&self) -> bool {
        !matches!(self.kind, CollKind::FormControls | CollKind::Table(_))
    }

    /// Версия того, от чего зависит состав коллекции (Blink
    /// `InvalidationTypeExcludingIdAndNameAttributes`). Поля форм и имена окна смотрят другие
    /// атрибуты и состояние — им версия всего дерева.
    fn version(&self, cx: &mut Scope<'_, '_>) -> u64 {
        let dep = match self.kind {
            CollKind::Children
            | CollKind::TagName(_)
            | CollKind::TagNameNs { .. }
            | CollKind::Options
            | CollKind::Table(_)
            | CollKind::Doc(DocKind::Forms | DocKind::Images | DocKind::Embeds | DocKind::Scripts) => ListDep::Elements,
            CollKind::ClassName(_) => ListDep::Class,
            CollKind::Doc(DocKind::Anchors) => ListDep::Name,
            CollKind::Doc(DocKind::Links) => ListDep::Href,
            CollKind::FormControls | CollKind::FieldsetControls | CollKind::SelectedOptions | CollKind::WindowNamed(_) => {
                return crate::node::tree_version();
            }
        };
        let Some(root) = self.root.get(cx) else { return 0 };
        crate::node::list_version(cx, root, dep)
    }

    /// Сбрасывает кэш, если версия сменилась. У `selectedOptions` кэша нет: выбранность
    /// меняется без правки дерева (Blink сбрасывает его в `InvalidateSelectedItems`).
    fn validate<'s>(&self, cx: &mut Scope<'s, '_>) {
        let v = self.version(cx);
        if self.cache.get(cx).0 != v || self.kind == CollKind::SelectedOptions {
            self.cache.set(cx, (v, None));
            self.cache_node.set(cx, None);
        }
    }

    fn nth<'s>(&self, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        let root = self.root.get(cx)?;
        if self.kind == CollKind::FormControls {
            let names = self.form_names(cx, root, View::Items);
            return names.at(cx, false, index);
        }
        self.validate(cx);
        let (v, len) = self.cache.get(cx);
        if len.is_some_and(|n| index >= n) {
            return None;
        }
        // Идём от начала, последнего обращения или конца — что ближе (Blink `CollectionIndexCache`).
        let back = self.can_step_back();
        let near = self
            .cache_node
            .get(cx)
            .map(|n| (n, self.cache_idx.get(cx)))
            .filter(|&(_, at)| at <= index || (back && at - index <= index));
        let ahead = index - near.map_or(0, |(_, at)| at.min(index));
        let (mut cur, mut at) = match (near, len) {
            (_, Some(n)) if back && n - index < ahead => (self.step_back(cx, root, None)?, n - 1),
            (Some(c), _) => c,
            (None, _) => (self.step(cx, root, None)?, 0),
        };
        while at > index {
            cur = self.step_back(cx, root, Some(cur))?;
            at -= 1;
        }
        while at < index {
            at += 1;
            let Some(n) = self.step(cx, root, Some(cur)) else {
                self.cache.set(cx, (v, Some(at)));
                return None;
            };
            cur = n;
        }
        self.cache_node.set(cx, Some(cur));
        self.cache_idx.set(cx, index);
        Some(cur)
    }
}

impl untra_bindings::HTMLFormControlsCollectionMethods<Dom> for HtmlCollection {
    /// HTML: один подходящий элемент — он сам, несколько — `RadioNodeList`, ни одного — `null`.
    fn named_item<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
    ) -> Option<untra_bindings::ElementOrRadioNodeList<'s, Dom>> {
        use untra_bindings::ElementOrRadioNodeList as R;
        if name.is_empty() {
            return None;
        }
        let root = this.root.get(cx)?;
        let names = this.form_names(cx, root, View::Names);
        // Blink `namedGetter`: `img` формы видны только через `form.имя`; у нескольких `img` без
        // полей — список полей, то есть пустой.
        let hits = names.map.get(&name)?;
        match hits.controls.as_slice() {
            [] if hits.images.len() < 2 => None,
            [i] => names.at(cx, false, *i).map(R::Element),
            _ => Some(R::RadioNodeList(RadioNodeList::get(cx, this, &name, false))),
        }
    }

    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        this.nth(cx, index)
    }

    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        <Self as HTMLCollectionMethods<Dom>>::supported_names(this, cx)
    }
}

/// Элемент — именованный объект окна с именем `v` ([`CollKind::WindowNamed`]; Blink
/// `WindowNameCollection::ElementMatches`): любой элемент по `id`, `img`, `form`, `embed`,
/// `object` — ещё по `name`.
pub(crate) fn window_named_matches<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, v: &str) -> bool {
    let NodeKind::Element { name, .. } = &n.kind else { return false };
    (name.ns == ns!(html)
        && matches!(&*name.local, "img" | "form" | "embed" | "object")
        && n.with_attribute(cx, "name", |x| x == Some(v)))
        || n.with_attribute(cx, "id", |x| x == Some(v))
}

/// Индексный сеттер `HTMLOptionsCollection` и `HTMLSelectElement` (HTML «set the value of
/// a new indexed property»): `null` удаляет, дальше длины — добивает пустыми `option`.
pub(crate) fn options_set<'s>(
    cx: &mut Scope<'s, '_>,
    sel: Gc<'s, Node>,
    index: u32,
    value: Option<Gc<'s, Node>>,
) -> Fallible<()> {
    let len = crate::forms::option_count(cx, sel) as u32;
    let Some(value) = value else {
        if let Some(o) = crate::forms::option_at(cx, sel, index as usize) {
            crate::tree::remove_node(cx, o, false);
        }
        return Ok(());
    };
    if index >= len {
        if index >= crate::forms::MAX_OPTIONS {
            return Ok(());
        }
        if index > len {
            <Node as untra_bindings::HTMLSelectElementMethods<Dom>>::set_length(sel, cx, index)?;
        }
        return crate::tree::pre_insert(cx, value, sel, None);
    }
    let Some(old) = crate::forms::option_at(cx, sel, index as usize) else { return Ok(()) };
    if Gc::ptr_eq(old, value) {
        return Ok(());
    }
    let parent = old.parent(cx).unwrap_or(sel);
    crate::tree::pre_insert(cx, value, parent, Some(old))?;
    crate::tree::remove_node(cx, old, false);
    Ok(())
}

impl untra_bindings::HTMLOptionsCollectionMethods<Dom> for HtmlCollection {
    /// Blink `HTMLOptionsCollection::add` — `select.add`.
    fn add<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        element: untra_bindings::HTMLOptGroupElementOrHTMLOptionElement<'s, Dom>,
        before: Option<untra_bindings::HTMLElementOrLong<'s, Dom>>,
    ) -> Fallible<()> {
        match this.root.get(cx) {
            Some(sel) => <Node as untra_bindings::HTMLSelectElementMethods<Dom>>::add(sel, cx, element, before),
            None => Ok(()),
        }
    }

    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        <Self as HTMLCollectionMethods<Dom>>::length(this, cx)
    }

    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        this.nth(cx, index)
    }

    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, Node>> {
        <Self as HTMLCollectionMethods<Dom>>::named_item(this, cx, name)
    }

    fn indexed_set<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        index: u32,
        value: Option<Gc<'s, Node>>,
    ) -> Fallible<()> {
        match this.root.get(cx) {
            Some(sel) => options_set(cx, sel, index, value),
            None => Ok(()),
        }
    }

    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        <Self as HTMLCollectionMethods<Dom>>::supported_names(this, cx)
    }

    fn set_length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) -> Fallible<()> {
        match this.root.get(cx) {
            Some(sel) => <Node as untra_bindings::HTMLSelectElementMethods<Dom>>::set_length(sel, cx, value),
            None => Ok(()),
        }
    }

    fn remove<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) {
        if let Some(sel) = this.root.get(cx) {
            <Node as untra_bindings::HTMLSelectElementMethods<Dom>>::remove_2(sel, cx, index);
        }
    }

    fn selected_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.root.get(cx).map_or(-1, |sel| crate::forms::selected_index(cx, sel))
    }

    fn set_selected_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: i32) {
        if let Some(sel) = this.root.get(cx) {
            <Node as untra_bindings::HTMLSelectElementMethods<Dom>>::set_selected_index(sel, cx, value);
        }
    }
}

impl HTMLCollectionMethods<Dom> for HtmlCollection {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let Some(root) = this.root.get(cx) else { return 0 };
        if this.kind == CollKind::FormControls {
            return this.form_names(cx, root, View::Items).controls;
        }
        this.validate(cx);
        if let Some(n) = this.cache.get(cx).1 {
            return n;
        }
        let mut n = 0usize;
        let mut cur = this.step(cx, root, None);
        while let Some(c) = cur {
            n += 1;
            cur = this.step(cx, root, Some(c));
        }
        let n = len32(n);
        let v = this.cache.get(cx).0;
        this.cache.set(cx, (v, Some(n)));
        n
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        this.nth(cx, index)
    }

    fn named_item<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
    ) -> Option<Gc<'s, Node>> {
        if name.is_empty() {
            return None;
        }
        let root = this.root.get(cx)?;
        let mut cur = this.step(cx, root, None);
        while let Some(c) = cur {
            if c.attribute(cx, "id").as_deref() == Some(&name)
                || (c.qual_name().is_some_and(|q| q.ns == ns!(html))
                    && c.attribute(cx, "name").as_deref() == Some(&name))
            {
                return Some(c);
            }
            cur = this.step(cx, root, Some(c));
        }
        None
    }

    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let Some(root) = this.root.get(cx) else { return out };
        let mut cur = this.step(cx, root, None);
        while let Some(c) = cur {
            if let Some(id) = c.attribute(cx, "id").filter(|s| !s.is_empty())
                && !out.contains(&id) {
                    out.push(id);
                }
            if c.qual_name().is_some_and(|q| q.ns == ns!(html))
                && let Some(nm) = c.attribute(cx, "name").filter(|s| !s.is_empty())
                    && !out.contains(&nm) {
                        out.push(nm);
                    }
            cur = this.step(cx, root, Some(c));
        }
        out
    }
}

// --- NamedNodeMap ---

/// `NamedNodeMap` атрибутов элемента (`attributes`).
#[derive(Trace)]
pub struct NamedNodeMap {
    wrapper: WrapperSlot,
    element: Member<Node>,
}
wrappable!(NamedNodeMap, "NamedNodeMap");

impl NamedNodeMap {
    pub(crate) fn get<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, NamedNodeMap> {
        let rare = el.ensure_rare(cx);
        if let Some(m) = rare.named_attrs.get(cx) {
            return m;
        }
        let m = Gc::new(cx, NamedNodeMap { wrapper: WrapperSlot::new(), element: Member::empty() });
        m.element.set(cx, Some(el));
        rare.named_attrs.set(cx, Some(m));
        m
    }

    fn el<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.element.get(cx).expect("у NamedNodeMap есть элемент")
    }
}

impl NamedNodeMapMethods<Dom> for NamedNodeMap {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let el = this.el(cx);
        len32(el.with_attrs(cx, |a| a.len()))
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        let el = this.el(cx);
        let name = el.with_attrs(cx, |a| a.get(index as usize).map(|x| x.name.clone()))?;
        Some(element::attr_node_for(cx, el, &name))
    }

    fn get_named_item<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
    ) -> Option<Gc<'s, Node>> {
        let el = this.el(cx);
        let i = element::find_attr(cx, el, &name)?;
        let n = el.with_attrs(cx, |a| a[i].name.clone());
        Some(element::attr_node_for(cx, el, &n))
    }

    fn get_named_item_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) -> Option<Gc<'s, Node>> {
        let el = this.el(cx);
        let i = element::find_by_ns(cx, el, namespace_uri.as_deref(), &local_name)?;
        let n = el.with_attrs(cx, |a| a[i].name.clone());
        Some(element::attr_node_for(cx, el, &n))
    }

    fn set_named_item<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        attr: Gc<'s, Node>,
    ) -> Fallible<Option<Gc<'s, Node>>> {
        let el = this.el(cx);
        element::set_attribute_node(cx, el, attr)
    }

    fn set_named_item_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        attr: Gc<'s, Node>,
    ) -> Fallible<Option<Gc<'s, Node>>> {
        let el = this.el(cx);
        element::set_attribute_node(cx, el, attr)
    }

    fn remove_named_item<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
    ) -> Fallible<Gc<'s, Node>> {
        let el = this.el(cx);
        match element::find_attr(cx, el, &name) {
            Some(i) => Ok(element::remove_attr_at(cx, el, i)),
            None => Err(dom_err(
                "NotFoundError",
                format!("No item with name '{name}' was found."),
            )),
        }
    }

    fn remove_named_item_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) -> Fallible<Gc<'s, Node>> {
        let el = this.el(cx);
        match element::find_by_ns(cx, el, namespace_uri.as_deref(), &local_name) {
            Some(i) => Ok(element::remove_attr_at(cx, el, i)),
            None => Err(dom_err(
                "NotFoundError",
                format!(
                    "No item with name '{}::{local_name}' was found.",
                    namespace_uri.unwrap_or_default()
                ),
            )),
        }
    }

    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let el = this.el(cx);
        let mut out: Vec<String> = Vec::new();
        let html = crate::element::ignores_attr_case(cx, el);
        for n in el.with_attrs(cx, |a| a.iter().map(|x| qname(&x.name)).collect::<Vec<_>>()) {
            if html && n.bytes().any(|b| b.is_ascii_uppercase()) {
                continue;
            }
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }
}

// --- DOMTokenList ---

/// `DOMTokenList` атрибута элемента: `class`, `rel`, `sandbox`, `sizes`, `blocking`,
/// `controlslist`, `part`, `for`.
#[derive(Trace)]
pub struct DomTokenList {
    wrapper: WrapperSlot,
    element: Member<Node>,
    /// Имя связанного атрибута.
    #[no_trace]
    attr: &'static str,
}
wrappable!(DomTokenList, "DOMTokenList");

impl DomTokenList {
    pub(crate) fn get<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        let rare = el.ensure_rare(cx);
        if let Some(m) = rare.class_list.get(cx) {
            return m;
        }
        let m = Gc::new(cx, DomTokenList { wrapper: WrapperSlot::new(), element: Member::empty(), attr: "class" });
        m.element.set(cx, Some(el));
        rare.class_list.set(cx, Some(m));
        m
    }

    /// `relList` элемента (`[SameObject]`).
    pub(crate) fn rel<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "rel")
    }

    /// `iframe.sandbox` (`[SameObject]`; Blink `HTMLIFrameElementSandbox`).
    pub(crate) fn sandbox<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "sandbox")
    }

    /// `output.htmlFor` (`[SameObject]`; Blink `DOMTokenList(*this, kForAttr)`).
    pub(crate) fn html_for<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "for")
    }

    /// `link.sizes` (Blink `HTMLLinkElement::sizes_`).
    pub(crate) fn sizes<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "sizes")
    }

    /// `blocking` (`link`, `script`, `style`; Blink `BlockingAttribute`).
    pub(crate) fn blocking<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "blocking")
    }

    /// `controlsList` медиаэлемента (Blink `HTMLMediaElementControlsList`).
    pub(crate) fn controls_list<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "controlslist")
    }

    /// `Element.part` (Blink `Element::part`, `DOMTokenList(*this, kPartAttr)`).
    pub(crate) fn part<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomTokenList> {
        Self::second(cx, el, "part")
    }

    /// Прочие списки элемента — в ячейке `token_lists` (у `link` их три: `rel`, `sizes`,
    /// `blocking`); список одного атрибута создаётся один раз, тождество сохраняется.
    fn second<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, attr: &'static str) -> Gc<'s, DomTokenList> {
        let rare = el.ensure_rare(cx);
        let mut i = 0;
        while let Some(m) = rare.token_lists.get(cx, i) {
            if m.attr == attr {
                return m;
            }
            i += 1;
        }
        let m = Gc::new(cx, DomTokenList { wrapper: WrapperSlot::new(), element: Member::empty(), attr });
        m.element.set(cx, Some(el));
        rare.token_lists.push(cx, m);
        m
    }

    fn el<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.element.get(cx).expect("у DOMTokenList есть элемент")
    }

    /// Имя связанного атрибута.
    fn attr(&self) -> &'static str {
        self.attr
    }

    fn tokens<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let el = self.el(cx);
        class_tokens(&el.attribute(cx, self.attr()).unwrap_or_default())
    }

    /// DOM «update steps».
    fn update<'s>(&self, cx: &mut Scope<'s, '_>, tokens: &[String]) {
        let el = self.el(cx);
        element::set_attr_value(cx, el, plain_name(self.attr()), tokens.join(" "));
    }
}

/// Blink `HTMLIFrameElementSandbox::IsTokenSupported` (`kSupportedSandboxTokens`).
const SANDBOX_SUPPORTED: [&str; 14] = [
    "allow-downloads",
    "allow-forms",
    "allow-modals",
    "allow-orientation-lock",
    "allow-pointer-lock",
    "allow-popups",
    "allow-popups-to-escape-sandbox",
    "allow-presentation",
    "allow-same-origin",
    "allow-same-site-none-cookies",
    "allow-scripts",
    "allow-storage-access-by-user-activation",
    "allow-top-navigation",
    "allow-top-navigation-by-user-activation",
];

/// Поддержанные токены `rel` элемента (Blink `RelList::ValidateTokenValue`, токен в нижнем
/// регистре): у `link` (`link` истинно) — свои, у `a`, `area`, `form` — общие. Набор Chrome 157
/// без runtime-флагов: `allowed-alt-sxg` и `compression-dictionary` поддержаны всегда.
fn rel_supported(link: bool, token: &str) -> bool {
    if link {
        matches!(
            token,
            "preload"
                | "preconnect"
                | "dns-prefetch"
                | "stylesheet"
                | "icon"
                | "alternate"
                | "prefetch"
                | "prerender"
                | "next"
                | "manifest"
                | "apple-touch-icon"
                | "apple-touch-icon-precomposed"
                | "canonical"
                | "modulepreload"
                | "allowed-alt-sxg"
                | "compression-dictionary"
        )
    } else {
        matches!(token, "noreferrer" | "noopener" | "opener")
    }
}

fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

fn validate(token: &str) -> Fallible<()> {
    if token.is_empty() {
        return Err(dom_err("SyntaxError", "The token provided must not be empty."));
    }
    if token.contains(is_space) {
        return Err(dom_err(
            "InvalidCharacterError",
            format!(
                "The token provided ('{token}') contains HTML space characters, which are not valid in tokens."
            ),
        ));
    }
    Ok(())
}

impl DOMTokenListMethods<Dom> for DomTokenList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        len32(this.tokens(cx).len())
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.tokens(cx).into_iter().nth(index as usize)
    }

    fn contains<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, token: String) -> bool {
        this.tokens(cx).contains(&token)
    }

    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, tokens: Vec<String>) -> Fallible<()> {
        for t in &tokens {
            validate(t)?;
        }
        let mut set = this.tokens(cx);
        for t in tokens {
            if !set.contains(&t) {
                set.push(t);
            }
        }
        this.update(cx, &set);
        Ok(())
    }

    fn remove<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, tokens: Vec<String>) -> Fallible<()> {
        for t in &tokens {
            validate(t)?;
        }
        let el = this.el(cx);
        if el.attribute(cx, this.attr()).is_none() {
            return Ok(());
        }
        let mut set = this.tokens(cx);
        set.retain(|x| !tokens.contains(x));
        this.update(cx, &set);
        Ok(())
    }

    fn toggle<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        token: String,
        force: Option<bool>,
    ) -> Fallible<bool> {
        validate(&token)?;
        let mut set = this.tokens(cx);
        if set.contains(&token) {
            if force != Some(true) {
                set.retain(|x| *x != token);
                this.update(cx, &set);
                return Ok(false);
            }
            return Ok(true);
        }
        if force == Some(false) {
            return Ok(false);
        }
        set.push(token);
        this.update(cx, &set);
        Ok(true)
    }

    fn replace<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        token: String,
        new_token: String,
    ) -> Fallible<bool> {
        // DOM: сначала пустые (`SyntaxError`), затем пробелы (`InvalidCharacterError`).
        if token.is_empty() || new_token.is_empty() {
            return Err(dom_err("SyntaxError", "The token provided must not be empty."));
        }
        validate(&token)?;
        validate(&new_token)?;
        let mut set = this.tokens(cx);
        let Some(i) = set.iter().position(|x| *x == token) else {
            return Ok(false);
        };
        match set.iter().position(|x| *x == new_token) {
            Some(j) if j != i => {
                // Токен встаёт на место первого из двух, второй удаляется.
                set[i.min(j)] = new_token;
                set.remove(i.max(j));
            }
            Some(_) => {}
            None => set[i] = new_token,
        }
        this.update(cx, &set);
        Ok(true)
    }

    /// Blink `DOMTokenList::supports`: токен в нижнем регистре ASCII; у `classList` поддержанных
    /// токенов нет — `TypeError`.
    fn supports<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        token: String,
    ) -> Fallible<bool> {
        if this.attr == "sandbox" {
            return Ok(SANDBOX_SUPPORTED.contains(&token.to_ascii_lowercase().as_str()));
        }
        let token = token.to_ascii_lowercase();
        match this.attr {
            "rel" => {
                let el = this.el(cx);
                Ok(rel_supported(el.is_html_element("link"), &token))
            }
            // Blink `BlockingAttribute::ValidateTokenValue`: единственный токен `render`.
            "blocking" => Ok(token == "render"),
            // Blink `HTMLMediaElementControlsList::ValidateTokenValue`.
            "controlslist" => Ok(matches!(
                token.as_str(),
                "nodownload" | "nofullscreen" | "noplaybackrate" | "noremoteplayback"
            )),
            // Blink `DOMTokenList::ValidateTokenValue`: у остальных перечня нет.
            _ => Err(Error::Type("DOMTokenList has no supported tokens.".into())),
        }
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let el = this.el(cx);
        el.attribute(cx, this.attr()).unwrap_or_default()
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let el = this.el(cx);
        element::set_attr_value(cx, el, plain_name(this.attr()), value);
    }

}

// --- DOMImplementation ---

/// `document.implementation`.
#[derive(Trace)]
pub struct DomImplementation {
    wrapper: WrapperSlot,
    /// Документ, чей это объект (DOM «associated document»).
    doc: Member<Node>,
}
wrappable!(DomImplementation, "DOMImplementation");

impl DomImplementation {
    /// Blink `document_->GetExecutionContext()`: окно документа этого объекта (своё или создателя).
    fn creator<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        let doc = this.doc.get(cx)?;
        crate::node::execution_window(cx, doc)
    }

    pub(crate) fn get<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, DomImplementation> {
        let rare = doc.ensure_rare(cx);
        if let Some(m) = rare.implementation.get(cx) {
            return m;
        }
        let m = Gc::new(cx, DomImplementation { wrapper: WrapperSlot::new(), doc: Member::empty() });
        m.doc.set(cx, Some(doc));
        rare.implementation.set(cx, Some(m));
        m
    }
}

/// Новый узел `DocumentType` документа `doc` (`publicId`/`systemId` — в `data`).
pub(crate) fn new_doctype<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: String, public: &str, system: &str) -> Gc<'s, Node> {
    let n = Node::new_in(cx, Some(doc), NodeKind::Doctype { name });
    n.set_data(cx, format!("{public}\0{system}"));
    n
}

pub(crate) fn html_el<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, local: &str) -> Gc<'s, Node> {
    let n = Node::new_element(cx, html5ever::QualName::new(None, ns!(html), html5ever::LocalName::from(local)), Vec::new());
    n.set_owner(cx, Some(doc));
    n
}

impl DOMImplementationMethods<Dom> for DomImplementation {
    /// DOM: «hasFeature() — всегда true» (устаревший метод).
    fn has_feature<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        true
    }

    /// DOM «createDocumentType»: имя — «valid doctype name» (без пробельных ASCII, NULL и
    /// `>`), текст ошибки — Chrome 157.
    fn create_document_type<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        qualified_name: String,
        public_id: String,
        system_id: String,
    ) -> Fallible<Gc<'s, Node>> {
        if qualified_name.chars().any(|c| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ' | '\0' | '>')) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!("The provided doctype name ('{qualified_name}') contains an invalid character."),
            ));
        }
        let doc = this.doc.get(cx).expect("документ DOMImplementation");
        Ok(new_doctype(cx, doc, qualified_name, &public_id, &system_id))
    }

    /// DOM «createDocument»: XML-документ (тип — по пространству имён), `doctype`, затем
    /// корень (`createElementNS`; ошибки — его тексты).
    fn create_document<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        qualified_name: String,
        doctype: Option<Gc<'s, Node>>,
    ) -> Fallible<Gc<'s, Node>> {
        let ty = match namespace_uri.as_deref() {
            Some("http://www.w3.org/1999/xhtml") => crate::node::DocType::Xhtml,
            Some("http://www.w3.org/2000/svg") => crate::node::DocType::Svg,
            _ => crate::node::DocType::Xml,
        };
        let el = if qualified_name.is_empty() {
            None
        } else {
            match element::validate_extract(namespace_uri.as_deref(), &qualified_name, false) {
                Ok((ns, prefix, local)) => Some(Node::new_element(cx, html5ever::QualName::new(prefix, ns, local), Vec::new())),
                Err(e) => {
                    let (n, m) = e.message(&qualified_name, namespace_uri.as_deref());
                    return Err(dom_err(n, m));
                }
            }
        };
        let doc = Node::new(cx, NodeKind::Document { ty });
        let creator = Self::creator(this, cx);
        crate::node::set_creator_window(cx, doc, creator);
        if let Some(dt) = doctype {
            crate::tree::pre_insert(cx, dt, doc, None)?;
        }
        if let Some(el) = el {
            el.set_owner(cx, Some(doc));
            crate::tree::pre_insert(cx, el, doc, None)?;
        }
        Ok(doc)
    }

    /// DOM «createHTMLDocument»: `<!DOCTYPE html><html><head>[<title>]</head><body>`.
    fn create_html_document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, title: Option<String>) -> Gc<'s, Node> {
        let doc = Node::new(cx, NodeKind::Document { ty: crate::node::DocType::Html });
        let creator = Self::creator(this, cx);
        crate::node::set_creator_window(cx, doc, creator);
        // Blink `DOMImplementation::createHTMLDocument`: без декларативных теневых корней.
        crate::parser::set_dsd_allow(cx, doc, false);
        let dt = new_doctype(cx, doc, "html".into(), "", "");
        crate::node::insert(cx, doc, dt, None);
        let html = html_el(cx, doc, "html");
        crate::node::insert(cx, doc, html, None);
        let head = html_el(cx, doc, "head");
        crate::node::insert(cx, html, head, None);
        if let Some(t) = title {
            let te = html_el(cx, doc, "title");
            crate::node::insert(cx, head, te, None);
            let text = Node::new_text(cx, t);
            text.set_owner(cx, Some(doc));
            crate::node::insert(cx, te, text, None);
        }
        let body = html_el(cx, doc, "body");
        crate::node::insert(cx, html, body, None);
        doc
    }
}

/// Цель `referenceTarget` хозяина `host` (вглубь) — `el` (Blink
/// `GetShadowReferenceTarget(for) == &ownerNode()`).
/// Следующий узел обхода поддерева `root` после `n` (Blink `LabelsNodeList::Next`,
/// `HTMLFormElement::CollectListedElementsForReferenceTarget`): в теневое дерево хозяина, чья
/// цель `referenceTarget` — `owner`, и обратно из него.
pub(crate) fn next_through_targets<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if targets(cx, n, owner)
        && let Some(sr) = crate::shadow::root_at(cx, n)
        && let Some(first) = next_in_tree(cx, sr, sr)
    {
        return Some(first);
    }
    let tree = crate::node::root_of(cx, n);
    let stay = if Gc::ptr_eq(tree, crate::node::root_of(cx, root)) { root } else { tree };
    if let Some(next) = next_in_tree(cx, n, stay) {
        return Some(next);
    }
    let mut host = crate::shadow::host_of(cx, tree);
    while let Some(h) = host
        && targets(cx, h, owner)
    {
        let tree = crate::node::root_of(cx, h);
        let stay = if Gc::ptr_eq(tree, crate::node::root_of(cx, root)) { root } else { tree };
        if let Some(next) = next_in_tree(cx, h, stay) {
            return Some(next);
        }
        host = crate::shadow::host_of(cx, tree);
    }
    None
}

fn targets<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, el: Gc<'s, Node>) -> bool {
    crate::shadow::shadow_reference_target(cx, host).is_some_and(|t| Gc::ptr_eq(t, el))
}

#[cfg(test)]
mod tests {
    use super::rel_supported;

    /// Blink `RelList::ValidateTokenValue` Chrome 157 (`rel_list.cc`): наборы `link` и `a`/`area`/
    /// `form`, без флагов.
    #[test]
    fn rel_list_supported_tokens() {
        const LINK: [&str; 16] = [
            "preload", "preconnect", "dns-prefetch", "stylesheet", "icon", "alternate", "prefetch", "prerender", "next",
            "manifest", "apple-touch-icon", "apple-touch-icon-precomposed", "canonical", "modulepreload", "allowed-alt-sxg",
            "compression-dictionary",
        ];
        const ANCHOR: [&str; 3] = ["noreferrer", "noopener", "opener"];
        for t in LINK {
            assert!(rel_supported(true, t), "{t}");
            assert!(!rel_supported(false, t), "{t}");
        }
        for t in ANCHOR {
            assert!(rel_supported(false, t), "{t}");
            assert!(!rel_supported(true, t), "{t}");
        }
        for t in ["monetization", "expect", "pingback", "search", "author", "license", "nofollow", ""] {
            assert!(!rel_supported(true, t) && !rel_supported(false, t), "{t}");
        }
    }
}
