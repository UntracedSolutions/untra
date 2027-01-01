//! Разбор HTML (html5ever) в дерево кучи cppgc; блокирующий разбор и
//! `document.write` (ADR 034).
//!
//! Разборщик живёт между задачами цикла (ждёт загрузки скрипта), а область
//! `Scope` — нет, поэтому приёмник html5ever записывает операции над деревом, а
//! разборщик применяет их с областью после каждой порции токенизатора — до
//! исполнения любого скрипта. Ручка html5ever — общая ячейка [`Slot`]: узел
//! появляется при применении, имя элемента и тождество известны сразу.
//!
//! Узлы ручек — не корни, а ссылки таблицы [`ParserNodes`] в куче cppgc (ручка
//! знает только номер). Таблицу держит корнем разборщик, которым владеет код
//! Rust (окно, `DOMParser`, фрагменты), а у разборщика `document.open`
//! документа без окна — сам документ (`NodeRare::parser`): разборщик живёт,
//! пока жив документ, и не удерживает его (как `Document::parser_` Blink).

use crate::node::{self, Attr, DocType, Node, NodeKind};
use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use html5ever::tree_builder::{Tracer, TreeBuilder, TreeBuilderOpts, create_element};
use html5ever::{Attribute, TokenizerResult, LocalName, Namespace, QualName, local_name, ns};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use untra_bindings::DocumentReadyState;
use untra_js::{Error, Gc, Member, MemberVec, Root, Scope, Trace};

/// Глубина стека открытых элементов, после которой элемент вставляется рядом
/// с текущим, а не в него (Blink `kMaximumHTMLParserDOMTreeDepth`; текст —
/// без ограничения). Сверено с Chrome 157.
const MAX_DEPTH: u32 = 512;

/// Предел вложенности `document.write` (Blink `kCMaxWriteRecursionDepth`):
/// глубже — вызовы молча пропускаются, пока вложенность не вернётся к 1.
const MAX_WRITE_DEPTH: u32 = 21;

/// Порция текста документа на один проход токенизатора (байты).
const CHUNK: usize = 8 * 1024;

/// Ссылок в одном куске таблицы узлов.
const NODES_PER_CHUNK: usize = 32;

/// Кусок таблицы узлов разборщика.
#[derive(Trace)]
pub(crate) struct NodeChunk {
    nodes: [Member<Node>; NODES_PER_CHUNK],
}

/// Признак «таблица жива»: снимается, когда сборщик её освобождает (документ
/// без окна умер или сменил разборщик) — тогда реестр отпускает разборщик.
pub(crate) struct AliveFlag(Arc<AtomicBool>);

impl Drop for AliveFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Узлы ручек разборщика по номерам (0 — документ). Номера освобождённых ручек
/// переиспользуются, поэтому таблица не больше числа живых ручек.
#[derive(Trace)]
pub(crate) struct ParserNodes {
    chunks: MemberVec<NodeChunk>,
    /// Номер разборщика.
    #[no_trace]
    id: u64,
    #[no_trace]
    alive: AliveFlag,
    /// Флаги созданных `script` (`script.rs`).
    #[no_trace]
    created: crate::script::Created,
}

impl ParserNodes {
    fn new<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, id: u64, created: crate::script::Created) -> Gc<'s, ParserNodes> {
        let t = Gc::new(
            cx,
            ParserNodes {
                chunks: MemberVec::new(),
                id,
                created,
                alive: AliveFlag(Arc::new(AtomicBool::new(true))),
            },
        );
        t.set(cx, 0, Some(doc));
        t
    }

    fn get<'s>(&self, cx: &Scope<'s, '_>, i: u32) -> Option<Gc<'s, Node>> {
        let i = i as usize;
        self.chunks.get(cx, i / NODES_PER_CHUNK)?.nodes[i % NODES_PER_CHUNK].get(cx)
    }

    fn set(&self, cx: &mut Scope<'_, '_>, i: u32, node: Option<Gc<'_, Node>>) {
        let i = i as usize;
        while self.chunks.len(cx) <= i / NODES_PER_CHUNK {
            if node.is_none() {
                return;
            }
            let c = Gc::new(cx, NodeChunk { nodes: std::array::from_fn(|_| Member::empty()) });
            self.chunks.push(cx, c);
        }
        let c = self.chunks.get(cx, i / NODES_PER_CHUNK).expect("кусок таблицы");
        c.nodes[i % NODES_PER_CHUNK].set(cx, node);
    }

    /// Документ разборщика.
    fn doc<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, Node> {
        self.get(cx, 0).expect("документ в таблице")
    }
}

/// Номера таблицы узлов: свободные и освобождённые ручками, но ещё не
/// очищенные в таблице (очистка — с областью, в [`Sink::flush`]).
#[derive(Default)]
struct Alloc {
    next: u32,
    free: Vec<u32>,
    released: Vec<u32>,
}

/// Ручка html5ever: номер узла в таблице (узел — при применении записи), имя
/// элемента, «template contents» и глубина в стеке открытых элементов.
pub(crate) struct Slot {
    idx: u32,
    alloc: Rc<RefCell<Alloc>>,
    name: Option<QualName>,
    contents: OnceCell<Handle>,
    depth: Cell<u32>,
}

type Handle = Rc<Slot>;

impl Slot {
    fn new(alloc: &Rc<RefCell<Alloc>>, name: Option<QualName>, depth: u32) -> Handle {
        let idx = {
            let mut a = alloc.borrow_mut();
            a.free.pop().unwrap_or_else(|| {
                let i = a.next;
                a.next += 1;
                i
            })
        };
        Rc::new(Slot {
            idx,
            alloc: alloc.clone(),
            name,
            contents: OnceCell::new(),
            depth: Cell::new(depth),
        })
    }

    fn get<'s>(&self, cx: &Scope<'s, '_>, t: Gc<'s, ParserNodes>) -> Gc<'s, Node> {
        t.get(cx, self.idx).expect("узел ручки создан раньше обращения")
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut a) = self.alloc.try_borrow_mut() {
            a.released.push(self.idx);
        }
    }
}

/// Имя элемента для html5ever (ссылка на имя в ручке).
#[derive(Debug)]
pub struct NameRef<'a>(&'a QualName);

impl ElemName for NameRef<'_> {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }
    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

/// HTML-элемент `audio`/`video`.
fn is_media_name(q: Option<&QualName>) -> bool {
    q.is_some_and(|q| q.ns == ns!(html) && matches!(&*q.local, "audio" | "video"))
}

/// Записанная операция построителя дерева.
enum Op {
    Element(Handle, Vec<Attribute>, u32),
    Comment(Handle, StrTendril),
    Append(Handle, NodeOrText<Handle>),
    Before(Handle, NodeOrText<Handle>),
    BasedOnParent(Handle, Handle, NodeOrText<Handle>),
    Doctype(StrTendril, StrTendril, StrTendril),
    Contents(Handle, Handle),
    Quirks(QuirksMode),
    AddAttrs(Handle, Vec<Attribute>),
    Remove(Handle),
    Reparent(Handle, Handle),
    /// Начало алгоритма усыновления: кадры под корнем не создаются (Blink `SubframeLoadingDisabler`
    /// в `HTMLTreeBuilder::CallTheAdoptionAgency`).
    DisableFrames(Handle),
    /// Конец алгоритма усыновления.
    EnableFrames,
    /// HTML-элемент `style` снят со стека открытых (Blink `FinishParsingChildren`).
    PopStyle(Handle),
    /// HTML-элемент `audio`/`video` снят со стека открытых (Blink `FinishParsingChildren`).
    PopMedia(Handle),
    /// Декларативный теневой корень (Blink `HTMLConstructionSite::InsertHTMLTemplateElement`):
    /// хозяин, шаблон, ручка корня (в неё идут дети шаблона), признаки корня и `referenceTarget`.
    AttachShadow(Handle, Handle, Handle, u8, Option<String>),
}

/// Приёмник html5ever: записывает операции, [`Sink::flush`] применяет их.
pub(crate) struct Sink {
    /// Ручка документа (номер 0).
    doc: Handle,
    alloc: Rc<RefCell<Alloc>>,
    ops: RefCell<Vec<Op>>,
    /// Корень открытых элементов (`html`, первый элемент у документа).
    root: RefCell<Option<Handle>>,
    /// Номер последнего `Remove` вне усыновления: если следом вставляется тот же узел, это
    /// шаг 13.9 или 14 алгоритма усыновления (`remove_from_parent` вне него — только
    /// снятие `body` перед `frameset`).
    removed: Cell<Option<usize>>,
    /// 0 — вне усыновления, 1 — внутри, 2 — после `reparent_children` (шаг 16): конец на
    /// следующей вставке (шаг 17).
    adoption: Cell<u8>,
    /// Запрет кадров на время усыновления (между `DisableFrames` и `EnableFrames`).
    disabler: RefCell<Option<crate::frames::Disabler>>,
    /// Строка токена, который обрабатывает построитель дерева (с 1):
    /// открывающий тег выдаётся на `>`.
    line: Cell<u64>,
    /// Строка последнего открывающего тега, чьи операции применяет [`Sink::flush`]: порция
    /// уже разобрана, и `line` ушла вперёд. Вне `flush` — `None`.
    applied: Cell<Option<u32>>,
    /// Разбирать декларативные теневые корни (Blink `HTMLTreeBuilder::include_shadow_roots_`).
    shadows: bool,
    /// HTML-элементы `audio`/`video` на стеке открытых, в его порядке: html5ever вызывает
    /// [`TreeSink::pop`] не при каждом снятии (`truncate`, `pop_until`), снятые находит
    /// [`Sink::popped_media`].
    media: RefCell<Vec<Handle>>,
}

/// Считает медиа-элементы, которые ещё на стеке открытых: стек обходится снизу вверх, оставшиеся —
/// начало списка.
struct OpenMedia<'a>(&'a [Handle], Cell<usize>);

impl Tracer for OpenMedia<'_> {
    type Handle = Handle;
    fn trace_handle(&self, node: &Handle) {
        let i = self.1.get();
        if self.0.get(i).is_some_and(|m| Rc::ptr_eq(m, node)) {
            self.1.set(i + 1);
        }
    }
}

impl Sink {
    fn new(shadows: bool) -> Sink {
        let alloc = Rc::new(RefCell::new(Alloc::default()));
        let doc = Slot::new(&alloc, None, 0);
        debug_assert_eq!(doc.idx, 0);
        Sink {
            doc,
            alloc,
            ops: RefCell::new(Vec::new()),
            root: RefCell::new(None),
            removed: Cell::new(None),
            adoption: Cell::new(0),
            disabler: RefCell::new(None),
            line: Cell::new(1),
            applied: Cell::new(None),
            shadows,
            media: RefCell::new(Vec::new()),
        }
    }

    /// Blink `HTMLElementStack::Pop` → `FinishParsingChildren` у медиа-элементов, снятых последним
    /// токеном мимо [`TreeSink::pop`]: их ручек уже нет на стеке открытых. Верхний снят первым.
    fn popped_media(&self, tb: &TreeBuilder<Handle, Sink>) {
        if self.media.borrow().is_empty() {
            return;
        }
        let mut media = self.media.borrow_mut();
        let open = OpenMedia(&media, Cell::new(0));
        tb.trace_handles(&open);
        let open = open.1.get();
        for m in media.drain(open..).rev() {
            self.push(Op::PopMedia(m));
        }
    }

    fn push(&self, op: Op) {
        self.ops.borrow_mut().push(op);
    }

    /// Перед вставкой `child`: вставка узла, только что снятого `remove_from_parent`, открывает
    /// усыновление — запрет кадров встаёт перед тем `Remove` (снятие уже под запретом).
    fn insertion(&self, child: &NodeOrText<Handle>) {
        let Some(i) = self.removed.take() else { return };
        let mut ops = self.ops.borrow_mut();
        if let (NodeOrText::AppendNode(c), Some(Op::Remove(t))) = (child, ops.get(i))
            && Rc::ptr_eq(c, t)
        {
            let root = self.root.borrow().clone().unwrap_or_else(|| self.doc.clone());
            ops.insert(i, Op::DisableFrames(root));
            self.adoption.set(1);
        }
    }

    /// После вставки: вставка шага 17 закрывает усыновление.
    fn after_insertion(&self) {
        if self.adoption.get() == 2 {
            self.adoption.set(0);
            self.push(Op::EnableFrames);
        }
    }

    fn slot(&self, name: Option<QualName>, depth: u32) -> Handle {
        Slot::new(&self.alloc, name, depth)
    }

    /// Очищает в таблице номера освобождённых ручек и применяет записанное,
    /// каждую операцию — во вложенной области: ссылки `Gc` не копятся в стеке
    /// корней на весь разбор.
    fn flush(&self, cx: &mut Scope<'_, '_>, table: &Root<ParserNodes>) {
        // Вложенный вызов не теряет строку операции, внутри которой он случился.
        let outer = self.applied.get();
        let mut ops = std::mem::take(&mut *self.ops.borrow_mut());
        for op in ops.drain(..) {
            untra_js::nested(cx, |cx| {
                let t = table.get(cx);
                self.apply(cx, t, op);
            });
        }
        self.applied.set(outer);
        // Усыновление выполняется за один токен: его операции не делятся между порциями.
        debug_assert!(self.disabler.borrow().is_none());
        let released = std::mem::take(&mut self.alloc.borrow_mut().released);
        if !released.is_empty() {
            untra_js::nested(cx, |cx| {
                let t = table.get(cx);
                for &i in &released {
                    t.set(cx, i, None);
                }
            });
            self.alloc.borrow_mut().free.extend(released);
        }
        // Ёмкость — следующей порции.
        let mut cur = self.ops.borrow_mut();
        if cur.is_empty() {
            *cur = ops;
        }
    }

    fn apply<'s>(&self, cx: &mut Scope<'s, '_>, t: Gc<'s, ParserNodes>, op: Op) {
        let d = t.doc(cx);
        // HTML «insert an element at the adjusted insertion location»: вставка — в своей
        // очереди реакций (`connectedCallback` и обновления — сразу после неё).
        let ce = crate::custom_elements::any() && matches!(op, Op::Append(..) | Op::Before(..) | Op::BasedOnParent(..));
        if ce {
            crate::custom_elements::push();
        }
        self.apply_op(cx, t, d, op);
        if ce {
            crate::custom_elements::pop(cx);
        }
    }

    fn apply_op<'s>(&self, cx: &mut Scope<'s, '_>, t: Gc<'s, ParserNodes>, d: Gc<'s, Node>, op: Op) {
        match op {
            Op::Element(slot, a, line) => {
                self.applied.set(Some(line));
                let name = slot.name.clone().expect("имя элемента");
                let a = attrs(a);
                // HTML «create an element for a token»: `is` токена и определение.
                let is = (name.ns == ns!(html))
                    .then(|| a.iter().find(|x| x.name.ns == ns!() && &*x.name.local == "is").map(|x| x.value.clone()))
                    .flatten();
                if let Some(def) = crate::custom_elements::lookup(cx, d, &name, is.as_deref()) {
                    // «will execute script»: счётчик «throw-on-dynamic-markup-insertion».
                    parsing(cx, d, |s| s.throw_markup += 1);
                    let n = crate::custom_elements::parser_create(cx, d, def, name, a, line);
                    parsing(cx, d, |s| s.throw_markup -= 1);
                    t.set(cx, slot.idx, Some(n));
                    crate::script::parser_created(cx, n, d, t.created);
                    meta_created(cx, d, t, n);
                    if crate::media::is_media(&n) {
                        crate::text_track::parser_created(cx, n);
                    }
                    return;
                }
                let n = Node::new_parsed_element(cx, name, a, line);
                n.set_owner(cx, Some(d));
                crate::custom_elements::set_is(cx, n, is);
                t.set(cx, slot.idx, Some(n));
                crate::script::parser_created(cx, n, d, t.created);
                meta_created(cx, d, t, n);
                if n.is_html_element("style") {
                    n.ensure_rare(cx).image.with(cx, |s| {
                        s.style_parsing = true;
                        s.style_by_parser = true;
                    });
                }
                if crate::media::is_media(&n) {
                    crate::text_track::parser_created(cx, n);
                }
                // Blink `ParserSetAttributes`: «attribute change steps» каждого атрибута.
                crate::handlers::element_created(cx, n, Some(line));
            }
            Op::Comment(slot, text) => {
                let n = Node::new(cx, NodeKind::Comment);
                n.set_owner(cx, Some(d));
                n.push_data(cx, &text);
                t.set(cx, slot.idx, Some(n));
            }
            Op::Append(parent, child) => {
                let mut p = parent.get(cx, t);
                // Blink: глубже предела элементы и комментарии — к родителю текущего.
                if parent.depth.get() > MAX_DEPTH
                    && matches!(child, NodeOrText::AppendNode(_))
                    && let Some(pp) = p.parent(cx)
                {
                    p = pp;
                }
                append_child(cx, t, p, child, None);
            }
            Op::Before(sibling, child) => before(cx, t, &sibling, child),
            Op::BasedOnParent(element, prev, child) => {
                if element.get(cx, t).parent(cx).is_some() {
                    before(cx, t, &element, child);
                } else {
                    let p = prev.get(cx, t);
                    append_child(cx, t, p, child, None);
                }
            }
            Op::Doctype(name, public, system) => {
                let n = Node::new(cx, NodeKind::Doctype { name: name.to_string() });
                n.set_owner(cx, Some(d));
                n.set_data(cx, format!("{public}\0{system}"));
                node::insert(cx, d, n, None);
            }
            Op::Contents(template, slot) => {
                let el = template.get(cx, t);
                let c = crate::template::content(cx, el);
                t.set(cx, slot.idx, Some(c));
            }
            Op::Quirks(mode) => {
                let q = match mode {
                    QuirksMode::NoQuirks => node::Quirks::No,
                    QuirksMode::LimitedQuirks => node::Quirks::Limited,
                    QuirksMode::Quirks => node::Quirks::Full,
                };
                d.set_quirks(cx, q);
            }
            Op::AddAttrs(target, a) => {
                let el = target.get(cx, t);
                if let Some((added, edit)) = el.add_attrs_if_missing(cx, attrs(a)) {
                    for name in added {
                        crate::rendering::attr_changed(cx, el, &name, None, edit.clone());
                        crate::handlers::attr_changed(cx, el, &name, None);
                    }
                }
            }
            Op::Remove(target) => parser_remove(cx, target.get(cx, t)),
            Op::DisableFrames(root) => {
                let off = crate::frames::Disabler::new();
                off.add(root.get(cx, t));
                *self.disabler.borrow_mut() = Some(off);
            }
            Op::EnableFrames => drop(self.disabler.borrow_mut().take()),
            Op::PopStyle(el) => {
                let n = el.get(cx, t);
                if let Some(r) = n.rare(cx) {
                    r.image.with(cx, |s| s.style_parsing = false);
                }
                crate::sheets::style_changed(cx, n);
            }
            Op::PopMedia(el) => crate::text_track::finish_parsing(cx, el.get(cx, t)),
            Op::AttachShadow(host, template, root, flags, target) => {
                let h = host.get(cx, t);
                if let Some(r) = crate::shadow::attach_declarative(cx, h, flags) {
                    crate::shadow::set_reference_target(cx, r, target);
                    t.set(cx, root.idx, Some(r));
                } else {
                    // Blink: корня нет (уже есть у хозяина) — обычный шаблон с содержимым на месте
                    // вставки (последним у хозяина: шаблон хозяином не бывает).
                    let el = template.get(cx, t);
                    let c = crate::template::content(cx, el);
                    t.set(cx, root.idx, Some(c));
                    parser_insert(cx, h, el, None);
                }
            }
            Op::Reparent(from, to) => {
                // Blink `ParserTakeAllChildrenFrom`: снимок детей; каждый, оставшийся у `from`, —
                // `ParserRemoveChild`, затем `ParserAppendChild`, если не стал предком `to`.
                let (f, to) = (from.get(cx, t), to.get(cx, t));
                if f.first_child(cx).is_none() {
                    return;
                }
                let kids = crate::mutation::children_bag(cx, f);
                let mut i = 0;
                while let Some(c) = kids.v.get(cx, i) {
                    i += 1;
                    if c.parent(cx).is_some_and(|p| Gc::ptr_eq(p, f)) {
                        parser_remove(cx, c);
                        if !node::is_inclusive_ancestor(cx, c, to) {
                            parser_insert(cx, to, c, None);
                        }
                    }
                }
            }
        }
    }
}

/// Построитель дерева, после каждого токена — [`Sink::popped_media`].
struct Builder(TreeBuilder<Handle, Sink>);

impl TokenSink for Builder {
    type Handle = Handle;
    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<Handle> {
        let r = self.0.process_token(token, line);
        self.0.sink.popped_media(&self.0);
        r
    }
    fn end(&self) {
        self.0.end();
    }
    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.0.adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// Признаки декларативного корня по атрибутам шаблона (Blink `InsertHTMLTemplateElement`): режим
/// html5ever уже проверил (`open`/`closed`), прочие — наличие; `manual` — без учёта регистра.
fn shadow_flags(a: &[Attribute]) -> u8 {
    let get = |n: &str| a.iter().find(|x| x.name.ns == ns!() && &*x.name.local == n).map(|x| &*x.value);
    let mut flags = 0;
    for (on, bit) in [
        (get("shadowrootmode") == Some("closed"), crate::shadow::CLOSED),
        (get("shadowrootdelegatesfocus").is_some(), crate::shadow::DELEGATES_FOCUS),
        (get("shadowrootslotassignment").is_some_and(|v| v.eq_ignore_ascii_case("manual")), crate::shadow::MANUAL),
        (get("shadowrootclonable").is_some(), crate::shadow::CLONABLE),
        (get("shadowrootserializable").is_some(), crate::shadow::SERIALIZABLE),
    ] {
        if on {
            flags |= bit;
        }
    }
    flags
}

fn attrs(v: Vec<Attribute>) -> Vec<Attr> {
    v.into_iter()
        .map(|a| Attr {
            name: a.name,
            value: a.value.to_string(),
        })
        .collect()
}

fn before<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, ParserNodes>, sibling: &Handle, child: NodeOrText<Handle>) {
    let s = sibling.get(cx, t);
    let Some(parent) = s.parent(cx) else { return };
    append_child(cx, t, parent, child, Some(s));
}

/// Blink `ContainerNode::ParserRemoveChild`: кадры поддерева снимаются с событиями выгрузки;
/// если обработчики увели узел, он остаётся, где есть (без записи); иначе запись `childList`
/// и отсоединение.
pub(crate) fn parser_remove<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    let Some(parent) = n.parent(cx) else { return };
    crate::frames::disconnect(cx, n, true);
    if !n.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent)) {
        return;
    }
    if crate::mutation::observing() {
        let (prev, next) = (n.prev_sibling(cx), n.next_sibling(cx));
        let removed = crate::mutation::Nodes::One(n);
        crate::mutation::queue(cx, crate::mutation::Kind::ChildList, parent, crate::mutation::Nodes::None, removed, prev, next);
        crate::mutation::transient_for_removal(cx, parent, n);
    }
    crate::collections::past_names_removed(cx, parent, Some(n));
    node::detach(cx, n);
}

/// Blink `ParserAppendChild`/`ParserInsertBefore`: узел уходит от родителя (`ParserRemoveChild`,
/// пока он есть: обработчики выгрузки могли вставить его снова); вставки нет, если узел стал
/// предком `parent` или `before` ушёл от `parent`. Затем шаги после подключения (кадры).
pub(crate) fn parser_insert<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, c: Gc<'s, Node>, before: Option<Gc<'s, Node>>) {
    if before.is_some_and(|b| Gc::ptr_eq(b, c) || b.prev_sibling(cx).is_some_and(|p| Gc::ptr_eq(p, c))) {
        return;
    }
    // Новый узел разборщика (не перенос): `link` в нём «создан разборщиком» (Blink снимает
    // признак в `FinishParsingChildren`, у пустого элемента — сразу после вставки).
    let fresh = c.parent(cx).is_none();
    while c.parent(cx).is_some() {
        parser_remove(cx, c);
    }
    if node::is_inclusive_ancestor(cx, c, parent) || before.is_some_and(|b| !b.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent))) {
        return;
    }
    if let Some(d) = node::doc_of(cx, parent)
        && !Node::owner_document(c, cx).is_some_and(|o| Gc::ptr_eq(o, d))
    {
        crate::tree::adopt(cx, c, Some(d));
    }
    // Blink `HTMLConstructionSite::InsertHTMLBodyElement`, `HTMLFrameSetElement`:
    // `Document::WillInsertBody` до вставки.
    if (c.is_html_element("body") || c.is_html_element("frameset"))
        && parent.is_html_element("html")
        && let Some(d) = node::doc_of(cx, parent)
        && parent.parent(cx).is_some_and(|p| Gc::ptr_eq(p, d))
        && let Some(w) = node::window_of(cx, d)
    {
        crate::render_blocking::body_inserted(cx, w);
    }
    node::insert(cx, parent, c, before);
    parser_added(cx, parent, c);
    if fresh {
        crate::render_blocking::by_parser(|| crate::subresources::inserted(cx, Some(c), before));
    } else {
        crate::subresources::inserted(cx, Some(c), before);
    }
    // Blink `HTMLMetaElement::FinishParsingChildren` пустого элемента — сразу после вставки.
    if c.is_html_element("meta") {
        crate::subresources::meta_sync_parser(cx, c, false);
    }
    crate::modulepreload::inserted(cx, Some(c), before);
    crate::script::inserted(cx, parent, Some(c), before);
}

/// Blink `HTMLMetaElement`: `is_sync_parser_` — создан разборщиком документа (не фрагмента:
/// у `ByFragmentParser` асинхронные пользовательские элементы) не внутри `document.write`.
fn meta_created<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, Node>, t: Gc<'s, ParserNodes>, n: Gc<'s, Node>) {
    if n.is_html_element("meta") && t.created == crate::script::Created::Document && parsing(cx, d, |s| s.write_depth == 0) {
        crate::subresources::meta_sync_parser(cx, n, true);
    }
}

/// Blink `ChildListMutationScope::ChildAdded` после вставки парсером: запись `childList` с
/// соседями вставленного.
fn parser_added<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, c: Gc<'s, Node>) {
    if crate::mutation::observing() {
        let (prev, next) = (c.prev_sibling(cx), c.next_sibling(cx));
        let added = crate::mutation::Nodes::One(c);
        crate::mutation::queue(cx, crate::mutation::Kind::ChildList, parent, added, crate::mutation::Nodes::None, prev, next);
    }
}

fn append_child<'s>(
    cx: &mut Scope<'s, '_>,
    t: Gc<'s, ParserNodes>,
    parent: Gc<'s, Node>,
    child: NodeOrText<Handle>,
    before: Option<Gc<'s, Node>>,
) {
    match child {
        NodeOrText::AppendNode(h) => {
            let c = h.get(cx, t);
            parser_insert(cx, parent, c, before);
        }
        NodeOrText::AppendText(text) => {
            let prev = match before {
                Some(b) => b.prev_sibling(cx),
                None => parent.last_child(cx),
            };
            if let Some(p) = prev.filter(|p| p.is_text()) {
                p.push_data(cx, &text);
            } else {
                let n = Node::new_text(cx, text.to_string());
                let doc = t.doc(cx);
                n.set_owner(cx, Some(doc));
                node::insert(cx, parent, n, before);
                parser_added(cx, parent, n);
            }
        }
    }
}

impl TreeSink for Sink {
    type Handle = Handle;
    type Output = Self;
    type ElemName<'b>
        = NameRef<'b>
    where
        Self: 'b;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn pop(&self, node: &Handle) {
        if node.name.as_ref().is_some_and(|q| q.ns == html5ever::ns!(html) && &*q.local == "style") {
            self.push(Op::PopStyle(node.clone()));
        }
        if is_media_name(node.name.as_ref()) {
            self.media.borrow_mut().retain(|m| !Rc::ptr_eq(m, node));
            self.push(Op::PopMedia(node.clone()));
        }
    }

    fn set_current_line(&self, line_number: u64) {
        self.line.set(line_number);
    }

    fn get_document(&self) -> Handle {
        self.doc.clone()
    }

    fn elem_name<'b>(&'b self, target: &'b Handle) -> NameRef<'b> {
        NameRef(target.name.as_ref().expect("elem_name у не-элемента"))
    }

    fn create_element(&self, name: QualName, a: Vec<Attribute>, _flags: ElementFlags) -> Handle {
        let line = u32::try_from(self.line.get()).unwrap_or(0);
        let slot = self.slot(Some(name), 0);
        if is_media_name(slot.name.as_ref()) {
            self.media.borrow_mut().push(slot.clone());
        }
        self.push(Op::Element(slot.clone(), a, line));
        slot
    }

    fn create_comment(&self, text: StrTendril) -> Handle {
        let slot = self.slot(None, 0);
        self.push(Op::Comment(slot.clone(), text));
        slot
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> Handle {
        self.create_comment(data)
    }

    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        if let NodeOrText::AppendNode(c) = &child {
            c.depth.set(parent.depth.get() + 1);
            if Rc::ptr_eq(parent, &self.doc) && c.name.is_some() && self.root.borrow().is_none() {
                *self.root.borrow_mut() = Some(c.clone());
            }
        }
        self.insertion(&child);
        self.push(Op::Append(parent.clone(), child));
        self.after_insertion();
    }

    fn append_based_on_parent_node(&self, element: &Handle, prev: &Handle, child: NodeOrText<Handle>) {
        if let NodeOrText::AppendNode(c) = &child {
            c.depth.set(prev.depth.get() + 1);
        }
        self.insertion(&child);
        self.push(Op::BasedOnParent(element.clone(), prev.clone(), child));
        self.after_insertion();
    }

    fn append_doctype_to_document(&self, name: StrTendril, public: StrTendril, system: StrTendril) {
        self.push(Op::Doctype(name, public, system));
    }

    fn get_template_contents(&self, target: &Handle) -> Handle {
        target
            .contents
            .get_or_init(|| {
                let slot = self.slot(None, target.depth.get());
                self.push(Op::Contents(target.clone(), slot.clone()));
                slot
            })
            .clone()
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        Rc::ptr_eq(x, y)
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.push(Op::Quirks(mode));
    }

    fn append_before_sibling(&self, sibling: &Handle, new: NodeOrText<Handle>) {
        if let NodeOrText::AppendNode(c) = &new {
            c.depth.set(sibling.depth.get());
        }
        self.insertion(&new);
        self.push(Op::Before(sibling.clone(), new));
        self.after_insertion();
    }

    fn add_attrs_if_missing(&self, target: &Handle, a: Vec<Attribute>) {
        self.push(Op::AddAttrs(target.clone(), a));
    }

    fn remove_from_parent(&self, target: &Handle) {
        if self.adoption.get() == 0 {
            self.removed.set(Some(self.ops.borrow().len()));
        }
        self.push(Op::Remove(target.clone()));
    }

    fn reparent_children(&self, from: &Handle, to: &Handle) {
        self.push(Op::Reparent(from.clone(), to.clone()));
        if self.adoption.get() == 1 {
            self.adoption.set(2);
        }
    }

    fn allow_declarative_shadow_roots(&self, _intended_parent: &Handle) -> bool {
        self.shadows
    }

    /// Шаблон `template` с `shadowrootmode` на вершине стека над `host`: при `true` шаблон не
    /// вставляется, его дети идут в корень (ручка содержимого шаблона). Годность имени хозяина —
    /// сразу (провал — обычный шаблон там, где его вставит построитель); прочее — при применении.
    fn attach_declarative_shadow(&self, host: &Handle, template: &Handle, attrs: &[Attribute]) -> bool {
        if !host.name.as_ref().is_some_and(crate::shadow::valid_host_name) {
            return false;
        }
        let depth = host.depth.get() + 1;
        template.depth.set(depth);
        let root = self.slot(None, depth);
        if template.contents.set(root.clone()).is_err() {
            return false;
        }
        // Blink `InsertHTMLTemplateElement`: `referenceTarget` — значение `shadowrootreferencetarget`.
        let target = attrs
            .iter()
            .find(|x| x.name.ns == ns!() && &*x.name.local == "shadowrootreferencetarget")
            .map(|x| x.value.to_string());
        self.push(Op::AttachShadow(host.clone(), template.clone(), root, shadow_flags(attrs), target));
        true
    }
}

/// Исполнитель скриптов документа (реализует `untra-page`). Разборщик зовёт его
/// на каждом `</script>` и в конце разбора.
pub trait ScriptHost {
    /// HTML «prepare the script element» для элемента, вставленного разборщиком
    /// (inline исполняется здесь же). `true` — элемент стал «pending
    /// parsing-blocking script»: разбор ждёт [`HtmlParser::execute_blocking`].
    fn prepare<'s>(self: Rc<Self>, cx: &mut Scope<'s, '_>, element: Gc<'s, Node>) -> bool;
    /// Blink `XMLParserScriptRunner::ProcessScriptElement` для `script` (HTML или SVG),
    /// который закрыл [`crate::XmlParser`] (элемент в документе): контрольная точка
    /// микрозадач, затем «prepare the script element»; отличия от [`ScriptHost::prepare`]:
    /// `defer` — как блокирующий (отложенных у разбора XML нет), модуль без `async` не
    /// исполняется (сообщение консоли Blink), готовый блокирующий исполняется здесь же
    /// (`false`). `true` — разбор ждёт [`crate::XmlParser::execute_blocking`].
    /// По умолчанию — [`ScriptHost::prepare`], без этих отличий.
    fn prepare_xml<'s>(self: Rc<Self>, cx: &mut Scope<'s, '_>, element: Gc<'s, Node>) -> bool {
        self.prepare(cx, element)
    }
    /// Разбор, запущенный `document.write`/`close` (не исполнителем), встал на
    /// блокирующем скрипте.
    fn blocked(self: Rc<Self>, cx: &mut Scope<'_, '_>);
    /// Разбор документа прерван (Blink `Document::CancelParsing` → `DetachParser`): ждущие его
    /// скрипты (блокирующий, `defer`) не исполняются, «the end» нет; `async` — исполняются.
    fn aborted(&self, _cx: &mut Scope<'_, '_>) {}
    /// Разбор окончен (вход исчерпан): HTML «the end».
    fn parsing_finished(&self, cx: &mut Scope<'_, '_>);
    /// `document.open` документа этого исполнителя создал разборщик (прежний
    /// прерван); исполнитель его держит. Разборщиком `document.open` документа
    /// без окна владеет сам документ (исполнителя у него нет).
    fn opened(&self, cx: &mut Scope<'_, '_>, parser: Rc<HtmlParser>);
    /// HTML «prepare the script element» для `script`, который вставил не разборщик
    /// (Blink `ScriptLoader::PrepareScript` с `kDeny`): подключение к документу, вставка
    /// ребёнка в подключённый, запись `src`. Шаги до «already started» сделал DOM, элемент
    /// подключён к документу исполнителя. Inline исполняется здесь же; внешний —
    /// `in_order`: «list of scripts that will execute in order as soon as possible» (нет
    /// `async`, «force async» снят), иначе «set of scripts that will execute as soon as
    /// possible» ([`crate::ParsedScript::is_async`] — `true`).
    /// По умолчанию — [`ScriptHost::prepare`] (внешний — как `async`); `in_order` не
    /// исполняется (очередь по порядку — у исполнителя).
    fn prepare_inserted<'s>(self: Rc<Self>, cx: &mut Scope<'s, '_>, element: Gc<'s, Node>, in_order: bool) {
        if !in_order {
            let blocking = self.prepare(cx, element);
            debug_assert!(!blocking, "не от разборщика — не блокирует разбор");
        }
    }
    /// `link rel=modulepreload` документа исполнителя (Blink `PreloadHelper::ModulePreloadIfNeeded` →
    /// `Modulator::FetchSingle`): загрузка одного модуля `request` в карту модулей документа, итог —
    /// [`crate::PendingModulePreload::finish`]. Условия `ShouldLoadLink`, `href`, `as` и `media`
    /// проверил DOM (`modulepreload.rs`). По умолчанию — ничего.
    fn module_preload(self: Rc<Self>, cx: &mut Scope<'_, '_>, request: crate::ModulePreload, pending: crate::PendingModulePreload) {
        let _ = (cx, request, pending);
    }
}

/// Состояние разбора и `document.write` документа — в реестре потока по
/// номеру из флагов документа (куча GC не растёт). Разборщик и исполнитель —
/// по номерам: в куче GC держать их нельзя (не `Send`; корни разборщика
/// должны уйти раньше среды).
#[derive(Default)]
pub(crate) struct DocParsing {
    /// HTML «active parser» (0 — нет).
    active: u64,
    /// Исполнитель скриптов документа окна (0 — нет).
    host: u64,
    /// HTML «ignore-destructive-writes counter».
    ignore_writes: u32,
    /// HTML «ignore-opens-during-unload counter» (Blink `IgnoreOpensDuringUnloadCountIncrementer`).
    ignore_opens: u32,
    /// HTML «active parser was aborted» (Blink `ignore_opens_and_writes_for_abort_`): навсегда.
    aborted: bool,
    /// Вложенность `document.write` и признак «слишком глубоко» (Blink).
    write_depth: u32,
    too_deep: bool,
    /// HTML «throw-on-dynamic-markup-insertion counter».
    throw_markup: u32,
}

/// Разборщик в реестре.
enum Held {
    /// Владеет код Rust (исполнитель окна, вызов `DOMParser`).
    Weak(Weak<HtmlParser>),
    /// Владеет документ без окна: разборщик жив, пока идёт разбор и жива
    /// таблица узлов в документе (признак снимает сборщик).
    Owned(Rc<HtmlParser>, Arc<AtomicBool>),
}

impl Held {
    fn get(&self) -> Option<Rc<HtmlParser>> {
        match self {
            Held::Weak(w) => w.upgrade(),
            Held::Owned(p, _) => Some(p.clone()),
        }
    }

    fn live(&self) -> bool {
        match self {
            Held::Weak(w) => w.strong_count() > 0,
            Held::Owned(p, alive) => alive.load(Ordering::Acquire) && !p.finished(),
        }
    }
}

/// Разборщики, слабые ссылки на исполнители и состояния документов по номерам.
#[derive(Default)]
struct Registry {
    next: u64,
    parsers: HashMap<u64, Held>,
    hosts: HashMap<u64, Weak<dyn ScriptHost>>,
    /// Состояние, неотличимое от исходного (разборщик и исполнитель мертвы,
    /// счётчики 0), убирается: документ без записи — исходное состояние.
    docs: HashMap<u64, DocParsing>,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
}

/// Заносит разборщик (`alive` — владеет документ) и вычищает мёртвые записи.
fn register_parser(p: &Rc<HtmlParser>, alive: Option<Arc<AtomicBool>>) {
    let dropped = REGISTRY.with_borrow_mut(|r| {
        let Registry { parsers, hosts, docs, .. } = r;
        let dead: Vec<u64> = parsers.iter().filter(|(_, h)| !h.live()).map(|(&id, _)| id).collect();
        let dropped: Vec<Held> = dead.iter().filter_map(|id| parsers.remove(id)).collect();
        let live_host = |id: u64| hosts.get(&id).is_some_and(|w| w.strong_count() > 0);
        docs.retain(|_, s| s.aborted || s.ignore_writes > 0 || s.ignore_opens > 0 || s.write_depth > 0 || s.throw_markup > 0 || parsers.contains_key(&s.active) || live_host(s.host));
        let held = match alive {
            Some(a) => Held::Owned(p.clone(), a),
            None => Held::Weak(Rc::downgrade(p)),
        };
        parsers.insert(p.id, held);
        dropped
    });
    // Разборщики освобождаются вне заимствования реестра.
    drop(dropped);
}

fn register_host(h: &Weak<dyn ScriptHost>) -> u64 {
    REGISTRY.with_borrow_mut(|r| {
        r.hosts.retain(|_, w| w.strong_count() > 0);
        if let Some((&id, _)) = r.hosts.iter().find(|(_, w)| Weak::ptr_eq(w, h)) {
            return id;
        }
        r.next += 1;
        r.hosts.insert(r.next, h.clone());
        r.next
    })
}

/// Исполнитель скриптов документа `doc` (разбор XML; у HTML — при создании разборщика):
/// его находят вставленные не разборщиком `script`.
pub(crate) fn set_doc_host<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, host: &Weak<dyn ScriptHost>) {
    let id = register_host(host);
    parsing(cx, doc, |s| s.host = id);
}

fn next_id() -> u64 {
    REGISTRY.with_borrow_mut(|r| {
        r.next += 1;
        r.next
    })
}

fn parser_by_id(id: u64) -> Option<Rc<HtmlParser>> {
    REGISTRY.with_borrow(|r| r.parsers.get(&id).filter(|h| h.live()).and_then(Held::get))
}

fn host_by_id(id: u64) -> Option<Weak<dyn ScriptHost>> {
    REGISTRY.with_borrow(|r| r.hosts.get(&id).cloned())
}

fn parsing<R>(cx: &mut Scope<'_, '_>, doc: Gc<'_, Node>, f: impl FnOnce(&mut DocParsing) -> R) -> R {
    let mut key = doc.parse_key(cx);
    if key == 0 {
        key = next_id();
        doc.set_parse_key(cx, key);
    }
    REGISTRY.with_borrow_mut(|r| f(r.docs.entry(key).or_default()))
}

/// Исход прогона разборщика.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseState {
    /// Ждёт блокирующий скрипт.
    Blocked,
    /// Вход исчерпан, конца нет (разборщик `document.open` до `close`).
    Waiting,
    /// Разбор окончен или прерван.
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Running,
    Done,
    Aborted,
}

/// Разборщик HTML документа: токенизатор, входной поток, точки вставки
/// `document.write` и «script nesting level».
pub struct HtmlParser {
    id: u64,
    tok: Tokenizer<Builder>,
    host: Option<Weak<dyn ScriptHost>>,
    /// Остаток входного потока (после точки вставки).
    input: BufferQueue,
    /// Ещё не поданный в `input` текст документа — порциями по [`CHUNK`]:
    /// операции стока применяются после каждой, а не копятся на весь документ.
    source: RefCell<VecDeque<StrTendril>>,
    /// Точки вставки: по буферу на каждый исполняемый скрипт разборщика
    /// (вложенные — от скриптов из записанного `document.write`).
    points: RefCell<Vec<Rc<BufferQueue>>>,
    blocked: Cell<bool>,
    script_created: bool,
    /// Идёт прогон [`HtmlParser::run`]: вложенный в него (колбэк элемента) разбор не кончает.
    running: Cell<bool>,
    /// Конец входа: у разборщика сети — сразу, у созданного `document.open` — `close()`.
    eof: Cell<bool>,
    state: Cell<Run>,
    /// Разборщиком владеет документ (`document.open` документа без окна).
    owned: bool,
    /// Таблица узлов: корень до конца разбора, у принадлежащего документу —
    /// только на время вызова ([`HtmlParser::enter`]).
    table: RefCell<Option<Root<ParserNodes>>>,
}

/// Таблица узлов разборщика, принадлежащего документу, укоренена на время вызова.
struct Entered<'a> {
    parser: &'a HtmlParser,
    set: bool,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        if self.set {
            self.parser.table.replace(None);
        }
    }
}

impl HtmlParser {
    fn create<'s>(
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        host: Option<Weak<dyn ScriptHost>>,
        script_created: bool,
    ) -> Rc<HtmlParser> {
        let window = node::window_of(cx, document);
        let tb = TreeBuilderOpts {
            // Blink `HTMLParserOptions`: флаг сценариев — `CanExecuteScripts` окна.
            scripting_enabled: host.is_some() && crate::frames::can_execute_scripts(cx, window),
            // HTML «initial»: у документа `srcdoc` без `<!DOCTYPE>` режима quirks нет (Blink `HTMLDocument`, html_document.cc:71).
            iframe_srcdoc: window.is_some_and(|w| {
                let u = w.kurl(cx);
                u.protocol() == "about" && u.path() == "srcdoc"
            }),
            ..Default::default()
        };
        // Blink `HTMLDocumentParser`: декларативные корни, если документ их не запретил.
        let shadows = dsd_allow(cx, document) != DSD_DENY;
        let tok = Tokenizer::new(Builder(TreeBuilder::new(Sink::new(shadows), tb)), no_bom());
        let id = next_id();
        let owned = script_created && host.is_none();
        let t = ParserNodes::new(cx, document, id, crate::script::Created::Document);
        let alive = owned.then(|| {
            document.ensure_rare(cx).parser.set(cx, Some(t));
            t.alive.0.clone()
        });
        let p = Rc::new(HtmlParser {
            id,
            tok,
            host: host.clone(),
            input: BufferQueue::default(),
            source: RefCell::new(VecDeque::new()),
            points: RefCell::new(Vec::new()),
            blocked: Cell::new(false),
            script_created,
            running: Cell::new(false),
            eof: Cell::new(!script_created),
            state: Cell::new(Run::Running),
            owned,
            table: RefCell::new((!owned).then(|| Root::new(t))),
        });
        register_parser(&p, alive);
        let host_id = host.as_ref().map(register_host);
        parsing(cx, document, |s| {
            s.active = p.id;
            if let Some(h) = host_id {
                s.host = h;
            }
        });
        node::set_ready(cx, document, DocumentReadyState::Loading);
        p
    }

    /// Разборщик документа окна для всего текста `html`: готовность «loading»,
    /// разбор — [`HtmlParser::run`]; скрипты исполняет `host` (разборщик держит его слабо).
    pub fn new<'s>(cx: &mut Scope<'s, '_>, document: Gc<'s, Node>, html: &str, host: &Rc<dyn ScriptHost>) -> Rc<HtmlParser> {
        let p = Self::create(cx, document, Some(Rc::downgrade(host)), false);
        p.feed_source(html);
        p
    }

    /// Текст документа в очередь порций (границы — по символам).
    fn feed_source(&self, mut html: &str) {
        let mut source = self.source.borrow_mut();
        while !html.is_empty() {
            let mut end = html.len().min(CHUNK);
            while !html.is_char_boundary(end) {
                end += 1;
            }
            source.push_back(StrTendril::from_slice(&html[..end]));
            html = &html[end..];
        }
    }

    /// Укореняет на время вызова таблицу узлов разборщика, которым владеет
    /// документ `doc` (у прочих таблица и так укоренена).
    fn enter(&self, cx: &mut Scope<'_, '_>, doc: Gc<'_, Node>) -> Entered<'_> {
        if !self.owned || self.table.borrow().is_some() {
            return Entered { parser: self, set: false };
        }
        let t = doc.rare(cx).and_then(|r| r.parser.get(cx)).filter(|t| t.id == self.id);
        let set = t.is_some();
        if let Some(t) = t {
            self.table.replace(Some(Root::new(t)));
        }
        Entered { parser: self, set }
    }

    /// Корень таблицы узлов (нет — разбор окончен или прерван).
    fn table(&self) -> Option<Root<ParserNodes>> {
        self.table.borrow().clone()
    }

    /// Разбор окончен или прерван.
    pub fn finished(&self) -> bool {
        self.state.get() != Run::Running
    }

    fn host(&self) -> Option<Rc<dyn ScriptHost>> {
        self.host.as_ref().and_then(Weak::upgrade)
    }

    /// HTML «script nesting level».
    fn nesting(&self) -> usize {
        self.points.borrow().len()
    }

    /// Точка вставки определена (Blink `HasInsertionPoint`): исполняется скрипт
    /// разборщика, или разборщик создан `document.open` и не закрыт.
    fn has_insertion_point(&self) -> bool {
        self.state.get() == Run::Running && (self.nesting() > 0 || (self.script_created && !self.eof.get()))
    }

    /// Токенизирует `buf` до конца или до блокирующего скрипта.
    fn pump(&self, cx: &mut Scope<'_, '_>, buf: &BufferQueue) -> ParseState {
        loop {
            if self.state.get() != Run::Running {
                return ParseState::Done;
            }
            match self.tok.feed(buf) {
                TokenizerResult::Done => {
                    self.flush(cx);
                    return ParseState::Waiting;
                }
                TokenizerResult::EncodingIndicator(_) => {}
                TokenizerResult::Script(h) => {
                    self.flush(cx);
                    self.script(cx, &h, buf);
                    if self.blocked.get() {
                        return ParseState::Blocked;
                    }
                }
            }
        }
    }

    /// Буферизованные операции — в дерево (без таблицы узлов — некуда: разбор прерван).
    fn flush(&self, cx: &mut Scope<'_, '_>) {
        if let Some(t) = self.table() {
            self.tok.sink.0.sink.flush(cx, &t);
        }
    }

    /// `</script>` в режиме «text»: точка вставки — сразу после него, «script
    /// nesting level» +1 на время «prepare the script element»; остаток
    /// записанного — обратно перед остатком входа.
    fn script(&self, cx: &mut Scope<'_, '_>, h: &Handle, buf: &BufferQueue) {
        let Some(t) = self.table() else { return };
        let Some(host) = self.host() else {
            // Blink `PrepareScript` без окна (`DOMParser`): элемент начат, не исполняется —
            // его копия (`importNode`) тоже.
            let tt = t.get(cx);
            let el = h.get(cx, tt);
            crate::script::begin(cx, el);
            return;
        };
        let point = Rc::new(BufferQueue::default());
        self.points.borrow_mut().push(point.clone());
        let blocking = untra_js::nested(cx, |cx| {
            let t = t.get(cx);
            let el = h.get(cx, t);
            crate::script::begin(cx, el) && host.prepare(cx, el)
        });
        self.points.borrow_mut().pop();
        prepend(buf, &point);
        if blocking {
            self.blocked.set(true);
        }
    }

    /// Прогон с уровня цикла событий: вход до блокирующего скрипта или до
    /// конца; в конце — «stop parsing» и [`ScriptHost::parsing_finished`].
    pub fn run(&self, cx: &mut Scope<'_, '_>) -> ParseState {
        if self.state.get() != Run::Running {
            return ParseState::Done;
        }
        if self.blocked.get() {
            return ParseState::Blocked;
        }
        if self.nesting() > 0 {
            // Разбор продолжит внешний прогон.
            return ParseState::Waiting;
        }
        if self.running.replace(true) {
            // Прогон из колбэка элемента внутри внешнего: конец входа обработает внешний.
            return self.run_input(cx);
        }
        let mut state = self.run_input(cx);
        if state == ParseState::Waiting && self.eof.get() {
            self.finish(cx);
            state = ParseState::Done;
        }
        self.running.set(false);
        state
    }

    /// Вход до блокирующего скрипта или до исчерпания ([`ParseState::Waiting`]).
    fn run_input(&self, cx: &mut Scope<'_, '_>) -> ParseState {
        loop {
            match self.pump(cx, &self.input) {
                ParseState::Waiting => {
                    let next = self.source.borrow_mut().pop_front();
                    match next {
                        Some(chunk) => self.input.push_back(chunk),
                        None => return ParseState::Waiting,
                    }
                }
                s => return s,
            }
        }
    }

    fn finish(&self, cx: &mut Scope<'_, '_>) {
        self.tok.end();
        self.flush(cx);
        self.state.set(Run::Done);
        let Some(t) = self.table.replace(None) else { return };
        let doc = t.get(cx).doc(cx);
        if self.owned
            && let Some(r) = doc.rare(cx)
            && r.parser.get(cx).is_some_and(|p| p.id == self.id)
        {
            r.parser.set(cx, None);
        }
        parsing(cx, doc, |s| {
            if s.active == self.id {
                s.active = 0;
            }
        });
        match self.host() {
            Some(h) => h.parsing_finished(cx),
            // Документ без окна (`document.open` у `createHTMLDocument`): Blink `ImplicitClose`;
            // кадр без исполнителя скриптов: `load` и проверка предков (`CheckCompleted`).
            None if self.script_created => match node::window_of(cx, doc) {
                Some(w) => crate::window_loaded(cx, w),
                None => node::set_ready(cx, doc, DocumentReadyState::Complete),
            },
            None => {}
        }
    }

    /// Исполняет ожидавший блокирующий скрипт (`f`): точка вставки — перед
    /// остатком входа, «script nesting level» 1. Разбор продолжает следующий
    /// [`HtmlParser::run`].
    pub fn execute_blocking<'s, 'i>(&self, cx: &mut Scope<'s, 'i>, f: impl FnOnce(&mut Scope<'s, 'i>)) {
        self.blocked.set(false);
        let point = Rc::new(BufferQueue::default());
        self.points.borrow_mut().push(point.clone());
        f(cx);
        self.points.borrow_mut().pop();
        prepend(&self.input, &point);
    }

    /// Ждёт ли разборщик блокирующий скрипт.
    pub fn is_blocked(&self) -> bool {
        self.blocked.get()
    }

    /// Текст `document.write` в точку вставки и, если блокирующего нет, его
    /// токенизация (до точки вставки; блокирующий скрипт внутри — прерывание).
    fn insert(&self, cx: &mut Scope<'_, '_>, text: String) {
        let top = self.points.borrow().last().cloned();
        match top {
            Some(point) => {
                point.push_back(StrTendril::from(text));
                if !self.blocked.get() {
                    self.pump(cx, &point);
                }
            }
            None => {
                self.input.push_back(StrTendril::from(text));
                if self.run(cx) == ParseState::Blocked
                    && let Some(h) = self.host()
                {
                    h.blocked(cx);
                }
            }
        }
    }
}

/// Остаток `from` — в начало `to` (порядок сохраняется).
fn prepend(to: &BufferQueue, from: &BufferQueue) {
    let mut rest = Vec::new();
    while let Some(t) = from.pop_front() {
        rest.push(t);
    }
    for t in rest.into_iter().rev() {
        to.push_front(t);
    }
}

/// Токенизатор без снятия U+FEFF: BOM входа снимает декодер (Blink `TextResourceDecoder`),
/// а U+FEFF в тексте (второй BOM, `innerHTML`, `document.write`) — символ данных.
fn no_bom() -> TokenizerOpts {
    TokenizerOpts { discard_bom: false, ..TokenizerOpts::default() }
}

/// Строка (с 1), до которой дошёл активный разборщик документа `doc` (Blink
/// `ScriptableDocumentParser::GetTextPosition`); разборщика нет — `None`.
pub(crate) fn current_line<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<u32> {
    if doc.parse_key(cx) == 0 {
        return None;
    }
    let p = active(cx, doc)?;
    Some(u32::try_from(p.tok.sink.0.sink.line.get()).unwrap_or(u32::MAX))
}

/// Строка (с 1) разборщика документа с ключом `key` ([`Node::parse_key`]), если он сейчас
/// разбирает текст (Blink `ScriptableDocumentParser::IsParsingAtLineNumber`): ждёт скрипт или
/// исполняет его, кончен или разборщика нет — `None`.
pub(crate) fn parsing_line(key: u64) -> Option<u32> {
    let id = REGISTRY.with_borrow(|r| r.docs.get(&key).map(|d| d.active))?;
    let p = parser_by_id(id)?;
    if p.finished() || p.is_blocked() || p.nesting() > 0 {
        return None;
    }
    let sink = &p.tok.sink.0.sink;
    Some(sink.applied.get().unwrap_or_else(|| u32::try_from(sink.line.get()).unwrap_or(u32::MAX)))
}

fn active<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Rc<HtmlParser>> {
    let id = parsing(cx, doc, |s| s.active);
    parser_by_id(id)
}

pub(crate) fn doc_host<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Weak<dyn ScriptHost>> {
    let id = parsing(cx, doc, |s| s.host);
    host_by_id(id)
}

/// Исполнитель скриптов документа; у начального пустого документа кадра — от хозяина кадров
/// ([`crate::FrameHost::script_host`]).
pub(crate) fn host_for<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Weak<dyn ScriptHost>> {
    if let Some(h) = doc_host(cx, doc).filter(|h| h.strong_count() > 0) {
        return Some(h);
    }
    let w = node::window_of(cx, doc)?;
    let host = crate::frames::script_host(cx, w)?;
    set_doc_host(cx, doc, &host);
    Some(host)
}

/// Прерывает идущий разбор документа (Blink `Document::CancelParsing`: `IsParsing` →
/// «active parser was aborted», `DetachParser`), в том числе ожидание его скриптов.
pub(crate) fn abort<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if doc.parse_key(cx) == 0 {
        return;
    }
    if let Some(p) = active(cx, doc) {
        p.state.set(Run::Aborted);
        p.table.replace(None);
        parsing(cx, doc, |s| {
            s.active = 0;
            s.aborted = true;
        });
    }
    if let Some(h) = doc_host(cx, doc).and_then(|h| h.upgrade()) {
        h.aborted(cx);
    }
}

fn html_only(doc: Gc<'_, Node>, what: &str) -> Result<(), Error> {
    if doc.doc_type() == DocType::Html {
        Ok(())
    } else {
        Err(node::dom_err("InvalidStateError", format!("Only HTML documents support {what}().")))
    }
}

/// HTML «throw-on-dynamic-markup-insertion counter» больше 0 — `InvalidStateError` (Blink).
fn no_markup_insertion(cx: &mut Scope<'_, '_>, doc: Gc<'_, Node>, what: &str) -> Result<(), Error> {
    if parsing(cx, doc, |s| s.throw_markup > 0) {
        return Err(node::dom_err("InvalidStateError", format!("Custom Element constructor should not use {what}().")));
    }
    Ok(())
}

/// `document.write`/`writeln` (HTML «document write steps», порядок проверок —
/// Blink `Document::write`).
pub(crate) fn write<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, text: String) -> Result<(), Error> {
    html_only(doc, "write")?;
    no_markup_insertion(cx, doc, "write")?;
    let too_deep = parsing(cx, doc, |s| {
        s.write_depth += 1;
        s.too_deep = (s.write_depth > 1 && s.too_deep) || s.write_depth > MAX_WRITE_DEPTH;
        s.too_deep
    });
    let r = if too_deep { Ok(()) } else { write_inner(cx, doc, text) };
    parsing(cx, doc, |s| s.write_depth -= 1);
    r
}

fn write_inner<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, text: String) -> Result<(), Error> {
    let parser = match active(cx, doc).filter(|p| p.has_insertion_point()) {
        Some(p) => p,
        None => {
            if parsing(cx, doc, |s| s.ignore_writes > 0) {
                return Ok(());
            }
            if parsing(cx, doc, |s| s.ignore_opens > 0 || s.aborted) {
                return Ok(());
            }
            open(cx, doc)?;
            match active(cx, doc) {
                Some(p) => p,
                None => return Ok(()),
            }
        }
    };
    let _entered = parser.enter(cx, doc);
    parser.insert(cx, text);
    Ok(())
}

/// `document.open()` (HTML «document open steps»).
pub(crate) fn open<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Result<Gc<'s, Node>, Error> {
    html_only(doc, "open")?;
    no_markup_insertion(cx, doc, "open")?;
    let old = active(cx, doc);
    if old.as_ref().is_some_and(|p| p.nesting() > 0) {
        return Ok(doc);
    }
    if parsing(cx, doc, |s| s.ignore_opens > 0 || s.aborted) {
        return Ok(doc);
    }
    let window = node::window_of(cx, doc);
    if let Some(w) = window {
        crate::frames::stop_for_open(cx, w);
    }
    if let Some(p) = old {
        // «abort a document»: прежний разборщик больше не продолжается.
        p.state.set(Run::Aborted);
        p.table.replace(None);
    }
    erase_listeners(cx, doc);
    crate::tree::replace_all(cx, doc, None);
    doc.set_quirks(cx, node::Quirks::No);
    // Разборщиком документа с окном владеет его исполнитель, без окна — сам документ.
    let host = host_for(cx, doc);
    if let Some(w) = window {
        crate::frames::opened(cx, w);
    }
    let owner = host.as_ref().and_then(Weak::upgrade);
    let parser = HtmlParser::create(cx, doc, host, true);
    if let Some(o) = owner {
        o.opened(cx, parser);
    }
    Ok(doc)
}

/// `document.close()`: явный конец входа разборщика `document.open` и прогон. Разбор кончен —
/// готовность «complete» сразу, даже если `load` ждёт (Blink `Document::close`).
pub(crate) fn close<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Result<(), Error> {
    html_only(doc, "close")?;
    no_markup_insertion(cx, doc, "close")?;
    let Some(p) = active(cx, doc).filter(|p| p.script_created && p.state.get() == Run::Running) else {
        return Ok(());
    };
    p.eof.set(true);
    let _entered = p.enter(cx, doc);
    if p.run(cx) == ParseState::Blocked
        && let Some(h) = p.host()
    {
        h.blocked(cx);
    }
    if p.state.get() == Run::Done && active(cx, doc).is_none() {
        node::set_ready(cx, doc, DocumentReadyState::Complete);
    }
    Ok(())
}

/// HTML «erase all event listeners and handlers» у документа, его потомков и
/// окна, чей это документ.
fn erase_listeners<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut cur = Some(doc);
    while let Some(n) = cur {
        crate::events::erase(cx, crate::events::Target::Node(n));
        cur = node::next_in_tree(cx, n, doc);
    }
    if let Some(w) = node::window_of(cx, doc) {
        crate::events::erase(cx, crate::events::Target::Window(w));
    }
}

/// HTML «ignore-destructive-writes counter» документа: +1 (`on`) или −1 на
/// время исполнения внешнего скрипта.
pub fn ignore_destructive_writes<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, on: bool) {
    parsing(cx, doc, |s| {
        if on {
            s.ignore_writes += 1;
        } else {
            s.ignore_writes = s.ignore_writes.saturating_sub(1);
        }
    });
}

/// HTML «ignore-opens-during-unload counter» документа: +1 (`on`) или −1 на время его выгрузки
/// и выгрузки его потомков: `document.open()` и `document.write` без точки вставки — без
/// действия.
pub(crate) fn ignore_opens_during_unload<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, on: bool) {
    parsing(cx, doc, |s| {
        if on {
            s.ignore_opens += 1;
        } else {
            s.ignore_opens = s.ignore_opens.saturating_sub(1);
        }
    });
}

/// Blink `Document::DeclarativeShadowRootAllowState`: не задано, разрешены, запрещены.
const DSD_ALLOW: u8 = 1;
const DSD_DENY: u8 = 2;

fn dsd_allow<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> u8 {
    doc.own_mark.get(cx)
}

/// Blink `Document::setAllowDeclarativeShadowRoots`: разбор документа (`document.open`, `DOMParser`)
/// и фрагментов в его контексте.
pub(crate) fn set_dsd_allow<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, allow: bool) {
    doc.own_mark.set(cx, if allow { DSD_ALLOW } else { DSD_DENY });
}

/// Разбор в документ без скриптов (`DOMParser`): `noscript` разбирается как разметка.
pub(crate) fn parse_html_inert<'s>(scope: &mut Scope<'s, '_>, document: Gc<'s, Node>, html: &[u8]) {
    let p = HtmlParser::create(scope, document, None, false);
    p.feed_source(&String::from_utf8_lossy(html));
    p.run(scope);
}

/// HTML «fragment parsing algorithm»: узлы из `html` в контексте элемента с
/// именем `context`, фрагментом документа `doc`; `shadows` — с декларативными теневыми корнями.
pub(crate) fn parse_fragment<'s>(
    scope: &mut Scope<'s, '_>,
    context: QualName,
    doc: Option<Gc<'s, Node>>,
    html: &str,
    created: crate::script::Created,
    shadows: bool,
) -> Gc<'s, Node> {
    let tmp = Node::new(scope, NodeKind::Document { ty: DocType::Html });
    // Blink: узлы фрагмента создаются в документе контекста — его контекст исполнения у
    // обработчиков из атрибутов разметки (`JSEventHandlerForContentAttribute::Create`).
    let window = doc.and_then(|d| node::execution_window(scope, d));
    node::set_creator_window(scope, tmp, window);
    // Blink `HTMLParserOptions`: флаг сценариев — `CanExecuteScripts` окна.
    let scripting = crate::frames::can_execute_scripts(scope, window);
    let tree_builder = TreeBuilderOpts { scripting_enabled: scripting, ..Default::default() };
    let sink = Sink::new(shadows);
    let context = create_element(&sink, context, Vec::new());
    // Контекст на стек открытых не попадает: снимать нечего.
    sink.media.borrow_mut().clear();
    let tb = TreeBuilder::new_for_fragment(sink, context, None, tree_builder);
    let initial_state = Some(tb.tokenizer_state_for_context_elem(scripting));
    let tok = Tokenizer::new(Builder(tb), TokenizerOpts { initial_state, ..no_bom() });
    let input = BufferQueue::default();
    input.push_back(StrTendril::from(html));
    while !matches!(tok.feed(&input), TokenizerResult::Done) {}
    tok.end();
    let table = Root::new(ParserNodes::new(scope, tmp, next_id(), created));
    crate::sheets::without_events(|| tok.sink.0.sink.flush(scope, &table));
    if let Some(d) = doc {
        crate::link_colors::move_from_fragment(scope, tmp, d);
    }
    let frag = Node::new_in(scope, doc, NodeKind::Fragment);
    if let Some(root) = tmp.first_child(scope) {
        while let Some(c) = root.first_child(scope) {
            crate::tree::adopt(scope, c, doc);
            node::insert(scope, frag, c, None);
        }
    }
    frag
}

/// Запрос сканера предзагрузки (Blink `PreloadRequest`); URL разрешён относительно
/// предсказанного базового URL на месте тега.
pub enum Preload {
    /// `<script src>` (тип и `nomodule` проверяет загрузчик скриптов) и
    /// `<link rel=modulepreload>` (модуль без `async`/`defer`; Blink
    /// `IsLinkRelModulePreload`: тип `kScript`, `ScriptType::kModule`).
    Script { sub: SubPreload, kind: Option<crate::ScriptKind>, is_async: bool, defer: bool, nomodule: bool },
    /// `<link rel=stylesheet>`.
    Style(SubPreload),
    /// `<img>` (с `srcset`/`sizes` и `<picture>`), не `loading=lazy`.
    Image(SubPreload),
}

/// URL и атрибуты запроса сканера (Blink `TokenPreloadScanner::StartTagScanner`:
/// `ProcessScriptAttribute`, `ProcessLinkAttribute`, `ProcessImgAttribute`).
pub struct SubPreload {
    pub url: url::Url,
    pub cross_origin: Option<crate::CrossOrigin>,
    /// Значение `referrerpolicy` как есть.
    pub referrer_policy: Option<String>,
    /// Значение `integrity` как есть: только у скриптов и `link` (Blink не ставит
    /// метаданные целостности изображениям).
    pub integrity: Option<String>,
    /// Значение `nonce` как есть: только у скриптов и `link`; снят при признаке
    /// висячей разметки в атрибутах (Blink `MaybeClearNonceForDanglingMarkup`).
    pub nonce: Option<String>,
    /// Значение `fetchpriority` как есть.
    pub fetch_priority: Option<String>,
    /// Политика реферера документа на месте тега: каноническое имя по последнему допустимому
    /// `<meta name=referrer content>` до тега (Blink `HandleMetaReferrer`), без такого — политика
    /// документа до разбора ([`Window::referrer_policy`]; `None` — по умолчанию). Действует, если `referrer_policy` недопустим или нет.
    pub document_referrer_policy: Option<&'static str>,
    /// Запрос блокирует отрисовку (Blink `StartTagScanner::CreatePreloadRequest`:
    /// `RenderBlockingBehavior::kBlocking`) — для `renderBlockingStatus`.
    pub render_blocking: bool,
    /// `initiatorType` запроса (Blink `InitiatorFor`).
    pub initiator: &'static str,
}

/// Теги, выводящие из SVG/MathML (Blink `HTMLTreeBuilder::IsForeignContentBreakoutStartTag`).
fn foreign_breakout(tag: &html5ever::tokenizer::Tag) -> bool {
    match &*tag.name {
        "b" | "big" | "blockquote" | "body" | "br" | "center" | "code" | "dd" | "div" | "dl" | "dt" | "em"
        | "embed" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "hr" | "i" | "img" | "li" | "listing"
        | "menu" | "meta" | "nobr" | "ol" | "p" | "pre" | "ruby" | "s" | "small" | "span" | "strong" | "strike"
        | "sub" | "sup" | "table" | "tt" | "u" | "ul" | "var" => true,
        "font" => tag.attrs.iter().any(|a| a.name.ns == ns!() && matches!(&*a.name.local, "color" | "face" | "size")),
        _ => false,
    }
}

/// Признак висячей разметки в имени или значении атрибута тега: `<script`, `<style`,
/// `<link` без учёта регистра ASCII (Blink `ContentSecurityPolicy::ContainsDanglingMarkupSignal`).
fn dangling_markup(tag: &html5ever::tokenizer::Tag) -> bool {
    let signal = |s: &str| {
        let s = s.as_bytes();
        [&b"<script"[..], b"<style", b"<link"].iter().any(|n| s.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n)))
    };
    tag.attrs.iter().any(|a| signal(&a.name.local) || signal(&a.value))
}

/// Пустые элементы HTML (Blink `IsVoidElement` сканера).
fn void_element(name: &str) -> bool {
    matches!(
        name,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "source" | "track" | "wbr"
    )
}

/// Приёмник сканера (Blink `TokenPreloadScanner::Scan`): только токенизатор (состояния
/// «script data», RAWTEXT, RCDATA ставит сам, как `HTMLTokenizer::UpdateStateFor`),
/// содержимое `template` пропускается.
struct Scan {
    /// Скрипты документа разрешены (Blink `HTMLParserOptions::scripting_flag`).
    scripting: bool,
    out: RefCell<Vec<Preload>>,
    template: Cell<u32>,
    /// Открытые декларативные теневые корни вне `template`.
    dsd: Cell<u32>,
    /// Стек SVG (`true`) и MathML.
    foreign: RefCell<Vec<bool>>,
    /// Внутри `picture` и URL подходящего `source` (пустой — ещё нет).
    picture: RefCell<(bool, String)>,
    env: crate::subresources::Env,
    doc_url: url::Url,
    /// Предсказанный базовый URL: первый допустимый `<base href>`.
    base: RefCell<Option<url::Url>>,
    /// Политика реферера документа: до разбора, затем по `<meta name=referrer>` (Blink
    /// `CachedDocumentParameters::referrer_policy`).
    referrer: Cell<Option<&'static str>>,
    /// Встречен `<meta http-equiv=content-security-policy>`: предзагрузок нет (ADR 106).
    csp: Cell<bool>,
    /// Встречен тег `body` или `img` (Blink `seen_body_ || seen_img_`).
    in_body: Cell<bool>,
    /// `meta` `accept-ch`/`delegate-ch` до CSP: `http-equiv` и `content` (Blink `MetaCHValues`).
    meta_ch: RefCell<Vec<(String, String)>>,
}

impl Scan {
    /// Blink `PreloadRequest::CreateIfNeeded`: URL запроса или `None`.
    fn resolve(&self, raw: &str) -> Option<url::Url> {
        use crate::subresources::{dangling, strip};
        let raw = strip(raw);
        if raw.is_empty() || raw.starts_with('#') || dangling(raw) {
            return None;
        }
        let base = self.base.borrow();
        let url = base.as_ref().unwrap_or(&self.doc_url).join(raw).ok()?;
        (url.scheme() != "data").then_some(url)
    }

    fn end_tag(&self, name: &str) {
        if name == "template" {
            if self.template.get() > 0 {
                self.template.set(self.template.get() - 1);
            } else {
                self.dsd.set(self.dsd.get().saturating_sub(1));
            }
            return;
        }
        if self.template.get() > 0 {
            return;
        }
        match name {
            "svg" | "math" => {
                self.foreign.borrow_mut().pop();
            }
            "picture" => self.picture.borrow_mut().0 = false,
            _ => {}
        }
    }

    fn start_tag(&self, tag: &html5ever::tokenizer::Tag) {
        use crate::subresources::{
            best_fit_scan, best_fit_srcset, content_type, cross_origin, is_html_space, is_lazy, starts_with_ci, strip,
            supported_image_type,
        };
        let get = |n: &str| tag.attrs.iter().find(|a| a.name.ns == ns!() && &*a.name.local == n).map(|a| a.value.to_string());
        let mut name: &str = &tag.name;
        if name == "template" {
            let dsd = get("shadowrootmode")
                .is_some_and(|m| m.eq_ignore_ascii_case("open") || m.eq_ignore_ascii_case("closed"));
            if dsd && self.template.get() == 0 {
                self.dsd.set(self.dsd.get() + 1);
            } else {
                self.template.set(self.template.get() + 1);
            }
        }
        if self.template.get() > 0 {
            return;
        }
        let foreign = {
            let mut f = self.foreign.borrow_mut();
            if !f.is_empty() && foreign_breakout(tag) {
                f.clear();
            }
            match name {
                "svg" if !tag.self_closing => f.push(true),
                "math" if !tag.self_closing => f.push(false),
                "image" if f.is_empty() => name = "img",
                _ => {}
            }
            f.last().copied()
        };
        let in_dsd = self.dsd.get() > 0;
        if name == "base" && !in_dsd {
            let mut base = self.base.borrow_mut();
            if base.is_none()
                && let Some(href) = get("href")
            {
                *base = self.doc_url.join(strip(&href)).ok().filter(|u| !matches!(u.scheme(), "data" | "javascript"));
            }
            return;
        }
        // Blink `TokenPreloadScanner::Scan`: `meta` вне декларативного теневого корня; с
        // `http-equiv` — только он, иначе `HandleMetaNameAttribute`.
        if name == "meta" && !in_dsd {
            if let Some(equiv) = get("http-equiv") {
                // `accept-ch`/`delegate-ch` с `content` — `MetaCHValue` главного документа; после
                // `meta` с CSP сканер остановлен (`html_preload_scanner.cc:1387`).
                if (equiv.eq_ignore_ascii_case("accept-ch") || equiv.eq_ignore_ascii_case("delegate-ch"))
                    && !self.csp.get()
                    && let Some(content) = get("content")
                {
                    self.meta_ch.borrow_mut().push((equiv.clone(), content));
                }
                self.csp.set(self.csp.get() || equiv.eq_ignore_ascii_case("content-security-policy"));
                return;
            }
            if get("name").is_some_and(|n| n.eq_ignore_ascii_case("referrer"))
                && let Some(policy) = crate::subresources::policy_of(get("content").as_deref())
            {
                self.referrer.set(Some(policy));
            }
        }
        match name {
            "body" => self.in_body.set(true),
            "img" => {
                self.in_body.set(true);
                if get("src").is_some_and(|s| starts_with_ci(&s, "data:")) {
                    return;
                }
            }
            "picture" => {
                *self.picture.borrow_mut() = (true, String::new());
                return;
            }
            _ if !void_element(name) => self.picture.borrow_mut().0 = false,
            _ => {}
        }
        let env = &self.env;
        // Атрибуты запроса; `integrity` и `nonce` — только у скриптов и `link`.
        let sub = |url, script_or_link: bool| SubPreload {
            url,
            cross_origin: cross_origin(get("crossorigin").as_deref()),
            referrer_policy: get("referrerpolicy"),
            integrity: get("integrity").filter(|_| script_or_link),
            nonce: get("nonce").filter(|n| script_or_link && !n.is_empty() && !dangling_markup(tag)),
            fetch_priority: get("fetchpriority"),
            document_referrer_policy: self.referrer.get(),
            render_blocking: !self.in_body.get(),
            initiator: "link",
        };
        match name {
            // SVG `script` грузится по `href` (долг), MathML `script` — ничего.
            "script" if foreign.is_none() => {
                if let Some(url) = get("src").and_then(|s| self.resolve(&s)) {
                    let kind = crate::script_kind(get("type"), get("language"));
                    let (is_async, defer) = (get("async").is_some(), get("defer").is_some());
                    let mut sub = SubPreload { initiator: "script", ..sub(url, true) };
                    if kind == Some(crate::ScriptKind::Module) || is_async || defer {
                        sub.render_blocking = get("blocking").is_some_and(|b| b.split(is_html_space).any(|t| t == "render"));
                    }
                    self.out.borrow_mut().push(Preload::Script {
                        sub,
                        kind,
                        is_async,
                        defer,
                        nomodule: get("nomodule").is_some(),
                    });
                }
            }
            "img" => {
                let size = env.source_size(get("sizes").as_deref());
                let candidate = get("srcset").and_then(|s| best_fit_srcset(env.dpr, size, &s, false));
                let mut url = best_fit_scan(env.dpr, size, get("src").as_deref().unwrap_or(""), candidate);
                let picture = self.picture.borrow();
                if picture.0 && env.has_width() && !strip(&picture.1).is_empty() {
                    url = picture.1.clone();
                }
                if is_lazy(get("loading").as_deref()) {
                    return;
                }
                if let Some(url) = self.resolve(&url) {
                    self.out.borrow_mut().push(Preload::Image(SubPreload { render_blocking: false, initiator: "img", ..sub(url, false) }));
                }
            }
            "source" => {
                let mut picture = self.picture.borrow_mut();
                if !(picture.0 && env.has_width() && picture.1.is_empty()) {
                    return;
                }
                let size = env.source_size(get("sizes").as_deref());
                let matched = get("media").is_none_or(|m| env.media_matches(&m))
                    && get("type").is_none_or(|t| supported_image_type(&t));
                if matched {
                    let candidate = get("srcset").and_then(|s| best_fit_srcset(env.dpr, size, &s, false));
                    picture.1 = candidate.map(|c| c.url).unwrap_or_default();
                }
            }
            "link" => {
                let rel = get("rel").unwrap_or_default();
                let has = |t: &str| rel.split(is_html_space).any(|x| x.eq_ignore_ascii_case(t));
                let icon = has("icon") || has("apple-touch-icon") || has("apple-touch-icon-precomposed");
                let style = has("stylesheet") && !has("alternate") && !icon && !has("dns-prefetch");
                // `rel=preload` у сканера — долг (SPEC); с ним Blink `modulepreload` не смотрит.
                let module = has("modulepreload") && !has("preload");
                let matched = get("media").is_none_or(|m| env.media_matches(&m));
                let css = get("type").is_none_or(|t| t.is_empty() || content_type(&t).eq_ignore_ascii_case("text/css"));
                // Blink `ShouldPreloadLink`: условия таблицы стилей — и у `modulepreload` с ней.
                let preload = if style { css && get("disabled").is_none() } else { module };
                if !(matched && preload) {
                    return;
                }
                if let Some(url) = get("href").and_then(|h| self.resolve(&h)) {
                    let pre = if module {
                        Preload::Script {
                            sub: SubPreload { render_blocking: false, initiator: "other", ..sub(url, true) },
                            kind: Some(crate::ScriptKind::Module),
                            is_async: false,
                            defer: false,
                            nomodule: false,
                        }
                    } else {
                        Preload::Style(sub(url, true))
                    };
                    self.out.borrow_mut().push(pre);
                }
            }
            _ => {}
        }
    }
}

impl TokenSink for Scan {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let Token::TagToken(tag) = token else {
            return TokenSinkResult::Continue;
        };
        if tag.kind != TagKind::StartTag {
            self.end_tag(&tag.name);
            return TokenSinkResult::Continue;
        }
        self.start_tag(&tag);
        match tag.name {
            local_name!("script") => TokenSinkResult::RawData(RawKind::ScriptData),
            local_name!("style")
            | local_name!("xmp")
            | local_name!("iframe")
            | local_name!("noembed")
            | local_name!("noframes") => TokenSinkResult::RawData(RawKind::Rawtext),
            // Blink `HTMLTokenizer`: `noscript` — RAWTEXT только при флаге сценариев.
            local_name!("noscript") if self.scripting => TokenSinkResult::RawData(RawKind::Rawtext),
            local_name!("title") | local_name!("textarea") => TokenSinkResult::RawData(RawKind::Rcdata),
            local_name!("plaintext") => TokenSinkResult::Plaintext,
            _ => TokenSinkResult::Continue,
        }
    }
}

/// Сканер предзагрузки документа `html` окна `window` (без построения дерева): скрипты
/// (и `link rel=modulepreload`), таблицы стилей и изображения в порядке документа. Медиа-запросы и `srcset` — по профилю
/// окна (режим без quirks, как у сканера Blink). Документ без `<script`, `<link`, `<img`,
/// `<image` не сканируется.
pub fn preload_scan<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, crate::Window>, html: &str) -> Vec<Preload> {
    let has = |needle: &[u8]| html.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle));
    if ![&b"<script"[..], b"<link", b"<img", b"<image"].into_iter().any(has) {
        return Vec::new();
    }
    let env = crate::subresources::Env::cached(cx, window, false);
    let scripting = crate::frames::can_execute_scripts(cx, Some(window));
    let tok = Tokenizer::new(
        Scan {
            scripting,
            out: RefCell::new(Vec::new()),
            template: Cell::new(0),
            dsd: Cell::new(0),
            foreign: RefCell::new(Vec::new()),
            picture: RefCell::new((false, String::new())),
            env,
            doc_url: window.url(cx),
            base: RefCell::new(None),
            referrer: Cell::new(window.referrer_policy()),
            csp: Cell::new(false),
            in_body: Cell::new(false),
            meta_ch: RefCell::new(Vec::new()),
        },
        TokenizerOpts::default(),
    );
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    while !matches!(tok.feed(&input), TokenizerResult::Done) {}
    tok.end();
    // Blink `HTMLDocumentParser::ProcessPreloadData`: подсказки `meta` — до выпуска предзагрузок
    // (`ProcessMetaCH` с `is_doc_preloader`), и при CSP тоже.
    for (equiv, content) in tok.sink.meta_ch.take() {
        crate::client_hints_delegate::http_equiv(cx, window, &equiv, &content, true);
    }
    // Blink 157 без `AllowPreloadingWithCSPMetaTag` (экспериментальная): сканер встаёт на `meta`
    // с CSP (`html_preload_scanner.cc:1387`), найденное до неё остаётся в пачке, но
    // `HTMLDocumentParser::AllowPreloading` (`html_document_parser.cc:1582`, `:1834-1871`) после
    // первой такой `meta` не выпускает ни пачку, ни последующие. Разметка сканируется одной
    // пачкой — предзагрузок нет вовсе.
    if tok.sink.csp.get() {
        return Vec::new();
    }
    tok.sink.out.take()
}
