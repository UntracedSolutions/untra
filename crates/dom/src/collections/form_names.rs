//! Имена формы: `form.имя`, карта прошлых имён и `RadioNodeList` (Blink
//! `html/forms/{html_form_element,html_form_controls_collection,radio_node_list}.cc`).

use super::{CollKind, HtmlCollection, len32};
use crate::Dom;
use crate::node::{Node, NodeKind};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use untra_bindings::NodeListMethods;
use untra_js::{Gc, GcCell, Member, MemberVec, Scope, Trace, WeakMember, Wrappable, WrapperSlot};

/// Поля формы и их имена (Blink `HTMLFormControlsCollection::UpdateIdNameCache`).
#[derive(Trace)]
pub(super) struct FormNames {
    fields: Member<FormFields>,
    /// Число полей.
    #[no_trace]
    pub(super) controls: u32,
    #[no_trace]
    pub(super) map: HashMap<String, NameHits>,
    /// Поля вне формы запомнены ([`FormFields::push_outside`]): обойдено всё дерево или форма.
    #[no_trace]
    outside_known: bool,
}

/// Кэш коллекции `form.elements`: у элементов (Blink `CollectionItemsCache`) и у имён (Blink
/// `NamedItemCache`) он свой.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Items,
    Names,
}

/// Элементы `form.elements` и `img` формы в порядке дерева.
#[derive(Trace)]
pub(crate) struct FormFields {
    pub(crate) controls: MemberVec<Node>,
    pub(crate) images: MemberVec<Node>,
    /// Поля из `controls`, стоящие вне формы (атрибут `form`), и сколько из них раньше неё.
    outside: MemberVec<Node>,
    before: GcCell<u32>,
}

impl FormFields {
    fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, FormFields> {
        let f = FormFields { controls: MemberVec::new(), images: MemberVec::new(), outside: MemberVec::new(), before: GcCell::new(0) };
        Gc::new(cx, f)
    }

    /// Добавляет поле, найденное обходом дерева вне формы: до неё (`before`) или после.
    pub(crate) fn push_outside<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, before: bool) {
        self.controls.push(cx, n);
        self.outside.push(cx, n);
        if before {
            let count = self.before.get(cx) + 1;
            self.before.set(cx, count);
        }
    }

    /// Добавляет известные прошлому обходу поля вне формы: стоящие до неё (`before`) или после.
    pub(crate) fn push_known<'s>(&self, cx: &mut Scope<'s, '_>, known: Gc<'s, FormFields>, before: bool) {
        let split = known.before.get(cx);
        let mut i = if before { 0 } else { split };
        while (!before || i < split)
            && let Some(n) = known.outside.get(cx, i as usize)
        {
            self.push_outside(cx, n, before);
            i += 1;
        }
    }
}

impl FormNames {
    /// `index`-е поле формы или, при `images`, её `img`.
    pub(super) fn at<'s>(&self, cx: &mut Scope<'s, '_>, images: bool, index: u32) -> Option<Gc<'s, Node>> {
        let f = self.fields.get(cx)?;
        let list = if images { &f.images } else { &f.controls };
        list.get(cx, index as usize)
    }
}

/// Что обошёл поиск полей ([`crate::forms::controls_and_images`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldWalk {
    /// Дерево формы целиком.
    Tree,
    /// Только форму: поля вне неё известны.
    Form,
    /// Область хозяев, чья цель `referenceTarget` — форма: поля вне неё не запоминаются.
    Targets,
}

/// Номера полей ([`FormFields::controls`]) и `img` ([`FormFields::images`]) с одним именем.
#[derive(Default)]
pub(super) struct NameHits {
    pub(super) controls: Vec<u32>,
    pub(super) images: Vec<u32>,
    /// Первый с таким `id` среди полей и среди `img`: Blink ставит найденных по `id` раньше
    /// найденных по `name`.
    control_by_id: Option<u32>,
    image_by_id: Option<u32>,
    /// При [`FieldWalk::Targets`] — те из `controls`, что стоят в дереве самой формы.
    in_tree: Vec<u32>,
}

/// Запись карты прошлых имён формы.
#[derive(Trace)]
pub(super) struct PastName {
    /// Пустое — ячейка свободна ([`NameSlots::free`]).
    #[no_trace]
    name: GcCell<String>,
    el: WeakMember<Node>,
    /// Имя прочитано из устаревшего кэша ([`retargeted`]), когда поле уже ушло к другой форме: та
    /// его и забывает, а здесь оно остаётся (Blink `Disassociate` зовут у прежнего владельца), пока
    /// поле не вернётся ([`past_owner_joined`]).
    stray: GcCell<bool>,
}

#[derive(Trace)]
pub(super) struct RadioSlot {
    l: WeakMember<RadioNodeList>,
}

/// Номера ячеек [`HtmlCollection::past`] или [`HtmlCollection::radios`] по имени.
#[derive(Default)]
pub(super) struct NameSlots {
    /// У `radios` — списки полей и отдельно списки `img`, у `past` — только первая карта.
    maps: [HashMap<String, usize>; 2],
    free: Vec<usize>,
    /// Число имён, с которого ячейки собранных списков освобождаются ([`HtmlCollection::radio_slot`]).
    limit: usize,
}

/// Индекс заводится с первым именем.
pub(super) type NameIndex = GcCell<Option<Box<NameSlots>>>;

fn slot_of(cx: &mut Scope<'_, '_>, index: &NameIndex, map: usize, name: &str) -> Option<usize> {
    index.with(cx, |x| x.as_ref()?.maps[map].get(name).copied())
}

thread_local! {
    /// Заведена хотя бы одна карта прошлых имён ([`past_names_removed`]).
    static PAST_NAMES: Cell<bool> = const { Cell::new(false) };
    /// Прошлое имя досталось полю с атрибутом `form`: владельца такого поля меняют и элементы вне
    /// формы. Без таких полей вставка и снятие прошлых имён по `id` не ищут.
    static PAST_BY_ID: Cell<bool> = const { Cell::new(false) };
    /// Есть прошлое имя, прочитанное из устаревшего кэша ([`PastName::stray`]).
    static STRAY: Cell<bool> = const { Cell::new(false) };
    /// Версия имён форм: растёт, когда могли измениться состав полей и `img` какой-либо формы или
    /// их имена (Blink сбрасывает `listed_elements_` и `NamedItemCache` так же выборочно). `0` —
    /// имён ещё никто не читал, следить не за чем.
    static VERSION: Cell<u64> = const { Cell::new(0) };
    /// Значения атрибута `form` встреченных полей и `referenceTarget` теней: смена элемента с таким
    /// `id` может сменить владельца поля (Blink `IdTargetObserverRegistry`).
    static OWNER_IDS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Растёт, когда у поля с атрибутом `form` могли измениться владелец или место в дереве. Пока
    /// номер прежний, поля формы вне неё — те же ([`FormFields::outside`]), и дерево документа
    /// заново не обходится.
    static UNSEEN: Cell<u64> = const { Cell::new(1) };
    /// Число сбросов живых списков ([`lists_invalidated`]).
    static RESETS: Cell<u64> = const { Cell::new(0) };
    /// Счётчик [`form_walks_for_testing`].
    static WALKS: Cell<[u64; 3]> = const { Cell::new([0; 3]) };
    /// Счётчик [`form_name_steps_for_testing`].
    static NAME_STEPS: Cell<u64> = const { Cell::new(0) };
}

/// Число пересборок полей и имён формы ([`HtmlCollection::form_names`]) на потоке: `[обошедших всё
/// дерево или область хозяев с целью `referenceTarget`, обошедших только форму]`. Чтение без
/// изменения полей не пересобирает ничего. Третье число — узлы, пройденные в поисках прежнего
/// владельца `id`, отнятого вставкой или сменой `id`. Обходы `forms::each_listed` (отправка, сброс, проверка
/// формы) и подъёмы к владельцу поля сюда не входят.
pub fn form_walks_for_testing() -> [u64; 3] {
    WALKS.get()
}

/// Число обращений к записям прошлых имён и к ячейкам `RadioNodeList` форм на потоке.
pub fn form_name_steps_for_testing() -> u64 {
    NAME_STEPS.get()
}

/// Предел обхода вставленного или снятого поддерева в [`structure_changed`]: в большем поля
/// считаются найденными.
const SUBTREE_WALK: usize = 64;

/// Имена форм могли измениться, каким элементом — неизвестно.
pub(crate) fn invalidate() {
    unseen();
    changed();
}

/// [`VERSION`]; с первого чтения имён за ней следят.
fn watched_version() -> u64 {
    VERSION.with(|v| {
        v.set(v.get().max(1));
        v.get()
    })
}

fn unseen() {
    UNSEEN.with(|u| u.set(u.get() + 1));
}

fn changed() {
    VERSION.with(|v| {
        if v.get() != 0 {
            v.set(v.get() + 1);
        }
    });
}

/// Сменилась цель `referenceTarget`. Blink `ShadowRoot::ReferenceTargetChanged` меняет владельцев полей
/// (`ListedElement::SetForm` метит только `listed_elements_` формы), а кэши `form.elements` не
/// сбрасывает: прочитанные до смены элементы и имена коллекции остаются до [`lists_invalidated`].
pub(crate) fn retargeted() {
    unseen();
}

/// Мутация, на которой Blink сбрасывает живые списки (`ContainerNode::InvalidateNodeListCachesInAncestors`):
/// вставка и снятие элемента, в том числе внутренней тени поля, и атрибуты
/// `NodeListInvalidationType::kInvalidateForFormControls`.
pub(crate) fn lists_invalidated() {
    RESETS.set(RESETS.get() + 1);
}

/// Элемент `el`, связанный с формой, определён на месте: Blink `ElementInternals::DidUpgrade` сбрасывает
/// списки формы-владельца и `fieldset`-предков; прочитанное у прочих форм остаётся. `fieldset.elements`
/// следит за версией дерева.
pub(crate) fn upgraded<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(form) = crate::forms::form_owner(cx, el)
        && let Some(coll) = HtmlCollection::known(cx, form, &CollKind::FormControls)
    {
        coll.items.set(cx, None);
        coll.named.set(cx, None);
    }
}

/// Сдвинулась версия дерева без правки детей и атрибутов: живых списков Blink на этом не сбрасывает, и
/// прочитанные элементы и имена остаются. Определённый на месте элемент учитывает [`upgraded`].
pub(crate) fn version_bumped() {
    unseen();
}

/// Встретилось поле с атрибутом `form` = `id` или тень с таким `referenceTarget`.
pub(crate) fn owned_by_id(id: &str) {
    OWNER_IDS.with_borrow_mut(|ids| {
        if !ids.contains(id) {
            ids.insert(id.to_owned());
        }
    });
}

/// Элемент, который бывает полем, `img` или владельцем поля. Если от него зависят поля вне своих
/// форм, те ищутся заново ([`UNSEEN`]).
fn affects_names<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let NodeKind::Element { name, .. } = &el.kind else { return false };
    let listed = crate::forms::listed_any(cx, el);
    let has_form = listed && el.with_attribute(cx, "form", |v| v.map(owned_by_id).is_some());
    let owner = OWNER_IDS.with_borrow(|ids| !ids.is_empty() && el.with_attribute(cx, "id", |v| v.is_some_and(|v| ids.contains(v))));
    if has_form || owner {
        unseen();
    }
    listed || owner || matches!(&*name.local, "img" | "form") || crate::shadow::root_at(cx, el).is_some()
}

/// Вставляется или снимается поддерево `child`.
pub(crate) fn structure_changed<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    if VERSION.with(Cell::get) == 0 {
        return;
    }
    if child.is_element() {
        lists_invalidated();
    }
    let mut cur = Some(child);
    let mut found = false;
    for _ in 0..SUBTREE_WALK {
        let Some(n) = cur else { break };
        if affects_names(cx, n) {
            found = true;
            // Форма или тень меняет дерево вместе с содержимым.
            if n.is_html_element("form") || crate::shadow::root_at(cx, n).is_some() {
                return invalidate();
            }
        }
        cur = crate::node::next_in_tree(cx, n, child);
    }
    if cur.is_some() {
        invalidate();
    } else if found {
        changed();
    }
}

/// Атрибуты `NodeListInvalidationType::kInvalidateForFormControls`.
fn resets_lists(name: &str) -> bool {
    matches!(name, "id" | "name" | "for" | "form" | "type")
}

/// Атрибут `name` записан с прежним значением: владельцы и имена те же, но списки Blink сбрасывает и тут.
pub(crate) fn attr_rewritten(name: &str) {
    if resets_lists(name) {
        lists_invalidated();
    }
}

/// Сменился атрибут `name` (без пространства имён) элемента `el` (`old` — прежнее значение).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, old: Option<&str>) {
    if VERSION.with(Cell::get) == 0 || !resets_lists(name) {
        return;
    }
    lists_invalidated();
    if name == "for" {
        return;
    }
    let affects = affects_names(cx, el);
    // Новое значение учёл `affects_names`; здесь — ушедший `id` владельца и снятый атрибут `form`.
    let owner = match name {
        "form" => affects,
        "id" => OWNER_IDS.with_borrow(|ids| old.is_some_and(|v| ids.contains(v))),
        _ => false,
    };
    if owner {
        invalidate();
        if PAST_NAMES.with(Cell::get) {
            let left = if name == "form" { crate::forms::owner_by(cx, el, old) } else { Some(el) };
            if let Some(left) = left {
                past_owner_left(cx, left);
            }
            if name == "form" {
                PAST_BY_ID.with(|p| p.set(true));
            }
        }
    } else if affects {
        changed();
    }
    if matches!(name, "form" | "id") {
        past_owner_joined(cx, el);
    }
    if name == "id"
        && let Some(old) = old
    {
        let root = crate::node::root_of(cx, el);
        id_released(cx, root, old);
    }
    if name == "id" && PAST_BY_ID.with(Cell::get) && crate::shadow::is_connected(cx, el) {
        let root = crate::node::root_of(cx, el);
        past_owner_stolen(cx, root, el, |cx| crate::node::next_in_tree(cx, el, root));
    }
}

/// Есть имена из устаревшего кэша: при снятии всех детей владельцы по `id` смотрятся перед снятием
/// каждого ([`past_name_removed_next`]), а не всех сразу. Blink снимает детей по одному, и снятый
/// раньше мог вернуть форме поле, снимаемое следом.
pub(crate) fn removed_one_by_one() -> bool {
    STRAY.with(Cell::get) && PAST_NAMES.with(Cell::get) && PAST_BY_ID.with(Cell::get)
}

/// Следующим из всех детей снимается `child` ([`removed_one_by_one`]).
pub(crate) fn past_name_removed_next<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    owned_by_id_removed(cx, child);
}

/// Снят `child` ребёнком `parent` (`None` — сняты все дети): формы над `parent` забывают
/// прошлые имена снятых полей (Blink `RemoveFromPastNamesMap` при смене формы-владельца).
pub(crate) fn past_names_removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Option<Gc<'s, Node>>) {
    if !PAST_NAMES.with(Cell::get) {
        return;
    }
    if PAST_BY_ID.with(Cell::get) && (child.is_some() || !removed_one_by_one()) {
        let mut top = child.or_else(|| parent.first_child(cx));
        while let Some(t) = top {
            owned_by_id_removed(cx, t);
            top = if child.is_some() { None } else { t.next_sibling(cx) };
        }
    }
    let mut cur = Some(parent);
    while let Some(p) = cur {
        if p.is_html_element("form") {
            forget_past(cx, p, |cx, el| match child {
                Some(c) => crate::node::is_inclusive_ancestor(cx, c, el),
                None => !Gc::ptr_eq(el, parent) && crate::node::is_inclusive_ancestor(cx, parent, el),
            });
        }
        cur = p.parent(cx);
    }
}

/// Снимается поддерево `top`: атрибут `form` действует только у подключённых, поэтому владельцев
/// теряют поля с ним и формы в поддереве, даже когда поле стоит внутри формы (Blink
/// `ListedElement::RemovedFrom`, `IdTargetChanged`).
fn owned_by_id_removed<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Node>) {
    if !crate::shadow::is_connected(cx, top) {
        return;
    }
    let mut cur = Some(top);
    while let Some(n) = cur {
        if n.is_html_element("form") {
            forget_past(cx, n, has_form_attr);
        } else if crate::forms::listed_any(cx, n)
            && has_form_attr(cx, n)
            && let Some(f) = crate::forms::form_owner(cx, n)
        {
            forget_past(cx, f, |_, el| Gc::ptr_eq(el, n));
        }
        cur = crate::shadow::next_including(cx, n, top);
    }
}

/// Поле `el` с атрибутом `form` (`img` он не касается).
fn has_form_attr<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    !el.is_html_element("img") && el.with_attribute(cx, "form", |v| v.is_some())
}

/// Элемент `el` перестал быть первым со своим `id` или целью: если его поля принадлежали форме (ему
/// или цели его `referenceTarget`), она забывает имена ушедших от неё полей (Blink
/// `ListedElement::SetForm` → `HTMLFormElement::Disassociate`).
pub(crate) fn past_owner_left<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if PAST_NAMES.with(Cell::get)
        && let Some(form) = crate::shadow::shadow_reference_target_or_self(cx, el)
        && form.is_html_element("form")
    {
        forget_past(cx, form, |cx, e| !crate::forms::belongs_to(cx, e, form));
    }
}

/// Элемент `el` стал целью или первым со своим `id`, поле или форма встали на место: форма (он сам, его
/// цель `referenceTarget` или владелец поля) снова владеет полями, и прочитанные до того из устаревшего
/// кэша имена забудутся с их уходом (Blink `HTMLFormElement::Associate`, затем `Disassociate`).
pub(crate) fn past_owner_joined<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !STRAY.with(Cell::get) {
        return;
    }
    let owner = if crate::forms::listed_any(cx, el) { crate::forms::form_owner(cx, el) } else { None };
    let target = crate::shadow::shadow_reference_target_or_self(cx, el);
    for form in [owner, target].into_iter().flatten().filter(|f| f.is_html_element("form")) {
        let Some(coll) = HtmlCollection::known(cx, form, &CollKind::FormControls) else { continue };
        let mut i = 0;
        while let Some(e) = coll.past_at(cx, i) {
            if e.stray.get(cx)
                && let Some(el) = e.el.get(cx)
                && crate::forms::belongs_to(cx, el, form)
            {
                e.stray.set(cx, false);
            }
            i += 1;
        }
    }
}

/// В дерево вставлено поддерево `top`. Атрибут `form` полей начал действовать — формы из `top`
/// забывают поля, ушедшие от них (Blink `ListedElement::InsertedInto` → `ResetFormOwner`), а элементы
/// `top` могли отнять `id` у прежних владельцев.
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Node>) {
    if !top.is_element() {
        return;
    }
    if !PAST_BY_ID.with(Cell::get) || !crate::shadow::is_connected(cx, top) {
        return subtree_joined(cx, top);
    }
    let root = crate::node::root_of(cx, top);
    let mut cur = Some(top);
    while let Some(n) = cur {
        if n.is_html_element("form") {
            past_owner_left(cx, n);
        }
        past_owner_joined(cx, n);
        cur = crate::shadow::next_including(cx, n, top);
    }
    // Тени из `top` вставлены целиком: в них отнимать `id` не у кого.
    let mut cur = Some(top);
    while let Some(n) = cur {
        past_owner_stolen(cx, root, n, |cx| next_after(cx, top));
        cur = crate::node::next_in_tree(cx, n, top);
    }
}

/// Поля и формы поддерева `top` встали на место ([`past_owner_joined`]).
fn subtree_joined<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Node>) {
    let mut cur = STRAY.with(Cell::get).then_some(top);
    while let Some(n) = cur {
        past_owner_joined(cx, n);
        cur = crate::shadow::next_including(cx, n, top);
    }
}

/// Элемент с этим `id` в дереве `root` сменил его или снят: владельцем полей мог стать следующий с ним.
fn id_released<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, id: &str) {
    if STRAY.with(Cell::get)
        && OWNER_IDS.with_borrow(|ids| ids.contains(id))
        && let Some(first) = crate::document::element_by_id(cx, root, id)
    {
        past_owner_joined(cx, first);
    }
}

/// Поддерево `child` снято с `parent`. Поле с атрибутом `form` переходит к форме-предку из поддерева, а
/// `id` снятых элементов — к следующим с ними. Поле, снятое следом за таким элементом, успевает
/// вернуться к форме и уйти от неё (Blink `NotifyNodeRemoved` обходит поддерево по порядку).
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !STRAY.with(Cell::get) || !child.is_element() {
        return;
    }
    subtree_joined(cx, child);
    let root = crate::node::root_of(cx, parent);
    let mut released = HashSet::new();
    let mut cur = Some(child);
    while let Some(n) = cur {
        if let Some(id) = n.attribute(cx, "id").filter(|v| OWNER_IDS.with_borrow(|ids| ids.contains(v))) {
            id_released(cx, root, &id);
            released.insert(id);
        }
        if crate::forms::listed_any(cx, n)
            && let Some(id) = n.attribute(cx, "form").filter(|v| released.contains(v))
            && let Some(first) = crate::document::element_by_id(cx, root, &id)
            && let Some(form) = crate::shadow::shadow_reference_target_or_self(cx, first)
            && crate::shadow::is_connected(cx, root)
        {
            forget_entry(cx, form, n);
        }
        cur = crate::node::next_in_tree(cx, n, child);
    }
}

/// Форма `form` забывает прошлые имена поля `el`, в том числе [`PastName::stray`].
fn forget_entry<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, el: Gc<'s, Node>) {
    let Some(coll) = HtmlCollection::known(cx, form, &CollKind::FormControls) else { return };
    let mut i = 0;
    while let Some(e) = coll.past_at(cx, i) {
        if e.el.get(cx).is_some_and(|x| Gc::ptr_eq(x, el)) {
            coll.drop_past(cx, i, e);
        }
        i += 1;
    }
}

/// Следующий за поддеревом `n` узел в порядке дерева.
fn next_after<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if let Some(next) = c.next_sibling(cx) {
            return Some(next);
        }
        cur = c.parent(cx);
    }
    None
}

/// `el` получил `id` в дереве `root`. Если он теперь первый с ним, прежний первый — ближайший с тем
/// же `id`, начиная с узла `from`, — перестал быть владельцем полей. Дерево обходится только при
/// повторном `id`.
fn past_owner_stolen<'s>(
    cx: &mut Scope<'s, '_>,
    root: Gc<'s, Node>,
    el: Gc<'s, Node>,
    from: impl FnOnce(&mut Scope<'s, '_>) -> Option<Gc<'s, Node>>,
) {
    if !el.is_element() {
        return;
    }
    let Some(id) = el.attribute(cx, "id").filter(|v| OWNER_IDS.with_borrow(|ids| ids.contains(v))) else { return };
    if crate::id_map::name_counts(cx, root, &id)[0] < 2
        || !crate::document::element_by_id(cx, root, &id).is_some_and(|f| Gc::ptr_eq(f, el))
    {
        return;
    }
    let mut steps = 0;
    let mut cur = from(cx);
    while let Some(n) = cur {
        steps += 1;
        if n.is_element() && n.with_attribute(cx, "id", |v| v == Some(id.as_str())) {
            past_owner_left(cx, n);
            break;
        }
        cur = crate::node::next_in_tree(cx, n, root);
    }
    WALKS.with(|w| {
        let mut v = w.get();
        v[2] += steps;
        w.set(v);
    });
}

/// Прошлые имена элементов, подошедших `gone`, и собранных уходят из карты формы `form` (Blink
/// `HTMLFormElement::RemoveFromPastNamesMap`).
fn forget_past<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, mut gone: impl FnMut(&mut Scope<'s, '_>, Gc<'s, Node>) -> bool) {
    let Some(coll) = HtmlCollection::known(cx, form, &CollKind::FormControls) else { return };
    let mut i = 0;
    while let Some(e) = coll.past_at(cx, i) {
        let drop = match e.el.get(cx) {
            Some(el) => !e.stray.get(cx) && gone(cx, el),
            None => true,
        };
        if drop {
            coll.drop_past(cx, i, e);
        }
        i += 1;
    }
}

impl HtmlCollection {
    /// Поля и имена формы `form`, какими их видит кэш `view` этой коллекции; берутся заново после
    /// [`lists_invalidated`] или новой [`VERSION`].
    pub(super) fn form_names<'s>(&self, cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, view: View) -> Gc<'s, FormNames> {
        let now = (watched_version(), RESETS.get());
        let (names, read_at) = match view {
            View::Items => (&self.items, &self.items_read),
            View::Names => (&self.named, &self.named_read),
        };
        if read_at.get(cx) != now {
            read_at.set(cx, now);
        } else if let Some(n) = names.get(cx) {
            return n;
        }
        let n = self.listed(cx, form);
        names.set(cx, Some(n));
        n
    }

    /// `form.length` (Blink `HTMLFormElement::length`): по полям формы, а не по кэшу `form.elements`.
    pub(crate) fn form_length<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>) -> u32 {
        Self::get(cx, form, CollKind::FormControls).listed(cx, form).controls
    }

    /// Нынешние поля и имена формы `form` (Blink `HTMLFormElement::ListedElements`).
    fn listed<'s>(&self, cx: &mut Scope<'s, '_>, form: Gc<'s, Node>) -> Gc<'s, FormNames> {
        let v = watched_version();
        let unseen = UNSEEN.with(Cell::get);
        let last = self.listed.get(cx);
        let (built, seen) = self.listed_at.get(cx);
        if (built, seen) == (v, unseen)
            && let Some(n) = last
        {
            return n;
        }
        let fields = FormFields::new(cx);
        let known = if seen == unseen { last.filter(|n| n.outside_known).and_then(|n| n.fields.get(cx)) } else { None };
        let walk = crate::forms::controls_and_images(cx, form, known, fields);
        WALKS.with(|w| {
            let mut v = w.get();
            v[usize::from(walk == FieldWalk::Form)] += 1;
            w.set(v);
        });
        let root = if walk == FieldWalk::Targets { Some(crate::node::root_of(cx, form)) } else { None };
        let mut map: HashMap<String, NameHits> = Default::default();
        let mut count = 0;
        for images in [false, true] {
            let list = if images { &fields.images } else { &fields.controls };
            let mut i = 0u32;
            while let Some(n) = list.get(cx, i as usize) {
                let id = n.attribute(cx, "id").filter(|v| !v.is_empty());
                let name = n.attribute(cx, "name").filter(|v| !v.is_empty() && Some(v) != id.as_ref());
                let in_tree = !images && root.is_some_and(|r| Gc::ptr_eq(r, crate::node::root_of(cx, n)));
                for (key, by_id) in [(id, true), (name, false)] {
                    let Some(key) = key else { continue };
                    let h = map.entry(key).or_default();
                    let (all, first) =
                        if images { (&mut h.images, &mut h.image_by_id) } else { (&mut h.controls, &mut h.control_by_id) };
                    all.push(i);
                    if by_id {
                        first.get_or_insert(i);
                    }
                    if in_tree {
                        h.in_tree.push(i);
                    }
                }
                i += 1;
            }
            if !images {
                count = i;
            }
        }
        let names = Gc::new(cx, FormNames { fields: Member::empty(), controls: count, map, outside_known: walk != FieldWalk::Targets });
        names.fields.set(cx, Some(fields));
        self.listed.set(cx, Some(names));
        self.listed_at.set(cx, (v, unseen));
        names
    }

    /// Blink `HTMLFormElement::ElementFromPastNamesMap`. Поле, сменившее форму атрибутом `form`,
    /// забывается здесь, снятое с дерева — в [`past_names_removed`].
    fn past_name<'s>(&self, cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, name: &str) -> Option<Gc<'s, Node>> {
        let i = slot_of(cx, &self.past_index, 0, name)?;
        let e = self.past_at(cx, i)?;
        let stray = e.stray.get(cx);
        let el = e.el.get(cx).filter(|el| stray || crate::forms::belongs_to(cx, *el, form));
        if el.is_none() {
            self.drop_past(cx, i, e);
        }
        el
    }

    fn past_at<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, PastName>> {
        NAME_STEPS.set(NAME_STEPS.get() + 1);
        self.past.get(cx, i)
    }

    /// Освобождает ячейку `i` прошлых имён — `e`.
    fn drop_past<'s>(&self, cx: &mut Scope<'s, '_>, i: usize, e: Gc<'s, PastName>) {
        let name = e.name.with(cx, std::mem::take);
        if name.is_empty() {
            return;
        }
        e.el.set(cx, None);
        e.stray.set(cx, false);
        self.past_index.with(cx, |x| {
            let x = x.get_or_insert_default();
            x.maps[0].remove(&name);
            x.free.push(i);
        });
    }

    /// Blink `HTMLFormElement::HasNamedElements` (`'имя' in form`): карту прошлых имён не меняет.
    pub(crate) fn form_has_name<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        let this = Self::get(cx, form, CollKind::FormControls);
        this.form_names(cx, form, View::Names).map.contains_key(name) || this.past_name(cx, form, name).is_some()
    }

    /// `form.имя` (Blink `HTMLFormElement::GetNamedElements`, `AnonymousNamedGetter`): поля с этим
    /// `id` или `name`, без них — `img` формы, без них — элемент, носивший имя раньше. Первый
    /// найденный запоминается в карте прошлых имён.
    pub(crate) fn form_named<'s>(
        cx: &mut Scope<'s, '_>,
        form: Gc<'s, Node>,
        name: &str,
    ) -> Option<untra_bindings::ElementOrRadioNodeList<'s, Dom>> {
        use untra_bindings::ElementOrRadioNodeList as R;
        if name.is_empty() {
            return None;
        }
        let this = Self::get(cx, form, CollKind::FormControls);
        let names = this.form_names(cx, form, View::Names);
        let past = this.past_name(cx, form, name);
        let Some(h) = names.map.get(name) else { return past.map(R::Element) };
        let images = h.controls.is_empty();
        let (all, by_id) = if images { (&h.images, h.image_by_id) } else { (&h.controls, h.control_by_id) };
        let first = names.at(cx, images, by_id.unwrap_or(all[0]))?;
        if !past.is_some_and(|p| Gc::ptr_eq(p, first)) {
            Self::remember(this, cx, name, first);
        }
        if all.len() == 1 {
            return Some(R::Element(first));
        }
        Some(R::RadioNodeList(RadioNodeList::get(cx, this, name, images)))
    }

    /// Blink `HTMLFormElement::AddToPastNamesMap`.
    fn remember<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &str, el: Gc<'s, Node>) {
        if has_form_attr(cx, el) {
            PAST_BY_ID.with(|p| p.set(true));
        }
        let stray = this.root.get(cx).is_some_and(|f| !crate::forms::belongs_to(cx, el, f));
        if stray {
            STRAY.with(|s| s.set(true));
        }
        let len = this.past.len(cx);
        let i = this.past_index.with(cx, |x| {
            let x = x.get_or_insert_default();
            if let Some(i) = x.maps[0].get(name) {
                return *i;
            }
            let i = x.free.pop().unwrap_or(len);
            x.maps[0].insert(name.to_owned(), i);
            i
        });
        let e = match this.past_at(cx, i) {
            Some(e) => e,
            None => {
                let e = Gc::new(cx, PastName { name: GcCell::new(String::new()), el: WeakMember::empty(), stray: GcCell::new(false) });
                this.past.push(cx, e);
                e
            }
        };
        e.name.with(cx, |n| {
            if n.is_empty() {
                n.push_str(name);
            }
        });
        e.el.set(cx, Some(el));
        e.stray.set(cx, stray);
        PAST_NAMES.with(|p| p.set(true));
    }
}

impl HtmlCollection {
    fn radio_at<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, RadioSlot>> {
        NAME_STEPS.set(NAME_STEPS.get() + 1);
        self.radios.get(cx, i)
    }

    /// Ячейка списка с именем `name` в карте `map` ([`NameSlots::maps`]). Ячейки собранных списков
    /// освобождаются, когда имён вдвое больше, чем осталось после прошлого раза.
    fn radio_slot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, map: usize, name: &str) -> Gc<'s, RadioSlot> {
        let full = this.radio_index.with(cx, |x| {
            let x = x.get_or_insert_default();
            !x.maps[map].contains_key(name) && x.maps.iter().map(HashMap::len).sum::<usize>() >= x.limit.max(16)
        });
        if full {
            let mut dead = HashSet::new();
            let mut i = 0;
            while let Some(s) = this.radio_at(cx, i) {
                if s.l.get(cx).is_none() {
                    dead.insert(i);
                }
                i += 1;
            }
            this.radio_index.with(cx, |x| {
                let x = x.get_or_insert_default();
                for m in &mut x.maps {
                    m.retain(|_, i| !dead.contains(i));
                }
                x.limit = x.maps.iter().map(HashMap::len).sum::<usize>() * 2;
                x.free = dead.into_iter().collect();
            });
        }
        let len = this.radios.len(cx);
        let i = this.radio_index.with(cx, |x| {
            let x = x.get_or_insert_default();
            if let Some(i) = x.maps[map].get(name) {
                return *i;
            }
            let i = x.free.pop().unwrap_or(len);
            x.maps[map].insert(name.to_owned(), i);
            i
        });
        if let Some(s) = this.radio_at(cx, i) {
            return s;
        }
        let s = Gc::new(cx, RadioSlot { l: WeakMember::empty() });
        this.radios.push(cx, s);
        s
    }
}

/// `RadioNodeList`: живой список полей формы (или только её `img`) с `id` или `name` равным имени.
#[derive(Trace)]
pub struct RadioNodeList {
    wrapper: WrapperSlot,
    /// `form.elements` формы: её имена и кэш списков.
    coll: Member<HtmlCollection>,
    #[no_trace]
    name: String,
    /// Blink `kRadioImgNodeListType`.
    images: bool,
}
wrappable!(RadioNodeList, "RadioNodeList");

impl RadioNodeList {
    /// Blink `ContainerNode::GetRadioNodeList`: один объект на имя и вид, пока он жив.
    pub(super) fn get<'s>(cx: &mut Scope<'s, '_>, coll: Gc<'s, HtmlCollection>, name: &str, images: bool) -> Gc<'s, RadioNodeList> {
        if let Some(i) = slot_of(cx, &coll.radio_index, usize::from(images), name)
            && let Some(l) = coll.radio_at(cx, i).and_then(|s| s.l.get(cx))
        {
            return l;
        }
        let l = Gc::new(cx, RadioNodeList { wrapper: WrapperSlot::new(), coll: Member::empty(), name: name.to_owned(), images });
        l.coll.set(cx, Some(coll));
        HtmlCollection::radio_slot(coll, cx, usize::from(images), name).l.set(cx, Some(l));
        l
    }

    /// `f` с именами формы и номерами элементов списка. Blink ищет их от корня дерева формы
    /// (`NodeListSearchRoot::kTreeScope`): полей, пришедших через `referenceTarget`, в списке нет.
    fn with_hits<'s, R>(&self, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut Scope<'s, '_>, &FormNames, &[u32]) -> R) -> Option<R> {
        let coll = self.coll.get(cx)?;
        let form = coll.root.get(cx)?;
        let names = coll.form_names(cx, form, View::Names);
        let hits = names.map.get(&self.name)?;
        let list = match (self.images, names.outside_known) {
            (true, _) => &hits.images,
            (false, true) => &hits.controls,
            (false, false) => &hits.in_tree,
        };
        Some(f(cx, &names, list))
    }

    fn nth<'s>(&self, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        self.with_hits(cx, |cx, names, hits| names.at(cx, self.images, *hits.get(index as usize)?)).flatten()
    }

    /// Радиокнопка с непустым значением, подошедшая `f` (Blink `ToRadioButtonInputElement`).
    fn find_radio<'s>(&self, cx: &mut Scope<'s, '_>, f: impl Fn(&mut Scope<'s, '_>, Gc<'s, Node>, &str) -> bool) -> Option<(Gc<'s, Node>, String)> {
        if self.images {
            return None;
        }
        let mut i = 0;
        while let Some(r) = self.nth(cx, i) {
            if Self::radio(cx, r) {
                let v = crate::forms::input_value(cx, r);
                if !v.is_empty() && f(cx, r, &v) {
                    return Some((r, v));
                }
            }
            i += 1;
        }
        None
    }

    fn radio<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        n.is_html_element("input") && crate::forms::input_type(cx, n) == "radio"
    }
}

impl NodeListMethods<Dom> for RadioNodeList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.with_hits(cx, |_, _, hits| len32(hits.len())).unwrap_or(0)
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        this.nth(cx, index)
    }
}

impl untra_bindings::RadioNodeListMethods<Dom> for RadioNodeList {
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        this.nth(cx, index)
    }

    /// HTML: значение первой отмеченной радиокнопки списка, иначе пустая строка.
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.find_radio(cx, |cx, r, _| crate::forms::checked(cx, r)).map(|(_, v)| v).unwrap_or_default()
    }

    /// HTML: отмечается первая радиокнопка со значением `value` (для `on` — и без атрибута).
    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        if let Some((r, _)) = this.find_radio(cx, |_, _, v| v == value) {
            crate::forms::set_checked(cx, r, true);
        }
    }
}
