//! Частичная раскладка (ADR 137): после вставки, удаления, смены текста или стиля заново
//! строятся только боксы от корня пересборки до правок, раскладываются они, их предки и участники
//! блочных контекстов с плавающими; остальные боксы отвечают запомненной раскладкой (Blink:
//! `LayoutObject` живут между правками, `MarkContainerChainForLayout` помечает цепочку).
//!
//! Корень пересборки — ближайший к правке бокс элемента, блочный или атомарный, который
//! раскладывает детей потоком, flex или grid; при смене стиля — сам элемент, если его место среди соседей
//! прежнее. Под корнем боксы нетронутых элементов остаются прежними ([`Keep`]). Где равенство
//! полной раскладке не доказано — [`Refusal`], дальше полный путь.

use std::collections::HashSet;

use taffy::Display;
use untra_css::{PropertyId as P, Value, ValueId as K};
use untra_style::{ComputedStyle, Styles};

use crate::boxes::{BoxTree, GONE, Kind, Level, Node, VIEW};
use crate::convert::{self, BoxKind};
use crate::table::Role;
use crate::{Layout, LayoutTree, RetainedKey, ScrollbarHint, TextMeasure, Viewport};
use crate::{boxes, font_select, scrollbar};

/// Что изменилось в документе после раскладки. Номера `styled`, `children` и `natural` — новые.
#[derive(Clone, Copy, Debug, Default)]
pub struct Change<'a> {
    /// Номера элементов «старый → новый» (снятые — `None`); `None` — номера прежние.
    pub elements: Option<&'a [Option<u32>]>,
    /// То же для текстов (`Child::Text`).
    pub texts: Option<&'a [Option<u32>]>,
    /// Элементы, у которых сменился вычисленный стиль — свой или псевдоэлемента, в том числе
    /// видный только отрисовке. Потомков названного можно не называть.
    pub styled: &'a [u32],
    /// Элементы, у которых сменились дети в плоском дереве (родитель вставленного, снятого,
    /// переставленного), данные текста-ребёнка или атрибут, который читает раскладка.
    pub children: &'a [u32],
    /// Замещаемые элементы с новым собственным размером, как у [`crate::relayout_natural`].
    pub natural: &'a [u32],
}

/// Почему правку раскладывает полный путь.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// Дерева прошлой раскладки нет: уже взято или создано на другом потоке.
    Tree,
    /// Сборка зависит от размера окна (quirks-высота `html`/`body`, вертикальное письмо).
    Window,
    /// Правка `html`, стиля `body` или детей `html`: `overflow` и `direction` уходят окну. Боксы
    /// верхнего слоя появились или исчезли.
    Root,
    /// Дети `-webkit-box`: он не перенесён, сборка приближённая (`SPEC.md`).
    Items,
    /// Часть таблицы, бокс внутри таблицы со схлопнутыми рамками.
    Table,
    /// Внутри многоколоночного контейнера или он сам.
    Columns,
    /// Вертикальный режим письма в новом поддереве.
    Vertical,
    /// Правка меняет счётчики, пункты списка или кавычки либо собирает заново бокс, чьё
    /// содержимое от них зависит.
    Generated,
    /// Внутри `fieldset`, `details`, поля формы или `ruby`.
    Special,
    /// Мёртвых боксов или выражений `calc()` больше, чем живых.
    Garbage,
    /// Элемент стал или перестал быть замещаемым без правки, которая его пересобирает.
    Replaced,
    /// Снятый элемент или текст остался в дереве: правка описана не полностью.
    Stale,
}

impl Refusal {
    /// Все причины в порядке `Refusal as usize`.
    pub const ALL: [Refusal; 12] = [
        Refusal::Tree,
        Refusal::Window,
        Refusal::Root,
        Refusal::Items,
        Refusal::Table,
        Refusal::Columns,
        Refusal::Vertical,
        Refusal::Generated,
        Refusal::Special,
        Refusal::Garbage,
        Refusal::Replaced,
        Refusal::Stale,
    ];
}

impl ScrollbarHint {
    /// Подсказка с новыми номерами элементов (`Change::elements`); полосы снятых уходят.
    pub fn renumbered(&self, elements: &[Option<u32>]) -> ScrollbarHint {
        ScrollbarHint {
            window: self.window,
            elements: self
                .elements
                .iter()
                .filter_map(|(&i, &kept)| Some((elements.get(i as usize).copied().flatten()?, kept)))
                .collect(),
        }
    }
}

/// Раскладка документа после правки `change` из дерева боксов прошлой раскладки `prev`; окно,
/// шрифты, язык и режим документа — прежние (их смена — полная раскладка, решает вызывающий).
/// Результат тот же, что у [`crate::layout_with_hint`] с подсказкой прошлой раскладки в новых
/// номерах ([`ScrollbarHint::renumbered`]). `Err` — нужна полная раскладка; дерево `prev` взято в
/// любом случае.
pub fn relayout_partial<T: LayoutTree>(
    prev: &mut Layout,
    tree: &T,
    styles: &mut Styles,
    viewport: Viewport,
    text: &dyn TextMeasure,
    change: &Change<'_>,
) -> Result<Layout, Refusal> {
    let _t = untra_gfx::stages::span(untra_gfx::stages::Stage::Layout);
    let out = attempt(prev, tree, styles, viewport, text, change);
    crate::counts::add(|c| match &out {
        Ok(_) => c.partials += 1,
        Err(why) => c.refusals[*why as usize] += 1,
    });
    out
}

fn attempt<T: LayoutTree>(
    prev: &mut Layout,
    tree: &T,
    styles: &mut Styles,
    viewport: Viewport,
    text: &dyn TextMeasure,
    change: &Change<'_>,
) -> Result<Layout, Refusal> {
    let retained = prev.retained.take().and_then(RetainedKey::take).ok_or(Refusal::Tree)?;
    // Отказ, для которого довольно прежних боксов, — до подъёма дерева: полная его не использует.
    if retained.viewport_bound {
        return Err(Refusal::Window);
    }
    let _fonts = font_select::Pass::begin();
    let mut start = None;
    if !(change.styled.is_empty() && change.children.is_empty()) {
        if retained.crowded() {
            return Err(Refusal::Garbage);
        }
        let old = Boxes {
            tree,
            nodes: &retained.nodes,
            parent: &retained.parent,
            numbers: change.elements,
        };
        start = Some(Start::of(&old, styles, change)?);
    }
    let hint = match change.elements {
        Some(map) => prev.scrollbar_hint.renumbered(map),
        None => prev.scrollbar_hint.clone(),
    };
    let (bars, bar_left) = crate::window_bars(tree, styles, &hint);
    let window = scrollbar::Window::new(viewport, bars.as_ref(), bar_left);
    let mut b = BoxTree::resume(tree, text, &hint, *retained);
    b.renumber(change.elements, change.texts);
    if !b.restart(styles, window.inner) {
        return Err(Refusal::Window);
    }
    if let Some(start) = start {
        splice(&mut b, styles, start, change)?;
    }
    if b.stale() {
        return Err(Refusal::Stale);
    }
    if !change.natural.is_empty() && !b.renatural(change.natural) {
        return Err(Refusal::Replaced);
    }
    Ok(crate::finish(tree, styles, viewport, text, &hint, b, bars, bar_left))
}

/// Дерево боксов для чтения: сохранённое — элементы в нём ещё под прежними номерами, `numbers`
/// переводит их в новые, — или поднятое.
struct Boxes<'b, T> {
    tree: &'b T,
    nodes: &'b [Node],
    parent: &'b [usize],
    numbers: Option<&'b [Option<u32>]>,
}

impl<'b, T: LayoutTree> Boxes<'b, T> {
    fn resumed(b: &'b BoxTree<'_, T>) -> Self {
        Boxes {
            tree: b.tree,
            nodes: &b.nodes,
            parent: &b.parent,
            numbers: None,
        }
    }

    /// Номер элемента бокса в документе; `None` — элемент снят.
    fn number(&self, idx: u32) -> Option<u32> {
        match self.numbers {
            Some(map) => map.get(idx as usize).copied().flatten(),
            None => (idx != GONE).then_some(idx),
        }
    }

    /// Боксы предков `n` до бокса окна включительно.
    fn above(&self, n: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(n), |&k| (k != VIEW).then(|| self.parent[k])).skip(1)
    }
}

/// Корни пересборки, найденные по сохранённому дереву.
struct Start {
    at: Slots,
    roots: Vec<usize>,
}

impl Start {
    fn of<T: LayoutTree>(
        b: &Boxes<'_, T>,
        styles: &mut Styles,
        change: &Change<'_>,
    ) -> Result<Start, Refusal> {
        let at = Slots::of(b);
        let mut roots: Vec<usize> = Vec::new();
        for &e in change.children {
            roots.extend(at.container(b, styles, e)?);
        }
        for &e in change.styled {
            roots.extend(at.styled(b, styles, e)?);
        }
        // Стиль наследует и верхний слой, а сборка предка его боксов не касается.
        roots.extend(crate::top_layer::heirs(b.tree, change.styled).filter_map(|t| at.get(t)));
        outermost(b, &mut roots);
        for &r in &roots {
            admit(b, r)?;
        }
        at.generated(b, &roots, change)?;
        Ok(Start { at, roots })
    }
}

/// Что пересборка берёт прежним (Blink: `LayoutObject` нетронутых детей живут и переходят в новые
/// анонимные обёртки): боксы элементов, которых правка не называет ни прямо, ни через потомков.
pub(crate) struct Keep {
    pub(crate) at: Slots,
    /// Названные правкой элементы и их предки.
    touched: HashSet<u32>,
    /// Элементы с новым стилем: их поддеревья собираются целиком.
    styled: HashSet<u32>,
    /// Прежние боксы, взятые последней пересборкой.
    pub(crate) taken: HashSet<usize>,
    /// Элементы, собранные заново с прежним стилем у прежнего родителя.
    within: HashSet<u32>,
    /// Сняты плавающие.
    pub(crate) floats: bool,
    /// Боксы, от которых зависит нумерация, сняты, добавлены или переставлены.
    renumbered: bool,
}

impl Keep {
    fn new<T: LayoutTree>(b: &BoxTree<'_, T>, at: Slots, change: &Change<'_>) -> Keep {
        // Замещаемым или обычным элемент делает новая сборка.
        let natural = change.natural.iter().filter(|&&e| {
            at.get(e).is_some_and(|n| b.nodes[n].replaced.is_some() != b.tree.replaced(e).is_some())
        });
        let mut touched = HashSet::new();
        for &e in change.styled.iter().chain(change.children).chain(natural) {
            let mut up = Some(e);
            while let Some(x) = up {
                touched.insert(x);
                up = b.tree.parent(x);
            }
        }
        Keep {
            at,
            touched,
            styled: change.styled.iter().copied().collect(),
            taken: HashSet::new(),
            within: HashSet::new(),
            floats: false,
            renumbered: false,
        }
    }
}

/// Откуда бокс элемента при сборке.
pub(crate) enum Reuse {
    /// Прежний бокс с поддеревом и запомненными раскладками.
    Kept(usize),
    /// Новый; прежними могут быть боксы потомков.
    Within,
    /// Новый вместе со всем поддеревом.
    Nothing,
}

impl<T: LayoutTree> BoxTree<'_, T> {
    /// Откуда бокс элемента `idx` в детях бокса `parent`. Прежний бокс годится, если правка его не
    /// касается, стиль тот же, а родитель — бокс прежнего элемента, который раскладывает детей
    /// потоком: сборка элемента зависит ещё только от стиля и вида родителя.
    pub(crate) fn reuse(&mut self, styles: &mut Styles, idx: u32, parent: usize) -> Reuse {
        let Some(keep) = &self.keep else {
            return Reuse::Within;
        };
        if keep.styled.contains(&idx) {
            return Reuse::Nothing;
        }
        // Бокса не было: у нового элемента и у `display: contents` о детях судят их боксы.
        let Some(n) = keep.at.get(idx) else {
            return Reuse::Within;
        };
        let Kind::Element { idx: own, pseudo: None, cs, .. } = &self.nodes[n].kind else {
            return Reuse::Nothing;
        };
        // У другого родителя другие и счётчики.
        let moved = self.host(self.parent[n]) != self.host(parent);
        let style = styles.resolve(self.tree, idx);
        if *own != idx || moved || !(std::sync::Arc::ptr_eq(&style, cs) || style == *cs) {
            return Reuse::Nothing;
        }
        let part = self.nodes[n].table.as_deref().is_some_and(|t| t.role != Role::Table);
        let touched = keep.touched.contains(&idx);
        if touched || part || self.in_columns() || !self.flows(parent) {
            if let Some(keep) = &mut self.keep {
                keep.within.insert(idx);
            }
            return Reuse::Within;
        }
        if let Some(keep) = &mut self.keep {
            keep.taken.insert(n);
        }
        Reuse::Kept(n)
    }

    /// Раскладывает ли бокс элемента `n` детей потоком без особой сборки.
    fn flows(&self, n: usize) -> bool {
        let node = &self.nodes[n];
        let Kind::Element { pseudo: None, cs, .. } = &node.kind else {
            return false;
        };
        matches!(node.style.display, Display::Block | Display::FlowRoot)
            && node.table.is_none()
            && node.multicol.is_none()
            && node.form.is_none()
            && !node.fieldset
            && !webkit_box(cs)
            && convert::ruby(cs).is_none()
    }

    /// Прежнее поддерево `old` против собранного `new`: те же ли в нём боксы, от которых зависит
    /// нумерация, в том же ли порядке и у тех же ли родителей.
    pub(crate) fn compare(&mut self, old: usize, new: usize) {
        let (was, counted) = numbering(&self.nodes, old);
        let (now, counts) = numbering(&self.nodes, new);
        let renumbered =
            (counted || counts) && (was != now || self.hides_order(old) || self.hides_order(new));
        if let Some(keep) = &mut self.keep {
            keep.renumbered |= renumbered;
        }
    }

    /// Не виден ли под `n` порядок документа у боксов нумерации: счётчики идут по нему (CSS Lists 3
    /// §4), а дети flex- и grid-контейнера стоят по `order`. При равном `order` порядок прежний, а
    /// внутри взятых боксов он правкой не тронут.
    fn hides_order(&self, n: usize) -> bool {
        let taken = |k: &usize| self.keep.as_ref().is_some_and(|keep| keep.taken.contains(k));
        let mut stack = vec![n];
        while let Some(k) = stack.pop() {
            if taken(&k) {
                continue;
            }
            let node = &self.nodes[k];
            let order = |&c: &usize| self.nodes[c].order;
            if matches!(node.style.display, Display::Flex | Display::Grid)
                && node.children.windows(2).any(|w| order(&w[0]) != order(&w[1]))
            {
                let mut orders = node.children.iter().filter(|&&c| numbers(&self.nodes, c)).map(order);
                let first = orders.next();
                if orders.any(|o| Some(o) != first) {
                    return true;
                }
            }
            stack.extend(&node.children);
        }
        false
    }

    /// Боксы под `r`, собранные этой правкой, и он сам.
    fn fresh(&self, r: usize) -> Vec<usize> {
        let mut out = vec![r];
        let mut i = 0;
        while let Some(&k) = out.get(i) {
            out.extend(self.nodes[k].children.iter().filter(|&&c| self.is_built(c)));
            i += 1;
        }
        out
    }
}

/// Боксы поддерева `n`, меняющие счётчики, в порядке документа — элемент, признак псевдоэлемента и
/// элемент, в боксе которого стоит: счётчик виден следующим соседям и их потомкам, поэтому у
/// другого родителя он действует на другие боксы при том же порядке. Второе — есть ли среди них
/// не только списки ([`Node::list`]).
fn numbering(nodes: &[Node], n: usize) -> (Vec<(u32, bool, Option<u32>)>, bool) {
    let mut out = Vec::new();
    let mut counted = false;
    let mut stack = vec![(n, None)];
    while let Some((k, host)) = stack.pop() {
        let own = ordered(&nodes[k].kind);
        counted |= own;
        let mut inner = host;
        if let Kind::Element { idx, pseudo, .. } = nodes[k].kind {
            if own || nodes[k].list {
                out.push((idx, pseudo.is_some(), host));
            }
            if pseudo.is_none() {
                inner = Some(idx);
            }
        } else if let Kind::Break { idx, .. } = nodes[k].kind
            && own
        {
            out.push((idx, false, host));
        }
        stack.extend(nodes[k].children.iter().rev().map(|&c| (c, inner)));
    }
    (out, counted)
}

/// Есть ли в поддереве `n` боксы, которые перечисляет [`numbering`].
fn numbers(nodes: &[Node], n: usize) -> bool {
    boxes::subtree(nodes, n).iter().any(|&k| ordered(&nodes[k].kind) || nodes[k].list)
}

/// Вложенные корни входят в пересборку верхнего.
fn outermost<T: LayoutTree>(b: &Boxes<'_, T>, roots: &mut Vec<usize>) {
    let all: HashSet<usize> = roots.iter().copied().collect();
    roots.retain(|&r| !b.above(r).any(|a| all.contains(&a)));
    roots.sort_unstable();
    roots.dedup();
}

/// Боксы затронутых поддеревьев построены заново и вставлены на место.
fn splice<T: LayoutTree>(
    b: &mut BoxTree<'_, T>,
    styles: &mut Styles,
    start: Start,
    change: &Change<'_>,
) -> Result<(), Refusal> {
    let Start { at, mut roots } = start;
    let keep = Keep::new(b, at, change);
    b.open(keep);
    let mut admitted: HashSet<usize> = roots.iter().copied().collect();
    let mut done: HashSet<usize> = HashSet::new();
    loop {
        outermost(&Boxes::resumed(b), &mut roots);
        let Some(&r) = roots.iter().find(|r| !done.contains(r)) else {
            break;
        };
        // Корень, поднятый к родителю.
        if admitted.insert(r) {
            admit(&Boxes::resumed(b), r)?;
        }
        let Kind::Element { idx, .. } = b.nodes[r].kind else {
            return Err(Refusal::Stale);
        };
        if b.rebuild(styles, r)? {
            if b.keep.as_ref().is_some_and(|k| k.renumbered) {
                return Err(Refusal::Generated);
            }
            done.insert(r);
            continue;
        }
        // Бокс исчез или сменил место среди соседей: собирается родитель.
        roots.retain(|&x| x != r);
        let up = b.tree.parent(idx).ok_or(Refusal::Root)?;
        let at = &b.keep.as_ref().ok_or(Refusal::Stale)?.at;
        roots.push(at.container(&Boxes::resumed(b), styles, up)?.ok_or(Refusal::Stale)?);
    }
    if roots.is_empty() {
        return Ok(());
    }
    // `::backdrop` пересобран вместе со своим элементом.
    let backdrops: Vec<usize> = roots.iter().filter_map(|&r| b.backdrop_of(r)).collect();
    roots.extend(backdrops);
    let fresh: Vec<usize> = roots.iter().flat_map(|&r| b.fresh(r)).collect();
    accept(b, &fresh)?;
    let floats = b.keep.as_ref().is_some_and(|k| k.floats);
    b.graft(&roots, &fresh, floats);
    Ok(())
}

/// Можно ли пересобирать `r`: он сам и его предки.
fn admit<T: LayoutTree>(b: &Boxes<'_, T>, r: usize) -> Result<(), Refusal> {
    if b.nodes[r].multicol.is_some() {
        return Err(Refusal::Columns);
    }
    for a in b.above(r) {
        let node = &b.nodes[a];
        if node.multicol.is_some() {
            return Err(Refusal::Columns);
        }
        if node.table.as_deref().is_some_and(|t| t.role == Role::Table && t.collapse) {
            return Err(Refusal::Table);
        }
        let named = if let Kind::Element { idx, cs, .. } = &node.kind {
            let e = b.number(*idx).ok_or(Refusal::Stale)?;
            convert::ruby(cs).is_some()
                || b.tree.is_html_element(e) && b.tree.local_name(e) == "details"
        } else {
            false
        };
        if node.fieldset || node.form.is_some() || named {
            return Err(Refusal::Special);
        }
    }
    // Место верхнего слоя среди пунктов и счётчиков по боксам не видно ([`BoxTree::compare`]):
    // перестановка сменила бы номера.
    if let Kind::Element { idx, .. } = b.nodes[r].kind {
        let top = counted_top_layer(b, b.number(idx).ok_or(Refusal::Stale)?);
        if top > 1 || top == 1 && counted(b, r) {
            return Err(Refusal::Generated);
        }
    }
    Ok(())
}

/// Есть ли под боксом `n` боксы, от которых зависит нумерация или которые зависят от неё.
fn counted<T: LayoutTree>(b: &Boxes<'_, T>, n: usize) -> bool {
    boxes::subtree(b.nodes, n).iter().any(|&k| ordered(&b.nodes[k].kind))
}

/// Сколько таких боксов верхнего слоя у потомков элемента `e`: в документе они под ним, а в дереве
/// боксов — у окна.
fn counted_top_layer<T: LayoutTree>(b: &Boxes<'_, T>, e: u32) -> usize {
    let inside: Vec<u32> = crate::top_layer::heirs(b.tree, &[e]).collect();
    if inside.is_empty() {
        return 0;
    }
    let own = |n: usize| {
        matches!(b.nodes[n].kind, Kind::Element { idx, .. }
            if b.number(idx).is_some_and(|t| inside.contains(&t)))
    };
    b.nodes[VIEW].children.iter().filter(|&&n| own(n) && counted(b, n)).count()
}

/// Годятся ли новые боксы `fresh`.
fn accept<T: LayoutTree>(b: &BoxTree<'_, T>, fresh: &[usize]) -> Result<(), Refusal> {
    let within = |idx: &u32| b.keep.as_ref().is_some_and(|k| k.within.contains(idx));
    for &n in fresh {
        let kind = &b.nodes[n].kind;
        // Номер в содержимом нового бокса посчитан без прежних соседей. `counter-*` сами по себе
        // собранному на прежнем месте не мешают: содержимое остальных от них уже посчитано.
        if ordered(kind)
            && !matches!(kind, Kind::Element { idx, cs, pseudo, .. }
                if within(idx) && !numbered(cs, pseudo.is_some()))
        {
            return Err(Refusal::Generated);
        }
        if matches!(kind, Kind::Element { cs, .. } if convert::vertical_writing(cs)) {
            return Err(Refusal::Vertical);
        }
    }
    Ok(())
}

/// Бокс, чьё содержимое или счёт зависят от порядка всего документа: пункт списка, `counter-*`,
/// `counter()` и кавычки в `content`.
fn ordered(kind: &Kind) -> bool {
    let (cs, pseudo) = match kind {
        Kind::Element { cs, pseudo, .. } => (cs, pseudo.is_some()),
        Kind::Break { cs, .. } => (cs, false),
        _ => return false,
    };
    numbered(cs, pseudo)
        || [P::CounterReset, P::CounterIncrement, P::CounterSet]
            .iter()
            .any(|&p| matches!(cs.get(p), Some(Value::List(..))))
}

/// Содержимое бокса зависит от порядка документа: пункт списка, `counter()` или кавычки.
fn numbered(cs: &ComputedStyle, pseudo: bool) -> bool {
    crate::pseudo_box::list_item(cs).is_some()
        || pseudo && cs.get(P::Content).is_some_and(counts)
}

/// `counter()`, `counters()` или кавычка в значении `content`.
fn counts(v: &Value) -> bool {
    match v {
        Value::List(_, l) => l.iter().any(counts),
        Value::Function(f, _) => matches!(f, K::Counter | K::Counters),
        Value::Ident(k) => {
            matches!(k, K::OpenQuote | K::CloseQuote | K::NoOpenQuote | K::NoCloseQuote)
        }
        _ => false,
    }
}

fn webkit_box(cs: &ComputedStyle) -> bool {
    matches!(cs.get(P::Display), Some(Value::Ident(K::WebkitBox | K::WebkitInlineBox)))
}

/// Боксы элементов по номеру элемента.
pub(crate) struct Slots(Vec<Option<usize>>);

impl Slots {
    fn of<T: LayoutTree>(b: &Boxes<'_, T>) -> Slots {
        let mut v = Slots(Vec::new());
        for (n, node) in b.nodes.iter().enumerate() {
            // Снятые элементы новым номером не названы.
            if let Kind::Element { idx, pseudo: None, .. } = node.kind
                && let Some(e) = b.number(idx)
            {
                v.set(e, n);
            }
        }
        v
    }

    pub(crate) fn set(&mut self, e: u32, n: usize) {
        let i = e as usize;
        if self.0.len() <= i {
            self.0.resize(i + 1, None);
        }
        self.0[i] = Some(n);
    }

    /// Отказы из-за нумерации, видные до сборки: полная раскладка дерево не использует.
    fn generated<T: LayoutTree>(
        &self,
        b: &Boxes<'_, T>,
        roots: &[usize],
        change: &Change<'_>,
    ) -> Result<(), Refusal> {
        let element = |n: usize| match &b.nodes[n].kind {
            Kind::Element { idx, pseudo: None, .. } => b.number(*idx),
            _ => None,
        };
        for &e in change.children {
            let Some(n) = self.get(e) else {
                continue;
            };
            // Счётчик `list-item` заводит `ol` по имени тега (`Counters::list_item`), и он виден
            // следующим соседям: начало зависит от атрибутов `start` и `reversed`.
            if b.tree.is_html_element(e) && b.tree.local_name(e) == "ol" {
                let seen = b.above(n).find(|&a| element(a).is_some()).unwrap_or(VIEW);
                if counted(b, seen) || element(seen).is_some_and(|s| counted_top_layer(b, s) > 0) {
                    return Err(Refusal::Generated);
                }
            }
            // Пункты списка от корня пересборки до правки собираются заново.
            let mut a = n;
            loop {
                if matches!(&b.nodes[a].kind, Kind::Element { cs, pseudo, .. } if numbered(cs, pseudo.is_some())) {
                    return Err(Refusal::Generated);
                }
                if a == VIEW || roots.contains(&a) {
                    break;
                }
                a = b.parent[a];
            }
        }
        if change.styled.iter().filter_map(|&e| self.get(e)).any(|n| counted(b, n)) {
            return Err(Refusal::Generated);
        }
        Ok(())
    }

    pub(crate) fn get(&self, e: u32) -> Option<usize> {
        self.0.get(e as usize).copied().flatten()
    }

    /// Корень пересборки при правке детей элемента `e`: его бокс или ближайший нестрочный выше.
    /// Обёртки текста и порядок `order` flex- и grid-контейнер собирает по всем детям сам
    /// (`BoxTree::close_box`; Blink `FlexChildIterator`, `LayoutGrid::AddChild`), а его размер,
    /// базовую линию и дорожки внешней сетки пересчитывают предки: они раскладываются заново до
    /// окна. `None` — `e` в `display: none`, боксов у правки нет.
    fn container<T: LayoutTree>(
        &self,
        b: &Boxes<'_, T>,
        styles: &mut Styles,
        mut e: u32,
    ) -> Result<Option<usize>, Refusal> {
        loop {
            let root = b.tree.document_element() == Some(e);
            if let Some(n) = self.get(e) {
                let node = &b.nodes[n];
                let Kind::Element { level, cs, .. } = &node.kind else {
                    return Err(Refusal::Stale);
                };
                if root {
                    return Err(Refusal::Root);
                }
                if node.table.is_some() {
                    return Err(Refusal::Table);
                }
                if *level != Level::Inline {
                    if webkit_box(cs) {
                        return Err(Refusal::Items);
                    }
                    return Ok(Some(n));
                }
            } else if matches!(convert::box_kind(&styles.resolve(b.tree, e), root), BoxKind::None) {
                return Ok(None);
            }
            e = b.tree.parent(e).ok_or(Refusal::Root)?;
        }
    }

    /// Корень пересборки при смене стиля `e`: его бокс, если он не строчный, иначе — контейнер.
    fn styled<T: LayoutTree>(
        &self,
        b: &Boxes<'_, T>,
        styles: &mut Styles,
        e: u32,
    ) -> Result<Option<usize>, Refusal> {
        if b.tree.document_element() == Some(e) || crate::first_body(b.tree) == Some(e) {
            return Err(Refusal::Root);
        }
        if let Some(n) = self.get(e) {
            if b.nodes[n].table.is_some() {
                return Err(Refusal::Table);
            }
            if !matches!(b.nodes[n].kind, Kind::Element { level: Level::Inline, .. }) {
                return Ok(Some(n));
            }
        }
        self.container(b, styles, b.tree.parent(e).ok_or(Refusal::Root)?)
    }
}
