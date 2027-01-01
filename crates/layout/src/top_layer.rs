//! Верхний слой документа ([`LayoutTree::top_layer`]; CSS Positioned Layout 4 §3): бокс элемента и
//! его `::backdrop` — дети окна, а не родителя по дереву (Blink
//! `LayoutTreeBuilderForElement::ParentLayoutObject`, layout_tree_builder.cc). Содержащие блоки,
//! отсечения, прокрутка, преобразования и группы предков их не касаются; рисуются они после
//! контекста корня, по списку. Стили наследуются от родителя по дереву.

use taffy::{Display, LayoutOutput, Line, Position, Style};
use untra_style::{Pseudo, Styles};

use crate::boxes::{BoxTree, Kind, VIEW};
use crate::convert::{self, BoxKind};
use crate::generated::Owner;
use crate::{Child, Layout, LayoutTree};

/// Признак номера бокса `::backdrop`: остальное — номер хозяина. Элементов столько не бывает.
const BACKDROP: u32 = 1 << 30;

/// Номер бокса `::backdrop` элемента `host` в таблицах [`Layout`].
pub(crate) fn backdrop(host: u32) -> u32 {
    host | BACKDROP
}

/// `::backdrop`; номера прочих псевдоэлементов (`generated.rs`) занимают и этот разряд.
pub(crate) fn is_backdrop(el: u32) -> bool {
    !Layout::is_pseudo(el) && el & BACKDROP != 0
}

/// Хозяин `::backdrop`, у остальных — сам элемент.
pub(crate) fn host(el: u32) -> u32 {
    if is_backdrop(el) { el & !BACKDROP } else { el }
}

/// Бокс `el` строится ребёнком окна. Корень документа — всегда на своём месте.
pub(crate) fn contains<T: LayoutTree>(tree: &T, el: u32) -> bool {
    let list = tree.top_layer();
    !list.is_empty() && list.contains(&el) && tree.document_element() != Some(el)
}

/// Родитель `el` для раскладки: у верхнего слоя — окно (`None`), у остальных — по плоскому дереву.
pub(crate) fn parent<T: LayoutTree>(tree: &T, el: u32) -> Option<u32> {
    if is_backdrop(el) || contains(tree, el) { None } else { tree.parent(el) }
}

/// Элементы верхнего слоя, до которых доходит сборка поддерева `el`: вложенные друг в друга — без
/// внутренних.
pub(crate) fn below<T: LayoutTree>(tree: &T, el: u32) -> impl Iterator<Item = u32> {
    let above = move |t: u32| std::iter::successors(tree.parent(t), |&p| parent(tree, p)).any(|a| a == el);
    tree.top_layer().iter().copied().filter(move |&t| above(t))
}

/// Элементы верхнего слоя, у которых среди предков в плоском дереве есть `els`.
pub(crate) fn heirs<T: LayoutTree>(tree: &T, els: &[u32]) -> impl Iterator<Item = u32> {
    let above = |t: u32| std::iter::successors(tree.parent(t), |&p| tree.parent(p)).any(|a| els.contains(&a));
    tree.top_layer().iter().copied().filter(move |&t| above(t))
}

/// `display` бокса верхнего слоя: `contents` — `block` (Blink `StyleAdjuster::AdjustComputedStyle`).
pub(crate) fn box_kind(kind: BoxKind) -> BoxKind {
    match kind {
        BoxKind::Contents => BoxKind::Box(Display::Block),
        k => k,
    }
}

/// `position` бокса верхнего слоя: всё, кроме `fixed`, — `absolute` (там же).
pub(crate) fn position(s: &mut Style) {
    if !s.position.is_out_of_flow() {
        s.position = Position::Absolute;
    }
}

impl<T: LayoutTree> BoxTree<'_, T> {
    /// Боксы `::backdrop` и самого элемента `idx` верхнего слоя — в детей окна.
    pub(crate) fn top_layer_boxes(&mut self, styles: &mut Styles, idx: u32) {
        // Колонки предков содержимое не делят.
        let columns = std::mem::take(&mut self.columns);
        if self.shown(styles, idx)
            && let Some(style) = styles.pseudo_matched(self.tree, idx, Pseudo::Backdrop)
        {
            self.build_backdrop(idx, &style);
        }
        if !self.skipped(styles, idx) {
            self.element(styles, idx, VIEW, false, &mut None);
        }
        self.columns = columns;
    }

    /// У элемента верхнего слоя `idx` есть бокс.
    fn shown(&self, styles: &mut Styles, idx: u32) -> bool {
        let kind = convert::box_kind(&styles.resolve(self.tree, idx), false);
        !matches!(kind, BoxKind::None) && !self.boxless(idx, true) && !self.skipped(styles, idx)
    }

    /// Элемент — в пропущенном содержимом предка (`content-visibility: hidden`, закрытый
    /// `details`): бокса у элемента верхнего слоя там нет.
    fn skipped(&self, styles: &mut Styles, idx: u32) -> bool {
        let mut child = idx;
        while let Some(p) = self.tree.parent(child) {
            if convert::skips_contents(&styles.resolve(self.tree, p)) || self.in_closed_details(p, child) {
                return true;
            }
            child = p;
        }
        false
    }

    /// Ребёнок `child` — в слоте закрытого `details` (`p`), а не его `summary`.
    fn in_closed_details(&self, p: u32, child: u32) -> bool {
        let html = |e: u32, name: &str| self.tree.is_html_element(e) && self.tree.local_name(e) == name;
        let summary = |c: Child| match c {
            Child::Element(e) if html(e, "summary") => Some(e),
            _ => None,
        };
        html(p, "details")
            && self.tree.attribute(p, "open").is_none()
            && self.tree.children(p).find_map(summary) != Some(child)
    }

    /// Обход сборки дошёл до элемента верхнего слоя `idx`.
    pub(crate) fn reach_top_layer(&mut self, styles: &mut Styles, idx: u32) {
        if self.met_top_layer.is_none() {
            return self.top_layer_boxes(styles, idx);
        }
        let boxed = self.shown(styles, idx);
        self.met_top_layer.iter_mut().filter(|_| boxed).for_each(|met| met.push(idx));
    }

    /// Пересборка поддерева `el` встретила те элементы верхнего слоя `met`, чьи боксы есть.
    pub(crate) fn keeps_top_layer(&self, el: u32, met: &[u32]) -> bool {
        let boxed = |t: u32| {
            let own = |&n: &usize| matches!(self.nodes[n].kind, Kind::Element { idx, pseudo: None, .. } if idx == t);
            self.nodes[VIEW].children.iter().any(own)
        };
        // В бокс, взятый прежним, сборка не заходит: там всё как было.
        let kept = |t: u32| {
            let taken = |a: u32| self.keep.as_ref().is_some_and(|k| k.at.get(a).is_some_and(|n| k.taken.contains(&n)));
            std::iter::successors(self.tree.parent(t), |&p| parent(self.tree, p)).take_while(|&a| a != el).any(taken)
        };
        below(self.tree, el).all(|t| met.contains(&t) == boxed(t) || kept(t))
    }

    /// Статическое место боксов верхнего слоя — начало окна, а не конец `html` (Chrome 157).
    pub(crate) fn top_layer_static(&self, n: usize, out: &mut LayoutOutput) {
        let top = if n == VIEW { self.nodes[VIEW].children.get(1..) } else { None };
        let Some(top) = top.filter(|top| !top.is_empty()) else { return };
        for c in out.oof_candidates.as_mut_slice() {
            if top.contains(&usize::from(c.node)) {
                c.static_position.y.area = Line { start: 0.0, end: 0.0 };
            }
        }
    }

    /// Бокс `::backdrop` элемента верхнего слоя с боксом `n`.
    pub(crate) fn backdrop_of(&self, n: usize) -> Option<usize> {
        let Kind::Element { idx: host, .. } = self.nodes[n].kind else { return None };
        let own = |&k: &usize| matches!(self.nodes[k].kind, Kind::Element { idx, pseudo: Some(part), .. } if idx == host && part.owner == Owner::Backdrop);
        self.nodes[VIEW].children.iter().copied().find(own)
    }
}

impl Layout {
    /// Боксы верхнего слоя с боксом: `::backdrop` — прямо перед своим элементом. Каждый — контекст
    /// наложения вне контекста корня, `z-index` на место не влияет.
    pub(crate) fn top_layer_contexts<T: LayoutTree>(&self, tree: &T) -> Vec<u32> {
        let shown = |el: &u32| contains(tree, *el) && self.boxes.contains_key(el);
        let pair = |&el: &u32| [backdrop(el), el];
        let list = tree.top_layer().iter().filter(|el| shown(el)).flat_map(pair);
        list.filter(|el| self.boxes.contains_key(el)).collect()
    }
}
