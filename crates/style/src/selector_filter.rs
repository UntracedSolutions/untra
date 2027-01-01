// Идея и состав хешей — Blink `SelectorFilter` (third_party/blink/renderer/core/css/
// selector_filter.{h,cc}, Chromium 157.0.8103.78): фильтр Блума предков элемента, в который
// `PushParent` кладёт хеши тега, id и классов каждого предка (`CollectElementIdentifierHashes`,
// :48), а `FastRejectSelector` (selector_filter.h:167) отбрасывает селектор, если хеш одного из
// его предковых составных (`CollectIdentifierHashes`, не больше четырёх) в фильтре не найден.
// Код Blink здесь не перенесён (файл под LGPL, не BSD-3: ADR 010 п. 5), отличия:
//   - фильтр и хеши селекторов — `selectors::bloom` и `AncestorHashes` (тот же приём, WebKit →
//     Blink → Gecko → Servo): четыре хеша на селектор, 12-битный ключ, два слота; счётчики
//     вместо битов — `PopParent` снимает хеши, запомненные при `push` (не пересчитанные по
//     дереву: оно могло измениться);
//   - соль `kTagNameSalt`/`kIdSalt`/`kClassSalt` не применяется: хеши селекторов считает
//     `selectors` без соли, хеш строки — FNV-1a `css::Atom` (чужая соль даёт лишь ложные
//     срабатывания, ложных отказов нет);
//   - атрибуты в фильтр не кладутся: `SelectorImpl::should_collect_attr_hash` — `false`.
//! Фильтр предков для сопоставления селекторов.

use selectors::bloom::{BLOOM_HASH_MASK, BloomFilter};

use crate::cascade::StyleTree;

/// FNV-1a: хеш строки у `css::Atom` (`PrecomputedHash`), по которому `selectors` считает хеши
/// предковых составных селектора.
fn hash(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Фильтр идентификаторов предков элемента (`SelectorFilter::ancestor_identifier_filter_`).
pub(crate) struct AncestorFilter {
    bloom: BloomFilter,
    /// URI из `@namespace` разобранных листов: `selectors` кладёт их хеши в хеши предков.
    namespaces: std::sync::Arc<Vec<css::Atom>>,
    /// Хеши внесённых предков подряд; `ends[k]` — конец хешей предка `k` (для `truncate`).
    hashes: Vec<u32>,
    ends: Vec<usize>,
    /// Внесённые предки и число DOM-предков каждого — для [`Self::debug_covers`].
    #[cfg(debug_assertions)]
    counted: Vec<(selectors::OpaqueElement, usize)>,
}

/// Как [`AncestorFilter::new`]: пустой список пространств имён дал бы ложные отказы.
impl Default for AncestorFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl AncestorFilter {
    pub(crate) fn new() -> Self {
        AncestorFilter {
            bloom: BloomFilter::new(),
            namespaces: css::known_namespaces(),
            hashes: Vec::new(),
            ends: Vec::new(),
            #[cfg(debug_assertions)]
            counted: Vec::new(),
        }
    }

    /// Сколько предков внесено.
    pub(crate) fn pushed(&self) -> usize {
        self.ends.len()
    }

    /// Оставляет первых `n` предков (`PopParent` для остальных).
    pub(crate) fn truncate(&mut self, n: usize) {
        if n >= self.ends.len() {
            return;
        }
        let keep = if n == 0 { 0 } else { self.ends[n - 1] };
        for h in self.hashes.drain(keep..) {
            self.bloom.remove_hash(h);
        }
        self.ends.truncate(n);
        #[cfg(debug_assertions)]
        self.counted.truncate(n);
    }

    pub(crate) fn bloom(&self) -> &BloomFilter {
        &self.bloom
    }

    /// Проверка условия `StyleTree::parent`: в фильтре столько предков, сколько DOM-предков у
    /// элемента `idx` (сопоставление идёт по `parent_element`, фильтр — по цепочке `parent`).
    pub(crate) fn debug_covers<T: StyleTree>(&self, tree: &T, idx: u32) {
        #[cfg(debug_assertions)]
        assert!(
            self.dom_ancestors(tree, idx) <= self.pushed(),
            "StyleTree::parent chain does not contain all DOM ancestors of element {idx}"
        );
        #[cfg(not(debug_assertions))]
        let _ = (tree, idx);
    }

    /// Число DOM-предков элемента `idx` по `parent_element`. Счёт внесённого предка запомнен при
    /// внесении ([`Self::push`]) и заново не обходится: каждый шаг по дереву оставляет ссылку в
    /// стеке корней до конца области, и обход до корня у каждого элемента копил бы их квадратично.
    /// Свежесть запомненного держится на сбросе памяти `walk`, где живёт фильтр: `Styles::remap`
    /// при перестройке дерева (`restructure`, `rebuild` в `dom`), новые `Styles` при смене таблиц.
    #[cfg(debug_assertions)]
    fn dom_ancestors<T: StyleTree>(&self, tree: &T, idx: u32) -> usize {
        let mut n = 0;
        let mut e = selectors::Element::parent_element(&tree.element(idx));
        while let Some(p) = e {
            n += 1;
            let id = selectors::Element::opaque(&p);
            if let Some((_, above)) = self.counted.iter().rev().find(|(a, _)| *a == id) {
                return n + above;
            }
            e = selectors::Element::parent_element(&p);
        }
        n
    }

    /// Вносит предка: тег (и его строчная форма, если имя не строчное: HTML-элемент с именем в
    /// верхнем регистре сопоставляется со строчным селектором), id и слова класса
    /// (`PushParent`). Класс и id не снимают регистр: в режиме причуд селекторы их в фильтр не
    /// кладут (`AncestorHashes::new(.., Quirks)`).
    pub(crate) fn push<T: StyleTree>(&mut self, tree: &T, idx: u32) {
        let (bloom, hashes) = (&mut self.bloom, &mut self.hashes);
        let mut put = |s: &str| {
            let h = hash(s) & BLOOM_HASH_MASK;
            bloom.insert_hash(h);
            hashes.push(h);
        };
        let name = tree.local_name(idx);
        put(name);
        if name.bytes().any(|b| b.is_ascii_uppercase()) {
            put(&name.to_ascii_lowercase());
        }
        if let Some(id) = tree.id(idx).filter(|s| !s.is_empty()) {
            put(id);
        }
        if !self.namespaces.is_empty() {
            let el = tree.element(idx);
            for ns in self.namespaces.iter() {
                if selectors::Element::has_namespace(&el, ns) {
                    put(ns.as_str());
                }
            }
        }
        for class in tree.class_attribute(idx).into_iter().flat_map(str::split_ascii_whitespace) {
            put(class);
        }
        #[cfg(debug_assertions)]
        self.counted.push((selectors::Element::opaque(&tree.element(idx)), self.dom_ancestors(tree, idx)));
        self.ends.push(self.hashes.len());
    }
}

#[cfg(test)]
mod tests {
    use selectors::bloom::{BLOOM_HASH_MASK, BloomFilter};
    use selectors::context::QuirksMode;
    use selectors::matching::selector_may_match;
    use selectors::parser::AncestorHashes;

    use super::hash;

    /// Хеш строки в фильтре — тот же, что считает `selectors` по `css::Atom`
    /// (`PrecomputedHash`): иначе фильтр отказывал бы подходящим селекторам.
    #[test]
    fn hash_equals_css_atom_hash() {
        for word in ["abc", "c0", "x-y_z", "Ünï", "a"] {
            let list = untra_css::parse_selector_list(&format!(".{word} .b")).expect("селектор");
            let hashes = AncestorHashes::new(&list.slice()[0], QuirksMode::NoQuirks);
            let mut bloom = BloomFilter::new();
            assert!(!selector_may_match(&hashes, &bloom), "{word}: пустой фильтр");
            bloom.insert_hash(hash(word) & BLOOM_HASH_MASK);
            assert!(selector_may_match(&hashes, &bloom), "{word}");
        }
    }
}

/// Проверка [`AncestorFilter::debug_covers`]; без `debug_assertions` её нет.
#[cfg(all(test, debug_assertions))]
mod covers {
    use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
    use selectors::bloom::BloomFilter;
    use selectors::context::{MatchingContext, QuirksMode};
    use selectors::matching::ElementSelectorFlags;
    use selectors::{Element, OpaqueElement};
    use untra_css::{Atom, AttrValue, DeclarationBlock, PseudoClass, PseudoElement, SelectorImpl};

    use super::AncestorFilter;
    use crate::cascade::StyleTree;

    /// Узел: DOM-родитель по `parent_element` (у ребёнка корня тени его нет) и родитель в плоском дереве.
    #[derive(Clone, Copy)]
    struct N {
        dom: Option<u32>,
        flat: Option<u32>,
    }

    struct Nodes(Vec<N>);

    #[derive(Clone, Copy)]
    struct El<'a>(&'a Nodes, u32);

    impl std::fmt::Debug for El<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "El({})", self.1)
        }
    }

    /// Проверке нужны только `opaque` и `parent_element`.
    impl selectors::Element for El<'_> {
        type Impl = SelectorImpl;
        fn opaque(&self) -> OpaqueElement {
            OpaqueElement::new(&self.0.0[self.1 as usize])
        }
        fn parent_element(&self) -> Option<Self> {
            self.0.0[self.1 as usize].dom.map(|p| El(self.0, p))
        }
        fn parent_node_is_shadow_root(&self) -> bool {
            false
        }
        fn containing_shadow_host(&self) -> Option<Self> {
            None
        }
        fn is_pseudo_element(&self) -> bool {
            false
        }
        fn prev_sibling_element(&self) -> Option<Self> {
            None
        }
        fn next_sibling_element(&self) -> Option<Self> {
            None
        }
        fn first_element_child(&self) -> Option<Self> {
            None
        }
        fn is_html_element_in_html_document(&self) -> bool {
            true
        }
        fn has_local_name(&self, _: &Atom) -> bool {
            false
        }
        fn has_namespace(&self, _: &Atom) -> bool {
            false
        }
        fn is_same_type(&self, _: &Self) -> bool {
            true
        }
        fn attr_matches(
            &self,
            _: &NamespaceConstraint<&Atom>,
            _: &Atom,
            _: &AttrSelectorOperation<&AttrValue>,
        ) -> bool {
            false
        }
        fn match_non_ts_pseudo_class(&self, _: &PseudoClass, _: &mut MatchingContext<'_, SelectorImpl>) -> bool {
            false
        }
        fn match_pseudo_element(&self, _: &PseudoElement, _: &mut MatchingContext<'_, SelectorImpl>) -> bool {
            false
        }
        fn apply_selector_flags(&self, _: ElementSelectorFlags) {}
        fn is_link(&self) -> bool {
            false
        }
        fn is_html_slot_element(&self) -> bool {
            false
        }
        fn has_id(&self, _: &Atom, _: CaseSensitivity) -> bool {
            false
        }
        fn has_class(&self, _: &Atom, _: CaseSensitivity) -> bool {
            false
        }
        fn has_custom_state(&self, _: &Atom) -> bool {
            false
        }
        fn imported_part(&self, _: &Atom) -> Option<Atom> {
            None
        }
        fn is_part(&self, _: &Atom) -> bool {
            false
        }
        fn is_empty(&self) -> bool {
            false
        }
        fn is_root(&self) -> bool {
            self.0.0[self.1 as usize].flat.is_none()
        }
        fn add_element_unique_hashes(&self, _: &mut BloomFilter) -> bool {
            false
        }
    }

    impl StyleTree for Nodes {
        type Element<'a> = El<'a>;
        fn element(&self, idx: u32) -> El<'_> {
            El(self, idx)
        }
        fn local_name(&self, _: u32) -> &str {
            "i"
        }
        fn id(&self, _: u32) -> Option<&str> {
            None
        }
        fn class_attribute(&self, _: u32) -> Option<&str> {
            None
        }
        fn parent(&self, idx: u32) -> Option<u32> {
            self.0[idx as usize].flat
        }
        fn style_attribute(&self, _: u32) -> Option<&DeclarationBlock> {
            None
        }
        fn quirks_mode(&self) -> QuirksMode {
            QuirksMode::NoQuirks
        }
    }

    /// Цепочка 0 → 1 → … → n-1, плоская и DOM одинаковы.
    fn chain(n: u32) -> Nodes {
        Nodes((0..n).map(|i| N { dom: i.checked_sub(1), flat: i.checked_sub(1) }).collect())
    }

    /// Проверка элемента `idx` при внесённых `ancestors`: сработала ли.
    fn trips(tree: &Nodes, ancestors: &[u32], idx: u32) -> bool {
        let mut f = AncestorFilter::new();
        for &a in ancestors {
            f.push(tree, a);
        }
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f.debug_covers(tree, idx))).is_err()
    }

    /// Проверка срабатывает, какого бы предка ни не хватало, и молчит при полной цепочке.
    #[test]
    fn missing_ancestor_trips_check() {
        let tree = chain(6);
        assert!(!trips(&tree, &[0, 1, 2, 3, 4], 5));
        for lost in 0..5 {
            let rest: Vec<u32> = (0..5).filter(|&a| a != lost).collect();
            assert!(trips(&tree, &rest, 5), "нет предка {lost}");
        }
        assert!(trips(&tree, &[], 5));
    }

    /// Предок потерян после общей части цепочек: `truncate` снимает и счёт снятых.
    #[test]
    fn truncated_filter_trips_check() {
        let tree = chain(6);
        let mut f = AncestorFilter::new();
        for a in 0..5 {
            f.push(&tree, a);
        }
        f.truncate(3);
        assert_eq!(f.counted.len(), f.pushed());
        f.debug_covers(&tree, 3);
        f.push(&tree, 4);
        let hit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f.debug_covers(&tree, 5)));
        assert!(hit.is_err());
    }

    /// Счёт равен обходу по `parent_element` до корня, когда плоская цепочка длиннее DOM: 0 — корень,
    /// 1 — хозяин тени, 2 и 3 — в тени (2 — ребёнок её корня, 3 — слот), 4 — ребёнок хозяина в
    /// слоте, 5 — его ребёнок.
    #[test]
    fn count_equals_parent_element_walk() {
        let n = |dom, flat| N { dom, flat };
        let tree = Nodes(vec![
            n(None, None),
            n(Some(0), Some(0)),
            n(None, Some(1)),
            n(Some(2), Some(2)),
            n(Some(1), Some(3)),
            n(Some(4), Some(4)),
        ]);
        let mut f = AncestorFilter::new();
        for idx in 0..6 {
            let walk = std::iter::successors(tree.element(idx).parent_element(), |e| e.parent_element()).count();
            assert_eq!(f.dom_ancestors(&tree, idx), walk, "элемент {idx}");
            f.debug_covers(&tree, idx);
            f.push(&tree, idx);
        }
    }
}
