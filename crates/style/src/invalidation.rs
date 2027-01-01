//! Признаки селекторов набора для точечной инвалидации (Blink `RuleFeatureSet`,
//! `StyleEngine::ClassChangedForElement`/`IdChangedForElement`/`AttributeChangedForElement`,
//! `PseudoStateChanged`): где в селекторах встречаются класс, `id`, имя атрибута и псевдокласс
//! состояния DOM — от этого зависит, что сбрасывать при их смене у элемента.
//!
//! Вместо наборов инвалидации Blink (`InvalidationSet` с признаками потомков) — грубее и с
//! запасом: признак у субъекта или на цепочке предков сбрасывает элемент, и его поддерево
//! пересчитывается по смене стиля родителя (`Styles::resolve` сверяет родителя); у соседа —
//! ещё и следующих соседей; внутри `S` из `:nth-*(of S)` — и всех детей родителя, если они
//! сопоставлялись с `:nth-*(of …)` ([`Features::nth`]). Признак внутри `:has()` и вставка
//! узла сбрасывают якоря `:has()` — элементы, помеченные при сопоставлении
//! (`ANCHORS_RELATIVE_SELECTOR*`), — среди предков и предшествующих соседей места правки
//! (`Styles::has_targets`, Blink `InvalidateAncestorsOrSiblingsAffectedByHas`), вставка и
//! удаление — детей с флагами структурных селекторов и соседей после тех, чьё положение сменилось
//! (`Styles::child_targets`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use css::{PseudoClass, SelectorImpl};
use selectors::parser::{Combinator, Component, Selector};

use crate::rules::lookup_key;

/// Как далеко достаёт смена признака у элемента (по возрастанию охвата).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    /// Признака в селекторах нет: стили не меняются.
    #[default]
    None,
    /// Сопоставление самого элемента (признак у субъекта): его поддерево пересчитывается, только
    /// если стиль элемента изменится.
    Subject,
    /// Элемент и его поддерево (признак на цепочке предков субъекта).
    Element,
    /// Элемент и его следующие соседи (`+`, `~`) с их поддеревьями.
    Siblings,
    /// Все стили: признак, чьи места в дереве не известны.
    All,
}

/// Псевдокласс состояния DOM (не пользователя: те — `UserState`), смена которого приходит
/// не сменой атрибута с тем же именем.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomState {
    /// `:checked`.
    Checked,
    /// `:disabled`, `:enabled`.
    Disabled,
    /// `:link`, `:any-link`.
    Link,
    /// `:required`, `:optional`.
    Required,
    /// `:read-only`, `:read-write`.
    ReadWrite,
    /// `:default`.
    Default,
    /// `:indeterminate`.
    Indeterminate,
    /// `:placeholder-shown`.
    PlaceholderShown,
    /// `:defined`.
    Defined,
    /// `:target`.
    Target,
    /// `:lang()`.
    Lang,
    /// `:dir()`.
    Dir,
    /// `:-internal-list-box`.
    ListBox,
    /// `:modal`.
    Modal,
    /// `:popover-open`.
    PopoverOpen,
    /// `:open`.
    Open,
    /// `:fullscreen`.
    Fullscreen,
    /// `:-internal-dialog-in-top-layer`, `:-internal-popover-in-top-layer` (вход в верхний слой).
    TopLayer,
    /// `:empty` (дети и их данные).
    Empty,
}

const DOM_STATES: usize = DomState::Empty as usize + 1;

/// Признаки набора: охват по классу, `id`, имени атрибута (ключи — в нижнем регистре ASCII, с
/// запасом для режима причуд и атрибутов не HTML) и псевдоклассу состояния.
#[derive(Clone, Debug, Default)]
pub(crate) struct Features {
    classes: HashMap<String, Reach>,
    ids: HashMap<String, Reach>,
    attrs: HashMap<String, Reach>,
    states: [Reach; DOM_STATES],
    /// Те же признаки внутри `:has()` (Blink `classes_in_has_argument` и прочие).
    has_names: HashSet<(Name, String)>,
    has_states: [bool; DOM_STATES],
    /// Селекторы читают положение среди соседей (`:nth-*`, `:first-child`, `+`, `~`).
    structure: bool,
    /// Самая длинная цепочка `+` в одном селекторе; `later_siblings` — есть `~`.
    adjacent: usize,
    later_siblings: bool,
    /// На сколько следующих соседей влияет положение элемента: позиционный псевдокласс левее `+`
    /// (число `+` правее него) или `~` (`usize::MAX`).
    moved: usize,
    /// `S` в `:nth-*(of S)` само читает соседей: их счёт меняется по обе стороны от места правки.
    of_siblings: bool,
    pub(crate) has: HasFeatures,
    /// Для следа: первый селектор правила, поднявший охват класса до `All`.
    all_by: HashMap<(Name, String), String>,
    /// Селектор правила, который сейчас разбирает [`Self::scan`].
    top: Option<Selector<SelectorImpl>>,
    /// Признаки в `S` из `:nth-*(of S)`: смена у элемента меняет счёт `:nth-*(of S)` у его соседей
    /// по обе стороны — сбрасываются и дети его родителя, сопоставлявшиеся с `:nth-*(of …)`, сами
    /// (`Subject`) или с поддеревом (`Element`), по месту `:nth-*()` в селекторе (Blink
    /// `SetInvalidatesNth`, rule_invalidation_data_visitor.cc:757, `MarkInvalidationSetsWithinNthChild`,
    /// :1582; `PossiblyScheduleNthPseudoInvalidations`, style_engine.cc:1562; `NthSiblingInvalidationSet`
    /// на родителе, :2214).
    nth: HashMap<(Name, String), Reach>,
    /// Охват соседей для [`Self::nth`], пока разбирается `S` (`None` — не внутри `:nth-*(of …)`).
    in_nth: Option<Reach>,
}

/// Имя признака внутри `:has()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    Class,
    Id,
    Attribute,
}

/// `:has()` набора: что сбрасывать у помеченного якоря.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HasFeatures {
    /// Наибольший охват якоря по месту `:has()` в селекторах; `None` — `:has()` нет.
    pub(crate) reach: Reach,
    /// Аргумент начинается с `+` или `~`: якорь — сосед места правки или его предка.
    pub(crate) siblings: bool,
    /// `:has()` в корне `@scope` или в `:host-context()`: якорь — предок субъекта, а помечен как
    /// субъект.
    pub(crate) outer: bool,
    /// В аргументе есть `:nth-*(of S)`: смена признака из `S` у элемента меняет счёт его соседей
    /// по обе стороны, якоря ищутся и перед ними.
    pub(crate) nth: bool,
    /// `:has()` внутри `S` из `:nth-*(of S)`: у якоря — и дети его родителя, как [`Features::nth`]
    /// (Blink `InvalidateElementAffectedByHas`, `UsesHasInsideNth`, style_engine.cc:1597).
    pub(crate) anchor_nth: Option<Reach>,
}

/// Сколько таблиц набора отвечает на вопросы сами ([`FeatureSet`]).
const LARGE: usize = 16;

/// Признаки всех таблиц набора документа. Blink складывает их в один набор
/// (`RuleFeatureSet::Merge`, rule_feature_set.cc:69), здесь складываются ответы [`LARGE`] самых
/// больших таблиц — их признаки не копируются, пока правила остались, — и одного набора из прочих,
/// собранного при первом вопросе: цена вопроса от числа таблиц не зависит.
#[derive(Default)]
pub(crate) struct FeatureSet {
    large: Vec<Arc<Features>>,
    small: Vec<Arc<Features>>,
    merged: OnceLock<Features>,
    pub(crate) has: HasFeatures,
}

impl FeatureSet {
    pub(crate) fn new(mut sheets: Vec<Arc<Features>>) -> Self {
        let mut has = HasFeatures::default();
        sheets.iter().for_each(|f| has.merge(&f.has));
        if sheets.len() > LARGE {
            sheets.sort_by_key(|f| std::cmp::Reverse(f.names()));
        }
        let small = sheets.split_off(sheets.len().min(LARGE));
        FeatureSet { large: sheets, small, merged: OnceLock::new(), has }
    }

    fn sheets(&self) -> impl Iterator<Item = &Features> {
        let merged = (!self.small.is_empty()).then(|| {
            self.merged.get_or_init(|| {
                let mut out = Features::default();
                self.small.iter().for_each(|f| out.merge(f));
                out
            })
        });
        self.large.iter().map(|f| &**f).chain(merged).inspect(|_| crate::rules::visit())
    }

    fn reach(&self, of: impl Fn(&Features) -> Reach) -> Reach {
        self.sheets().map(of).max().unwrap_or_default()
    }

    fn any(&self, of: impl Fn(&Features) -> bool) -> bool {
        self.sheets().any(of)
    }

    pub(crate) fn class(&self, name: &str) -> Reach {
        self.reach(|f| f.class(name))
    }

    pub(crate) fn id(&self, name: &str) -> Reach {
        self.reach(|f| f.id(name))
    }

    pub(crate) fn attribute(&self, local: &str) -> Reach {
        self.reach(|f| f.attribute(local))
    }

    pub(crate) fn state(&self, s: DomState) -> Reach {
        self.reach(|f| f.state(s))
    }

    pub(crate) fn all_by(&self, kind: Name, name: &str) -> Option<&str> {
        self.sheets().find_map(|f| f.all_by(kind, name))
    }

    pub(crate) fn nth(&self, kind: Name, name: &str) -> Option<Reach> {
        self.sheets().filter_map(|f| f.nth(kind, name)).max()
    }

    pub(crate) fn structure(&self) -> bool {
        self.any(Features::structure)
    }

    /// Наибольшее по таблицам; `None` хотя бы у одной — все соседи.
    pub(crate) fn adjacent(&self) -> Option<usize> {
        self.sheets().try_fold(0, |n, f| Some(f.adjacent()?.max(n)))
    }

    pub(crate) fn moved(&self) -> usize {
        self.sheets().map(|f| f.moved()).max().unwrap_or(0)
    }

    pub(crate) fn of_siblings(&self) -> bool {
        self.any(Features::of_siblings)
    }

    pub(crate) fn in_has(&self, kind: Name, name: &str) -> bool {
        self.any(|f| f.in_has(kind, name))
    }

    pub(crate) fn state_in_has(&self, s: DomState) -> bool {
        self.any(|f| f.state_in_has(s))
    }
}

fn raise(map: &mut HashMap<String, Reach>, key: &str, r: Reach) {
    let v = map.entry(key.to_ascii_lowercase()).or_default();
    *v = (*v).max(r);
}

impl HasFeatures {
    fn merge(&mut self, o: &HasFeatures) {
        self.reach = self.reach.max(o.reach);
        self.siblings |= o.siblings;
        self.outer |= o.outer;
        self.nth |= o.nth;
        self.anchor_nth = self.anchor_nth.max(o.anchor_nth);
    }
}

impl Features {
    /// Имён в признаках: цена их копии.
    fn names(&self) -> usize {
        self.classes.len() + self.ids.len() + self.attrs.len() + self.has_names.len() + self.nth.len()
    }

    /// Признаки таблицы `o` — к своим (Blink `RuleFeatureSet::Merge`).
    fn merge(&mut self, o: &Features) {
        let Features {
            classes, ids, attrs, states, has_names, has_states, structure, adjacent, later_siblings,
            moved, of_siblings, has, all_by, top: _, nth, in_nth: _,
        } = o;
        for (to, from) in [(&mut self.classes, classes), (&mut self.ids, ids), (&mut self.attrs, attrs)] {
            from.iter().for_each(|(name, &r)| raise(to, name, r));
        }
        for (to, &from) in self.states.iter_mut().zip(states) {
            *to = (*to).max(from);
        }
        self.has_names.extend(has_names.iter().cloned());
        for (to, from) in self.has_states.iter_mut().zip(has_states) {
            *to |= from;
        }
        self.structure |= structure;
        self.adjacent = self.adjacent.max(*adjacent);
        self.later_siblings |= later_siblings;
        self.moved = self.moved.max(*moved);
        self.of_siblings |= of_siblings;
        self.has.merge(has);
        for (key, by) in all_by {
            self.all_by.entry(key.clone()).or_insert_with(|| by.clone());
        }
        for (key, &r) in nth {
            let v = self.nth.entry(key.clone()).or_default();
            *v = (*v).max(r);
        }
    }

    pub(crate) fn class(&self, name: &str) -> Reach {
        self.classes.get(&*lookup_key(name)).copied().unwrap_or_default()
    }

    /// Селектор, давший классу `name` охват `All` (для следа).
    pub(crate) fn all_by(&self, kind: Name, name: &str) -> Option<&str> {
        self.all_by.get(&(kind, name.to_ascii_lowercase())).map(String::as_str)
    }

    /// Охват детей родителя при смене признака из `S` в `:nth-*(of S)`.
    pub(crate) fn nth(&self, kind: Name, name: &str) -> Option<Reach> {
        if self.nth.is_empty() {
            return None;
        }
        self.nth.get(&(kind, name.to_ascii_lowercase())).copied()
    }

    fn raise_class(&mut self, name: &str, r: Reach) {
        raise(&mut self.classes, name, r);
        self.note(Name::Class, name, r);
    }

    fn raise_id(&mut self, name: &str, r: Reach) {
        raise(&mut self.ids, name, r);
        self.note(Name::Id, name, r);
    }

    fn raise_attr(&mut self, name: &str, r: Reach) {
        raise(&mut self.attrs, name, r);
        self.note(Name::Attribute, name, r);
    }

    /// Признак внутри `S` из `:nth-*(of S)` и первый селектор, давший признаку охват `All` (для
    /// следа).
    fn note(&mut self, kind: Name, name: &str, r: Reach) {
        if let Some(n) = self.in_nth {
            let v = self.nth.entry((kind, name.to_ascii_lowercase())).or_default();
            *v = (*v).max(n);
        }
        if r == Reach::All
            && let Some(top) = &self.top
        {
            use cssparser::ToCss;
            self.all_by.entry((kind, name.to_ascii_lowercase())).or_insert_with(|| top.to_css_string());
        }
    }

    pub(crate) fn id(&self, name: &str) -> Reach {
        self.ids.get(&*lookup_key(name)).copied().unwrap_or_default()
    }

    pub(crate) fn attribute(&self, local: &str) -> Reach {
        self.attrs.get(&*lookup_key(local)).copied().unwrap_or_default()
    }

    pub(crate) fn state(&self, s: DomState) -> Reach {
        self.states[s as usize]
    }

    /// Читают ли селекторы положение среди соседей.
    pub(crate) fn structure(&self) -> bool {
        self.structure
    }

    /// Сколько соседей после места правки достают `+`; `None` — есть `~`: все.
    pub(crate) fn adjacent(&self) -> Option<usize> {
        (!self.later_siblings).then_some(self.adjacent)
    }

    /// Сколько следующих соседей сбрасывать за элементом, чьё положение среди соседей сменилось
    /// (Blink `RuleFeatureSet` — соседский набор `:nth-*`).
    pub(crate) fn moved(&self) -> usize {
        self.moved
    }

    /// Есть ли `:nth-*(of S)`, чей `S` зависит от соседей.
    pub(crate) fn of_siblings(&self) -> bool {
        self.of_siblings
    }

    /// Позиционный псевдокласс в составном с охватом `at`; `adjacent` — сколько соседей пройдено
    /// правее (0 — их прошёл внешний селектор).
    fn position(&mut self, at: Reach, adjacent: usize) {
        self.structure = true;
        // В `S` из `:nth-*(of S)` положение элемента меняет счёт всех соседей.
        if at >= Reach::Siblings || self.in_nth.is_some() {
            let known = at == Reach::Siblings && adjacent > 0 && self.in_nth.is_none();
            self.moved = self.moved.max(if known { adjacent } else { usize::MAX });
        }
    }

    pub(crate) fn in_has(&self, kind: Name, name: &str) -> bool {
        !self.has_names.is_empty() && self.has_names.contains(&(kind, name.to_ascii_lowercase()))
    }

    pub(crate) fn state_in_has(&self, s: DomState) -> bool {
        self.has_states[s as usize]
    }

    fn mark_state(&mut self, s: DomState, r: Reach) {
        // Смена состояния не сбрасывает соседей по `:nth-*(of …)`: охват — всё.
        let r = if self.in_nth.is_some() { Reach::All } else { r };
        let v = &mut self.states[s as usize];
        *v = (*v).max(r);
    }

    /// Признаки селектора `sel`; `at` — охват его субъекта (`Subject`), соседа (`Siblings`) или
    /// другой ветви (`All`); предки того, что правее, достают до поддерева (`Element`).
    pub(crate) fn scan(&mut self, sel: &Selector<SelectorImpl>, at: Reach) {
        let top = self.top.is_none();
        if top {
            self.top = Some(sel.clone());
        }
        self.scan_rule(sel, at);
        if top {
            self.top = None;
        }
    }

    fn scan_rule(&mut self, sel: &Selector<SelectorImpl>, at: Reach) {
        let mut adjacent = 0;
        self.scan_in(sel, at, &mut adjacent);
        self.adjacent = self.adjacent.max(adjacent);
    }

    /// Признаки корня или предела `@scope`: их элемент — предок субъекта правил области.
    pub(crate) fn scan_scope(&mut self, sel: &Selector<SelectorImpl>) {
        self.outer(|f| f.scan(sel, Reach::Element));
    }

    /// `scan` селектора, чей субъект — предок субъекта правила.
    fn outer(&mut self, scan: impl FnOnce(&mut Self)) {
        let before = std::mem::take(&mut self.has.reach);
        scan(self);
        self.has.outer |= self.has.reach != Reach::None;
        self.has.reach = self.has.reach.max(before);
    }

    fn scan_in(&mut self, sel: &Selector<SelectorImpl>, at: Reach, adjacent: &mut usize) {
        let mut cur = at;
        for c in sel.iter_raw_match_order() {
            match c {
                // Левее соседнего комбинатора — сосед того, что правее; левее потомкового или
                // дочернего — его предок (у соседа те же предки, что у субъекта).
                Component::Combinator(c @ (Combinator::NextSibling | Combinator::LaterSibling)) => {
                    cur = cur.max(Reach::Siblings);
                    self.structure = true;
                    match c {
                        Combinator::NextSibling => *adjacent = adjacent.saturating_add(1),
                        _ => {
                            *adjacent = usize::MAX;
                            self.later_siblings = true;
                        }
                    }
                }
                // Левее `::slotted()` и `::part()` — слот и хозяин, предки по плоскому дереву.
                Component::Combinator(
                    Combinator::Child | Combinator::Descendant | Combinator::SlotAssignment | Combinator::Part,
                ) => cur = at.max(Reach::Element),
                c => self.simple(c, cur, adjacent),
            }
        }
    }

    /// Простой селектор (не комбинатор) в составном с охватом `cur`.
    fn simple(&mut self, c: &Component<SelectorImpl>, cur: Reach, adjacent: &mut usize) {
        match c {
            Component::Nth(_) => self.position(cur, *adjacent),
            Component::Class(a) => self.raise_class(a.as_ref(), cur),
            Component::ID(a) => self.raise_id(a.as_ref(), cur),
            Component::AttributeInNoNamespaceExists { local_name_lower, .. } => {
                self.raise_attr(local_name_lower.as_ref(), cur);
            }
            Component::AttributeInNoNamespace { local_name, .. } => self.raise_attr(local_name.as_ref(), cur),
            Component::AttributeOther(a) => self.raise_attr(a.local_name_lower.as_ref(), cur),
            Component::Empty => self.mark_state(DomState::Empty, cur),
            Component::NonTSPseudoClass(pc) => self.pseudo_class(pc, cur, adjacent),
            Component::Is(list) | Component::Where(list) | Component::Negation(list) => {
                for s in list.slice() {
                    self.scan_in(s, cur, adjacent);
                }
            }
            Component::Has(list) => {
                self.has.reach = self.has.reach.max(cur);
                if let Some(n) = self.in_nth {
                    self.has.anchor_nth = self.has.anchor_nth.max(Some(n));
                }
                for r in list.iter() {
                    self.has.siblings |= !r.match_hint.is_descendant_direction();
                    self.scan_has(&r.selector, cur);
                }
            }
            // Blink `ExtractInvalidationSetFeaturesFromSelectorList` с `in_nth_child`
            // (rule_invalidation_data_visitor.cc:815) и `MarkInvalidationSetsWithinNthChild`
            // (:1582): у признаков `S` — ещё и соседи элемента.
            Component::NthOf(data) => {
                self.structure = false;
                let outer = self.in_nth;
                let n = if cur >= Reach::Element { Reach::Element } else { Reach::Subject };
                self.in_nth = Some(outer.map_or(n, |o| o.max(n)));
                for s in data.selectors() {
                    self.scan_in(s, cur, adjacent);
                }
                self.in_nth = outer;
                self.of_siblings |= self.structure;
                self.position(cur, *adjacent);
            }
            // Хозяин и его предки по плоскому дереву, слот — на цепочке предков субъекта.
            Component::Host(Some(s)) | Component::Slotted(s) => self.scan_in(s, cur, adjacent),
            _ => {}
        }
    }

    /// Признаки аргумента `:has()` (Blink `CollectValuesInHasArgument`,
    /// rule_invalidation_data_visitor.cc:1190): их элемент лежит в поддереве якоря или у его
    /// следующих соседей, и якорь находится от места смены вверх. `anchor` — охват составного с
    /// `:has()`. Составное левее комбинатора внутри `:is()`/`:where()`/`:not()` бывает и выше якоря
    /// — [`Self::logical_in_has`]; унаследованное состояние меняется у потомков элемента — `All`.
    fn scan_has(&mut self, sel: &Selector<SelectorImpl>, anchor: Reach) {
        for c in sel.iter_raw_match_order() {
            self.has_component(c, anchor);
        }
    }

    fn has_component(&mut self, c: &Component<SelectorImpl>, anchor: Reach) {
        match c {
            Component::Class(a) => self.has_name(Name::Class, a.as_ref()),
            Component::ID(a) => self.has_name(Name::Id, a.as_ref()),
            Component::AttributeInNoNamespaceExists { local_name_lower, .. } => {
                self.has_name(Name::Attribute, local_name_lower.as_ref());
            }
            Component::AttributeInNoNamespace { local_name, .. } => {
                self.has_name(Name::Attribute, local_name.as_ref());
            }
            Component::AttributeOther(a) => self.has_name(Name::Attribute, a.local_name_lower.as_ref()),
            Component::Empty => self.has_states[DomState::Empty as usize] = true,
            Component::Is(list) | Component::Where(list) | Component::Negation(list) => {
                for s in list.slice() {
                    self.logical_in_has(s, anchor);
                }
            }
            Component::NonTSPseudoClass(PseudoClass::WebkitAny(list)) => {
                for s in list.iter() {
                    self.logical_in_has(s, anchor);
                }
            }
            Component::NonTSPseudoClass(
                pc @ (PseudoClass::Lang(_)
                | PseudoClass::Dir(_)
                | PseudoClass::Disabled
                | PseudoClass::Enabled
                | PseudoClass::ReadOnly
                | PseudoClass::ReadWrite
                | PseudoClass::HostContext(_)),
            ) => {
                let mut adjacent = 0;
                self.pseudo_class(pc, Reach::All, &mut adjacent);
                self.adjacent = self.adjacent.max(adjacent);
            }
            Component::NonTSPseudoClass(pc) => {
                if let Some(s) = dom_state(pc) {
                    self.has_states[s as usize] = true;
                }
            }
            // Blink кладёт в признаки аргумента только сам `:nth-*` (`AddValueOfSimpleSelectorInHasArgument`,
            // :1178); признаки `S` — как у логических сочетаний, и якоря ищутся перед всеми соседями.
            Component::NthOf(data) => {
                self.has.nth = true;
                for s in data.selectors() {
                    self.logical_in_has(s, anchor);
                }
            }
            // В аргументе `:has()` не совпадают: `::slotted()` — псевдоэлемент, `:host` — без
            // признаков вне своей тени, вложенный `:has()` приходит только через `&`.
            Component::Host(Some(s)) | Component::Slotted(s) => self.scan_has(s, anchor),
            Component::Has(list) => {
                for r in list.iter() {
                    self.scan_has(&r.selector, anchor);
                }
            }
            _ => {}
        }
    }

    /// Сложный селектор внутри `:is()`/`:where()`/`:not()` аргумента `:has()` (Blink
    /// `AddFeaturesToInvalidationSetsForLogicalCombinationInHas`, rule_invalidation_data_visitor.cc:1377):
    /// правое составное — в области проверки аргумента (только признаки `:has()`), левее — как
    /// приписанное слева к составному с `:has()` (`.a:has(:is(.b ~ .c .d))` → `.b ~ .c .a`), комбинатор
    /// всегда непрямой (:1443). Все признаки — и в признаках `:has()` (`AddValuesInComplexSelectorInsideIsWhereNot`, :1112).
    fn logical_in_has(&mut self, sel: &Selector<SelectorImpl>, anchor: Reach) {
        let mut at: Option<Reach> = None;
        // Якорь левее внешнего `+` или `~` сам бывает элементом из `sel`: цепочка продолжает внешнюю,
        // её длина здесь не известна.
        let mut adjacent = if anchor >= Reach::Siblings { usize::MAX } else { 0 };
        for c in sel.iter_raw_match_order() {
            match c {
                Component::Combinator(c @ (Combinator::NextSibling | Combinator::LaterSibling)) => {
                    at = Some(at.unwrap_or(anchor).max(Reach::Siblings));
                    self.structure = true;
                    match c {
                        Combinator::NextSibling => adjacent = usize::saturating_add(adjacent, 1),
                        _ => {
                            adjacent = usize::MAX;
                            self.later_siblings = true;
                        }
                    }
                }
                Component::Combinator(_) => at = Some(anchor.max(Reach::Element)),
                c => {
                    self.has_component(c, anchor);
                    if let Some(at) = at {
                        self.simple(c, at, &mut adjacent);
                    }
                }
            }
        }
        if at.is_some() {
            self.adjacent = self.adjacent.max(adjacent);
        }
    }

    fn has_name(&mut self, kind: Name, name: &str) {
        self.has_names.insert((kind, name.to_ascii_lowercase()));
    }

    fn pseudo_class(&mut self, pc: &PseudoClass, at: Reach, adjacent: &mut usize) {
        match pc {
            // Наследуются от предков (язык, направление, `fieldset`/`optgroup`, `contenteditable`):
            // смена у элемента меняет сопоставление его поддерева.
            PseudoClass::Lang(_) => self.mark_state(DomState::Lang, at.max(Reach::Element)),
            PseudoClass::Dir(_) => self.mark_state(DomState::Dir, at.max(Reach::Element)),
            PseudoClass::Disabled | PseudoClass::Enabled => self.mark_state(DomState::Disabled, at.max(Reach::Element)),
            PseudoClass::ReadOnly | PseudoClass::ReadWrite => self.mark_state(DomState::ReadWrite, at.max(Reach::Element)),
            // Предки хозяина по плоскому дереву.
            PseudoClass::HostContext(s) => self.outer(|f| f.scan(s, at.max(Reach::Element))),
            PseudoClass::WebkitAny(list) => {
                for s in list.iter() {
                    self.scan_in(s, at, adjacent);
                }
            }
            _ => {
                if let Some(s) = dom_state(pc) {
                    self.mark_state(s, at);
                }
            }
        }
    }
}

/// Состояние псевдокласса, который читает только сам элемент.
fn dom_state(pc: &PseudoClass) -> Option<DomState> {
    Some(match pc {
        PseudoClass::Checked => DomState::Checked,
        PseudoClass::ListBox => DomState::ListBox,
        PseudoClass::Modal => DomState::Modal,
        PseudoClass::PopoverOpen => DomState::PopoverOpen,
        PseudoClass::Open => DomState::Open,
        PseudoClass::Fullscreen => DomState::Fullscreen,
        PseudoClass::DialogInTopLayer | PseudoClass::PopoverInTopLayer => DomState::TopLayer,
        PseudoClass::Link | PseudoClass::AnyLink => DomState::Link,
        PseudoClass::Required | PseudoClass::Optional => DomState::Required,
        PseudoClass::Default => DomState::Default,
        PseudoClass::Indeterminate => DomState::Indeterminate,
        PseudoClass::PlaceholderShown => DomState::PlaceholderShown,
        PseudoClass::Defined => DomState::Defined,
        PseudoClass::Target => DomState::Target,
        // Разбирает `pseudo_class`.
        PseudoClass::Lang(_)
        | PseudoClass::Dir(_)
        | PseudoClass::Disabled
        | PseudoClass::Enabled
        | PseudoClass::ReadOnly
        | PseudoClass::ReadWrite
        | PseudoClass::HostContext(_)
        | PseudoClass::WebkitAny(_) => return None,
        // Состояния пользователя — `state::scan`; `:state()` и переходы вида не наступают.
        PseudoClass::Never(_) | PseudoClass::State(_) | PseudoClass::ActiveViewTransitionType(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn features(css_text: &str) -> Features {
        let enabled = |_: &str| true;
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let sheet = css::parse_stylesheet(css_text, &ctx);
        let mut f = Features::default();
        for r in &sheet.rules {
            if let css::Rule::Style(s) = r {
                for sel in s.selectors.slice() {
                    f.scan(sel, Reach::Subject);
                }
            }
        }
        f
    }

    /// Ответ набора таблиц — как у одной таблицы с правилами всех.
    #[test]
    fn sheets_answer_together() {
        let sheets = [
            ".a .x { color: red } .b + .x { color: red }",
            ".b ~ .x { color: red } .a:has(+ .c) { color: red }",
            ".c + .d + .x { color: red } #i { color: red } li:nth-child(odd of .n) .x { color: red }",
        ];
        for n in 0..=sheets.len() {
            for from in 0..=n {
                let one = features(&sheets[from..n].join(" "));
                let all = FeatureSet::new(sheets[from..n].iter().map(|s| Arc::new(features(s))).collect());
                for name in ["a", "b", "c", "d", "x", "n"] {
                    assert_eq!(all.class(name), one.class(name), "{name}");
                    assert_eq!(all.in_has(Name::Class, name), one.in_has(Name::Class, name), "{name}");
                    assert_eq!(all.nth(Name::Class, name), one.nth(Name::Class, name), "{name}");
                }
                assert_eq!(all.id("i"), one.id("i"));
                assert_eq!(all.adjacent(), one.adjacent());
                assert_eq!(all.moved(), one.moved());
                assert_eq!(all.structure(), one.structure());
                assert_eq!(all.of_siblings(), one.of_siblings());
                assert_eq!(all.has, one.has);
            }
        }
    }

    #[test]
    fn positions() {
        let f = features(".a .b > .c {} .d + .e {} .f ~ .g .h {} :has(.i) {} :nth-child(2 of .j) {} \
            :is(.k, .l + *) {} #m {} [n] {} [O=p] {} :checked {} .q:empty {} :not(.r) .s {} \
            .t::slotted(.u) {}");
        // Слот — предок слотированного по плоскому дереву.
        assert_eq!(f.class("t"), Reach::Element);
        assert_eq!(f.class("u"), Reach::Subject);
        assert_eq!(f.class("a"), Reach::Element);
        assert_eq!(f.class("c"), Reach::Subject);
        assert_eq!(f.class("d"), Reach::Siblings);
        assert_eq!(f.class("e"), Reach::Subject);
        assert_eq!(f.class("f"), Reach::Siblings);
        assert_eq!(f.class("g"), Reach::Element);
        // Внутри `:has()` — не охват самого элемента, а поиск якорей.
        assert_eq!((f.class("i"), f.in_has(Name::Class, "I")), (Reach::None, true));
        assert!(!f.in_has(Name::Class, "a") && !f.in_has(Name::Id, "i"));
        // Сам элемент, а дети его родителя — если сопоставлялись с `:nth-*(of …)`.
        assert_eq!((f.class("j"), f.nth(Name::Class, "j")), (Reach::Subject, Some(Reach::Subject)));
        assert_eq!(f.nth(Name::Class, "k"), None);
        assert_eq!(f.class("k"), Reach::Subject);
        assert_eq!(f.class("l"), Reach::Siblings);
        assert_eq!(f.class("r"), Reach::Element);
        assert_eq!(f.class("zz"), Reach::None);
        assert_eq!(f.class("A"), Reach::Element);
        assert_eq!(f.id("m"), Reach::Subject);
        assert_eq!(f.attribute("n"), Reach::Subject);
        assert_eq!(f.attribute("o"), Reach::Subject);
        assert_eq!(f.state(DomState::Checked), Reach::Subject);
        assert_eq!(f.state(DomState::Empty), Reach::Subject);
        assert_eq!(f.state(DomState::Target), Reach::None);
        assert!(f.structure());
    }

    #[test]
    fn structure() {
        assert!(!features(".a .b > .c, #d, [e], :not(.f), div:has(.b) {}").structure());
        for css in [".a:first-child {}", "li:nth-last-of-type(2) {}", ".a + .b {}", ".a ~ .b .c {}", ":is(.a:only-child) {}", ":nth-child(2 of .a) {}"] {
            assert!(features(css).structure(), "{css}");
        }
        assert_eq!(features(".a + .b + .c {} .a:is(.b + .c) + .d {} .a + .b {}").adjacent(), Some(2));
        assert_eq!(features(".a + .b {} .a ~ .b {}").adjacent(), None);
    }

    #[test]
    fn positions_left_of_siblings() {
        let moved = |css: &str| features(css).moved();
        for css in [
            "li:first-child {} .a ~ .b:nth-child(2n) {} .a + .b {}",
            ".a + .b :last-child, li:nth-child(2) p {}",
            ".a:has(+ :first-child) {}",
        ] {
            assert_eq!(moved(css), 0, "{css}");
        }
        for css in [
            ".a ~ .b {} li:first-child + li {}",
            ":is(:nth-last-child(2), .a) + li p {}",
            ":not(:only-child) + li {}",
            ":-webkit-any(:first-of-type) + li {}",
            ":nth-child(2 of .a) + li {}",
        ] {
            assert_eq!(moved(css), 1, "{css}");
        }
        assert_eq!(moved("li:first-child + li + li {} li:last-child + li {}"), 2);
        for css in ["li:first-child ~ li {}", "li:nth-child(odd) + li ~ li {}", ":nth-child(2 of :first-child + li) {}"] {
            assert_eq!(moved(css), usize::MAX, "{css}");
        }
    }

    /// Что сбрасывать у якоря `:has()` и какие признаки в его аргументе достают шире предков.
    #[test]
    fn nth_of_siblings() {
        for css in [
            "li:nth-last-child(2 of .a) {} .k ~ .m {} li:first-child + li {}",
            ".k ~ li:nth-child(2 of .a, :not(.b)) {}",
            "li:nth-last-of-type(2) {}",
        ] {
            assert!(!features(css).of_siblings(), "{css}");
        }
        for css in [
            "li:nth-last-child(2 of :not(.k ~ .m)) {}",
            "li:nth-child(2 of .a, .k + .m) {}",
            ":not(:nth-child(1 of .a, :is(:last-of-type))) p {}",
            ":nth-child(2 of .a, :nth-last-child(1 of .b)) {}",
            ":-webkit-any(:nth-last-child(2 of :first-child)) {}",
        ] {
            assert!(features(css).of_siblings(), "{css}");
        }
    }

    /// Ответы набора из многих таблиц — те же, что у одной таблицы со всеми правилами.
    #[test]
    fn many_sheets_answer_as_one() {
        let rules = [
            ".a .b > #c {}", ".b + .D {}", ".a ~ .e .f {}", "[g]:has(.h, :checked) .i {}", "#C:first-child + .j {}",
            ":nth-child(2 of .k:has(.l)) .m {}", ":nth-child(2 of :first-child) {}", ".n:disabled + .n + .n {}",
            ":host-context(:has(~ .o)) .p {}", ":not(.q:empty) {}", ":is(.r ~ .s):has(#t) + [U] {}",
        ];
        let names = "abcdefghijklmnopqrstuvwxyz";
        for n in 0..=rules.len() {
            // Крупные таблицы без общих имён занимают места первых: правила остаются в слитом наборе.
            for large in [0, LARGE - 1, LARGE + 1] {
                let wide = |i: usize| (0..9).map(|k| format!(".w{i}-{k} {{}}")).collect::<String>();
                let list: Vec<String> = (0..large).map(wide).chain(rules[..n].iter().map(|r| r.to_string())).collect();
                let one = features(&list.concat());
                let set = FeatureSet::new(list.iter().map(|css| Arc::new(features(css))).collect());
                assert_eq!(set.has, one.has);
                assert_eq!(
                    (set.structure(), set.adjacent(), set.moved(), set.of_siblings()),
                    (one.structure(), one.adjacent(), one.moved(), one.of_siblings()),
                );
                for name in (0..names.len()).map(|i| &names[i..=i]) {
                    assert_eq!(
                        (set.class(name), set.id(name), set.attribute(name)),
                        (one.class(name), one.id(name), one.attribute(name)),
                        "{name}: {n} правил, {large} крупных",
                    );
                    for kind in [Name::Class, Name::Id, Name::Attribute] {
                        assert_eq!((set.in_has(kind, name), set.nth(kind, name)), (one.in_has(kind, name), one.nth(kind, name)));
                        assert_eq!(set.all_by(kind, name).is_some(), one.all_by(kind, name).is_some());
                    }
                }
                for s in [DomState::Checked, DomState::Disabled, DomState::Empty, DomState::Link] {
                    assert_eq!((set.state(s), set.state_in_has(s)), (one.state(s), one.state_in_has(s)));
                }
            }
        }
    }

    #[test]
    fn has() {
        let has = |css: &str| {
            let h = features(css).has;
            (h.reach, h.siblings, h.outer)
        };
        assert_eq!(has(".a .b + .c {}"), (Reach::None, false, false));
        assert_eq!(has(".a:has(> .b .c) {}"), (Reach::Subject, false, false));
        assert_eq!(has(".a:not(:has(~ .b)) .c {}"), (Reach::Element, true, false));
        assert_eq!(has(".a:has(.b) + .c {}"), (Reach::Siblings, false, false));
        assert_eq!(has(":nth-child(2 of :has(.b)) {}"), (Reach::Subject, false, false));
        assert_eq!(features(":nth-child(2 of :has(.b)) p {}").has.anchor_nth, Some(Reach::Element));
        assert_eq!(features(".a:has(.b) {}").has.anchor_nth, None);
        assert_eq!(has(":host-context(:has(.b)) .a {} .c:has(.d) {}"), (Reach::Element, false, true));
        let f = features(":has(.a:is(.b, .c .d):nth-child(2 of .e)) {} :has(:disabled, :checked, :empty) {}");
        // Левее комбинатора в `:is()` — предок якоря (`.c .a`); `S` из `:nth-*(of S)` — соседи
        // якорей, их ищет `has_targets`.
        for (c, want) in [("a", (Reach::None, true)), ("b", (Reach::None, true)), ("c", (Reach::Element, true)), ("d", (Reach::None, true)), ("e", (Reach::None, true))] {
            assert_eq!((f.class(c), f.in_has(Name::Class, c)), want, "{c}");
        }
        assert!(f.has.nth && !features(":has(.a:is(.b, .c .d)) {}").has.nth);
        assert_eq!(f.state(DomState::Disabled), Reach::All);
        assert!(f.state_in_has(DomState::Checked) && f.state_in_has(DomState::Empty) && !f.state_in_has(DomState::Disabled));
    }

    /// Логические сочетания в `:has()` (Blink rule_invalidation_data_visitor.cc:1222): левее
    /// комбинатора — как приписанное слева к составному с `:has()`.
    #[test]
    fn logical_in_has() {
        let f = features(".a:has(:is(.b ~ .c .d)) {} .e .f:has(:not(.g + .h)) {} .i + .j:has(> :where(.k > .l)) {}");
        for (c, want) in [
            ("b", (Reach::Siblings, true)),
            ("c", (Reach::Element, true)),
            ("d", (Reach::None, true)),
            ("g", (Reach::Siblings, true)),
            ("h", (Reach::None, true)),
            ("k", (Reach::Element, true)),
            ("l", (Reach::None, true)),
        ] {
            assert_eq!((f.class(c), f.in_has(Name::Class, c)), want, "{c}");
        }
        // Якорь левее соседнего комбинатора: охват не уже, чем у якоря.
        assert_eq!(features(".j:has(:is(.k .l)) + .i {}").class("k"), Reach::Siblings);
        for c in ["b", "c", "d", "g", "h", "k", "l"] {
            assert_ne!(f.class(c), Reach::All, "{c}");
        }
        // Якорь — сам `.k`: сдвиг первого ребёнка достаёт до `.i` через два `+`.
        let f = features(".j:has(:is(:first-child + .k .l)) + .i {}");
        assert_eq!((f.moved(), f.adjacent()), (usize::MAX, Some(usize::MAX)));
        let f = features(".j:has(:is(:first-child + .k .l)) .i {}");
        assert_eq!((f.moved(), f.adjacent()), (1, Some(1)));
        assert_eq!(features(".j:has(:is(.k, .l)) + .i {}").adjacent(), Some(1));
    }

    /// Признаки в `S` из `:nth-*(of S)` (Blink `MarkInvalidationSetsWithinNthChild`,
    /// rule_invalidation_data_visitor.cc:1582): охват по месту в `S`, дети родителя — по месту
    /// `:nth-*()`; состояния — всё.
    #[test]
    fn nth_of() {
        let f = features(".a > :nth-child(2 of [class^=v], .w) {} :nth-last-child(1 of #x .y) p {} \
            li:nth-child(odd of .z + .u) {} :nth-child(1 of :checked) {}");
        let nth = |k: Name, n: &str| f.nth(k, n);
        assert_eq!((f.attribute("class"), nth(Name::Attribute, "class")), (Reach::Subject, Some(Reach::Subject)));
        assert_eq!((f.class("w"), nth(Name::Class, "w")), (Reach::Subject, Some(Reach::Subject)));
        assert_eq!((f.class("a"), nth(Name::Class, "a")), (Reach::Element, None));
        assert_eq!((f.id("x"), nth(Name::Id, "x")), (Reach::Element, Some(Reach::Element)));
        assert_eq!((f.class("y"), nth(Name::Class, "y")), (Reach::Element, Some(Reach::Element)));
        assert_eq!((f.class("z"), nth(Name::Class, "z")), (Reach::Siblings, Some(Reach::Subject)));
        assert_eq!(f.state(DomState::Checked), Reach::All);
        assert_eq!(f.all_by(Name::Attribute, "class"), None);
        assert!(f.all_by(Name::Class, "w").is_none() && f.in_nth.is_none());
    }
}
