//! Динамические состояния пользователя (`:hover`, `:active`, `:focus`, `:focus-visible`,
//! `:focus-within`): сопоставление по состоянию из `StyleTree::user_state` и место состояний в
//! селекторах набора — что сбрасывать при их смене.

use std::collections::HashSet;

use css::{Atom, AttrValue, PseudoClass, PseudoElement, SelectorImpl};
use selectors::OpaqueElement;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::matching::{ElementSelectorFlags, MatchingContext, matches_selector};
use selectors::parser::{Combinator, Component, Selector};

use crate::cascade::StyleTree;

/// Состояние элемента от пользователя (`Element::IsHovered`, `IsActive`, `IsFocused`,
/// `ShouldHaveFocusAppearance`, `HasFocusWithin`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum UserState {
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
}

impl UserState {
    /// Состояние псевдокласса (имя строчными, как в `PseudoClass::Never`).
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "hover" => UserState::Hover,
            "active" => UserState::Active,
            "focus" => UserState::Focus,
            "focus-visible" => UserState::FocusVisible,
            "focus-within" => UserState::FocusWithin,
            _ => return None,
        })
    }
}

/// Необходимое условие для элемента с состоянием в составном селекторе (Blink
/// `InvalidationSet` по признакам составного, тот же порядок): `id`, класс, атрибут или тег из
/// него (`id`, класс и тег — в нижнем регистре ASCII, с запасом для режима причуд); `any` —
/// составной без таких признаков.
#[derive(Clone, Debug, Default)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct Keys {
    any: bool,
    ids: HashSet<String>,
    classes: HashSet<String>,
    /// Атрибуты без пространства имён: имя как в селекторе и в нижнем регистре ASCII.
    attrs: HashSet<(Atom, Atom)>,
    tags: HashSet<String>,
}

impl Keys {
    fn add(&mut self, compound: &[&Component<SelectorImpl>]) {
        let id = compound.iter().find_map(|c| match c {
            Component::ID(a) => Some(a.as_str()),
            _ => None,
        });
        let class = compound.iter().find_map(|c| match c {
            Component::Class(a) => Some(a.as_str()),
            _ => None,
        });
        let attr = compound.iter().find_map(|c| match c {
            Component::AttributeInNoNamespaceExists { local_name, local_name_lower } => {
                Some((local_name.clone(), local_name_lower.clone()))
            }
            Component::AttributeInNoNamespace { local_name, .. } => Some((local_name.clone(), local_name.clone())),
            _ => None,
        });
        let tag = compound.iter().find_map(|c| match c {
            Component::LocalName(l) => Some(l.lower_name.as_str()),
            _ => None,
        });
        match (id, class, attr, tag) {
            (Some(i), ..) => self.ids.insert(i.to_ascii_lowercase()),
            (_, Some(c), ..) => self.classes.insert(c.to_ascii_lowercase()),
            (_, _, Some(a), _) => self.attrs.insert(a),
            (.., Some(t)) => self.tags.insert(t.to_ascii_lowercase()),
            _ => {
                self.any = true;
                true
            }
        };
    }

    fn merge(&mut self, o: &Keys) {
        self.any |= o.any;
        self.ids.extend(o.ids.iter().cloned());
        self.classes.extend(o.classes.iter().cloned());
        self.attrs.extend(o.attrs.iter().cloned());
        self.tags.extend(o.tags.iter().cloned());
    }

    fn is_empty(&self) -> bool {
        !self.any && self.ids.is_empty() && self.classes.is_empty() && self.attrs.is_empty() && self.tags.is_empty()
    }

    /// Элемент `idx` может подойти составному с этим состоянием.
    fn matches<T: StyleTree>(&self, tree: &T, idx: u32) -> bool {
        use selectors::Element as _;
        if self.any {
            return true;
        }
        if self.is_empty() {
            return false;
        }
        let el = tree.element(idx);
        let ci = CaseSensitivity::AsciiCaseInsensitive;
        self.tags.contains(&tree.local_name(idx).to_ascii_lowercase())
            || self.ids.iter().any(|i| el.has_id(&Atom::from(i.as_str()), ci))
            || self.classes.iter().any(|c| el.has_class(&Atom::from(c.as_str()), ci))
            || self.attrs.iter().any(|(a, lower)| el.has_attr_in_no_namespace(a) || el.has_attr_in_no_namespace(lower))
    }
}

/// Где в селекторах набора встречается каждое состояние (индекс — `UserState as usize`): у
/// субъекта (смена состояния меняет сопоставление самого элемента, потомки пересчитываются,
/// если его стиль изменится), на цепочке предков субъекта, у корней и пределов `@scope`
/// (элемент и его поддерево) — с признаками составного, отдельно для селекторов
/// псевдоэлементов (только они читают состояние для стилей псевдоэлементов: Blink пересчитывает
/// их, только если они сами помечены или изменился стиль хозяина); внутри `:has()` (Blink
/// `pseudos_in_has_argument`: сбрасываются якоря, `Styles::has_targets`); у соседей или внутри
/// `:nth-*(of …)` (затрагивает другие ветви дерева).
#[derive(Clone, Debug, Default)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct StateUse {
    /// По `[псевдоэлемент]`.
    subject: [[Keys; 5]; 2],
    ancestor: [[Keys; 5]; 2],
    has: [Keys; 5],
    other: [bool; 5],
}

/// Охват смены состояния у элемента: всё; иначе сам элемент и его поддерево — каждое без
/// псевдоэлементов или с ними.
#[derive(Default)]
pub(crate) struct StateReach {
    pub all: bool,
    pub own: [bool; 2],
    pub subtree: [bool; 2],
}

impl StateUse {
    /// Состояния всех таблиц `list` вместе.
    pub(crate) fn merged<'a>(list: impl Iterator<Item = &'a StateUse>) -> StateUse {
        let mut out = StateUse::default();
        for o in list {
            crate::rules::visit();
            let to = out.subject.iter_mut().chain(&mut out.ancestor).flatten().chain(&mut out.has);
            let from = o.subject.iter().chain(&o.ancestor).flatten().chain(&o.has);
            to.zip(from).for_each(|(to, from)| to.merge(from));
            out.other.iter_mut().zip(o.other).for_each(|(to, from)| *to |= from);
        }
        out
    }

    /// Охват смены состояния `state` у элемента `idx`.
    pub(crate) fn reach<T: StyleTree>(&self, tree: &T, idx: u32, state: UserState) -> StateReach {
        let s = state as usize;
        if self.other[s] {
            return StateReach { all: true, ..Default::default() };
        }
        let at = |keys: &[[Keys; 5]; 2]| [0, 1].map(|p| keys[p][s].matches(tree, idx));
        StateReach {
            all: false,
            own: at(&self.subject),
            subtree: at(&self.ancestor),
        }
    }

    /// Элемент `idx` с состоянием `state` может подойти составному внутри `:has()`.
    pub(crate) fn in_has<T: StyleTree>(&self, tree: &T, idx: u32, state: UserState) -> bool {
        self.has[state as usize].matches(tree, idx)
    }
}

/// Место составного селектора: субъект, предок, аргумент `:has()` (элемент в поддереве якоря
/// или у его следующих соседей), другая ветвь.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum At {
    Subject,
    Ancestor,
    Has,
    Other,
}

impl At {
    /// Место селектора `s` из аргумента псевдокласса составного с местом `self`: внутри `:has()`
    /// левая часть `s` с комбинатором бывает и выше якоря.
    fn nested(self, s: &Selector<SelectorImpl>) -> At {
        let complex = || s.iter_raw_match_order().any(|c| matches!(c, Component::Combinator(_)));
        if self == At::Has && complex() { At::Other } else { self }
    }
}

/// Отмечает состояния селектора `sel`; `at` — место его субъекта, `pseudo` — селектор
/// стилизует псевдоэлемент субъекта.
pub(crate) fn scan(sel: &Selector<SelectorImpl>, at: At, pseudo: bool, out: &mut StateUse) {
    scan_in(sel, at, pseudo, &[], out);
}

/// [`scan`] селектора из аргумента псевдокласса; `outer` — составной, в котором он стоит: его
/// признаки — условие и для субъекта `sel` (тот же элемент); `pseudo` — как у [`scan`].
fn scan_in<'a>(
    sel: &'a Selector<SelectorImpl>,
    at: At,
    pseudo: bool,
    outer: &[&'a Component<SelectorImpl>],
    out: &mut StateUse,
) {
    // Составные справа налево и комбинатор левее каждого.
    let mut parts: Vec<(Vec<&'a Component<SelectorImpl>>, Option<Combinator>)> = Vec::new();
    let mut it = sel.iter();
    loop {
        let own: Vec<&Component<SelectorImpl>> = it.by_ref().collect();
        let next = it.next_sequence();
        parts.push((own, next));
        if next.is_none() {
            break;
        }
    }
    let mut cur = at;
    // Составной — тот же элемент, что субъект `sel` (до комбинатора, кроме псевдоэлемента).
    let mut same = true;
    for (k, (own, next)) in parts.iter().enumerate() {
        // Признаки элемента: свои, у псевдоэлемента — его хозяина (составные левее), у того же
        // элемента — внешнего составного (обход — только своих).
        let mut compound = own.clone();
        let mut j = k;
        while parts[j].1 == Some(Combinator::PseudoElement) && j + 1 < parts.len() {
            j += 1;
            compound.extend_from_slice(&parts[j].0);
        }
        if same {
            compound.extend_from_slice(outer);
        }
        for c in own {
            match c {
                Component::NonTSPseudoClass(PseudoClass::Never(n)) => {
                    if let Some(s) = UserState::from_name(n) {
                        let s = s as usize;
                        match cur {
                            At::Subject => out.subject[usize::from(pseudo)][s].add(&compound),
                            At::Ancestor => out.ancestor[usize::from(pseudo)][s].add(&compound),
                            At::Has => out.has[s].add(&compound),
                            At::Other => out.other[s] = true,
                        }
                    }
                }
                Component::NonTSPseudoClass(PseudoClass::WebkitAny(list)) => {
                    for s in list.iter() {
                        scan_in(s, cur.nested(s), pseudo, &compound, out);
                    }
                }
                Component::Is(list) | Component::Where(list) | Component::Negation(list) => {
                    for s in list.slice() {
                        scan_in(s, cur.nested(s), pseudo, &compound, out);
                    }
                }
                // Вложенный `:has()` недопустим, но приходит через `&`.
                Component::Has(list) => {
                    let at = if cur >= At::Has { At::Other } else { At::Has };
                    for r in list.iter() {
                        scan_in(&r.selector, at, false, &[], out);
                    }
                }
                Component::NthOf(data) => {
                    for s in data.selectors() {
                        scan_in(s, At::Other, false, &[], out);
                    }
                }
                // Хозяин (субъект или предок) — тот же элемент, что составной; слот — сам субъект;
                // `:host-context()` — предки хозяина.
                Component::Host(Some(s)) => scan_in(s, cur.nested(s), pseudo, &compound, out),
                Component::Slotted(s) => scan_in(s, cur, pseudo, &[], out),
                Component::NonTSPseudoClass(PseudoClass::HostContext(s)) => {
                    let at = if cur == At::Has { At::Other } else { cur.max(At::Ancestor) };
                    scan_in(s, at, pseudo, &[], out);
                }
                _ => {}
            }
        }
        // Левее соседнего комбинатора — сосед; левее потомкового или дочернего — предок того,
        // что правее (у соседа те же предки, что у субъекта); левее `::slotted()` и `::part()` —
        // слот и хозяин, предки по плоскому дереву; левее псевдоэлемента — его хозяин.
        match next {
            None => {}
            // Все составные аргумента `:has()` лежат ниже якоря или у его следующих соседей.
            Some(_) if at == At::Has => same = false,
            Some(Combinator::NextSibling | Combinator::LaterSibling) => {
                cur = At::Other;
                same = false;
            }
            Some(Combinator::Child | Combinator::Descendant | Combinator::SlotAssignment | Combinator::Part) => {
                cur = at.max(At::Ancestor);
                same = false;
            }
            Some(Combinator::PseudoElement) => {}
        }
    }
}

/// Элемент дерева для сопоставления с состояниями: `:hover`… берутся из
/// `StyleTree::user_state`, остальное — у элемента дерева. `:-webkit-any()` сопоставляется
/// здесь же, чтобы состояния действовали и внутри него.
pub(crate) struct Stateful<'a, T: StyleTree + 'a> {
    pub tree: &'a T,
    pub el: T::Element<'a>,
}

impl<'a, T: StyleTree + 'a> Stateful<'a, T> {
    pub(crate) fn new(tree: &'a T, idx: u32) -> Self {
        Stateful {
            tree,
            el: tree.element(idx),
        }
    }

    fn with(&self, el: T::Element<'a>) -> Self {
        Stateful {
            tree: self.tree,
            el,
        }
    }
}

impl<'a, T: StyleTree + 'a> Clone for Stateful<'a, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T: StyleTree + 'a> Copy for Stateful<'a, T> {}

impl<'a, T: StyleTree + 'a> std::fmt::Debug for Stateful<'a, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.el.fmt(f)
    }
}

impl<'a, T: StyleTree + 'a> selectors::Element for Stateful<'a, T> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        self.el.opaque()
    }
    fn parent_element(&self) -> Option<Self> {
        self.el.parent_element().map(|e| self.with(e))
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        self.el.parent_node_is_shadow_root()
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        self.el.containing_shadow_host().map(|e| self.with(e))
    }
    fn pseudo_element_originating_element(&self) -> Option<Self> {
        self.el
            .pseudo_element_originating_element()
            .map(|e| self.with(e))
    }
    fn is_pseudo_element(&self) -> bool {
        self.el.is_pseudo_element()
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        self.el.prev_sibling_element().map(|e| self.with(e))
    }
    fn next_sibling_element(&self) -> Option<Self> {
        self.el.next_sibling_element().map(|e| self.with(e))
    }
    fn first_element_child(&self) -> Option<Self> {
        self.el.first_element_child().map(|e| self.with(e))
    }
    fn is_html_element_in_html_document(&self) -> bool {
        self.el.is_html_element_in_html_document()
    }
    fn has_local_name(&self, name: &Atom) -> bool {
        self.el.has_local_name(name)
    }
    fn has_namespace(&self, ns: &Atom) -> bool {
        self.el.has_namespace(ns)
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.el.is_same_type(&other.el)
    }
    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&Atom>,
        name: &Atom,
        op: &AttrSelectorOperation<&AttrValue>,
    ) -> bool {
        self.el.attr_matches(ns, name, op)
    }
    fn has_attr_in_no_namespace(&self, name: &Atom) -> bool {
        self.el.has_attr_in_no_namespace(name)
    }
    fn match_non_ts_pseudo_class(
        &self,
        pc: &PseudoClass,
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        match pc {
            PseudoClass::Never(n) => match UserState::from_name(n) {
                Some(s) => self.tree.user_state(&self.el, s),
                None => self.el.match_non_ts_pseudo_class(pc, cx),
            },
            PseudoClass::WebkitAny(list) => {
                list.iter().any(|s| matches_selector(s, 0, None, *self, cx))
            }
            _ => self.el.match_non_ts_pseudo_class(pc, cx),
        }
    }
    fn match_pseudo_element(
        &self,
        pe: &PseudoElement,
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        self.el.match_pseudo_element(pe, cx)
    }
    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        self.el.apply_selector_flags(flags)
    }
    fn is_link(&self) -> bool {
        self.el.is_link()
    }
    fn is_html_slot_element(&self) -> bool {
        self.el.is_html_slot_element()
    }
    fn assigned_slot(&self) -> Option<Self> {
        self.el.assigned_slot().map(|e| self.with(e))
    }
    fn has_id(&self, id: &Atom, cs: CaseSensitivity) -> bool {
        self.el.has_id(id, cs)
    }
    fn has_class(&self, name: &Atom, cs: CaseSensitivity) -> bool {
        self.el.has_class(name, cs)
    }
    fn has_custom_state(&self, name: &Atom) -> bool {
        self.el.has_custom_state(name)
    }
    fn imported_part(&self, name: &Atom) -> Option<Atom> {
        self.el.imported_part(name)
    }
    fn is_part(&self, name: &Atom) -> bool {
        self.el.is_part(name)
    }
    fn is_empty(&self) -> bool {
        self.el.is_empty()
    }
    fn is_root(&self) -> bool {
        self.el.is_root()
    }
    fn ignores_nth_child_selectors(&self) -> bool {
        self.el.ignores_nth_child_selectors()
    }
    fn add_element_unique_hashes(&self, filter: &mut BloomFilter) -> bool {
        self.el.add_element_unique_hashes(filter)
    }
    fn subtree_filter(&self) -> u64 {
        self.el.subtree_filter()
    }
    fn subtree_may_have_hashes(&self, hashes: u64) -> bool {
        self.el.subtree_may_have_hashes(hashes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(css_text: &str) -> StateUse {
        let enabled = |_: &str| true;
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let mut out = StateUse::default();
        for r in &css::parse_stylesheet(css_text, &ctx).rules {
            if let css::Rule::Style(s) = r {
                for sel in s.selectors.slice() {
                    let pseudo = sel.pseudo_element().is_some();
                    scan(sel, At::Subject, pseudo, &mut out);
                }
            }
        }
        out
    }

    /// Состояния многих таблиц вместе — те же, что у одной таблицы со всеми правилами.
    #[test]
    fn many_sheets_states_as_one() {
        let rules = [
            "a:hover {}", ".b:hover .c {}", "#d:focus::before {}", "[e]:active > .f::after {}", ":focus-within {}",
            ".g:has(.h:hover) {}", ".i:focus-visible + .j {}", ".b:active:hover .k {}", ".l {}", "#D:focus .m {}",
        ];
        for n in 0..=rules.len() {
            let list: Vec<StateUse> = rules[..n].iter().map(|css| states(css)).collect();
            assert_eq!(StateUse::merged(list.iter()), states(&rules[..n].concat()), "{n} таблиц");
        }
    }
}
