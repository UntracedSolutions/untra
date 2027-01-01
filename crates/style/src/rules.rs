//! Таблицы стилей входом (`css::StyleSheet` с уже загруженными `@import`) и набор правил
//! документа: правила с индексом по самому правому составному селектору (id, класс, тег,
//! остальные), источник (Cascade 5 §6.3), порядок слоёв (§6.4), условные правила `@media`
//! (Media Queries 4) и `@supports`, вложенные правила (CSS Nesting).
//!
//! Правила разбираются один раз на содержимое таблицы ([`SheetRules`], Blink
//! `StyleSheetContents::EnsureRuleSet`, style_sheet_contents.cc:881), области дерева держат ссылки
//! на них ([`TreeRules`], Blink `ScopedStyleResolver::active_style_sheets_`), набор документа —
//! ссылки на области ([`RuleSet`]).

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use css::{Atom, DeclarationBlock, MediaEnv, MediaList, PropertyId, SelectorImpl};
use selectors::SelectorList;
use selectors::context::QuirksMode;
use selectors::parser::{AncestorHashes, Combinator, Component, Selector};

use crate::container::ContainerRule;
use crate::pseudo::Pseudo;
use crate::scope::Scope;
use crate::state::{StateReach, StateUse};

/// Источник таблицы стилей (Cascade 5 §6.3).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Origin {
    UserAgent,
    User,
    Author,
}

/// Таблица, которую вызывающий отдаёт по `@import`: абсолютный адрес (после перенаправлений —
/// тот, что станет базовым у таблицы) и разобранное содержимое.
pub struct Imported {
    pub url: String,
    pub sheet: Arc<css::StyleSheet>,
}

/// Таблица с загруженными импортами: `imports[i]` — таблица `i`-го правила `@import`
/// (`None` — не загружена или цикл).
#[derive(Clone)]
struct Loaded {
    sheet: Arc<css::StyleSheet>,
    /// Адрес таблицы — база относительных `url()`; `None` у таблицы без адреса.
    url: Option<Arc<str>>,
    imports: Vec<Option<Loaded>>,
}

/// Таблица стилей документа: источник, разобранная таблица (`css::parse_stylesheet`) и
/// импортированные таблицы. Сеть `style` не трогает: `@import` разрешает вызывающий.
pub struct StyleSheet {
    origin: Origin,
    root: Loaded,
    /// Родитель владельца таблицы (`<style>`, `<link>`) — корень неявных `@scope`, номер
    /// `StyleTree::key`.
    owner_parent: Option<u32>,
    /// Область дерева таблицы ([`StyleSheet::with_tree_scope`]).
    tree_scope: u32,
}

/// Область «любая»: правила UA и пользователя действуют во всех деревьях.
pub(crate) const ANY_SCOPE: u32 = u32::MAX;

/// Адрес без фрагмента: циклы `@import` сравниваются без него.
fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(u, _)| u)
}

impl StyleSheet {
    /// Таблица без импортов: правила `@import` в ней — отсутствующие таблицы.
    pub fn new(origin: Origin, sheet: Arc<css::StyleSheet>) -> Self {
        StyleSheet {
            origin,
            root: Loaded {
                sheet,
                url: None,
                imports: Vec::new(),
            },
            owner_parent: None,
            tree_scope: 0,
        }
    }

    /// Область дерева таблицы автора (Blink `TreeScope` владельца, `ScopedStyleResolver`):
    /// `0` — документ, иначе номер хозяина теневого корня + 1 (`StyleTree::tree_scope`).
    /// Правила таблицы сопоставляются только с элементами своей области, `:host` и
    /// `:host-context` — с хозяином, `::slotted()` — с назначенными в её слоты узлами
    /// (CSS Scoping 1 §3). У таблиц UA и пользователя область не учитывается.
    pub fn with_tree_scope(mut self, scope: u32) -> Self {
        self.tree_scope = scope;
        self
    }

    /// Родитель элемента-владельца таблицы (номер `StyleTree::key`): корень `@scope` без
    /// `<scope-start>` в ней и её импортах. Без него такие правила ничего не стилизуют.
    pub fn with_owner_parent(mut self, parent: Option<u32>) -> Self {
        self.owner_parent = parent;
        self
    }

    /// Таблица с адресом `url` (у встроенной `<style>` — адрес документа) и импортами:
    /// `load(base, href)` вызывается для каждого правила `@import` по порядку (глубже — по мере
    /// обхода) с адресом таблицы, где стоит правило, и `href` правила; возвращает уже
    /// загруженную таблицу или `None`. Импорт адреса одной из таблиц цепочки (без фрагмента) —
    /// цикл, пропускается.
    pub fn with_imports(
        origin: Origin,
        url: &str,
        sheet: Arc<css::StyleSheet>,
        load: &mut dyn FnMut(&str, &str) -> Option<Imported>,
    ) -> Self {
        let mut chain = vec![without_fragment(url).to_owned()];
        StyleSheet {
            origin,
            root: load_imports(sheet, &mut chain, load),
            owner_parent: None,
            tree_scope: 0,
        }
    }
}

impl StyleSheet {
    /// Та же действующая таблица (Blink: тот же `CSSStyleSheet` с тем же `RuleSet` в
    /// `ActiveStyleSheetVector`, Chromium 157.0.8103.78 active_style_sheets.cc:75): источник, область, родитель
    /// владельца, адреса и разборы таблицы и импортов — те же.
    pub(crate) fn same(&self, o: &StyleSheet) -> bool {
        self.origin == o.origin
            && self.owner_parent == o.owner_parent
            && self.tree_scope == o.tree_scope
            && self.root.same(&o.root)
    }

    /// Область правил таблицы: UA и пользователя — [`ANY_SCOPE`].
    fn scope(&self) -> u32 {
        match self.origin {
            Origin::Author => self.tree_scope,
            Origin::UserAgent | Origin::User => ANY_SCOPE,
        }
    }
}

impl Loaded {
    /// Тот же разбор (по указателю) с теми же импортами. Обёртка из одного `@import` (таблица
    /// `<link>`/`<style>` с условием `media`) создаётся заново при каждой сборке набора — она
    /// сравнивается по правилу.
    fn same(&self, o: &Loaded) -> bool {
        let wrapper = || match (&self.sheet.rules[..], &o.sheet.rules[..]) {
            ([css::Rule::Import(a)], [css::Rule::Import(b)]) => {
                a.href == b.href
                    && a.layer == b.layer
                    && a.supports == b.supports
                    && a.supported == b.supported
                    && a.media == b.media
                    && a.modifiers == b.modifiers
            }
            _ => false,
        };
        (Arc::ptr_eq(&self.sheet, &o.sheet) || wrapper())
            && self.url == o.url
            && self.imports.len() == o.imports.len()
            && self.imports.iter().zip(&o.imports).all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            })
    }

    /// Адрес разбора для поиска: у [`Self::same`] таблиц он один. Обёртка из одного `@import` каждый
    /// раз новая — берётся разбор под ней.
    fn address(&self) -> usize {
        match &self.sheet.rules[..] {
            [css::Rule::Import(_)] => self.imports.first().and_then(Option::as_ref).map_or(0, Loaded::address),
            _ => Arc::as_ptr(&self.sheet) as usize,
        }
    }
}

fn load_imports(
    sheet: Arc<css::StyleSheet>,
    chain: &mut Vec<String>,
    load: &mut dyn FnMut(&str, &str) -> Option<Imported>,
) -> Loaded {
    let mut imports = Vec::new();
    for rule in &sheet.rules {
        let css::Rule::Import(import) = rule else {
            continue;
        };
        let base = chain.last().cloned().unwrap_or_default();
        let loaded = load(&base, &import.href).and_then(|i| {
            let url = without_fragment(&i.url).to_owned();
            if chain.contains(&url) {
                return None;
            }
            chain.push(url);
            let l = load_imports(i.sheet, chain, load);
            chain.pop();
            Some(l)
        });
        imports.push(loaded);
    }
    let url = chain.last().map(|u| Arc::from(u.as_str()));
    Loaded {
        sheet,
        url,
        imports,
    }
}

/// Селектор правила в наборе.
pub(crate) struct Entry {
    /// Селектор для сопоставления: `&` заменён списком родителя.
    pub selector: Selector<SelectorImpl>,
    specificity: u32,
    /// Индекс блока объявлений в `SheetRules::blocks`.
    rule: u32,
    /// Порядок появления правила в таблице.
    order: u32,
    /// Узел слоя в `SheetRules::layers`; место в каскаде — `TreeSheet::places`.
    layer: u32,
    /// Ближайшее `@scope` правила (индекс в `SheetRules::scopes`).
    pub scope: Option<u32>,
    /// Ближайшее `@container` правила (индекс в `SheetRules::containers`).
    pub container: Option<u32>,
    /// Вид записи по правому составному селектору.
    pub kind: Kind,
    /// Псевдоэлемент, который стилизует селектор (`None` — элемент).
    pub pseudo: Option<Pseudo>,
    /// Есть ли в блоке `content` (`all` не в счёт): без него правило бокса `::before`/`::after`
    /// не порождает (Blink `ElementRuleCollector::DidMatchRule`, element_rule_collector.cc:1384).
    pub content: bool,
    /// Хеши предковых составных селектора для фильтра предков: в режиме причуд классы и id не
    /// хешируются (сравнение без учёта регистра), поэтому наборов два.
    hashes: [AncestorHashes; 2],
}

impl Entry {
    /// Хеши для фильтра предков документа в режиме `quirks`.
    pub fn ancestor_hashes(&self, quirks: QuirksMode) -> &AncestorHashes {
        &self.hashes[usize::from(quirks == QuirksMode::Quirks)]
    }

    /// Начало сопоставляемой части селектора: 0, у видов полосы прокрутки — составной хозяина.
    pub fn host(&self) -> usize {
        if self.pseudo.is_some_and(Pseudo::is_scrollbar) {
            host_offset(&self.selector)
        } else {
            0
        }
    }
}

/// Вид записи (Blink `RuleSet::FindBestRuleSetAndAdd`, rule_set.cc:598/778): `::slotted()` в
/// правом составном — `slotted_pseudo_element_rules_`, `:host`/`:host-context` —
/// `shadow_host_rules_` (сопоставляются только с хозяином области), прочее — по корзинам.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Normal,
    /// `featureless` — хозяин сопоставляется как элемент без признаков (CSS Scoping 1 §3.1):
    /// в составном с `:host` подходят только `:host`, `:is()`/`:where()`/`:not()`, `:scope`,
    /// `:has()`. С `:host-context()` (его `selectors` для такого хозяина не допускает) — `false`,
    /// составной проверен при построении ([`host_compound`]).
    Host { featureless: bool },
    Slotted,
}

/// Вид записи селектора; `None` — селектор не совпадёт ни с чем (хозяин без признаков,
/// `MatchShadowHost`, selector_checker.cc:636).
fn kind_of(sel: &Selector<SelectorImpl>) -> Option<Kind> {
    let mut compound = sel.iter();
    if matches!(compound.clone().next(), Some(Component::PseudoElement(_))) {
        compound.by_ref().for_each(drop);
        compound.next_sequence();
    }
    let (mut host, mut context, mut slotted) = (false, false, false);
    for c in compound.clone() {
        match c {
            Component::Slotted(_) => slotted = true,
            Component::Host(_) => host = true,
            Component::NonTSPseudoClass(css::PseudoClass::HostContext(_)) => context = true,
            _ => {}
        }
    }
    if slotted {
        return Some(Kind::Slotted);
    }
    if !(host || context) {
        return Some(Kind::Normal);
    }
    host_compound(&mut compound).then_some(Kind::Host {
        featureless: !context,
    })
}

/// Место составного хозяина псевдоэлемента в порядке сопоставления.
fn host_offset(sel: &Selector<SelectorImpl>) -> usize {
    let split = |c: &Component<SelectorImpl>| matches!(c, Component::Combinator(Combinator::PseudoElement));
    sel.iter_raw_match_order().position(split).map_or(0, |i| i + 1)
}

/// Составной с `:host`/`:host-context()` может совпасть с хозяином без признаков (как
/// `selectors::matching::compound_matches_featureless_host`, но с `:host-context()`).
fn host_compound(compound: &mut selectors::parser::SelectorIter<'_, SelectorImpl>) -> bool {
    use selectors::parser::MatchesFeaturelessHost as M;
    let context = compound
        .clone()
        .any(|c| matches!(c, Component::NonTSPseudoClass(css::PseudoClass::HostContext(_))));
    compound.all(|c| match c {
        // `selectors` ставит неявное пространство имён листа перед `:host-context()` (для
        // `:host` — нет); Blink не добавляет его ни тому, ни другому (css_selector_parser.cc:56,
        // 2404), так что при `@namespace` по умолчанию составной с ним всё равно допустим.
        Component::DefaultNamespace(_) => context,
        Component::Host(_)
        | Component::NonTSPseudoClass(css::PseudoClass::HostContext(_))
        | Component::Scope
        | Component::ImplicitScope
        | Component::PseudoElement(_) => true,
        Component::Is(l) | Component::Where(l) => l
            .slice()
            .iter()
            .any(|s| s.matches_featureless_host(true) != M::Never),
        Component::Negation(l) => l
            .slice()
            .iter()
            .all(|s| s.matches_featureless_host(true) == M::Only),
        _ => false,
    })
}

/// Записи по корзинам.
#[derive(Default)]
struct Buckets {
    by_id: HashMap<Arc<str>, Vec<u32>>,
    by_class: HashMap<Arc<str>, Vec<u32>>,
    by_tag: HashMap<Arc<str>, Vec<u32>>,
    /// По имени атрибута (Blink `attr_rules_`): наличие имени проверяется один раз на все записи.
    by_attr: Vec<(Atom, Vec<u32>)>,
    /// Только корневой элемент (`root_element_rules_`).
    root: Vec<u32>,
    other: Vec<u32>,
}

impl Buckets {
    fn add(&mut self, to: &Bucket<'_>, at: u32) {
        let list = match to {
            Bucket::Id(s) => self.by_id.entry(key(s)).or_default(),
            Bucket::Class(s) => self.by_class.entry(key(s)).or_default(),
            Bucket::Root => &mut self.root,
            Bucket::Tag(s) => self.by_tag.entry(key(s)).or_default(),
            Bucket::Attr(name) => self.attr(name),
            Bucket::Any(all) => return all.iter().for_each(|b| self.add(b, at)),
            Bucket::Other => &mut self.other,
        };
        // Два варианта списка в одной корзине — одна запись.
        if list.last() != Some(&at) {
            list.push(at);
        }
    }

    fn attr(&mut self, name: &Atom) -> &mut Vec<u32> {
        let i = self.by_attr.iter().position(|(n, _)| n == name).unwrap_or_else(|| {
            self.by_attr.push((name.clone(), Vec::new()));
            self.by_attr.len() - 1
        });
        &mut self.by_attr[i].1
    }

    /// Корзины следующей таблицы области: её записи идут с номера `first`, больше всех прежних.
    fn append(&mut self, o: &Buckets, first: u32) {
        let shift = |to: &mut Vec<u32>, from: &[u32]| to.extend(from.iter().map(|&i| i + first));
        for (to, from) in
            [(&mut self.by_id, &o.by_id), (&mut self.by_class, &o.by_class), (&mut self.by_tag, &o.by_tag)]
        {
            for (k, v) in from {
                shift(to.entry(k.clone()).or_default(), v);
            }
        }
        for (name, v) in &o.by_attr {
            shift(self.attr(name), v);
        }
        shift(&mut self.root, &o.root);
        shift(&mut self.other, &o.other);
    }
}

/// Слов класса, до которых повторы отбрасываются без сортировки.
const MAX_WORDS: usize = 8;

/// Слияние упорядоченных списков корзин без повторов ([`TreeRef::candidates`]).
#[derive(Default)]
pub(crate) struct Candidates<'a> {
    lists: [&'a [u32]; 24],
    n: usize,
    /// Списки сверх `lists` (редко: много классов).
    more: Vec<&'a [u32]>,
    /// Список с наименьшей головой и наименьшая голова остальных: номера до неё есть только в нём.
    run: &'a [u32],
    limit: u32,
    /// Последний выданный номер: в других списках он пропускается.
    last: Option<u32>,
}

impl<'a> Candidates<'a> {
    fn add(&mut self, list: &'a [u32]) {
        if list.is_empty() {
            return;
        }
        match self.lists.get_mut(self.n) {
            Some(slot) => {
                *slot = list;
                self.n += 1;
            }
            None => self.more.push(list),
        }
    }
}

impl Iterator for Candidates<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        if let Some((&i, rest)) = self.run.split_first()
            && i < self.limit
        {
            self.run = rest;
            self.last = Some(i);
            return Some(i);
        }
        // Недочитанный список возвращается к остальным: место для него освобождено при взятии.
        let rest = std::mem::take(&mut self.run);
        self.add(rest);
        let last = self.last;
        let mut best: Option<(u32, usize)> = None;
        self.limit = u32::MAX;
        for (at, l) in self.lists[..self.n].iter_mut().chain(&mut self.more).enumerate() {
            if l.first().copied() == last {
                *l = l.get(1..).unwrap_or_default();
            }
            let Some(&head) = l.first() else { continue };
            match best {
                Some((min, _)) if min <= head => self.limit = self.limit.min(head),
                _ => {
                    self.limit = best.map_or(self.limit, |(min, _)| min);
                    best = Some((head, at));
                }
            }
        }
        let (min, at) = best?;
        let list = match at.checked_sub(self.n) {
            None => {
                self.n -= 1;
                self.lists.swap(at, self.n);
                self.lists[self.n]
            }
            Some(at) => self.more.swap_remove(at),
        };
        self.run = &list[1..];
        self.last = Some(min);
        Some(min)
    }
}

/// Номера записей по виду, псевдоэлементу и корзинам: одной таблицы или всей области.
#[derive(Default)]
struct Index {
    /// Правила элементов и (индекс — `Pseudo::index`) псевдоэлементов.
    elements: Buckets,
    pseudo: [Buckets; Pseudo::COUNT],
    /// Правила видов без `Pseudo::index`: `::highlight(name)`, полосы прокрутки.
    rare: HashMap<Pseudo, Buckets>,
    /// Записи [`Kind::Host`] и [`Kind::Slotted`] в порядке появления (любого псевдоэлемента).
    host: Vec<u32>,
    slotted: Vec<u32>,
}

impl Index {
    fn pseudo_buckets(&self, p: Pseudo) -> Option<&Buckets> {
        match p.index() {
            Some(i) => Some(&self.pseudo[i]),
            None => self.rare.get(&p),
        }
    }

    fn buckets_mut(&mut self, p: Pseudo) -> &mut Buckets {
        match p.index() {
            Some(i) => &mut self.pseudo[i],
            None => self.rare.entry(p).or_default(),
        }
    }

    /// Записи следующей таблицы области ([`Buckets::append`]).
    fn append(&mut self, o: &Index, first: u32) {
        self.elements.append(&o.elements, first);
        for (to, from) in self.pseudo.iter_mut().zip(&o.pseudo) {
            to.append(from, first);
        }
        for (&p, from) in &o.rare {
            self.rare.entry(p).or_default().append(from, first);
        }
        self.host.extend(o.host.iter().map(|&i| i + first));
        self.slotted.extend(o.slotted.iter().map(|&i| i + first));
    }
}

/// Правила одной таблицы с импортами при медиа-среде построения (Blink `RuleSet` содержимого
/// таблицы, `StyleSheetContents::EnsureRuleSet`, style_sheet_contents.cc:881). От области дерева и
/// места среди таблиц не зависят: одну таблицу делят все области, которые её приняли.
pub(crate) struct SheetRules {
    origin: Origin,
    /// Таблица автора области документа: `:host` и `::slotted()` в ней не совпадут ни с чем, а
    /// `@font-face` и `@property` действуют только из неё.
    document: bool,
    /// Родитель владельца — корень неявных `@scope`; без них (`implicit`) от него ничего не зависит.
    owner_parent: Option<u32>,
    implicit: bool,
    root: Loaded,
    blocks: Vec<(DeclarationBlock, Option<Arc<str>>)>,
    entries: Vec<Entry>,
    index: Index,
    /// Псевдоэлементы, у которых есть правила.
    with_pseudo: HashSet<Pseudo>,
    /// Результаты медиа-списков, вычисленных при построении, по порядку обхода: правила годны, пока
    /// они те же (Blink `RuleSet::DidMediaQueryResultsChange`).
    media_results: Vec<bool>,
    pub scopes: Vec<Scope>,
    pub containers: Vec<ContainerRule>,
    /// Грани `@font-face` в порядке появления (`font_faces.rs`) и узел слоя каждой.
    font_faces: Vec<(crate::font_faces::FontFaceEntry, usize)>,
    /// Правила `@property`: узел слоя, имя и регистрация.
    properties: Vec<(usize, String, crate::Registration)>,
    /// Место состояний пользователя в селекторах (`state::scan`).
    states: StateUse,
    /// Классы, `id`, атрибуты и состояния DOM в селекторах (`invalidation`).
    features: Arc<crate::invalidation::Features>,
    /// Слои таблицы в порядке первого появления; `layered` — есть ли правила `@layer` (Blink
    /// `RuleSet::HasCascadeLayers`).
    layers: Layers,
    layered: bool,
    /// Число правил ([`Entry::order`]).
    orders: u32,
}

/// Таблица в области дерева.
struct TreeSheet {
    rules: Arc<SheetRules>,
    /// Номер первой записи и порядок первого правила таблицы в области.
    first: u32,
    order: u32,
    /// Место каждого узла `SheetRules::layers` в каскаде области для обычных и важных объявлений
    /// (§6.4.3): больший побеждает (Blink `CascadeLayerMap::layer_order_map_`).
    places: Vec<(u16, u16)>,
}

/// Правила области дерева: таблицы по порядку и общий индекс их записей (Blink
/// `ScopedStyleResolver`; там таблицы обходятся по одной). Области с одними и теми же таблицами
/// делят один набор.
struct TreeRules {
    sheets: Vec<TreeSheet>,
    /// `None` — таблица одна, индекс — её.
    index: Option<Index>,
    /// Число записей.
    len: u32,
}

/// Область дерева в наборе документа.
struct Tree {
    /// Номер первой записи области среди всех ([`RuleSet::rule`]).
    first: u32,
    rules: Arc<TreeRules>,
}

/// Область дерева на время сопоставления; номера записей — внутри области.
#[derive(Clone, Copy)]
pub(crate) struct TreeRef<'a> {
    first: u32,
    rules: &'a TreeRules,
}

/// Набор правил документа: таблицы, разобранные по одному разу, и области дерева со ссылками на них.
pub(crate) struct RuleSet {
    /// Среда, при которой верны результаты медиа-списков всех `parts`.
    env: Option<MediaEnv>,
    /// Разные таблицы набора в порядке первого появления.
    parts: Vec<Arc<SheetRules>>,
    trees: Vec<Tree>,
    /// Место области ([`StyleSheet::with_tree_scope`]; UA и пользователя — [`ANY_SCOPE`]) в `trees`.
    by_scope: HashMap<u32, usize>,
    /// Псевдоэлементы, у которых есть правила.
    with_pseudo: HashSet<Pseudo>,
    /// Грани `@font-face` документа в порядке появления (`font_faces.rs`).
    pub font_faces: Vec<crate::font_faces::FontFaceEntry>,
    /// Регистрации правил `@property` документа: победившее правило каждого имени.
    pub properties: BTreeMap<String, crate::Registration>,
    /// Классы, `id`, атрибуты и состояния DOM в селекторах (`invalidation`).
    pub(crate) features: crate::invalidation::FeatureSet,
    /// Состояния пользователя в селекторах всех `parts` ([`Self::states`]).
    states: OnceLock<StateUse>,
    /// Есть правила `@layer` (Blink `kLayerRules`).
    pub layered: bool,
}

/// Правило записи, как его видит каскад.
pub(crate) struct Applied<'a> {
    pub origin: Origin,
    pub block: &'a DeclarationBlock,
    /// Адрес таблицы правила.
    pub base: Option<&'a str>,
    /// Место слоя для обычных и важных объявлений.
    pub layer: (u16, u16),
    pub specificity: u32,
    /// Порядок появления правила среди таблиц области.
    pub order: u32,
}

thread_local! {
    /// Записей правил, построенных в этом потоке ([`built_entries`]).
    static BUILT: Cell<u64> = const { Cell::new(0) };
    /// Просмотров таблиц в этом потоке ([`visits`]).
    static VISITS: Cell<u64> = const { Cell::new(0) };
}

/// Просмотр одной таблицы при поиске готовых правил или вопросе о признаках.
pub(crate) fn visit() {
    VISITS.with(|n| n.set(n.get() + 1));
}

/// Сколько таблиц просмотрено в этом потоке поиском готовых правил и вопросами о признаках.
pub(crate) fn visits() -> u64 {
    VISITS.with(Cell::get)
}

/// Сколько записей правил построено в этом потоке из разобранных таблиц.
pub(crate) fn built_entries() -> u64 {
    BUILT.with(Cell::get)
}

/// Ключ корзины: регистр ASCII снимается с обеих сторон, точное сравнение (в том числе с учётом
/// режима документа) — при сопоставлении.
fn key(s: &str) -> Arc<str> {
    Arc::from(&*lookup_key(s))
}

/// Тот же ключ без выделения памяти для строки без прописных (почти всегда).
pub(crate) fn lookup_key(s: &str) -> std::borrow::Cow<'_, str> {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(s.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// Корзина селектора по самому правому составному (у правила псевдоэлемента — составному хозяина);
/// из нескольких возможных — первая в этом порядке, из одного вида — последняя в записи: общий класс
/// обычно стоит первым (Blink `ExtractBucketingValues`, rule_set.cc:366; `FindBestBucketAndAdd`).
enum Bucket<'a> {
    Id(&'a str),
    Class(&'a str),
    Root,
    Tag(&'a str),
    Attr(&'a Atom),
    /// Варианты `:is()`/`:where()`: корзина каждого (Blink — только у списка из одного).
    Any(Vec<Bucket<'a>>),
    Other,
}

impl Bucket<'_> {
    fn rank(&self) -> u8 {
        match self {
            Bucket::Id(_) => 0,
            Bucket::Class(_) => 1,
            Bucket::Root => 2,
            Bucket::Tag(_) => 3,
            Bucket::Attr(_) => 4,
            Bucket::Any(_) => 5,
            Bucket::Other => 6,
        }
    }
}

fn bucket(sel: &Selector<SelectorImpl>) -> Bucket<'_> {
    let mut compound = sel.iter();
    if matches!(compound.clone().next(), Some(Component::PseudoElement(_))) {
        compound.by_ref().for_each(drop);
        compound.next_sequence();
    }
    compound.map(component_bucket).max_by_key(|b| std::cmp::Reverse(b.rank())).unwrap_or(Bucket::Other)
}

fn component_bucket(c: &Component<SelectorImpl>) -> Bucket<'_> {
    match c {
        Component::ID(id) => Bucket::Id(id.as_str()),
        Component::Class(c) => Bucket::Class(c.as_str()),
        Component::Root => Bucket::Root,
        Component::LocalName(n) => Bucket::Tag(n.lower_name.as_str()),
        Component::AttributeInNoNamespace { local_name, .. } => Bucket::Attr(local_name),
        // Имя с прописными сравнивается по-разному у элементов HTML и прочих.
        Component::AttributeInNoNamespaceExists { local_name, local_name_lower } if local_name == local_name_lower => {
            Bucket::Attr(local_name)
        }
        Component::Is(list) | Component::Where(list) => {
            let mut all: Vec<_> = list.slice().iter().map(bucket).collect();
            match all.len() {
                1 => all.remove(0),
                0 => Bucket::Other,
                _ if all.iter().any(|b| matches!(b, Bucket::Other)) => Bucket::Other,
                _ => Bucket::Any(all),
            }
        }
        _ => Bucket::Other,
    }
}

/// Узел дерева слоёв одного источника: подслои в порядке первого появления. Безымянный слой
/// (`name: None`) всякий раз новый.
struct Layer {
    name: Option<String>,
    /// Внешний слой; его номер меньше.
    parent: usize,
    children: Vec<usize>,
    rank: u16,
}

/// Дерево слоёв источника; узел 0 — объявления вне слоёв.
struct Layers(Vec<Layer>, HashMap<(usize, String), usize>);

/// Ранг слоя «вне слоёв» (`kImplicitOuterLayerOrder`).
const OUTER_RANK: u16 = u16::MAX;

impl Layers {
    fn new() -> Self {
        Layers(
            vec![Layer {
                name: None,
                parent: 0,
                children: Vec::new(),
                rank: OUTER_RANK,
            }],
            HashMap::new(),
        )
    }

    /// Подслой `name` слоя `at` (`a.b` — по частям); пустое имя — новый безымянный слой.
    fn sub(&mut self, at: usize, name: &[String]) -> usize {
        if name.is_empty() {
            return self.push(at, None);
        }
        name.iter().fold(at, |at, part| {
            let found = self.1.get(&(at, part.clone())).copied();
            found.unwrap_or_else(|| self.push(at, Some(part.clone())))
        })
    }

    fn push(&mut self, at: usize, name: Option<String>) -> usize {
        self.0.push(Layer {
            name,
            parent: at,
            children: Vec::new(),
            rank: 0,
        });
        let id = self.0.len() - 1;
        if let Some(n) = &self.0[id].name {
            self.1.insert((at, n.clone()), id);
        }
        self.0[at].children.push(id);
        id
    }

    /// Слои следующей таблицы области (Blink `AddLayers`, cascade_layer_map.cc:26): одно полное имя —
    /// один слой, безымянные — всякий раз новые. Возвращает узел для каждого узла `o`.
    fn merge(&mut self, o: &Layers) -> Vec<usize> {
        let mut to = vec![0];
        for l in &o.0[1..] {
            let at = to[l.parent];
            to.push(match &l.name {
                Some(n) => self.sub(at, std::slice::from_ref(n)),
                None => self.push(at, None),
            });
        }
        to
    }

    /// Порядок слоёв (§6.4.3): подслои по порядку, затем объявления самого слоя; объявления вне
    /// слоёв — последними.
    fn number(&mut self, at: usize, next: &mut u16) {
        // Обход в глубину без рекурсии: (узел, следующий ребёнок).
        let mut stack = vec![(at, 0usize)];
        while let Some(&mut (n, ref mut i)) = stack.last_mut() {
            if let Some(&c) = self.0[n].children.get(*i) {
                *i += 1;
                stack.push((c, 0));
            } else {
                // Корень не нумеруется: его ранг — константа (`wrapping_add` как в Blink).
                if n != 0 {
                    self.0[n].rank = *next;
                    *next = next.wrapping_add(1);
                }
                stack.pop();
            }
        }
    }

    /// Место слоя для обычных и важных объявлений: важные — в обратном порядке слоёв.
    fn place(&self, at: usize) -> (u16, u16) {
        let r = self.0[at].rank;
        (r, OUTER_RANK ^ r)
    }
}

/// Контекст вложенного правила: список родителя с заменённым `&`, специфичности его селекторов
/// и вклад `&` для детей (CSS Nesting §3.2).
struct Parent {
    resolved: SelectorList<SelectorImpl>,
    specificities: Vec<u32>,
    amp: u32,
    /// Тело `@scope`: `&` — `:where(:scope)`.
    scope_body: bool,
}

/// `:where(:scope)` — `&` в теле и пределе `@scope` (`CSSScopeifiedParentPseudoClass`,
/// style_scope.cc:118–128, `StyleScope::RuleForNesting`).
fn where_scope() -> SelectorList<SelectorImpl> {
    css::parse_selector_list(":where(:scope)").unwrap_or_else(SelectorList::scope)
}

/// Обход таблицы при построении её правил (порядок `RuleSet::AddRulesFromSheet` Blink: правила по
/// порядку, `@import` — на своём месте, вложенные — после родителя).
struct Builder<'a> {
    env: Option<&'a MediaEnv>,
    /// Только результаты медиа-списков, без записей.
    dry: bool,
    set: SheetRules,
    features: crate::invalidation::Features,
    /// Адрес таблицы, правила которой обходятся.
    base: Option<Arc<str>>,
    /// Карта `@namespace` обходимой таблицы (для повторного разбора селекторов `@scope`).
    namespaces: css::Namespaces,
    /// Ближайшие `@scope` и `@container` обходимых правил.
    scope: Option<u32>,
    container: Option<u32>,
}

impl Builder<'_> {
    /// Слои таблицы — для правила `@layer` или импорта в слой.
    fn layer_tree(&mut self) -> &mut Layers {
        self.set.layered = true;
        &mut self.set.layers
    }

    /// Медиа-список: пустой истинен; без среды непустой ложен (вычислять не против чего).
    fn media(&mut self, m: &MediaList) -> bool {
        let r = match self.env {
            Some(env) => m.matches(env),
            None => m.queries().is_empty(),
        };
        self.set.media_results.push(r);
        r
    }

    fn sheet(&mut self, s: &Loaded, layer: usize) {
        let outer = std::mem::replace(&mut self.base, s.url.clone());
        let outer_ns = std::mem::replace(&mut self.namespaces, s.sheet.namespaces());
        self.rules_of(s, layer);
        self.base = outer;
        self.namespaces = outer_ns;
    }

    fn rules_of(&mut self, s: &Loaded, layer: usize) {
        let mut imports = s.imports.iter();
        for rule in &s.sheet.rules {
            if let css::Rule::Import(i) = rule {
                let loaded = imports.next().and_then(Option::as_ref);
                if !i.supported || !self.media(&i.media) {
                    continue;
                }
                // Слой `layer()` заводится и для отсутствующей таблицы.
                let layer = match &i.layer {
                    Some(name) => self.layer_tree().sub(layer, name),
                    None => layer,
                };
                if let Some(l) = loaded {
                    self.sheet(l, layer);
                }
            } else {
                self.rule(rule, None, layer);
            }
        }
    }

    fn rules(&mut self, rules: &[css::Rule], parent: Option<&Parent>, layer: usize) {
        for r in rules {
            self.rule(r, parent, layer);
        }
    }

    fn rule(&mut self, rule: &css::Rule, parent: Option<&Parent>, layer: usize) {
        match rule {
            css::Rule::Style(r) => {
                let amp = parent.map_or(0, |p| p.amp);
                let own = match parent {
                    Some(p) if p.scope_body => crate::scope::without_implicit_anchor(&r.selectors, &self.namespaces),
                    _ => r.selectors.clone(),
                };
                let resolved = match parent {
                    Some(p) => own.replace_parent_selector(&p.resolved),
                    None => own.clone(),
                };
                let specificities: Vec<u32> = own
                    .slice()
                    .iter()
                    .map(|s| css::nested_specificity(s, amp))
                    .collect();
                self.add(&resolved, &specificities, &r.declarations, layer);
                if !r.rules.is_empty() {
                    let me = Parent {
                        resolved,
                        specificities,
                        amp: css::parent_specificity(&own, amp),
                        scope_body: false,
                    };
                    self.rules(&r.rules, Some(&me), layer);
                }
            }
            // Объявления после вложенного правила — правило со списком родителя (Blink копирует
            // список селекторов родителя).
            css::Rule::NestedDeclarations(b) => {
                if let Some(p) = parent {
                    self.add(&p.resolved, &p.specificities, b, layer);
                }
            }
            css::Rule::Media(m) => {
                if self.media(&m.media) {
                    self.rules(&m.rules, parent, layer);
                }
            }
            css::Rule::Supports(s) => {
                if s.supported {
                    self.rules(&s.rules, parent, layer);
                }
            }
            css::Rule::LayerBlock(b) => {
                let sub = self.layer_tree().sub(layer, &b.name);
                self.rules(&b.rules, parent, sub);
            }
            css::Rule::LayerStatement(names) => {
                for name in names {
                    self.layer_tree().sub(layer, name);
                }
            }
            css::Rule::Unparsed(u) => {
                if u.name == "font-face" {
                    // `@container` и `@scope` грань не отсеивают (`RuleSet::AddChildRules`,
                    // rule_set.cc:1017/1054/1073: условия касаются лишь правил стилей).
                    // Только таблицы автора документа (теневые `FontFaceCache` не наполняют,
                    // scoped_style_resolver.cc:84–105; UA и user — тоже).
                    if !self.dry
                        && self.set.document
                        && let Some(f) = crate::font_faces::collect(&self.base, u)
                    {
                        self.set.font_faces.push((f, layer));
                    }
                } else if let Some(p) = u.property() {
                    // Только документ и пользователь: в теневых деревьях регистраций нет.
                    if !self.dry && (self.set.document || self.set.origin == Origin::User) {
                        self.set.properties.push((layer, p.name().to_owned(), crate::Registration::declared(p)));
                    }
                } else if let Some(c) = u.container() {
                    let at = self.set.containers.len() as u32;
                    self.set.containers.push(ContainerRule {
                        parent: self.container,
                        queries: c.queries.clone(),
                    });
                    let outer = self.container.replace(at);
                    self.rules(&c.rules, parent, layer);
                    self.container = outer;
                } else if let Some(s) = u.scope() {
                    self.scope_rule(s, parent, layer);
                }
                // Прочие неразобранные at-правила стилей элементов не дают.
            }
            // `@import` вне начала таблицы `css` не пропускает; `@namespace` стилей не даёт.
            css::Rule::Import(_) | css::Rule::Namespace(_) => {}
        }
    }

    /// `@scope`: `&` в `<scope-start>` — селектор родительского правила (вне правил — `:scope`),
    /// в `<scope-end>` и теле — `:where(:scope)`.
    fn scope_rule(&mut self, s: &css::ScopeRule, parent: Option<&Parent>, layer: usize) {
        let at = self.set.scopes.len() as u32;
        let from = s.start.as_ref().map(|l| match parent {
            Some(p) => l.replace_parent_selector(&p.resolved),
            None => l.replace_parent_selector(&SelectorList::scope()),
        });
        let to = s
            .end
            .as_ref()
            .map(|l| l.replace_parent_selector(&where_scope()));
        if !self.dry {
            for sel in from.iter().chain(to.iter()).flat_map(|l| l.slice()) {
                // Корень и предел `@scope` — предки субъекта, в том числе у правил псевдоэлементов.
                crate::state::scan(sel, crate::state::At::Ancestor, true, &mut self.set.states);
                self.features.scan_scope(sel);
            }
        }
        self.set.implicit |= from.is_none();
        self.set.scopes.push(Scope {
            parent: self.scope,
            from,
            to,
            implicit_root: self.set.owner_parent,
        });
        let me = Parent {
            resolved: where_scope(),
            specificities: vec![0],
            amp: 0,
            scope_body: true,
        };
        let outer = self.scope.replace(at);
        self.rules(&s.rules, Some(&me), layer);
        self.scope = outer;
    }

    /// Правило стиля: каждый селектор списка — запись в своей корзине.
    fn add(
        &mut self,
        selectors: &SelectorList<SelectorImpl>,
        specificities: &[u32],
        block: &DeclarationBlock,
        layer: usize,
    ) {
        let empty =
            block.declarations().next().is_none() && block.custom_properties().next().is_none();
        if self.dry || empty {
            return;
        }
        let content = block.declarations().any(|d| d.property == PropertyId::Content);
        let set = &mut self.set;
        let rule = set.blocks.len() as u32;
        set.blocks.push((block.clone(), self.base.clone()));
        let kinds = selectors.slice().iter().zip(specificities).flat_map(|(sel, &specificity)| {
            crate::pseudo::scrollbar_kinds(sel).map(move |bar| (sel, specificity, bar))
        });
        for (sel, specificity, bar) in kinds {
            let at = set.entries.len() as u32;
            // Селектор с псевдоэлементом стилизует псевдоэлемент, а не элемент.
            let pseudo = match sel.pseudo_element() {
                Some(pe) => match bar.or_else(|| Pseudo::of(pe)) {
                    Some(p) => Some(p),
                    // `kPseudoWebKitCustomElement` подсказки: только элемент тени агента
                    // (`GetPseudoId` — `kPseudoIdNone`, у `getComputedStyle` вида нет).
                    None if pe.name() == "-webkit-input-placeholder" && pe.argument().is_none() => {
                        Some(Pseudo::InputPlaceholder)
                    }
                    None => continue,
                },
                None => None,
            };
            let Some(kind) = kind_of(sel) else { continue };
            // `:host` и `::slotted()` вне теневой области не совпадут ни с чем.
            if kind != Kind::Normal && set.document {
                continue;
            }
            match kind {
                Kind::Host { .. } => set.index.host.push(at),
                Kind::Slotted => set.index.slotted.push(at),
                Kind::Normal => {
                    let buckets = match pseudo {
                        Some(p) => set.index.buckets_mut(p),
                        None => &mut set.index.elements,
                    };
                    buckets.add(&bucket(sel), at);
                }
            }
            set.with_pseudo.extend(pseudo);
            crate::state::scan(sel, crate::state::At::Subject, pseudo.is_some(), &mut set.states);
            self.features.scan(sel, crate::invalidation::Reach::Subject);
            set.entries.push(Entry {
                hashes: [
                    AncestorHashes::new(sel, QuirksMode::NoQuirks),
                    AncestorHashes::new(sel, QuirksMode::Quirks),
                ],
                selector: sel.clone(),
                specificity,
                rule,
                order: set.orders,
                layer: layer as u32,
                scope: self.scope,
                container: self.container,
                kind,
                pseudo,
                content,
            });
        }
        set.orders += 1;
    }
}

impl SheetRules {
    fn empty(origin: Origin, document: bool, owner_parent: Option<u32>, root: Loaded) -> Self {
        SheetRules {
            origin,
            document,
            owner_parent,
            implicit: false,
            root,
            blocks: Vec::new(),
            entries: Vec::new(),
            index: Index::default(),
            with_pseudo: HashSet::new(),
            media_results: Vec::new(),
            scopes: Vec::new(),
            containers: Vec::new(),
            font_faces: Vec::new(),
            properties: Vec::new(),
            states: StateUse::default(),
            features: Default::default(),
            layers: Layers::new(),
            layered: false,
            orders: 0,
        }
    }

    /// Правила таблицы `set` при среде `env`; `dry` — только `media_results`.
    fn walk(set: SheetRules, env: Option<&MediaEnv>, dry: bool) -> Self {
        let root = set.root.clone();
        let mut b = Builder {
            env,
            dry,
            set,
            features: Default::default(),
            base: None,
            namespaces: css::Namespaces::default(),
            scope: None,
            container: None,
        };
        b.sheet(&root, 0);
        let mut set = b.set;
        set.features = Arc::new(b.features);
        set
    }

    /// Правила таблицы при среде `env` (`None` — среды нет: непустые медиа-списки ложны).
    fn new(s: &StyleSheet, env: Option<&MediaEnv>) -> Self {
        let out = Self::walk(Self::empty(s.origin, s.scope() == 0, s.owner_parent, s.root.clone()), env, false);
        BUILT.with(|n| n.set(n.get() + out.entries.len() as u64));
        out
    }

    /// Те же ли результаты медиа-списков даёт среда `env` (Blink `DidMediaQueryResultsChange`).
    fn holds(&self, env: Option<&MediaEnv>) -> bool {
        if self.media_results.is_empty() {
            return true;
        }
        let set = Self::empty(self.origin, self.document, self.owner_parent, self.root.clone());
        Self::walk(set, env, true).media_results == self.media_results
    }

    /// Родитель владельца, если правила от него зависят: неявный корень `@scope`.
    fn owner(&self) -> Option<Option<u32>> {
        self.implicit.then_some(self.owner_parent)
    }

    /// Правила таблицы `s` были бы такими же.
    fn fits(&self, s: &StyleSheet) -> bool {
        self.origin == s.origin
            && self.document == (s.scope() == 0)
            && (!self.implicit || self.owner_parent == s.owner_parent)
            && self.root.same(&s.root)
    }
}

impl TreeRules {
    /// Область с таблицами `list` по порядку. Слои — дерево на источник: одно полное имя в разных
    /// таблицах источника одной области — один слой (Blink — `CascadeLayerMap` на
    /// `ScopedStyleResolver`).
    fn new(list: Vec<Arc<SheetRules>>) -> Self {
        let mut layers: HashMap<Origin, Layers> = HashMap::new();
        let nodes: Vec<Vec<usize>> =
            list.iter().map(|s| layers.entry(s.origin).or_insert_with(Layers::new).merge(&s.layers)).collect();
        for l in layers.values_mut() {
            l.number(0, &mut 0);
        }
        let mut index = (list.len() != 1).then(Index::default);
        // Порядок 0 — место презентационных подсказок (`Found::declarations`): правила после них.
        let (mut first, mut order) = (0, 1);
        let mut sheets = Vec::with_capacity(list.len());
        for (rules, nodes) in list.into_iter().zip(nodes) {
            if let Some(index) = &mut index {
                index.append(&rules.index, first);
            }
            let tree = &layers[&rules.origin];
            let places = nodes.into_iter().map(|n| tree.place(n)).collect();
            let (len, orders) = (rules.entries.len() as u32, rules.orders);
            sheets.push(TreeSheet { rules, first, order, places });
            first += len;
            order += orders;
        }
        TreeRules { sheets, index, len: first }
    }

    /// Таблица записи `i`: последняя из начинающихся не позже (у таблицы без записей номер первой —
    /// тот же, что у следующей).
    fn sheet(&self, i: u32) -> &TreeSheet {
        &self.sheets[self.sheets.partition_point(|s| s.first <= i) - 1]
    }
}

/// Ключ готовых правил таблицы: [`Loaded::address`] и родитель владельца, если от него зависят
/// правила ([`SheetRules::owner`]).
type SheetKey = (usize, Option<Option<u32>>);

/// Готовые правила прежних наборов: таблиц — по [`SheetKey`], областей — по их таблицам.
struct Known<'a> {
    env: Option<&'a MediaEnv>,
    sheets: HashMap<SheetKey, Vec<Arc<SheetRules>>>,
    trees: HashMap<Vec<usize>, Arc<TreeRules>>,
}

/// Таблицы области по указателям: одинаковы — и область та же.
fn identity<'s>(sheets: impl Iterator<Item = &'s Arc<SheetRules>>) -> Vec<usize> {
    sheets.map(|s| Arc::as_ptr(s) as usize).collect()
}

impl<'a> Known<'a> {
    /// Из наборов `sets` — таблицы, чьи правила при среде `env` те же.
    fn new(env: Option<&'a MediaEnv>, sets: &[&RuleSet]) -> Self {
        let mut out = Known { env, sheets: HashMap::new(), trees: HashMap::new() };
        for set in sets {
            let same = set.env.as_ref() == env;
            for p in set.parts.iter().filter(|p| same || p.holds(env)) {
                out.sheets.entry((p.root.address(), p.owner())).or_default().push(p.clone());
            }
            for t in &set.trees {
                out.trees.entry(identity(t.rules.sheets.iter().map(|s| &s.rules))).or_insert_with(|| t.rules.clone());
            }
        }
        out
    }

    fn sheet(&mut self, s: &StyleSheet) -> Arc<SheetRules> {
        let at = s.root.address();
        for owner in [None, Some(s.owner_parent)] {
            let mut list = self.sheets.get(&(at, owner)).into_iter().flatten().inspect(|_| visit());
            if let Some(p) = list.find(|p| p.fits(s)) {
                return p.clone();
            }
        }
        let new = Arc::new(SheetRules::new(s, self.env));
        self.sheets.entry((at, new.owner())).or_default().push(new.clone());
        new
    }

    fn tree(&mut self, sheets: Vec<Arc<SheetRules>>) -> Arc<TreeRules> {
        self.trees.entry(identity(sheets.iter())).or_insert_with(|| Arc::new(TreeRules::new(sheets))).clone()
    }
}

impl RuleSet {
    /// Набор правил таблиц при медиа-среде `env` (`None` — среды нет). Правила таблиц и областей,
    /// которые уже есть в наборах `known`, берутся оттуда: новая таблица прежние не пересобирает
    /// (Blink `StyleEngine::RuleSetForSheet`, style_engine.cc:1089).
    pub fn new<'s>(
        sheets: impl IntoIterator<Item = &'s StyleSheet>,
        env: Option<&MediaEnv>,
        known: &[&RuleSet],
    ) -> Self {
        let mut known = Known::new(env, known);
        let mut by_scope: HashMap<u32, usize> = HashMap::new();
        let mut lists: Vec<Vec<Arc<SheetRules>>> = Vec::new();
        let mut parts: Vec<Arc<SheetRules>> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        // Область и место в ней каждой таблицы.
        let mut spots: Vec<(usize, usize)> = Vec::new();
        for s in sheets {
            let rules = known.sheet(s);
            if seen.insert(Arc::as_ptr(&rules) as usize) {
                parts.push(rules.clone());
            }
            let tree = *by_scope.entry(s.scope()).or_insert_with(|| {
                lists.push(Vec::new());
                lists.len() - 1
            });
            spots.push((tree, lists[tree].len()));
            lists[tree].push(rules);
        }
        let mut trees: Vec<Tree> = Vec::with_capacity(lists.len());
        let mut first = 0;
        for list in lists {
            let rules = known.tree(list);
            let len = rules.len;
            trees.push(Tree { first, rules });
            first += len;
        }
        let mut font_faces = Vec::new();
        let mut properties = Vec::new();
        for (tree, at) in spots {
            let TreeSheet { rules, places, .. } = &trees[tree].rules.sheets[at];
            font_faces.extend(rules.font_faces.iter().map(|(f, layer)| {
                let mut f = f.clone();
                f.layer_order = u32::from(places[*layer].0);
                f
            }));
            let author = rules.origin == Origin::Author;
            properties.extend(rules.properties.iter().map(|(layer, name, r)| ((author, places[*layer].0), name, r)));
        }
        // Автор главнее пользователя, затем слой, затем последнее по порядку.
        properties.sort_by_key(|p| p.0);
        let properties = properties.into_iter().map(|(_, name, r)| (name.clone(), r.clone())).collect();
        RuleSet {
            env: env.cloned(),
            with_pseudo: parts.iter().flat_map(|p| p.with_pseudo.iter().copied()).collect(),
            features: crate::invalidation::FeatureSet::new(parts.iter().map(|p| p.features.clone()).collect()),
            states: OnceLock::new(),
            layered: parts.iter().any(|p| p.layered),
            parts,
            trees,
            by_scope,
            font_faces,
            properties,
        }
    }

    /// Новая среда, при которой результаты всех медиа-списков те же (`true`); иначе набор остаётся
    /// при прежней.
    pub fn keep_for(&mut self, env: &MediaEnv) -> bool {
        let kept = self.parts.iter().all(|p| p.holds(Some(env)));
        if kept {
            self.env = Some(env.clone());
        }
        kept
    }

    /// Правила области `scope`; `None` — таблиц у неё нет.
    pub fn tree(&self, scope: u32) -> Option<TreeRef<'_>> {
        let t = &self.trees[*self.by_scope.get(&scope)?];
        Some(TreeRef { first: t.first, rules: &t.rules })
    }

    /// Правило записи `id` ([`TreeRef::id`]).
    pub fn rule(&self, id: u32) -> Applied<'_> {
        let t = &self.trees[self.trees.partition_point(|t| t.first <= id) - 1];
        let s = t.rules.sheet(id - t.first);
        let e = &s.rules.entries[(id - t.first - s.first) as usize];
        let (block, base) = &s.rules.blocks[e.rule as usize];
        Applied {
            origin: s.rules.origin,
            block,
            base: base.as_deref(),
            layer: s.places[e.layer as usize],
            specificity: e.specificity,
            order: s.order + e.order,
        }
    }

    /// Место слоя объявлений вне слоёв (у всех источников и областей одно: ранг
    /// `kImplicitOuterLayerOrder`).
    pub fn unlayered(&self, _origin: Origin) -> (u16, u16) {
        (OUTER_RANK, 0)
    }

    /// Есть ли правила псевдоэлемента.
    pub fn has_pseudo(&self, p: Pseudo) -> bool {
        self.with_pseudo.iter().any(|&e| p.takes_rules_of(e))
    }

    /// Есть ли правила вида полосы прокрутки, которого нет в `was`.
    pub fn adds_bars(&self, was: &RuleSet) -> bool {
        self.pseudos().any(|p| p.is_scrollbar() && !was.with_pseudo.contains(&p))
    }

    /// Псевдоэлементы, у которых есть правила.
    pub fn pseudos(&self) -> impl Iterator<Item = Pseudo> + '_ {
        self.with_pseudo.iter().copied()
    }

    /// Состояния пользователя в селекторах всех таблиц: вместе они складываются при первом вопросе.
    fn states(&self) -> &StateUse {
        visit();
        match &self.parts[..] {
            [one] => &one.states,
            parts => self.states.get_or_init(|| StateUse::merged(parts.iter().map(|p| &p.states))),
        }
    }

    /// Место состояния пользователя в селекторах: охват его смены у элемента `idx`
    /// ([`StateUse::reach`]).
    pub fn state_reach<T: crate::StyleTree>(&self, tree: &T, idx: u32, state: crate::UserState) -> StateReach {
        self.states().reach(tree, idx, state)
    }

    /// [`StateUse::in_has`] по всем таблицам.
    pub fn state_in_has<T: crate::StyleTree>(&self, tree: &T, idx: u32, state: crate::UserState) -> bool {
        self.states().in_has(tree, idx, state)
    }
}

impl<'a> TreeRef<'a> {
    fn index(self) -> &'a Index {
        match &self.rules.index {
            Some(index) => index,
            None => &self.rules.sheets[0].rules.index,
        }
    }

    /// Запись `i` области и таблица, где она стоит (её `scopes` и `containers`).
    pub fn entry(self, i: u32) -> (&'a SheetRules, &'a Entry) {
        let s = self.rules.sheet(i);
        let rules: &SheetRules = &s.rules;
        (rules, &rules.entries[(i - s.first) as usize])
    }

    /// Номер записи `i` области среди всех ([`RuleSet::rule`]).
    pub fn id(self, i: u32) -> u32 {
        self.first + i
    }

    /// Селекторы области, которые могут совпасть с элементом `el` или его псевдоэлементом `pseudo`:
    /// корзины id, классов, тега, атрибутов и корня и остальные — в порядке появления, без повторов.
    /// Без выделений памяти: списки корзин упорядочены, итератор их сливает.
    pub fn candidates(
        self,
        pseudo: Option<Pseudo>,
        tag: &str,
        id: Option<&str>,
        classes: Option<&str>,
        el: &impl selectors::Element<Impl = SelectorImpl>,
    ) -> Candidates<'a> {
        let mut out = Candidates::default();
        let id = id.filter(|s| !s.is_empty());
        // Повторы слов не расширяют результат повторно (`class="x x x …"`): до восьми слов —
        // сравнением с уже взятыми, длиннее — сортировкой.
        let words = || classes.into_iter().flat_map(str::split_ascii_whitespace);
        let long = words().nth(MAX_WORDS).is_some();
        let sorted: Vec<&str> = if long {
            let mut v: Vec<&str> = words().collect();
            v.sort_unstable();
            v.dedup();
            v
        } else {
            Vec::new()
        };
        // Вид и виды, чьи правила на него действуют (`Pseudo::takes_rules_of`).
        let also = match pseudo {
            Some(Pseudo::InputPlaceholder) => Some(Pseudo::Placeholder),
            Some(Pseudo::ScrollbarPart(s)) => Some(Pseudo::Scrollbar(s.part.pseudo())),
            _ => None,
        };
        for kind in std::iter::once(pseudo).chain(also.map(Some)) {
            let buckets = match kind {
                Some(p) => match self.index().pseudo_buckets(p) {
                    Some(b) => b,
                    None => continue,
                },
                None => &self.index().elements,
            };
            out.add(&buckets.other);
            if !buckets.root.is_empty() && el.is_root() {
                out.add(&buckets.root);
            }
            for (name, v) in &buckets.by_attr {
                if el.has_attr_in_no_namespace(name) {
                    out.add(v);
                }
            }
            if let Some(v) = buckets.by_tag.get(&*lookup_key(tag)) {
                out.add(v);
            }
            if let Some(v) = id.and_then(|id| buckets.by_id.get(&*lookup_key(id))) {
                out.add(v);
            }
            if long {
                for c in &sorted {
                    if let Some(v) = buckets.by_class.get(&*lookup_key(c)) {
                        out.add(v);
                    }
                }
            } else {
                let mut seen = [""; MAX_WORDS];
                let mut n = 0;
                for c in words() {
                    if seen[..n].contains(&c) {
                        continue;
                    }
                    seen[n] = c;
                    n += 1;
                    if let Some(v) = buckets.by_class.get(&*lookup_key(c)) {
                        out.add(v);
                    }
                }
            }
        }
        out
    }

    /// Записи `:host`/`:host-context()` (`host`) или `::slotted()` области для псевдоэлемента
    /// `pseudo` (`None` — элемент), в порядке появления.
    pub fn shadow_entries(self, host: bool, pseudo: Option<Pseudo>) -> impl Iterator<Item = u32> + 'a {
        let list = if host { &self.index().host } else { &self.index().slotted };
        list.iter()
            .copied()
            .filter(move |&i| match (pseudo, self.entry(i).1.pseudo) {
                (Some(p), Some(e)) => p.takes_rules_of(e),
                (p, e) => p == e,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Слияние корзин — упорядоченное объединение без повторов: пустые, одинаковые, вложенные
    /// списки, крайний номер и списки сверх встроенного массива.
    #[test]
    fn candidates_merge_is_sorted_union() {
        // Списки — подмножества 0..6 по битам, 63-й — с крайними номерами.
        let list = |mask: u32| -> Vec<u32> {
            let v = (0..6u32).filter(|b| mask >> b & 1 == 1);
            if mask == 63 { vec![0, 5, u32::MAX - 1, u32::MAX] } else { v.collect() }
        };
        let check = |masks: &[u32]| {
            let lists: Vec<Vec<u32>> = masks.iter().map(|&m| list(m)).collect();
            let mut got = Candidates::default();
            lists.iter().for_each(|l| got.add(l));
            let want: std::collections::BTreeSet<u32> = lists.iter().flatten().copied().collect();
            assert_eq!(got.collect::<Vec<_>>(), want.into_iter().collect::<Vec<_>>(), "{masks:?}");
        };
        check(&[]);
        for a in 0..64 {
            for b in 0..64 {
                check(&[a, b]);
                for c in [0, 1, 21, 42, 63] {
                    check(&[a, b, c]);
                }
            }
        }
        for n in 20..64 {
            check(&(0..n).map(|i| i * 37 % 64).collect::<Vec<_>>());
        }
    }

    /// Запись селектора `text` в листе с `@namespace` по умолчанию.
    fn kind(text: &str) -> Option<Kind> {
        let mut ns = css::Namespaces::default();
        ns.add(None, "http://www.w3.org/1999/xhtml");
        let list = css::parse_selector_list_in(text, &ns).expect(text);
        kind_of(&list.slice()[0])
    }

    /// `:host-context()` в листе с пространством имён по умолчанию остаётся правилом хозяина
    /// (Blink не ставит неявное пространство ни ему, ни `:host`); сериализация без приставки.
    #[test]
    fn host_context_with_default_namespace() {
        assert!(matches!(kind(":host-context(.a)"), Some(Kind::Host { featureless: false })));
        assert!(matches!(kind(":host(.a)"), Some(Kind::Host { featureless: true })));
        assert!(matches!(kind(":host"), Some(Kind::Host { featureless: true })));
        // Тип в составном с хозяином хозяина без признаков не пропускает.
        assert!(kind("div:host-context(.a)").is_none());
        let mut ns = css::Namespaces::default();
        ns.add(None, "http://www.w3.org/1999/xhtml");
        let list = css::parse_selector_list_in(":host-context(.a)", &ns).unwrap();
        let mut out = String::new();
        cssparser::ToCss::to_css(&list.slice()[0], &mut out).unwrap();
        assert_eq!(out, ":host-context(.a)");
    }

    /// Правила `.common.uN` расходятся по корзинам `uN`: у элемента с общим классом проверяется
    /// только своё правило, а не все (Blink берёт последний класс, `id` и атрибут).
    #[test]
    fn bucket_takes_the_last_of_a_kind() {
        let name = |text: &str| {
            let list = css::parse_selector_list_in(text, &css::Namespaces::default()).expect(text);
            match bucket(&list.slice()[0]) {
                Bucket::Id(s) => format!("#{s}"),
                Bucket::Class(s) => format!(".{s}"),
                Bucket::Attr(a) => format!("[{}]", a.as_str()),
                _ => "?".to_owned(),
            }
        };
        assert_eq!(name(".common.u1"), ".u1");
        assert_eq!(name(".u1.common"), ".common");
        assert_eq!(name("p .x.common.u2:hover::before"), ".u2");
        assert_eq!(name(".a:is(.b)"), ".b");
        assert_eq!(name("#a#b.c"), "#b");
        assert_eq!(name("[data-a][data-b]"), "[data-b]");
    }
}
