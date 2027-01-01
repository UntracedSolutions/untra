//! Память прохода CSS-анимаций: у кого есть `animation-name` и чей стиль с прошлой проверки мог
//! смениться.
//!
//! Blink узнаёт о нём при пересчёте стиля самого элемента (`StyleResolver::ResolveStyle` →
//! `CSSAnimations::CalculateAnimationUpdate`). Здесь стили считаются лениво, поэтому учёт хранит
//! моменты сбросов ([`Watch::own`], [`Watch::subtree`], [`Watch::all`]) и проверок и смотрит только
//! элементы, чей стиль с прошлой проверки мог смениться; остальные носители — из памяти. Стиль с тем
//! же `Arc` потомков не меняет.

use super::css::Shown;
use std::collections::BTreeSet;
use std::sync::Arc;
use untra_css::{PropertyId, Value, ValueId};
use untra_style::{ComputedStyle, Pseudo, StyleTree, Styles};

/// Псевдоэлементы с анимациями, в порядке обхода.
pub(crate) const PSEUDOS: [Pseudo; 4] = [Pseudo::Marker, Pseudo::Before, Pseudo::After, Pseudo::Backdrop];

/// `display: none`.
pub(crate) fn off(s: &ComputedStyle) -> bool {
    matches!(s.get(PropertyId::Display), Some(Value::Ident(ValueId::None)))
}

fn base(s: &Arc<ComputedStyle>) -> &ComputedStyle {
    s.base_style().unwrap_or(s)
}

/// Элемент (`pseudo` — `None`) или его псевдоэлемент с `animation-name`.
pub(crate) struct Carrier {
    pub(crate) pseudo: Option<Pseudo>,
    /// Стиль без анимаций.
    pub(crate) base: Arc<ComputedStyle>,
    pub(crate) shown: Shown,
}

/// Последняя проверка элемента и сбросы после неё (моменты [`Watch::clock`]).
#[derive(Default)]
struct Seen {
    at: u64,
    /// Сброс стиля самого элемента и его псевдоэлементов.
    own: u64,
    /// Стиль сменился: стили детей могли смениться.
    kids: u64,
    /// Сброс поддерева.
    sub: u64,
    /// Элемент или предок `display: none` с учётом анимаций: стили потомков не считаются.
    hidden: bool,
    /// Бокса нет по стилю без анимаций или из-за предка.
    boxless: bool,
    /// Псевдоэлементы ещё не проверены.
    due: bool,
    style: Option<Arc<ComputedStyle>>,
    carriers: Vec<Carrier>,
    /// Псевдоэлементы с боксом без `animation-name`, по битам порядка [`PSEUDOS`].
    plain: u8,
}

pub(crate) struct Watch {
    clock: u64,
    /// Момент сброса всех стилей.
    all: u64,
    /// Со сброса всех ни один элемент не проверялся: отдельные сбросы не нужны.
    untouched: bool,
    /// Наименьший плотный индекс, с которого возможны непроверенные; `None` — проверены все.
    low: Option<u32>,
    /// Последний элемент, проверенный с предками, и наименьший индекс сбросов после этого: предки
    /// стоят раньше потомков, и сброс дальше элемента его цепочки не касается.
    last: Option<(u32, u32)>,
    seen: Vec<Seen>,
    /// Элементы, у которых (или у их псевдоэлементов) есть `animation-name`.
    carriers: BTreeSet<u32>,
    /// Верхний слой при прошлой проверке: от него зависит `::backdrop`.
    top: Vec<u32>,
}

impl Default for Watch {
    fn default() -> Self {
        Watch { clock: 1, all: 1, untouched: true, low: Some(0), last: None, seen: Vec::new(), carriers: BTreeSet::new(), top: Vec::new() }
    }
}

impl Watch {
    /// Сброс всех стилей (`Change::All`), новая нумерация или сброс неизвестного охвата: следующая
    /// проверка — весь документ.
    pub(crate) fn all(&mut self) {
        self.clock += 1;
        self.all = self.clock;
        self.untouched = true;
        self.low = Some(0);
        self.last = None;
        self.seen = Vec::new();
        self.carriers.clear();
    }

    /// Сброс стиля элемента `idx` (`Change::Own`).
    pub(crate) fn own(&mut self, idx: u32) {
        if self.untouched {
            return;
        }
        self.clock += 1;
        self.grow(idx);
        self.seen[idx as usize].own = self.clock;
        self.low = Some(self.low.map_or(idx, |l| l.min(idx)));
        if let Some((_, min)) = &mut self.last {
            *min = idx.min(*min);
        }
    }

    /// Сброс элемента `idx` с поддеревом (`Change::Element`).
    pub(crate) fn subtree(&mut self, idx: u32) {
        self.own(idx);
        if let Some(s) = self.seen.get_mut(idx as usize) {
            s.sub = self.clock;
        }
    }

    /// Новая нумерация: `from` — прежний индекс каждого элемента, `None` — собран заново.
    pub(crate) fn remap(&mut self, from: &[Option<u32>]) {
        if self.untouched {
            return;
        }
        self.last = None;
        let low = self.low.unwrap_or(u32::MAX);
        let mut old = std::mem::take(&mut self.seen);
        self.seen = from
            .iter()
            .map(|f| f.and_then(|i| old.get_mut(i as usize)).map(std::mem::take).unwrap_or_default())
            .collect();
        self.carriers = (0u32..).zip(&self.seen).filter(|(_, s)| !s.carriers.is_empty()).map(|(i, _)| i).collect();
        if !self.top.is_empty() {
            let was = |f: &Option<u32>| f.is_some_and(|i| self.top.contains(&i));
            self.top = (0u32..).zip(from).filter(|(_, f)| was(f)).map(|(j, _)| j).collect();
        }
        self.low = from.iter().position(|f| f.is_none_or(|i| i >= low)).map(|j| j as u32);
    }

    fn grow(&mut self, idx: u32) {
        if self.seen.len() <= idx as usize {
            self.seen.resize_with(idx as usize + 1, Seen::default);
        }
    }

    /// Верхний слой документа — `top`: вошедшие и вышедшие элементы проверяются заново.
    pub(crate) fn top_layer(&mut self, top: Vec<u32>) {
        let old = std::mem::take(&mut self.top);
        for &i in old.iter().filter(|i| !top.contains(i)).chain(top.iter().filter(|i| !old.contains(i))) {
            self.own(i);
        }
        self.top = top;
    }

    fn needs(&self, idx: u32, parent: Option<u32>) -> bool {
        let Some(s) = self.seen.get(idx as usize) else { return true };
        s.at < self.all
            || s.at < s.own
            || parent.and_then(|p| self.seen.get(p as usize)).is_some_and(|p| s.at < p.kids || s.at < p.sub)
    }

    /// Элемент `idx` и его предки проверены.
    fn settled(&self, idx: u32) -> bool {
        self.low.is_none_or(|l| idx < l) || self.last.is_some_and(|(i, min)| i == idx && min > idx)
    }

    /// Проверка элемента `idx` после его родителя: `true` — у него есть `animation-name`. `style` —
    /// его стиль, если уже вычислен; `queries` — в таблицах есть `@container`.
    fn visit<T: StyleTree>(
        &mut self,
        styles: &mut Styles,
        tree: &T,
        idx: u32,
        style: Option<&Arc<ComputedStyle>>,
        queries: bool,
    ) -> bool {
        let parent = tree.parent(idx);
        if !self.needs(idx, parent) {
            return false;
        }
        crate::style::count_animation_visits(1);
        self.untouched = false;
        self.grow(idx);
        let now = self.clock;
        let up = parent.and_then(|p| self.seen.get(p as usize));
        let (above, sub) = up.map_or((false, 0), |p| (p.hidden, p.sub));
        // Под `display: none` стили не считаются, как и в раскладке.
        let style = (!above).then(|| style.cloned().unwrap_or_else(|| styles.resolve(tree, idx)));
        let hidden = style.as_ref().is_none_or(|s| off(s));
        // Анимация `display` не отменяет саму себя.
        let shown = style.as_ref().filter(|s| !off(base(s)));
        let named = shown.filter(|s| super::css::named(base(s))).map(|s| s.base_style().unwrap_or(s).clone());
        let s = &mut self.seen[idx as usize];
        let forced = s.at < sub;
        let same = match (&s.style, &style) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            s.kids = now;
        }
        // Мимо детей с прежним стилем смену видят `rem` (размер шрифта корня) и `@container style()`.
        let size = |s: &Option<Arc<ComputedStyle>>| s.as_ref().and_then(|s| s.get(PropertyId::FontSize).cloned());
        let deep = !same && (queries || (parent.is_none() && size(&s.style) != size(&style)));
        // Показанное поддерево проверяется целиком: равный прежнему стиль под `none` не смотрели.
        if forced || deep || hidden != s.hidden {
            s.sub = now;
        }
        let pseudos = !hidden && shown.is_some();
        s.due = pseudos && (s.due || !same || forced || s.at < s.own);
        s.carriers.retain(|c| c.pseudo.is_some() && pseudos);
        if !pseudos {
            s.plain = 0;
        }
        s.boxless = shown.is_none();
        s.at = now;
        s.hidden = hidden;
        s.style = style;
        let found = named.is_some();
        if let Some(base) = named {
            s.carriers.insert(0, Carrier { pseudo: None, base, shown: Shown::Boxed });
        }
        self.note(idx);
        found
    }

    /// Псевдоэлементы проверенного элемента `idx`; `true` — у кого-то из них есть `animation-name`.
    fn pseudos<T: StyleTree>(&mut self, styles: &mut Styles, tree: &T, idx: u32) -> bool {
        if !self.seen.get_mut(idx as usize).is_some_and(|s| std::mem::take(&mut s.due)) {
            return false;
        }
        let (mut found, mut plain) = (Vec::new(), 0);
        for (n, p) in PSEUDOS.into_iter().enumerate() {
            if p == Pseudo::Backdrop && !tree.in_top_layer(idx) {
                continue;
            }
            let Some(of) = styles.pseudo_matched(tree, idx, p) else { continue };
            let base = of.base_style().unwrap_or(&of).clone();
            if off(&base) {
                continue;
            }
            let boxed = p == Pseudo::Backdrop || styles.pseudo_box(tree, idx, p).is_some();
            if !super::css::named(&base) {
                plain |= u8::from(boxed) << n;
                continue;
            }
            // Анимация `display` псевдоэлемента не убирает (`ShouldStoreComputedStyle`), но и
            // не заводит его (`SetAssociatedPseudoElement`); анимация `content` убирает.
            let shown = if off(&of) {
                Shown::Hidden
            } else if boxed {
                Shown::Boxed
            } else {
                Shown::Gone
            };
            found.push(Carrier { pseudo: Some(p), base, shown });
        }
        let any = !found.is_empty();
        let s = &mut self.seen[idx as usize];
        s.plain = plain;
        s.carriers.retain(|c| c.pseudo.is_none());
        s.carriers.append(&mut found);
        self.note(idx);
        any
    }

    fn note(&mut self, idx: u32) {
        if self.seen[idx as usize].carriers.is_empty() {
            self.carriers.remove(&idx);
        } else {
            self.carriers.insert(idx);
        }
    }

    /// Чтение стиля `style` элемента `idx` (`None` — его псевдоэлемента), пока анимаций нет: есть ли
    /// `animation-name` у него, его предков и читаемых псевдоэлементов.
    pub(crate) fn chain<T: StyleTree>(
        &mut self,
        styles: &mut Styles,
        tree: &T,
        idx: u32,
        style: Option<&Arc<ComputedStyle>>,
        queries: bool,
    ) -> bool {
        if self.low.is_none() {
            return false;
        }
        let up = |i: &u32| tree.parent(*i);
        let mut chain: Vec<u32> = std::iter::successors(Some(idx), up).take_while(|&i| !self.settled(i)).collect();
        if chain.iter().any(|&i| self.needs(i, tree.parent(i))) {
            self.clock += 1;
            chain.reverse();
            if chain.into_iter().any(|i| self.visit(styles, tree, i, style.filter(|_| i == idx), queries)) {
                return true;
            }
        }
        self.last = tree.parent(idx).map(|p| (p, u32::MAX));
        style.is_none() && self.pseudos(styles, tree, idx)
    }

    /// Проверка всех непроверенных среди `len` элементов документа.
    pub(crate) fn sweep<T: StyleTree>(&mut self, styles: &mut Styles, tree: &T, len: u32, queries: bool) {
        if let Some(low) = self.low {
            self.visit_all(styles, tree, low..len, queries);
            self.low = None;
        }
    }

    /// Проверка непроверенных среди `order`; родители — раньше детей, предки — в `order` или
    /// проверены.
    pub(crate) fn visit_all<T: StyleTree>(
        &mut self,
        styles: &mut Styles,
        tree: &T,
        order: impl Iterator<Item = u32>,
        queries: bool,
    ) {
        self.clock += 1;
        for i in order {
            self.visit(styles, tree, i, None, queries);
            self.pseudos(styles, tree, i);
        }
    }

    /// Элементы с носителями `animation-name` в порядке дерева; верно для проверенных.
    pub(crate) fn carriers(&self) -> &BTreeSet<u32> {
        &self.carriers
    }

    /// Носители элемента `idx`: сам он, затем псевдоэлементы.
    pub(crate) fn of(&self, idx: u32) -> &[Carrier] {
        self.seen.get(idx as usize).map_or(&[], |s| &s.carriers)
    }

    /// Есть ли бокс у проверенного элемента `idx` (по стилю без анимаций) или у его псевдоэлемента
    /// без `animation-name`.
    pub(crate) fn boxed(&self, idx: u32, pseudo: Option<Pseudo>) -> bool {
        self.seen.get(idx as usize).is_some_and(|s| match pseudo {
            None => !s.boxless,
            Some(p) => PSEUDOS.iter().position(|&q| q == p).is_some_and(|n| s.plain & (1 << n) != 0),
        })
    }
}
