//! Каскад по CSS Cascade 5 §6: источник и важность, привязанные к элементу объявления, слои,
//! специфичность, порядок появления. Таблица стилей документа
//! `Styles` вычисляет стили лениво с цепочкой предков; набор правил зависит от медиа-среды.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use css::{Context, DeclarationBlock, MediaEnv, PropertyId, SelectorImpl, Unit, Value, ValueId};
use selectors::context::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, QuirksMode,
    SelectorCaches,
};
use selectors::Element as _;
use selectors::bloom::BloomFilter;
use selectors::matching::{ElementSelectorFlags, matches_selector};
use selectors::parser::Selector;
use selectors::OpaqueElement;

use crate::computed::{ComputedStyle, initial_value, margin_bit};
use crate::color::Color;
use crate::color_value::{Env, frame_color, text_color, from_parent, serialized};
use crate::diff::{StyleDifference, difference};
use crate::interpolate::{filter_computed, animates_as_color, AnimatedDecl, AnimatedProp, AnimationOrigin, animation_property, stack};
use crate::color_scheme::{ColorSchemeFlags, Schemes};
use crate::link_colors::{ColorKeyword, DocumentColors, LinkColors, SelectionColors, ThemeColors};
use crate::pseudo::{self, Pseudo, ScrollbarPart, ScrollbarPseudo, ScrollbarState};
use crate::registered::{Registration, Registry, Scheme, Typed};
use crate::rules::{ANY_SCOPE, Kind, Origin, RuleSet, SheetRules, StyleSheet, TreeRef};
use crate::scope::Activations;
use crate::selector_filter::AncestorFilter;
use crate::shared::{Hit, Key, Shared, SharedStyles};
use crate::invalidation::{DomState, Name, Reach};
use crate::state::{Stateful, UserState};
use crate::values::{
    Bases, ContainerUnits, FontMetricsFn, FontSettings, FontSize, FontUnitMetrics, FontUnits, LineBase, Media,
    SystemFont,
    absolute, computed, computed_font_size, default_system_font, font_size, font_value,
    generic_family_change, gradient_angle, gradient_position, initial_font_size, is_monospace,
    line_height, opacity, opacity_number, resolution, standard_family,
};
use crate::system_color::color_valued;
use crate::vars::{self, CustomDecl, CustomSteps, EnvVars, Resolver, Skip, VarSet};
use crate::{font, grid, theme};

/// Дерево для стилей: элементы по плотному индексу (ADR 001 п. 6), родитель — в плоском дереве.
/// Сопоставление селекторов делает `style` (`selectors::matching`) по элементу дерева.
pub trait StyleTree {
    /// Элемент для сопоставления селекторов.
    type Element<'a>: selectors::Element<Impl = SelectorImpl>
    where
        Self: 'a;
    fn element(&self, idx: u32) -> Self::Element<'_>;
    /// Локальное имя, атрибуты `id` и `class` — ключи корзин набора правил.
    fn local_name(&self, idx: u32) -> &str;
    fn id(&self, idx: u32) -> Option<&str>;
    fn class_attribute(&self, idx: u32) -> Option<&str>;
    /// Родительский элемент в плоском дереве. Условие: цепочка `parent` содержит всех
    /// DOM-предков элемента (`parent_element`) — по ней строится фильтр предков, и пропуск
    /// предка в цепочке дал бы ложный отказ селектору (проверяется `debug_assert`).
    fn parent(&self, idx: u32) -> Option<u32>;
    /// Атрибут `style` элемента.
    fn style_attribute(&self, idx: u32) -> Option<&DeclarationBlock>;
    /// Презентационные подсказки элемента (`hidden`, `dir`, `align`, `bgcolor`, `width`/`height`…
    /// — `CollectStyleForPresentationAttribute`), собранные вызывающим в блок объявлений.
    /// Идут в каскаде уровнем между пользовательскими таблицами и авторскими (Cascade 5 §6.1,
    /// «author presentational hints»): специфичность 0, ниже любого авторского правила;
    /// `revert` автора их сбрасывает.
    fn presentational_hints(&self, _idx: u32) -> Option<&DeclarationBlock> {
        None
    }
    /// Анимированные объявления элемента (`None`) или его псевдоэлемента в момент выборки, в
    /// порядке композиции: позже — выше; longhand-ы и `--*` — в одном срезе. Кадры — заданные
    /// значения (`var()`, `em`, `inherit`, `revert`… разрешает каскад), адреса `url()` в них —
    /// абсолютные; свойства, на которые анимация не действует (`is_animation_affecting`),
    /// вызывающий не передаёт; свойства базового стиля — `ComputedStyle::base_style`. После смены
    /// выборки — `Styles::invalidate(idx, Change::Own)`. По умолчанию — анимаций нет.
    fn animations(&self, _idx: u32, _pseudo: Option<Pseudo>) -> &[AnimatedDecl] {
        &[]
    }
    /// Элемент во внешнем верхнем слое документа (`Element::IsInTopLayer`).
    fn in_top_layer(&self, _idx: u32) -> bool {
        false
    }
    /// Модальный корень (`Document::TopmostModalElement`): последний модальный элемент слоя.
    fn modal_root(&self) -> Option<u32> {
        None
    }
    /// Значение атрибута элемента без пространства имён (необязательный, по умолчанию `None`):
    /// `type` у `input`, `multiple`/`size` у `select` — тип элемента для темы
    /// (`AutoAppearanceFor`). Дерево вправе отдавать только имена, нужные теме и раскладке.
    fn attribute(&self, _idx: u32, _name: &str) -> Option<&str> {
        None
    }
    /// Значение любого атрибута без пространства имён для `attr()`, имя — как в таблице
    /// (`StyleCascade::ResolveAttrInto`: `LowercaseIfNecessary`, `getAttributeNS`). По умолчанию —
    /// через [`Self::attribute`]; дерево, у которого там не все имена, обязано его заменить.
    fn attr_value(&self, idx: u32, name: &str) -> Option<String> {
        let html = selectors::Element::is_html_element_in_html_document(&self.element(idx));
        let value = if html {
            self.attribute(idx, &name.to_ascii_lowercase())
        } else {
            self.attribute(idx, name)
        };
        value.map(str::to_owned)
    }
    /// Режим документа: в `Quirks` классы и id сравниваются без учёта регистра ASCII.
    fn quirks_mode(&self) -> QuirksMode;
    /// Состояние пользователя у элемента (по умолчанию нет): `:hover`, `:active` и
    /// `:focus-within` верны и у предков элемента под указателем, нажатого или с фокусом
    /// (`Element::IsHovered`, `IsActive`, `HasFocusWithin`), `:focus-visible` — фокус с
    /// видимым кольцом (`ShouldHaveFocusAppearance`). После смены — `Styles::state_changed`.
    fn user_state(&self, _el: &Self::Element<'_>, _state: UserState) -> bool {
        false
    }
    /// Размер области содержимого контейнера запросов (`container-type` не `normal`) после
    /// раскладки: ширина и высота в px (по умолчанию неизвестен — признаки размера `@container`
    /// ложны). После смены размера стили поддерева сбрасывает вызывающий.
    fn container_size(&self, _idx: u32) -> Option<(f64, f64)> {
        None
    }
    /// Номер элемента, который не меняется при перенумерации ([`Styles::remap`]): им названы
    /// владельцы таблиц (`StyleSheet::with_owner_parent`) и области (`tree_scope`). По
    /// умолчанию — плотный индекс.
    fn key(&self, idx: u32) -> u32 {
        idx
    }
    /// Область дерева элемента (Blink `TreeScope`): `0` — документ, иначе номер ([`Self::key`])
    /// хозяина теневого корня, где лежит элемент, + 1 (по умолчанию — документ). Таблицы
    /// области — `StyleSheet::with_tree_scope`.
    fn tree_scope(&self, _idx: u32) -> u32 {
        0
    }
    /// Хозяин теневого корня, где лежит элемент (плотный индекс); у элемента документа — `None`.
    /// По умолчанию — из `tree_scope`, где номер элемента — его индекс.
    fn scope_host(&self, idx: u32) -> Option<u32> {
        self.tree_scope(idx).checked_sub(1)
    }
    /// Область теневого корня элемента-хозяина (по соглашению `tree_scope` — `key(idx) + 1`).
    fn own_shadow_scope(&self, _idx: u32) -> Option<u32> {
        None
    }
    /// Слот, которому назначен элемент (DOM «assigned slot», Blink `Node::AssignedSlot`).
    fn assigned_slot(&self, _idx: u32) -> Option<u32> {
        None
    }
}

/// Ключ каскада: больший побеждает. Поля — в порядке критериев Cascade 5 §6.1.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Priority {
    /// Источник и важность (§6.3): обычные UA < user < подсказки < author < (анимации) <
    /// важные author < user < UA < (переходы).
    level: u8,
    /// Контекст (§6.2, CSS Scoping 1 §3.3): номер шага области в `collect` (хозяин, слоты,
    /// область элемента); у обычных объявлений побеждает внешний контекст — поздний шаг, у
    /// важных — внутренний (`EncodeTreeOrder`, cascade_priority.h:33: `^ 0xFFFF`).
    tree_order: u16,
    /// Привязано к элементу (атрибут `style`).
    attached: bool,
    /// Слой (§6.4.3): без слоя — выше всех слоёв для обычных, ниже — для важных.
    layer: u16,
    specificity: u32,
    /// Близость корня `@scope` (Cascade 6 §6.6): `u16::MAX` − число шагов до корня, вне
    /// `@scope` — 0. Между специфичностью и порядком (`ElementRuleCollector`,
    /// element_rule_collector.h:72 — сортировка по специфичности, затем близости).
    proximity: u16,
    order: u32,
}

/// Уровень анимаций (Cascade 5 §6.1, `CascadeOrigin::kAnimation`): над обычными объявлениями
/// автора, под важными. Переходы (`kTransition`) — над всеми уровнями `level`.
pub(crate) const ANIMATION_LEVEL: u8 = 5;

fn level(origin: Origin, important: bool, hint: bool) -> u8 {
    match (important, origin) {
        (false, Origin::UserAgent) => 1,
        (false, Origin::User) => 2,
        (false, Origin::Author) if hint => 3,
        (false, Origin::Author) => 4,
        (true, Origin::Author) => 6,
        (true, Origin::User) => 7,
        (true, Origin::UserAgent) => 8,
    }
}

thread_local! {
    static RECALCS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static SHARED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Флаги текущего сопоставления ([`Styles::mark`]) до [`Styles::collect_marks`].
    static MARKS: std::cell::RefCell<Vec<(OpaqueElement, ElementSelectorFlags)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Флаг ставится элементу, чьё совпадение зависит от положения среди соседей.
const POSITION: ElementSelectorFlags = ElementSelectorFlags::HAS_SLOW_SELECTOR
    .union(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS)
    .union(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH)
    .union(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF)
    .union(ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR);
/// Элемент — якорь `:has()`.
const ANCHOR: ElementSelectorFlags = ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
    .union(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT);

/// Число вычисленных стилей элементов и псевдоэлементов на потоке (Blink
/// `StyleEngine::StyleForElementCount`): сброс пересчитывает только затронутые.
pub fn recalc_count_for_testing() -> u64 {
    RECALCS.with(std::cell::Cell::get)
}

/// Сколько из них на потоке взято готовыми у элемента с теми же входами каскада ([`crate::shared`]).
pub fn shared_count_for_testing() -> u64 {
    SHARED.with(std::cell::Cell::get)
}

/// Что изменилось у элемента.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    /// Собственные объявления или сопоставление только самого элемента (признак у субъекта
    /// селекторов, атрибут `style`, подсказки): потомки пересчитаются, если стиль элемента
    /// изменится.
    Own,
    /// Элемент и его поддерево (признак на цепочке предков в селекторах).
    Element,
    /// Таблицы стилей или среда: всё.
    All,
}

struct Entry {
    style: Arc<ComputedStyle>,
    parent: Arc<ComputedStyle>,
    /// Входы, не выводимые из родителя: родитель раскладки (`StyleAdjuster`), стиль корня
    /// (`rem`), `display: none` выше.
    layout_parent: LayoutParent,
    root: Option<Arc<ComputedStyle>>,
    in_none: bool,
    /// Момент вычисления (`Styles::clock`): запись годна, если она позже сбросов на цепочке.
    at: u64,
    /// При каскаде проверялись условия `@container`, в том числе невыполненные (Blink
    /// `DependsOnSizeContainerQueries`, `DependsOnStyleContainerQueries`), или переводились
    /// единицы `cq*` (`HasContainerRelativeValue`): вход записи — стили и размеры всех предков.
    queried: bool,
    /// Момент, с которого у элемента тот же стиль (`Arc`) и тот же родитель: перенос под другого
    /// родителя меняет предков-контейнеров и при прежнем стиле.
    since: u64,
    /// Последний пересчёт, после которого Blink ставит элементу новый стиль: не он — прежний стиль
    /// при смене одних ненаследуемых свойств родителя ([`Styles::restyled`]).
    told: u64,
}

impl Entry {
    /// Запись годна для тех же входов (`Arc::ptr_eq`: стили неизменяемы) и позже сброса `force`.
    fn fresh(&self, parent: &Arc<ComputedStyle>, ctx: &Ctx<'_>) -> bool {
        self.at > ctx.force
            && (!self.queried || self.at >= ctx.query)
            && self.in_none == ctx.in_none
            && Arc::ptr_eq(&self.parent, parent)
            && same(self.layout_parent.style.as_ref(), ctx.layout_parent.style.as_ref())
            && self.layout_parent.wrapped == ctx.layout_parent.wrapped
            && same(self.root.as_ref(), ctx.root)
    }
}

fn same(a: Option<&Arc<ComputedStyle>>, b: Option<&Arc<ComputedStyle>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Родитель раскладки в плоском дереве (`LayoutParentStyle`): ближайший предок не
/// `display: contents` или блочная обёртка из тени UA ([`in_shadow_block`]).
#[derive(Clone, Default)]
struct LayoutParent {
    /// Стиль предка; у обёртки — стиль хозяина тени, от которого она наследует.
    style: Option<Arc<ComputedStyle>>,
    /// Родитель — обёртка: `display: block`, детей не меняет.
    wrapped: bool,
}

impl LayoutParent {
    /// Стиль, по которому `StyleAdjuster` меняет `display` детей.
    fn adjusting(&self) -> Option<&ComputedStyle> {
        self.style.as_deref().filter(|_| !self.wrapped)
    }
}

/// Все входы [`adjust`], кроме самого стиля, локального имени и признаков документа.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Place {
    is_root: bool,
    mathml: bool,
    /// Ребёнок ruby, чей `display` становится строчным (`ShouldBeInlinified`).
    inlinify: bool,
    /// Внутри `display: none`.
    in_none: bool,
    /// Элемент блокифицирующего родителя раскладки.
    blockify: bool,
    /// Вычисленный `writing-mode` родителя раскладки; `None` — его нет.
    parent_mode: Option<ValueId>,
    widget: theme::Widget,
}

impl Place {
    fn new(
        layout_parent: &LayoutParent,
        in_none: bool,
        (is_root, mathml, inlinify): (bool, bool, bool),
        widget: theme::Widget,
    ) -> Self {
        let adjusting = layout_parent.adjusting();
        Place {
            is_root,
            mathml,
            inlinify: inlinify && adjusting.is_some_and(ComputedStyle::inlinifies_children),
            in_none,
            blockify: adjusting.is_some_and(blockifies_children),
            parent_mode: layout_parent.style.as_deref().map(computed_writing_mode),
            widget,
        }
    }
}

/// Отношение элемента (у псевдоэлемента — хозяина) к модальному корню документа.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Modal {
    /// Модального корня нет, или элемент — ни он, ни корень документа.
    Other,
    Itself,
    /// Корень документа, в котором есть модальный.
    Root,
}

impl Modal {
    fn of<T: StyleTree>(tree: &T, idx: u32) -> Self {
        match tree.modal_root() {
            Some(m) if m == idx => Modal::Itself,
            Some(_) if tree.parent(idx).is_none() => Modal::Root,
            _ => Modal::Other,
        }
    }
}

/// Входы записи кэша кроме родителя.
struct Ctx<'a> {
    layout_parent: &'a LayoutParent,
    root: Option<&'a Arc<ComputedStyle>>,
    in_none: bool,
    /// Последний сброс на цепочке (`Styles::forced`).
    force: u64,
    /// Последняя смена стиля или размера контейнеров среди предков.
    query: u64,
}

/// Моменты сбросов элемента: поддерева (`Change::Element`) и самого элемента (`Change::Own`) —
/// с псевдоэлементами и без них (смена состояния, которую читают только селекторы элементов).
#[derive(Clone, Copy, Default)]
struct Forced {
    sub: u64,
    own: u64,
    sub_bare: u64,
    own_bare: u64,
    /// Смена размера контейнера запросов ([`Styles::containers_resized`]): касается зависимых от
    /// `@container` потомков и псевдоэлементов.
    size: u64,
}

/// Стили документа: таблицы стилей, среда, кэш вычисленных стилей по плотному индексу и кэши
/// сопоставления селекторов (`nth-*`, `:has()`).
pub struct Styles {
    sheets: Vec<StyleSheet>,
    rules: RuleSet,
    media: Media,
    /// Медиа-среда запросов `@media` и `@import … <media>`; `None` — не задана.
    env: Option<MediaEnv>,
    fonts: FontSettings,
    /// Стандартное семейство шрифтов из профиля — начальное `font-family`.
    standard_family: Option<String>,
    /// Системные шрифты слов `font`, заданные платформой; прочие — `default_system_font`.
    system_fonts: HashMap<ValueId, SystemFont>,
    /// Метрики первичного шрифта для `ex`, `ch`, `cap`, `ic`.
    metrics: Option<Arc<FontMetricsFn>>,
    /// Признаки `runtime_enabled_features.json5` для разбора значений после подстановки.
    features: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// Переменные `env()` документа.
    env_vars: EnvVars,
    /// Регистрации `CSS.registerProperty`: главнее правил `@property`.
    registered: BTreeMap<String, Registration>,
    /// `baseURI` документа: база `url()` зарегистрированных свойств вне таблиц с адресом.
    document_base: Option<Arc<str>>,
    /// Цвета слов `-webkit-link` и подобных.
    colors: DocumentColors,
    /// Реестр пользовательских свойств документа; `None` — регистраций нет.
    registry: Option<Registry>,
    /// Родитель корня: начальный стиль с `font-size` по умолчанию из среды.
    base: Arc<ComputedStyle>,
    /// Физических px в px CSS (Blink `LayoutZoomFactor`), [`Styles::set_layout_zoom`].
    zoom: f32,
    /// Начальный стиль с ширинами линий при `zoom`.
    initial: Arc<ComputedStyle>,
    cache: Vec<Option<Entry>>,
    /// Моменты сбросов по плотному индексу ([`Forced`]); `forced_all` — всех стилей. Прежний стиль остаётся в кэше: равный ему
    /// новый не меняет `Arc`, и записи потомков остаются годны (Blink: `StyleRecalcChange` без
    /// пересчёта детей при равном стиле).
    forced: Vec<Forced>,
    forced_all: u64,
    clock: u64,
    /// Число вычисленных стилей, отличных от прежних (`generation`).
    changes: u64,
    /// Наибольшее различие пересчитанных стилей с прежними после [`Self::baseline`] или
    /// [`Self::refresh`] (Blink `StyleDifference`).
    diff: StyleDifference,
    /// Элементы, чей стиль или стиль псевдоэлемента сменился после [`Self::baseline`]
    /// ([`Self::changed`]).
    changed: Vec<u32>,
    /// Элементы, чей бокс после [`Self::baseline`] создаётся заново ([`Self::reattached`]).
    reattached: HashSet<u32>,
    /// Элементы со сбросами после последнего пересчёта (`refresh`): пересчитываются они и их
    /// поддеревья; `dirty_all` — сброс всех (Blink: элементы с `NeedsStyleRecalc` и
    /// `ChildNeedsStyleRecalc` вместо обхода документа).
    dirty: Vec<u32>,
    dirty_all: bool,
    /// После [`Self::baseline`] появились правила полос прокрутки нового вида ([`Self::new_bars`]).
    bars_added: bool,
    /// Вставленные после последнего пересчёта и сменившийся набор таблиц: сбрасывать нечего, но для
    /// Blink они — грязные стили ([`Self::flushes`]). `texts` — родители вставленных текстов.
    inserted: Vec<u32>,
    texts: Vec<u32>,
    resheeted: bool,
    /// Момент [`Self::laid_out`].
    read: u64,
    /// Стили псевдоэлементов: `parent` — стиль хозяина; какие правила подошли.
    pseudo_cache: HashMap<(u32, Pseudo), (Entry, Matched, Arc<ComputedStyle>)>,
    /// Псевдоэлементы (не подсветка) без `HasPseudoElementStyle` ([`Matched::Box`]), чей стиль не
    /// вычислялся. Момент проверки: до сброса хозяина сопоставление то же, и бокса нет
    /// при любом стиле хозяина (Blink `CreatePseudoElementIfNeeded` без `HasPseudoElementStyle`).
    /// Признак — проверялись ли условия `@container` ([`Entry::queried`]).
    boxless: HashMap<(u32, Pseudo), (u64, bool)>,
    selector_caches: SelectorCaches,
    /// Флаги структурных селекторов и якорей `:has()`, поставленные элементам при сопоставлении
    /// (Blink `ChildrenAffectedBy*`, `AffectedBy*Has`). Снимаются только со сбросом всех стилей:
    /// лишний флаг — лишний пересчёт, пропавший — устаревший стиль.
    flags: HashMap<OpaqueElement, ElementSelectorFlags>,
    /// Есть ли среди `flags` якоря `:has()`.
    anchored: bool,
    /// Переводилась ли единица `cq*` под контейнером подходящего типа ([`Self::container_units`]).
    container_units: Cell<bool>,
    /// Цепочка прошлого `walk`; любая правка состояния её обнуляет.
    memo: Option<WalkMemo>,
    /// Готовые стили по входам каскада; смена среды документа их сбрасывает.
    shared: SharedStyles,
}

/// Родитель корня (стиль документа): начальный стиль с `font-size: medium` от шрифта по
/// умолчанию, начальными значениями регистраций и схемой документа; `color` — чёрный при любой.
fn base_style(
    initial: &ComputedStyle,
    media: &Media,
    fonts: &FontSettings,
    family: Option<&str>,
    registry: Option<&Registry>,
    schemes: Schemes,
) -> Arc<ComputedStyle> {
    let mut s = initial.clone();
    s.font_size = initial_font_size(media, fonts);
    s.set(PropertyId::FontSize, font_value(s.font_size, fonts));
    if let Some(name) = family {
        s.set(PropertyId::FontFamily, standard_family(name));
    }
    if let Some(r) = registry {
        s.vars = Arc::new(VarSet::document(Some(r.initial().clone())));
    }
    schemes.apply(&mut s);
    Arc::new(s)
}

impl Styles {
    /// Стили таблиц `sheets` (порядок — порядок документа) при среде `media`. Правила
    /// под непустыми медиа-списками не входят до `set_media_env`.
    /// Минимальные размеры шрифта — нули до `set_font_settings`.
    pub fn new(sheets: Vec<StyleSheet>, media: Media) -> Self {
        let rules = RuleSet::new(&sheets, None, &[]);
        Self::with_rules(sheets, rules, None, media, Schemes::default())
    }

    /// То же вместо стилей `prev` того же документа: медиа-среда и схемы — их, правила таблиц, оставшихся с
    /// прежним разбором, берутся готовыми (Blink: `RuleSet` живёт в `StyleSheetContents`).
    pub fn new_after(prev: &Styles, sheets: Vec<StyleSheet>, media: Media) -> Self {
        let rules = RuleSet::new(&sheets, prev.env.as_ref(), &[&prev.rules]);
        Self::with_rules(sheets, rules, prev.env.clone(), media, prev.colors.schemes)
    }

    /// Сколько записей правил построено в этом потоке из разобранных таблиц.
    pub fn built_entries_for_testing() -> u64 {
        crate::rules::built_entries()
    }

    /// Сколько таблиц просмотрено в этом потоке поиском готовых правил и вопросами о признаках.
    pub fn sheet_visits_for_testing() -> u64 {
        crate::rules::visits()
    }

    fn with_rules(
        sheets: Vec<StyleSheet>,
        rules: RuleSet,
        env: Option<MediaEnv>,
        media: Media,
        schemes: Schemes,
    ) -> Self {
        let fonts = FontSettings::default();
        let mut out = Styles {
            rules,
            sheets,
            registered: BTreeMap::new(),
            document_base: None,
            colors: DocumentColors { schemes, ..Default::default() },
            registry: None,
            base: base_style(&ComputedStyle::initial(), &media, &fonts, None, None, schemes),
            zoom: 1.0,
            initial: ComputedStyle::initial(),
            media,
            env,
            fonts,
            standard_family: None,
            system_fonts: HashMap::new(),
            metrics: None,
            features: Box::new(|_| false),
            env_vars: vars::default_env(),
            cache: Vec::new(),
            forced: Vec::new(),
            forced_all: 0,
            clock: 0,
            changes: 0,
            diff: StyleDifference::None,
            dirty: Vec::new(),
            dirty_all: false,
            bars_added: false,
            inserted: Vec::new(),
            texts: Vec::new(),
            resheeted: false,
            read: 0,
            pseudo_cache: HashMap::new(),
            changed: Vec::new(),
            reattached: HashSet::new(),
            boxless: HashMap::new(),
            selector_caches: SelectorCaches::default(),
            flags: HashMap::new(),
            anchored: false,
            container_units: Cell::new(false),
            memo: None,
            shared: SharedStyles::default(),
        };
        out.update_registry();
        out
    }

    fn rebuild_base(&mut self) {
        let family = self.standard_family.as_deref();
        let registry = self.registry.as_ref();
        self.base = base_style(&self.initial, &self.media, &self.fonts, family, registry, self.colors.schemes);
    }

    /// Схемы страницы из `<meta name=color-scheme>` (`StyleEngine::SetPageColorSchemes`): действуют
    /// у `color-scheme: normal`. При изменении все стили пересчитываются.
    pub fn set_page_color_schemes(&mut self, page: ColorSchemeFlags) {
        self.set_schemes(Schemes { page, ..self.colors.schemes });
    }

    /// Схемы страницы при предпочтении документа дают тёмную (`StyleEngine::SupportsDarkColorScheme`).
    pub fn page_dark(&self) -> bool {
        let Schemes { page, prefers_dark } = self.colors.schemes;
        page.used_dark(prefers_dark)
    }

    fn set_schemes(&mut self, schemes: Schemes) {
        if self.colors.schemes == schemes {
            return;
        }
        self.memo = None;
        self.colors.schemes = schemes;
        self.shared.clear();
        self.rebuild_base();
        self.invalidate(0, Change::All);
    }

    /// Регистрации `CSS.registerProperty` документа. Изменился реестр — все стили
    /// пересчитываются.
    pub fn set_registered(&mut self, registered: BTreeMap<String, Registration>) {
        self.memo = None;
        self.registered = registered;
        self.update_registry();
    }

    /// `baseURI` документа: от него вычисляется `<url>` зарегистрированных свойств в атрибуте
    /// `style` и кадрах, а при следующей смене регистраций — и начальных значений. Смена стили не сбрасывает: у Blink база значения — та, что была при его
    /// разборе (`CSSParserContext`), здесь — на момент пересчёта элемента (долг, SPEC).
    pub fn set_document_base(&mut self, base: &str) {
        if self.document_base.as_deref() == Some(base) {
            return;
        }
        self.memo = None;
        self.document_base = Some(base.into());
        self.shared.clear();
        // Реестр, собранный до первой базы.
        self.update_registry();
    }

    /// Цвета ссылок документа (`TextLinkColors`). Готовые стили остаются с прежним цветом до своего
    /// пересчёта, как у Chrome: `SetNeedsStyleRecalc(kSubtreeStyleChange)` при смене `<body link>`
    /// находит прежний стиль в `MatchedPropertiesCache` (замер на 157).
    pub fn set_link_colors(&mut self, links: LinkColors) {
        if self.colors.links != links {
            self.colors.links = links;
            self.shared.clear();
        }
    }

    /// Цвет `-webkit-focus-ring-color` платформы в светлой и тёмной схеме; ставится до вычисления
    /// стилей. Без него слово остаётся как есть.
    pub fn set_focus_ring_color(&mut self, light: css::Rgba, dark: css::Rgba) {
        self.colors.focus_ring = Some((light, dark));
        self.shared.clear();
    }

    /// Цвета `Highlight` и `HighlightText` в светлой и тёмной схеме; ставятся до вычисления стилей.
    /// Без них слова остаются как есть.
    pub fn set_selection_colors(&mut self, light: SelectionColors, dark: SelectionColors) {
        self.colors.selection = Some((light, dark));
        self.shared.clear();
    }

    /// Цвета темы ОС в светлой и тёмной схеме; ставятся до вычисления стилей. Без них слова — обычного
    /// цвета.
    pub fn set_theme_colors(&mut self, light: ThemeColors, dark: ThemeColors) {
        self.colors.theme = Some((light, dark));
        self.shared.clear();
    }

    /// Есть ли у документа зарегистрированные свойства.
    pub fn has_registry(&self) -> bool {
        self.registry.is_some()
    }

    /// Регистрация действующего реестра: `CSS.registerProperty` или победившее `@property`.
    pub fn registration(&self, name: &str) -> Option<&Registration> {
        self.registry.as_ref()?.get(name)
    }

    /// Пересобирает реестр; изменился — новые начальные значения и сброс всех стилей (`true`).
    fn update_registry(&mut self) -> bool {
        let ctx = Context {
            enabled: &*self.features,
            ua_sheet: false,
            quirks: false,
        };
        let registry = Registry::new(
            &self.rules.properties,
            &self.registered,
            &self.media,
            self.document_base.as_ref(),
            self.registry.as_ref(),
            &self.colors,
            &ctx,
        );
        if registry == self.registry {
            return false;
        }
        self.registry = registry;
        self.rebuild_base();
        self.invalidate(0, Change::All);
        true
    }

    /// Новый набор таблиц (Blink `StyleEngine::ApplyRuleSetChanges`, style_engine.cc:3150).
    /// Изменённые таблицы — как `CompareActiveStyleSheets` (Chromium 157.0.8103.78 active_style_sheets.cc:75): после
    /// общего начала и общего конца — таблицы, которых нет на другой стороне, а при перестановке
    /// общих — все прежние между ними. Элементы с вычисленным стилем, с которыми (или с чьим
    /// псевдоэлементом) совпало хоть одно правило изменённых таблиц, сбрасываются
    /// (`InvalidateForRuleSetChanges`, :2892 → `ApplyRuleSetInvalidationForElement`, :2276,
    /// `kLocalStyleChange`); их поддеревья пересчитываются по смене стиля. Грани `@font-face` и
    /// слои не в конце набора (`kFontFaceRules`, `kLayerRules` при `kActiveSheetsChanged`) —
    /// сброс всех стилей. Возвращает `false` при сбросе всех.
    pub fn set_sheets<T: StyleTree>(&mut self, tree: &T, sheets: Vec<StyleSheet>) -> bool {
        self.memo = None;
        let (gone, added, appended) = changed_sheets(&self.sheets, &sheets);
        // `kNoActiveSheetsChanged`: сменились таблицы другого документа; правила и реестр — те же.
        if gone.is_empty() && added.is_empty() {
            return true;
        }
        self.resheeted = true;
        let old = std::mem::replace(&mut self.sheets, sheets);
        let rules = RuleSet::new(&self.sheets, self.env.as_ref(), &[&self.rules]);
        let was = std::mem::replace(&mut self.rules, rules);
        self.bars_added |= self.rules.adds_bars(&was);
        self.shared.clear();
        self.selector_caches = SelectorCaches::default();
        if self.update_registry() {
            return false;
        }
        let changed = RuleSet::new(
            gone.iter().map(|&i| &old[i]).chain(added.iter().map(|&i| &self.sheets[i])),
            self.env.as_ref(),
            &[&was, &self.rules],
        );
        if !changed.font_faces.is_empty() || (changed.layered && !appended) {
            self.invalidate(0, Change::All);
            return false;
        }
        let pseudos: Vec<Pseudo> = changed.pseudos().collect();
        let mut hit = Vec::new();
        for i in 0..self.cache.len() as u32 {
            if self.cache[i as usize].is_some()
                && std::iter::once(None)
                    .chain(pseudos.iter().copied().map(Some))
                    .any(|p| any_match(&changed, &mut self.selector_caches, tree, i, p))
            {
                hit.push(i);
            }
        }
        // Флаги от новых правил — и элементам, которым они не подошли: те не пересчитываются.
        self.collect_marks();
        for i in hit {
            self.invalidate(i, Change::Own);
        }
        true
    }

    /// Новая медиа-среда (`MediaValues` из профиля и состояния окна). Если изменился результат
    /// хоть одного медиа-списка, правила его таблицы пересобираются и все стили пересчитываются;
    /// смена предпочитаемой схемы пересчитывает их и сама (`StyleEngine::UpdateColorScheme`).
    pub fn set_media_env(&mut self, env: MediaEnv) {
        self.memo = None;
        if self.env.as_ref() == Some(&env) {
            return;
        }
        let kept = self.rules.keep_for(&env);
        let prefers_dark = env.color_scheme == css::ColorScheme::Dark;
        self.env = Some(env);
        self.set_schemes(Schemes { prefers_dark, ..self.colors.schemes });
        if !kept {
            let rules = RuleSet::new(&self.sheets, self.env.as_ref(), &[&self.rules]);
            self.bars_added |= rules.adds_bars(&self.rules);
            self.rules = rules;
            if !self.update_registry() {
                self.invalidate(0, Change::All);
            }
        }
    }

    /// Физических px в px CSS (Blink `LayoutZoomFactor`; при печати — 1): до целых физических px
    /// усекаются ширины линий и `outline-offset`. При изменении все стили пересчитываются.
    pub fn set_layout_zoom(&mut self, zoom: f32) {
        if zoom == self.zoom {
            return;
        }
        self.memo = None;
        self.zoom = zoom;
        self.initial = initial_style(zoom);
        self.rebuild_base();
        self.invalidate(0, Change::All);
    }

    /// Зум раскладки ([`Self::set_layout_zoom`]).
    pub fn layout_zoom(&self) -> f32 {
        self.zoom
    }

    /// Минимальные размеры шрифта из настроек: все стили пересчитываются.
    pub fn set_font_settings(&mut self, fonts: FontSettings) {
        self.memo = None;
        if fonts != self.fonts {
            self.fonts = fonts;
            self.rebuild_base();
            self.invalidate(0, Change::All);
        }
    }

    /// Стандартное семейство шрифтов платформы из профиля
    /// (`GenericFontFamilySettings::Standard`): начальное `font-family` корня
    /// (`FontBuilder::StandardFontFamily`, font_builder.cc:61). `None` — не задано, начального
    /// семейства нет. При изменении все стили пересчитываются.
    pub fn set_standard_font_family(&mut self, name: Option<&str>) {
        self.memo = None;
        if self.standard_family.as_deref() != name {
            self.standard_family = name.map(str::to_owned);
            self.rebuild_base();
            self.invalidate(0, Change::All);
        }
    }

    /// Системный шрифт слова `font` (`caption`, `icon`, `menu`, `message-box`, `small-caption`,
    /// `status-bar`, `-webkit-mini-control`, `-webkit-small-control`, `-webkit-control`) на
    /// платформе, где он свой (Windows — `NONCLIENTMETRICS`, macOS — `NSFont`): из профиля.
    /// `None` или не задан — поставщик по умолчанию Blink (Linux). Все стили пересчитываются.
    pub fn set_system_font(&mut self, keyword: ValueId, font: Option<SystemFont>) {
        self.memo = None;
        let old = match font.clone() {
            Some(f) => self.system_fonts.insert(keyword, f),
            None => self.system_fonts.remove(&keyword),
        };
        if old != font {
            self.invalidate(0, Change::All);
        }
    }

    /// Поставщик метрик первичного шрифта стиля (`layout` поверх `gfx`): `ex`, `ch`, `cap`, `ic`
    /// и их корневые варианты (`CSSToLengthConversionData::FontSizes`). Стиль передаётся с
    /// вычисленными свойствами шрифта (`font-family`, `font-size`, `font-weight`…). До вызова
    /// `ex`/`ch` — `0.5em`, `cap`/`ic` не переводятся. Все стили пересчитываются.
    pub fn set_font_metrics(
        &mut self,
        f: impl Fn(&ComputedStyle) -> Option<FontUnitMetrics> + Send + Sync + 'static,
    ) {
        self.memo = None;
        self.metrics = Some(Arc::new(f));
        self.invalidate(0, Change::All);
    }

    /// Признаки `runtime_enabled_features.json5` (те же, что при разборе таблиц): контекст
    /// разбора значений после подстановки `var()`. До вызова все признаки выключены. Все стили
    /// пересчитываются.
    pub fn set_features(&mut self, enabled: impl Fn(&str) -> bool + Send + Sync + 'static) {
        self.memo = None;
        self.features = Box::new(enabled);
        if !self.update_registry() {
            self.invalidate(0, Change::All);
        }
    }

    /// Переменная `env()` документа (`StyleEnvironmentVariables::SetVariable`; `None` —
    /// `RemoveVariable`). По умолчанию — значения корня Blink: `safe-area-*` и
    /// `keyboard-inset-*` — `0px`, `preferred-text-scale` — `1`. При изменении все стили
    /// пересчитываются.
    pub fn set_env_variable(&mut self, name: &str, value: Option<&str>) {
        self.memo = None;
        let changed = match value {
            Some(v) => {
                self.env_vars
                    .insert(name.to_owned(), v.to_owned())
                    .as_deref()
                    != Some(v)
            }
            None => self.env_vars.remove(name).is_some(),
        };
        if changed {
            self.invalidate(0, Change::All);
        }
    }

    /// Грани `@font-face` таблиц в порядке появления (`FontFaceCache`); при смене результата
    /// медиа-списков набор пересобирается.
    pub fn font_faces(&self) -> &[crate::FontFaceEntry] {
        &self.rules.font_faces
    }

    /// Новая среда (размер окна, шрифт по умолчанию): все стили пересчитываются.
    pub fn set_media(&mut self, media: Media) {
        if media != self.media {
            self.media = media;
            // Начальные значения регистраций могут быть в единицах окна.
            if !self.update_registry() {
                self.rebuild_base();
                self.invalidate(0, Change::All);
            }
        }
    }

    /// Смена состояния пользователя у элемента `idx` (у каждого, чьё состояние изменилось):
    /// без селекторов, которым элемент может подойти с этим состоянием, — ничего; у субъекта —
    /// сброс элемента (его псевдоэлементов — если состояние есть в селекторах псевдоэлементов); на цепочке предков субъекта — его поддерева; у соседей —
    /// всего (Blink `PseudoStateChanged` по наборам инвалидации); внутри `:has()` —
    /// [`Self::user_state_in_has`]. Возвращает, был ли сброс.
    pub fn state_changed<T: StyleTree>(&mut self, tree: &T, idx: u32, state: UserState) -> bool {
        self.memo = None;
        let reach = self.rules.state_reach(tree, idx, state);
        if reach.all {
            self.invalidate(idx, Change::All);
            return true;
        }
        if !reach.own.iter().chain(&reach.subtree).any(|&r| r) {
            return false;
        }
        // Каждый охват сбрасывает и сам элемент.
        self.reset(idx, |f| &mut f.own_bare);
        let clock = self.clock;
        let f = &mut self.forced[idx as usize];
        for (on, slot) in [
            (reach.subtree[1], &mut f.sub),
            (reach.subtree[0], &mut f.sub_bare),
            (reach.own[1], &mut f.own),
        ] {
            if on {
                *slot = clock;
            }
        }
        true
    }

    /// Охват смены класса `name` у элемента (Blink `ClassChangedForElement`).
    pub fn class_reach(&self, name: &str) -> Reach {
        self.rules.features.class(name)
    }

    /// Для следа: селектор правила, давший классу `name` охват `Reach::All`.
    pub fn class_all_by(&self, name: &str) -> Option<&str> {
        self.rules.features.all_by(Name::Class, name)
    }

    /// Признак в `S` из `:nth-*(of S)`: смена у элемента сбрасывает и детей его родителя, если они
    /// сопоставлялись с `:nth-*(of …)` ([`Self::nth_of_marked`]), — сами (`Subject`) или с поддеревом
    /// (`Element`); `None` — признака в `S` нет.
    pub fn class_nth(&self, name: &str) -> Option<Reach> {
        self.rules.features.nth(Name::Class, name)
    }

    /// То же для `id`.
    pub fn id_nth(&self, name: &str) -> Option<Reach> {
        self.rules.features.nth(Name::Id, name)
    }

    /// То же для имени атрибута.
    pub fn attribute_nth(&self, local: &str) -> Option<Reach> {
        self.rules.features.nth(Name::Attribute, local)
    }

    /// `:has()` внутри `S` из `:nth-*(of S)`: у якорей из [`Self::has_targets`] — и дети их
    /// родителя, как у [`Self::class_nth`] (Blink `InvalidateElementAffectedByHas`, `UsesHasInsideNth`,
    /// style_engine.cc:1597).
    pub fn has_nth(&self) -> Option<Reach> {
        self.rules.features.has.anchor_nth
    }

    /// Для следа: селектор правила, давший атрибуту `local` охват `Reach::All`.
    pub fn attribute_all_by(&self, local: &str) -> Option<&str> {
        self.rules.features.all_by(Name::Attribute, local)
    }

    /// Охват смены `id` элемента со значением `name` или на него (`IdChangedForElement`).
    pub fn id_reach(&self, name: &str) -> Reach {
        self.rules.features.id(name)
    }

    /// Охват смены атрибута с локальным именем `local` (`AttributeChangedForElement`).
    pub fn attribute_reach(&self, local: &str) -> Reach {
        self.rules.features.attribute(local)
    }

    /// Охват смены псевдокласса состояния DOM `s` у элемента (`PseudoStateChanged`).
    /// Внутри `:has()` — все стили: для смен, чьи места не известны.
    pub fn state_reach(&self, s: DomState) -> Reach {
        if self.rules.features.state_in_has(s) { Reach::All } else { self.rules.features.state(s) }
    }

    /// Охват смены состояния без учёта `:has()` — вместе с [`Self::state_in_has`].
    pub fn own_state_reach(&self, s: DomState) -> Reach {
        self.rules.features.state(s)
    }

    /// Встречается ли в аргументах `:has()` класс `name` (Blink `NeedsHasInvalidationForClass`
    /// и соседние): при его смене сбрасываются якоря, [`Self::has_targets`].
    pub fn class_in_has(&self, name: &str) -> bool {
        self.rules.features.in_has(Name::Class, name)
    }

    /// То же для значения `id`.
    pub fn id_in_has(&self, name: &str) -> bool {
        self.rules.features.in_has(Name::Id, name)
    }

    /// То же для атрибута с локальным именем `local`.
    pub fn attribute_in_has(&self, local: &str) -> bool {
        self.rules.features.in_has(Name::Attribute, local)
    }

    /// То же для псевдокласса состояния DOM.
    pub fn state_in_has(&self, s: DomState) -> bool {
        self.rules.features.state_in_has(s)
    }

    /// Встречается ли состояние пользователя `state` в аргументах `:has()` у составного, которому
    /// может подойти элемент `idx` (Blink `NeedsHasInvalidationForPseudoClass`): при его смене
    /// сбрасываются якоря, [`Self::has_targets`].
    pub fn user_state_in_has<T: StyleTree>(&self, tree: &T, idx: u32, state: UserState) -> bool {
        self.rules.state_in_has(tree, idx, state)
    }

    /// Сопоставлялся ли кто-то из детей `kids` одного родителя с `:nth-*(of …)` (Blink
    /// `ChildrenAffectedByForwardPositionalRules`/`…Backward…` родителя в
    /// `PossiblyScheduleNthPseudoInvalidations`, style_engine.cc:1571): тогда смена признака из `S`
    /// у одного из них сбрасывает всех ([`Self::class_nth`]).
    pub fn nth_of_marked<T: StyleTree>(&self, tree: &T, kids: &[u32]) -> bool {
        kids.iter().any(|&c| self.flags_of(tree, c).contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF))
    }

    /// Флаги сопоставления элемента — от `selectors::Element::apply_selector_flags` дерева; стили
    /// забирают их сразу после сопоставления.
    pub fn mark(el: OpaqueElement, flags: ElementSelectorFlags) {
        let flags = flags & (POSITION | ANCHOR);
        if !flags.is_empty() {
            MARKS.with(|m| {
                let mut m = m.borrow_mut();
                if !m.last().is_some_and(|(e, f)| *e == el && f.bits() == flags.bits()) {
                    m.push((el, flags));
                }
            });
        }
    }

    fn collect_marks(&mut self) {
        MARKS.with(|m| {
            for (el, f) in m.borrow_mut().drain(..) {
                self.anchored |= f.intersects(ANCHOR);
                *self.flags.entry(el).or_insert_with(ElementSelectorFlags::empty) |= f;
            }
        });
    }

    fn flags_of<T: StyleTree>(&self, tree: &T, idx: u32) -> ElementSelectorFlags {
        self.flags.get(&tree.element(idx).opaque()).copied().unwrap_or_else(ElementSelectorFlags::empty)
    }

    /// Сбросы детей `kids` одного родителя после вставки и удаления среди них (Blink
    /// `ContainerNode::CheckForSiblingStyleChanges`) — по флагам самих детей. `gaps` — места
    /// правок по возрастанию: номер в `kids` первого ребёнка после места; `ends` — первый и
    /// последний из прежних детей (крайними были или стали только они). За ребёнком, чьё положение
    /// сменилось, сбрасываются и соседи, которых достают селекторы вида `:first-child + li`: на них
    /// самих — только флаг комбинатора.
    pub fn child_targets<T: StyleTree>(&self, tree: &T, kids: &[u32], gaps: &[usize], ends: &[u32]) -> Vec<(u32, Reach)> {
        let (Some(&first), Some(&last)) = (gaps.first(), gaps.last()) else { return Vec::new() };
        if !self.rules.features.structure() || self.flags.is_empty() {
            return Vec::new();
        }
        // `S` в `:nth-*(of S)` читает соседей: правка меняет счёт по обе стороны от себя, а флаг
        // направления стоит не на всех — список `S` проверяется до первого совпадения.
        if self.rules.features.of_siblings()
            && kids.iter().any(|&c| self.flags_of(tree, c).contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF))
        {
            return kids.iter().map(|&c| (c, Reach::Element)).collect();
        }
        let adjacent = self.rules.features.adjacent();
        let nth = ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH | ElementSelectorFlags::HAS_SLOW_SELECTOR_NTH_OF;
        let moved = self.rules.features.moved();
        let mut until = 0;
        let mut out = Vec::new();
        for (k, &c) in kids.iter().enumerate() {
            let f = self.flags_of(tree, c);
            let later = k >= first && f.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS);
            // Первым ребёнок стал или перестал быть от правки перед ним, последним — после него.
            let edge = f.contains(ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR)
                && ((ends.first() == Some(&c) && first <= k) || (ends.last() == Some(&c) && last > k));
            let shifted = edge
                || (later && f.intersects(nth))
                || (k < last && f.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR));
            if shifted && moved > 0 {
                until = until.max(k.saturating_add(moved).saturating_add(1));
            }
            // Без `:nth-*` флаг — от `+` и `~`: без `~` достаёт не дальше самой длинной цепочки `+`.
            let near = || {
                adjacent.is_none_or(|n| gaps[..gaps.partition_point(|&g| g <= k)].last().is_some_and(|g| k - g < n))
            };
            if shifted || k < until || (later && near()) {
                out.push((c, Reach::Element));
            }
        }
        out
    }

    /// Сбросы якорей `:has()` (Blink `InvalidateAncestorsOrSiblingsAffectedByHas`) после смены
    /// признака из аргумента у элементов `changed` и смены детей у `parents`: помеченные предки
    /// места правки, а при аргументе с `+` или `~` — и помеченные соседи перед ним и перед его
    /// предками (среди детей `parents` — все: `:nth-last-*` аргумента читает и соседей после).
    /// `len` — число элементов дерева.
    pub fn has_targets<T: StyleTree>(&mut self, tree: &T, len: u32, changed: &[u32], parents: &[u32]) -> Vec<(u32, Reach)> {
        let has = self.rules.features.has;
        if has.reach == Reach::None || (changed.is_empty() && parents.is_empty()) {
            return Vec::new();
        }
        self.selector_caches = SelectorCaches::default();
        if !self.anchored {
            return Vec::new();
        }
        // Предок места — его ребёнок на самой дальней ветви к местам правок.
        let mut above: HashMap<u32, u32> = HashMap::new();
        let mut slotted = false;
        let starts = changed.iter().copied().chain(parents.iter().copied());
        for start in starts {
            let mut c = start;
            slotted |= tree.assigned_slot(c).is_some();
            while let Some(p) = tree.parent(c) {
                if let Some(v) = above.get_mut(&p) {
                    *v = (*v).max(c);
                    break;
                }
                above.insert(p, c);
                c = p;
                slotted |= tree.assigned_slot(c).is_some();
            }
        }
        above.extend(parents.iter().map(|&p| (p, u32::MAX)));
        // `:nth-*(of S)` в аргументе: смена у элемента сдвигает счёт его соседей по обе стороны —
        // якорем может быть любой ребёнок его родителя перед ними.
        if has.nth && has.siblings {
            above.extend(changed.iter().filter_map(|&c| tree.parent(c)).map(|p| (p, u32::MAX)));
        }
        // Соседи назначенного — в разных слотах плоского дерева.
        if has.siblings && slotted {
            return vec![(0, Reach::All)];
        }
        let mut found: Vec<u32> = above.keys().copied().collect();
        if has.siblings {
            found.extend((0..len).filter(|&i| tree.parent(i).and_then(|p| above.get(&p)).is_some_and(|&c| i < c)));
        }
        found.sort_unstable();
        found.dedup();
        let reach = |i: u32| {
            let f = self.flags_of(tree, i) & ANCHOR;
            if f.is_empty() {
                return None;
            }
            let inner = f.contains(ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT) || has.outer;
            Some((i, if has.reach == Reach::All || inner { has.reach } else { Reach::Subject }))
        };
        found.into_iter().filter_map(reach).collect()
    }

    /// Перенумерация плотных индексов после вставки и удаления элементов: `from[j]` — прежний
    /// индекс элемента с новым индексом `j` (`None` — новый элемент). Стили оставшихся элементов
    /// сохраняются (запись годна, пока стиль родителя тот же), удалённых — уходят; кэши
    /// сопоставления сбрасываются. Сброс по смене соседей — [`Self::invalidate`] после.
    pub fn remap(&mut self, from: &[Option<u32>]) {
        self.memo = None;
        // Удаление стили не обновляет ([`Self::updated`]).
        self.read += u64::from(self.clock < self.read && !from.contains(&None));
        // Записи старше перестановки отличимы от вычисленных после неё (`Entry::since`).
        self.clock += 1;
        self.selector_caches = SelectorCaches::default();
        let mut old = std::mem::take(&mut self.cache);
        self.cache = from
            .iter()
            .map(|f| f.and_then(|i| old.get_mut(i as usize).and_then(Option::take)))
            .collect();
        self.forced = from
            .iter()
            .map(|f| f.and_then(|i| self.forced.get(i as usize).copied()).unwrap_or_default())
            .collect();
        let mut to: HashMap<u32, u32> = HashMap::with_capacity(from.len());
        for (j, f) in from.iter().enumerate() {
            if let Some(i) = f {
                to.insert(*i, j as u32);
            }
        }
        for list in [&mut self.dirty, &mut self.changed, &mut self.inserted, &mut self.texts] {
            *list = list.iter().filter_map(|i| to.get(i).copied()).collect();
        }
        self.inserted.extend((0u32..).zip(from).filter(|(_, f)| f.is_none()).map(|(j, _)| j));
        self.reattached = self.reattached.iter().filter_map(|i| to.get(i).copied()).collect();
        self.pseudo_cache = std::mem::take(&mut self.pseudo_cache)
            .into_iter()
            .filter_map(|((i, p), v)| Some(((*to.get(&i)?, p), v)))
            .collect();
        self.boxless = std::mem::take(&mut self.boxless)
            .into_iter()
            .filter_map(|((i, p), v)| Some(((*to.get(&i)?, p), v)))
            .collect();
    }

    /// Сброс после изменения. Кэши сопоставления держат позиции среди соседей и результаты
    /// `:has()` — их сбрасывает любое изменение.
    pub fn invalidate(&mut self, idx: u32, change: Change) {
        self.memo = None;
        // Записи псевдоэлементов сверяются со сбросами хозяина.
        match change {
            Change::Own => self.reset(idx, |f| &mut f.own),
            Change::Element => self.reset(idx, |f| &mut f.sub),
            Change::All => {
                self.shared.clear();
                self.selector_caches = SelectorCaches::default();
                self.clock += 1;
                self.forced_all = self.clock;
                self.dirty_all = true;
                // Каждый стиль вычислится заново и поставит флаги снова.
                self.flags.clear();
                self.anchored = false;
            }
        }
    }

    /// В элемент `parent` вставлен текст: своих стилей у него нет, но для Blink он грязный
    /// ([`Self::flushes`]).
    pub fn text_inserted(&mut self, parent: u32) {
        self.texts.push(parent);
    }

    /// Новый момент сброса в поле `slot` моментов сбросов элемента `idx`.
    fn reset(&mut self, idx: u32, slot: fn(&mut Forced) -> &mut u64) {
        self.selector_caches = SelectorCaches::default();
        self.clock += 1;
        if self.forced.len() <= idx as usize {
            self.forced.resize(idx as usize + 1, Forced::default());
        }
        *slot(&mut self.forced[idx as usize]) = self.clock;
        self.dirty.push(idx);
    }

    /// Переводилась ли хоть раз единица `cq*`, у которой среди предков есть контейнер подходящего
    /// типа (Blink `ContainerQueryEvaluator::SetReferencedByUnit`): стилям нужны размеры
    /// контейнеров и без правил `@container`.
    pub fn container_units(&self) -> bool {
        self.container_units.get()
    }

    /// У контейнеров запросов `changed` размер (`StyleTree::container_size`) сменился, появился или
    /// исчез: пересчитываются только стили их потомков и псевдоэлементов, при каскаде которых
    /// проверялись условия `@container` или переводились единицы `cq*` (Blink `SizeContainerChanged` →
    /// `StyleRecalcChange::RecalcContainerQueryDependent`). Вложенный контейнер тоже зависит от
    /// внешнего: запрос ищет ближайшего предка подходящего типа и имени.
    pub fn containers_resized(&mut self, changed: &[u32]) {
        self.memo = None;
        self.clock += 1;
        for &idx in changed {
            if self.forced.len() <= idx as usize {
                self.forced.resize(idx as usize + 1, Forced::default());
            }
            // Как `Entry::since`: записи, вычисленные после смены, получают тот же момент.
            self.forced[idx as usize].size = self.clock + 1;
            self.dirty.push(idx);
        }
    }

    /// Поколение стилей: растёт, когда вычисленный стиль элемента или псевдоэлемента отличается
    /// от прежнего или прежнего не было. Равное поколение — стили, прочитанные после него, те же.
    /// С различием [`Styles::refresh`] не совпадает: стиль, вычисленный впервые, и стиль внутри
    /// `display: none` поколение меняют, а раскладки не требуют.
    pub fn generation(&self) -> u64 {
        self.changes
    }

    /// Пересчитывает после сбросов стили, вычисленные раньше (элементов и псевдоэлементов), —
    /// только у сброшенных элементов и их поддеревьев, — и возвращает наибольшее различие
    /// пересчитанных с прежними после [`Self::baseline`] или прошлого `refresh` (Blink
    /// `StyleDifference`: `None` и `Paint` — раскладка, прочитавшая прежние, годна по геометрии).
    pub fn refresh<T: StyleTree>(&mut self, tree: &T) -> StyleDifference {
        self.update(tree);
        std::mem::take(&mut self.diff)
    }

    /// Пересчёт [`Self::refresh`]; различие остаётся ему.
    pub fn update<T: StyleTree>(&mut self, tree: &T) {
        self.memo = None;
        self.inserted.clear();
        self.texts.clear();
        self.resheeted = false;
        if !self.dirty_all && self.dirty.is_empty() && !self.bars_added {
            return;
        }
        let hit = self.touched(tree);
        // Флаги удалённых элементов.
        if self.flags.len() > 2 * self.cache.len() + 256 {
            let live: HashSet<OpaqueElement> =
                (0..self.cache.len() as u32).map(|i| tree.element(i).opaque()).collect();
            self.flags.retain(|el, _| live.contains(el));
        }
        for i in 0..self.cache.len() {
            if self.cache[i].is_some() && hit(i as u32) {
                self.walk(tree, i as u32);
            }
        }
        let mut keys: Vec<(u32, Pseudo, Matched)> =
            self.pseudo_cache.iter().map(|(&(i, p), (_, matched, _))| (i, p, *matched)).filter(|k| hit(k.0)).collect();
        keys.sort_unstable_by_key(|k| k.0);
        for (idx, pseudo, matched) in keys {
            let host = self.walk(tree, idx);
            if !host.in_none {
                // Стиль без правил запрашивали таким (`::marker`, `getComputedStyle`) — он и нужен.
                // Стиль без бокса раскладка не читала: понадобится — вычислится при запросе.
                let any = matched == Matched::No || pseudo.is_highlight();
                self.pseudo_style(tree, idx, pseudo, host, if any { Matched::No } else { Matched::Box });
            }
        }
        // Без бокса раньше: виден только появившийся бокс (`matched_pseudo`).
        let mut keys: Vec<(u32, Pseudo)> = self.boxless.keys().copied().filter(|k| hit(k.0)).collect();
        keys.sort_unstable_by_key(|k| k.0);
        for (idx, pseudo) in keys {
            let host = self.walk(tree, idx);
            if !host.in_none && !self.unmatched(idx, pseudo, &host) {
                self.matched_pseudo(tree, idx, pseudo, host);
            }
        }
        if std::mem::take(&mut self.bars_added) {
            self.new_bars(tree);
        }
    }

    /// Раскладка читала отсутствие правил полос нового вида ([`Self::scrollbar_part`]) и следа не
    /// оставила: прочесть их заново должны все, кого она о них спрашивала, — контейнеры прокрутки, корень
    /// и `body` (полосы окна).
    fn new_bars<T: StyleTree>(&mut self, tree: &T) {
        const FREE: [ValueId; 2] = [ValueId::Visible, ValueId::Clip];
        for i in 0..self.cache.len() as u32 {
            let Some(e) = &self.cache[i as usize] else { continue };
            let free = [PropertyId::OverflowX, PropertyId::OverflowY].iter().all(|&p| is_overflow(&e.style, p, &FREE));
            let window = || tree.parent(i).is_none_or(|p| tree.parent(p).is_none());
            if !e.in_none && (!free || window()) {
                self.note(i, StyleDifference::Layout);
            }
        }
    }

    /// Раскладка прочитала текущие стили: различие и сбросы отсчитываются от них.
    pub fn baseline(&mut self) {
        self.memo = None;
        self.diff = StyleDifference::None;
        self.changed.clear();
        self.reattached.clear();
        self.dirty.clear();
        self.dirty_all = false;
        self.bars_added = false;
        self.inserted.clear();
        self.texts.clear();
        self.resheeted = false;
    }

    /// Полосы прокрутки прочли нынешние стили: раскладка закончена или полосы пересчитаны без неё.
    pub fn laid_out(&mut self) {
        self.read = self.clock + 1;
    }

    /// Ставил ли Blink элементу стиль после [`Self::laid_out`] (`LayoutObject::SetStyle`).
    pub fn restyled(&self, idx: u32) -> bool {
        self.cache.get(idx as usize).and_then(Option::as_ref).is_some_and(|e| e.told > self.read)
    }

    /// Были ли после [`Self::laid_out`] сбросы стилей.
    pub fn updated(&self) -> bool {
        self.clock >= self.read
    }

    /// Обновит ли Blink стили документа ради чтения стиля элемента `idx` (document.cc:2937
    /// `NeedsLayoutTreeUpdateForNodeIncludingDisplayLocked`): да — после смены таблиц и сброса всех
    /// стилей; иначе — если сам элемент или его предок — корень пересчёта или его сосед
    /// (`StyleEngine::AnalyzeAncestors`). Корень — единственный сброшенный или общий предок нескольких
    /// (`StyleTraversalRoot::Update`). `pseudo` — читается псевдоэлемент: судят по нему самому, если
    /// он есть (`CSSComputedStyleDeclaration::StyledElement`). `parent` — родитель в плоском дереве.
    /// Ответ «да» смену таблиц забирает: обновить — дело вызывающего.
    pub fn flushes(&mut self, idx: u32, pseudo: Option<Pseudo>, parent: impl Fn(u32) -> Option<u32>) -> bool {
        if std::mem::take(&mut self.resheeted) || self.dirty_all {
            return true;
        }
        let boxed = |p: u32| self.cache.get(p as usize).and_then(Option::as_ref).is_some_and(|e| !e.in_none);
        // Вставленное в родителя без стиля Blink не помечает (`ContainerNode::ChildrenChanged`).
        let inserted = self.inserted.iter().map(|&d| (Some(d), parent(d)));
        let inserted = inserted.chain(self.texts.iter().map(|&p| (None, Some(p))));
        let inserted = inserted.filter(|&(_, up)| up.is_none_or(boxed));
        let mut reset = HashSet::new();
        // Blink `ChildNeedsStyleRecalc`.
        let mut above = HashSet::new();
        // Корень (`None` — текст) и его родитель.
        let mut root: Option<(Option<u32>, Option<u32>)> = None;
        let mut common = false;
        for (d, up) in inserted.chain(self.dirty.iter().map(|&d| (Some(d), parent(d)))) {
            if d.is_some_and(|d| !reset.insert(d)) {
                continue;
            }
            let mut at = up;
            while let Some(a) = at.filter(|&a| above.insert(a)) {
                if reset.contains(&a) {
                    break;
                }
                at = parent(a);
            }
            if up.is_some_and(|p| reset.contains(&p)) {
                continue;
            }
            match (root, at) {
                (Some((r, _)), Some(a)) if r == Some(a) || reset.contains(&a) => common = true,
                // Корень — документ.
                (Some(_), Some(_)) if common => return true,
                (Some(_), Some(a)) => (root, common) = (Some((Some(a), parent(a))), true),
                (was, _) => (root, common) = (Some((d, up)), was.is_some()),
            }
        }
        let Some((_, scope)) = root else { return false };
        // Сам корень, его соседи и их потомки — всё, что внутри его родителя; псевдоэлемент — внутри
        // хозяина.
        let own = pseudo.is_some_and(|p| p != Pseudo::FirstLine && boxed(idx) && self.pseudo_box_read(idx, p).is_some());
        let first = if own { Some(idx) } else { parent(idx) };
        scope.is_none_or(|p| std::iter::successors(first, |&i| parent(i)).any(|i| i == p))
    }

    /// Элементы, чей стиль или стиль псевдоэлемента после [`Self::baseline`] сменился, — плотные
    /// индексы, порядок любой, с повторами. Вычисленный впервые сюда не входит: раскладка его не
    /// читала. Стиль внутри `display: none` — тоже нет: боксов там нет. Смена, видная только отрисовке, здесь: раскладка держит прочитанные стили, и
    /// [`Self::refresh`] список не забирает.
    pub fn changed(&self) -> &[u32] {
        &self.changed
    }

    /// Элементы, у которых после [`Self::baseline`] сменился стиль, задающий вид самого бокса
    /// (Blink `ComputedStyle::NeedsReattachLayoutTree`, computed_style.cc:312: `display`,
    /// `content`): `LayoutObject` поддерева создаётся заново и теряет своё состояние — полосы
    /// прокрутки.
    pub fn reattached(&self) -> &HashSet<u32> {
        &self.reattached
    }

    /// Стиль элемента уже спрашивали (он мог с тех пор и устареть): раскладка спрашивает каждый
    /// элемент, до которого доходит, — непрошеный лежит внутри `display: none` или содержимого,
    /// которого она не читает.
    pub fn asked(&self, idx: u32) -> bool {
        self.cache.get(idx as usize).is_some_and(Option::is_some)
    }

    /// Готовый стиль элемента: ничего не вычисляет и не запоминает (зритель страницы, `--show`).
    /// `None` — стиль не спрашивали или после [`Self::refresh`] были сбросы.
    pub fn cached(&self, idx: u32) -> Option<&Arc<ComputedStyle>> {
        self.settled().then(|| self.cache.get(idx as usize)?.as_ref().map(|e| &e.style)).flatten()
    }

    /// Готовый стиль псевдоэлемента — как [`Self::cached`].
    pub fn cached_pseudo(&self, idx: u32, pseudo: Pseudo) -> Option<&Arc<ComputedStyle>> {
        self.settled().then(|| self.pseudo_cache.get(&(idx, pseudo)).map(|(e, ..)| &e.style)).flatten()
    }

    /// Готовый стиль псевдоэлемента с боксом — [`Self::pseudo_box`] без вычислений.
    pub fn cached_pseudo_box(&self, idx: u32, pseudo: Pseudo) -> Option<&Arc<ComputedStyle>> {
        self.settled().then(|| self.pseudo_box_read(idx, pseudo)).flatten()
    }

    /// [`Self::cached_pseudo_box`] до последнего пересчёта: сбросы после него не учтены.
    fn pseudo_box_read(&self, idx: u32, pseudo: Pseudo) -> Option<&Arc<ComputedStyle>> {
        let (Entry { style, .. }, matched, _) = self.pseudo_cache.get(&(idx, pseudo))?;
        let host = &self.cache.get(idx as usize)?.as_ref()?.style;
        let ruled = *matched == Matched::Box || !matches!(pseudo, Pseudo::Before | Pseudo::After);
        (ruled && pseudo::generates_box(style, host, pseudo, *matched != Matched::No)).then_some(style)
    }

    /// Сбросов после последнего пересчёта нет.
    fn settled(&self) -> bool {
        !self.dirty_all && self.dirty.is_empty()
    }

    /// Признак «элемент или его предок сброшен после прошлого пересчёта» по плотному индексу
    /// (Blink `ChildNeedsStyleRecalc` на цепочке); забирает накопленные сбросы.
    fn touched<T: StyleTree>(&mut self, tree: &T) -> impl Fn(u32) -> bool + use<T> {
        let all = std::mem::take(&mut self.dirty_all);
        let dirty = std::mem::take(&mut self.dirty);
        // 0 — не выяснено, 1 — нет, 2 — да.
        let mut mark: Vec<u8> = Vec::new();
        let at = |mark: &mut Vec<u8>, i: u32| {
            if mark.len() <= i as usize {
                mark.resize(i as usize + 1, 0);
            }
            i as usize
        };
        if !all {
            for d in dirty {
                let k = at(&mut mark, d);
                mark[k] = 2;
            }
            let mut path: Vec<u32> = Vec::new();
            for i in 0..self.cache.len() as u32 {
                let mut up = Some(i);
                let found = loop {
                    let Some(u) = up else { break 1 };
                    let k = at(&mut mark, u);
                    if mark[k] != 0 {
                        break mark[k];
                    }
                    path.push(u);
                    up = tree.parent(u);
                };
                for u in path.drain(..) {
                    mark[u as usize] = found;
                }
            }
        }
        move |i| all || mark.get(i as usize) == Some(&2)
    }

    /// У псевдоэлемента `pseudo` элемента `idx` нет `HasPseudoElementStyle`, и с тех пор не было ни
    /// сброса хозяина, ни (у зависимого от `@container`) смены контейнеров.
    fn unmatched(&self, idx: u32, pseudo: Pseudo, host: &Walk) -> bool {
        let no = self.boxless.get(&(idx, pseudo));
        no.is_some_and(|&(at, queried)| at > host.force && (!queried || at >= host.query))
    }

    /// Стиль псевдоэлемента (не подсветки) с `HasPseudoElementStyle` ([`Matched::Box`]). Иначе стиль
    /// не вычисляется, а запоминается момент проверки.
    fn matched_pseudo<T: StyleTree>(
        &mut self,
        tree: &T,
        idx: u32,
        pseudo: Pseudo,
        host: Walk,
    ) -> Option<Arc<ComputedStyle>> {
        let key = (idx, pseudo);
        let (style, matched) = self.pseudo_style(tree, idx, pseudo, host, Matched::Box);
        if matched == Matched::Box {
            self.boxless.remove(&key);
            return Some(style);
        }
        // Годная запись `resolve_pseudo`; запись с правилами остаётся следующему запросу.
        if matched == Matched::No
            && let Some((e, ..)) = self.pseudo_cache.remove(&key)
        {
            self.boxless.insert(key, (self.clock + 1, e.queried));
        }
        None
    }

    /// Учитывает различие `d` стиля элемента `idx` (или его псевдоэлемента) с прежним.
    fn note(&mut self, idx: u32, d: StyleDifference) {
        self.diff = self.diff.max(d);
        if d != StyleDifference::None {
            // Без раскладки (анимация цвета) список не растёт больше числа элементов.
            if self.changed.len() > 2 * self.cache.len() + 256 {
                self.changed.sort_unstable();
                self.changed.dedup();
            }
            self.changed.push(idx);
        }
    }

    /// Новый стиль на месте `old`: равный — прежний `Arc` (записи потомков годны), иначе
    /// растёт поколение. Входы `@container` — стили всех предков — сверяются отдельно
    /// ([`Entry::queried`]). `idx` — элемент или хозяин псевдоэлемента.
    fn settle(&mut self, idx: u32, old: Prior<'_>, new: ComputedStyle) -> Arc<ComputedStyle> {
        self.collect_marks();
        RECALCS.with(|n| n.set(n.get() + 1));
        let mut new = new;
        let boxless = matches!(old, Prior::Boxless(_));
        let (old, d) = match old {
            Prior::Style(o) | Prior::Boxless(o) => (Some(o), crate::diff::difference_sharing_vars(o, &mut new)),
            Prior::Rules => (None, StyleDifference::Layout),
            Prior::Unread => (None, StyleDifference::None),
        };
        // Внутри `display: none` боксов нет ни у нового стиля, ни у прежнего: иначе предок сменил
        // `display`, и это его различие, либо элемент перенесли в скрытое — раскладку тогда требует
        // вызывающий (вставка, слоты). Аналог в Blink — отказ от прежнего стиля с
        // `IsEnsuredInDisplayNone` (element.cc:5911). Показ поддерева меняет признак — это различие.
        let unseen = boxless || d != StyleDifference::None && new.ensured_in_display_none();
        let seen = if unseen { StyleDifference::None } else { d };
        self.note(idx, seen);
        // Смена одного базового стиля не видна странице, но новый нужен переходам.
        let same_base = |o: &ComputedStyle| match (&o.base, &new.base) {
            (Some(a), Some(b)) => difference(a, b) == StyleDifference::None,
            (a, b) => a.is_none() && b.is_none(),
        };
        if let Some(o) = old
            && d == StyleDifference::None
            && same_base(o)
        {
            return o.clone();
        }
        self.changes += 1;
        Arc::new(new)
    }

    /// Вычисленный стиль элемента. Предки вычисляются по цепочке; запись кэша годна, пока стиль
    /// родителя тот же (`Arc::ptr_eq`), поэтому сброс элемента пересчитывает потомков лениво.
    pub fn resolve<T: StyleTree>(&mut self, tree: &T, idx: u32) -> Arc<ComputedStyle> {
        self.walk(tree, idx).style
    }

    /// Вычисленный стиль псевдоэлемента элемента `idx` (`getComputedStyle(el, '::before')`): каскад
    /// правил псевдоэлемента, наследование от элемента. Есть всегда, в том числе без правил.
    pub fn resolve_pseudo<T: StyleTree>(
        &mut self,
        tree: &T,
        idx: u32,
        pseudo: Pseudo,
    ) -> Arc<ComputedStyle> {
        let host = self.walk(tree, idx);
        self.pseudo_style(tree, idx, pseudo, host, Matched::No).0
    }

    /// Стиль псевдоэлемента, если его правила подошли хозяину; `None` — хозяин `display: none`
    /// (`in_none`), правил вида нет или ни одно не подошло (`HadNoMatchedProperties`,
    /// style_resolver.cc:1452; `HasPseudoElementStyle`, computed_style.h:2546). Подошедшие
    /// правила считаются и из UA-таблицы. `::before`/`::after` нужно правило, где `content`
    /// объявлен ([`Pseudo::needs_content`]); бокс здесь не проверяется (`content: none` — `Some`).
    pub fn pseudo_matched<T: StyleTree>(
        &mut self,
        tree: &T,
        idx: u32,
        pseudo: Pseudo,
    ) -> Option<Arc<ComputedStyle>> {
        if !self.rules.has_pseudo(pseudo) {
            return None;
        }
        let host = self.walk(tree, idx);
        if host.in_none {
            return None;
        }
        if pseudo.is_highlight() {
            let (style, matched) = self.pseudo_style(tree, idx, pseudo, host, Matched::No);
            return (matched != Matched::No).then_some(style);
        }
        if self.unmatched(idx, pseudo, &host) {
            return None;
        }
        self.matched_pseudo(tree, idx, pseudo, host)
    }

    /// Есть ли правила своих полос прокрутки (`::-webkit-scrollbar*`, `::-webkit-resizer`).
    pub fn has_scrollbar_rules(&self) -> bool {
        self.rules.pseudos().any(Pseudo::is_scrollbar)
    }

    /// Стиль части своей полосы элемента `idx` в состоянии `bar`; `None` — правил части нет или
    /// своей полосы нет: нет правила без псевдоклассов (`HasPseudoElementStyle(kPseudoIdScrollbar)`)
    /// или заданы `scrollbar-width`/`scrollbar-color` (`ComputedStyle::HasCustomScrollbarStyle`).
    /// Уголку и ручке своя полоса не нужна, но уголок стандартные свойства тоже отменяют
    /// (`UpdateScrollCornerStyle`, `UpdateResizerStyle`, paint_layer_scrollable_area.cc).
    pub fn scrollbar_part<T: StyleTree>(
        &mut self,
        tree: &T,
        idx: u32,
        bar: ScrollbarState,
    ) -> Option<Arc<ComputedStyle>> {
        const BAR: Pseudo = Pseudo::Scrollbar(ScrollbarPseudo::Bar);
        if matches!(bar.part, ScrollbarPart::Corner | ScrollbarPart::Resizer) {
            let style = self.pseudo_matched(tree, idx, Pseudo::ScrollbarPart(bar))?;
            let off = bar.part == ScrollbarPart::Corner && self.resolve(tree, idx).uses_standard_scrollbar_style();
            return (!off).then_some(style);
        }
        self.pseudo_matched(tree, idx, BAR)?;
        if self.resolve(tree, idx).uses_standard_scrollbar_style() {
            return None;
        }
        self.pseudo_matched(tree, idx, Pseudo::ScrollbarPart(bar))
    }

    /// Стиль псевдоэлемента для раскладки; `None` — бокса нет
    /// (`PseudoElementLayoutObjectIsNeeded`): хозяин или псевдоэлемент `display: none`, нет
    /// `content` у `::before`/`::after`, хозяин `::marker` — не `list-item` или без маркера, нет
    /// правил `::first-letter`/`::first-line`. Замещаемость хозяина и то, что он блочный
    /// контейнер (`::first-*`), проверяет вызывающий.
    pub fn pseudo_box<T: StyleTree>(
        &mut self,
        tree: &T,
        idx: u32,
        pseudo: Pseudo,
    ) -> Option<Arc<ComputedStyle>> {
        if !self.rules.has_pseudo(pseudo) && pseudo != Pseudo::Marker {
            return None;
        }
        let host = self.walk(tree, idx);
        if host.in_none {
            return None;
        }
        let host_style = host.style.clone();
        // Бокс `::before`/`::after` — только с правилом, где есть `content`; `::first-*` — с правилами.
        let (style, matched) = match pseudo {
            Pseudo::Before | Pseudo::After | Pseudo::FirstLetter | Pseudo::FirstLine => {
                if self.unmatched(idx, pseudo, &host) {
                    return None;
                }
                (self.matched_pseudo(tree, idx, pseudo, host)?, Matched::Box)
            }
            _ => self.pseudo_style(tree, idx, pseudo, host, Matched::No),
        };
        pseudo::generates_box(&style, &host_style, pseudo, matched != Matched::No).then_some(style)
    }

    /// Стиль псевдоэлемента и подошедшие ему правила; `least` — см. [`Self::pseudo_cascade`].
    fn pseudo_style<T: StyleTree>(
        &mut self,
        tree: &T,
        idx: u32,
        pseudo: Pseudo,
        host: Walk,
        least: Matched,
    ) -> (Arc<ComputedStyle>, Matched) {
        if !pseudo.is_highlight() {
            let parent = host.style.clone();
            let view = View {
                style: &host.style,
                ancestors: &host.ancestors,
                root_font: host.root_font,
                root: host.root_style.as_ref(),
                force: host.force,
                query: host.query,
            };
            let layout = Some((&host.layout_parent, host.in_none));
            return self.pseudo_cascade(tree, (idx, pseudo), &view, parent, layout, least);
        }
        // Подсветка: родитель — стиль того же вида ближайшего предка с совпавшими правилами,
        // иначе начальный стиль (`parent_override` — `nullptr`, element.cc:10713, затем
        // `InitialStyleForElement`, style_resolver.cc:1946); предки — один проход сверху вниз,
        // каждый разрешается по кэшу (число разрешений линейно по глубине).
        let mut parent = self.base.clone();
        if self.rules.has_pseudo(pseudo) {
            for k in 0..host.ancestors.len().saturating_sub(1) {
                let (a, style) = &host.ancestors[k];
                let view = View {
                    style,
                    ancestors: &host.ancestors[..=k],
                    root_font: host.root_font,
                    root: host.root_style.as_ref(),
                    force: host.moments[k].0,
                    query: host.moments[k].1,
                };
                let (s, matched) =
                    self.pseudo_cascade(tree, (*a, pseudo), &view, parent.clone(), None, Matched::No);
                if matched != Matched::No {
                    parent = s;
                }
            }
        }
        let view = View {
            style: &host.style,
            ancestors: &host.ancestors,
            root_font: host.root_font,
            root: host.root_style.as_ref(),
            force: host.force,
            query: host.query,
        };
        self.pseudo_cascade(tree, (idx, pseudo), &view, parent, None, Matched::No)
    }

    /// Каскад псевдоэлемента `idx` по кэшу; `raw_parent` — родитель наследования (хозяин или
    /// родитель подсветки); `layout` — вход `StyleAdjuster` (`None` у подсветки: её родитель
    /// уже поправлен, `layout_parent_override`). `least`: если подошло меньше, стиль не нужен — не
    /// вычисляется, вместо него возвращается стиль хозяина. Годная запись возвращается любая.
    fn pseudo_cascade<T: StyleTree>(
        &mut self,
        tree: &T,
        (idx, pseudo): (u32, Pseudo),
        host: &View<'_>,
        raw_parent: Arc<ComputedStyle>,
        layout: Option<(&LayoutParent, bool)>,
        least: Matched,
    ) -> (Arc<ComputedStyle>, Matched) {
        let no_parent = LayoutParent::default();
        let (layout_parent, in_none) = layout.unwrap_or((&no_parent, false));
        let ctx = Ctx {
            layout_parent,
            root: host.root,
            in_none,
            force: host.force,
            query: host.query,
        };
        let old = self.pseudo_cache.get(&(idx, pseudo));
        if let Some((e, matched, h)) = old
            && e.fresh(&raw_parent, &ctx)
            && Arc::ptr_eq(h, host.style)
        {
            return (e.style.clone(), *matched);
        }
        let old = old.map(|(e, matched, _)| (e.style.clone(), *matched));
        // Подсветка: все свойства по умолчанию от родителя (`CreateNewClonedStyle`), поля
        // хозяина — `CopyHighlightPropertiesFrom`.
        let parent = if pseudo.is_highlight() {
            Arc::new(copy_highlight_properties(&raw_parent, host.style))
        } else {
            raw_parent.clone()
        };
        let reads = Reads::default();
        let attribute = attribute_source(tree, idx, &reads);
        let subst = vars::Env {
            enabled: &*self.features,
            quirks: tree.quirks_mode() == QuirksMode::Quirks,
            env: &self.env_vars,
            attribute: &attribute,
        };
        // Предки хозяина — цепочка без него самого (последний в `host.ancestors`). Подсветка
        // разрешается по каждому предку: фильтр на каждого дал бы квадрат по глубине, правил
        // подсветки мало — без фильтра.
        // Фильтр — от `walk` хозяина; внесённый туда сам хозяин лишь ослабляет отсев.
        let mut own = None;
        let filter = (!pseudo.is_highlight()).then(|| {
            let f = match &mut self.memo {
                Some(m) if m.chain.last() == Some(&idx) => &mut m.filter,
                _ => own.insert(AncestorFilter::new()),
            };
            let above = &host.ancestors[..host.ancestors.len().saturating_sub(1)];
            for (a, _) in above.get(f.pushed()..).unwrap_or_default() {
                f.push(tree, *a);
            }
            f.bloom()
        });
        let place = layout.map(|(layout_parent, in_none)| {
            Place::new(layout_parent, in_none, (false, false, true), theme::Widget::NONE)
        });
        let fix = |s: &mut ComputedStyle| {
            // `StyleAdjuster` (style_adjuster.cc:1306): `currentcolor` подсветки — цвет хозяина.
            if pseudo.is_highlight() && color_is_current(s) {
                s.put(PropertyId::Color, host.style.get(PropertyId::Color).cloned());
            }
            pseudo::adjust(s, host.style, pseudo, &self.fonts);
            if let Some(place) = &place {
                adjust(s, "", place, &*self.features);
            }
            pseudo::adjust_content(s, Some(pseudo));
        };
        let inputs = Inputs {
            media: &self.media,
            fonts: &self.fonts,
            system_fonts: &self.system_fonts,
            subst: &subst,
            env: self.env.as_ref(),
            ancestors: host.ancestors,
            metrics: self.metrics.as_ref(),
            parent: &parent,
            root: host.root,
            container_units: &self.container_units,
            registry: self.registry.as_ref(),
            document_base: self.document_base.as_deref(),
            colors: &self.colors,
            zoom: self.zoom,
            initial: &self.initial,
            highlight: pseudo.is_highlight(),
            filter,
            fix: &fix,
            modal: Modal::of(tree, idx),
            reads: &reads,
        };
        let found = collect(
            &self.rules,
            &mut self.selector_caches,
            tree,
            (idx, Some(pseudo)),
            host.root_font,
            &inputs,
        );
        let matched = found.matched(pseudo);
        if matched < least {
            let queried = found.queried;
            let key = (idx, pseudo);
            // Флаги от проверенных селекторов нужны инвалидации и без совпадения.
            self.collect_marks();
            self.boxless.insert(key, (self.clock + 1, queried));
            let read = self.pseudo_cache.remove(&key).map(|(_, m, _)| m).filter(|&m| m != Matched::No);
            // Бокс исчез.
            if read == Some(Matched::Box) {
                self.note(idx, StyleDifference::Layout);
            }
            if read.is_some() {
                self.changes += 1;
            }
            return (host.style.clone(), matched);
        }
        // У прочих видов поправки читают хозяина (`pseudo::adjust`).
        let place = place.filter(|_| matches!(pseudo, Pseudo::Before | Pseudo::After));
        let at = (idx, Some(pseudo));
        let (s, queried, ready) =
            shared_or_computed(&mut self.shared, tree, at, place, host.root_font, &inputs, &self.rules, &found);
        // Подошедшие правила — часть результата: другие меняют и поколение. Раскладке видна только
        // смена с участием бокса.
        let had_box = old.as_ref().map(|(_, m)| *m == Matched::Box).or_else(|| self.boxless.contains_key(&(idx, pseudo)).then_some(false));
        let old = match &old {
            Some((o, Matched::Boxless)) if matched == Matched::Boxless => Prior::Boxless(o),
            Some((o, m)) if *m == matched => Prior::Style(o),
            _ if had_box.is_some_and(|b| b != (matched == Matched::Box)) => Prior::Rules,
            _ => Prior::Unread,
        };
        let style = self.settle(idx, old, s);
        if let Some(r) = ready {
            self.shared.put(r, style.clone());
        }
        let entry = Entry {
            style: style.clone(),
            parent: raw_parent,
            layout_parent: layout_parent.clone(),
            root: host.root.cloned(),
            in_none,
            at: self.clock + 1,
            queried,
            since: self.clock + 1,
            told: 0,
        };
        self.pseudo_cache
            .insert((idx, pseudo), (entry, matched, host.style.clone()));
        (style, matched)
    }

    /// Стиль элемента и данные цепочки предков для его детей и псевдоэлементов. Цепочка ведётся
    /// от прошлого вызова (`WalkMemo`, как `SelectorFilter::PushParent`/`PopParent` в Blink):
    /// общее начало цепочек не проходится заново, фильтр предков теряет и получает только
    /// разницу. Любая правка состояния стилей память обнуляет (`self.memo = None`).
    fn walk<T: StyleTree>(&mut self, tree: &T, idx: u32) -> Walk {
        let mut memo = self.memo.take().unwrap_or_default();
        memo.scratch.clear();
        memo.scratch.push(idx);
        while let Some(p) = tree.parent(*memo.scratch.last().unwrap_or(&idx)) {
            memo.scratch.push(p);
        }
        memo.scratch.reverse();
        let keep = memo
            .chain
            .iter()
            .zip(&memo.scratch)
            .take_while(|(a, b)| a == b)
            .count();
        memo.chain.truncate(keep);
        memo.levels.truncate(keep);
        memo.filter.truncate(keep);
        if memo.ancestors.len() > keep {
            Arc::make_mut(&mut memo.ancestors).truncate(keep);
            Arc::make_mut(&mut memo.moments).truncate(keep);
        }
        let mut parent = self.base.clone();
        // `font-size` корня — база `rem`; у самого корня его нет.
        let mut root_font: Option<f64> = None;
        let mut root_style: Option<Arc<ComputedStyle>> = None;
        // Родитель раскладки и признак поддерева `display: none` — входы `StyleAdjuster` для элемента `i`.
        let mut layout_parent = LayoutParent::default();
        let mut in_none = false;
        // Сброс поддерева предка касается и элемента; свой — только его.
        let mut force = self.forced_all;
        // Сбросы поддеревьев предков без псевдоэлементов.
        let mut bare = force;
        // Последняя смена стиля или размера у предков — для зависимых от `@container`.
        let mut query = 0;
        if let (Some(l), Some((_, last))) = (memo.levels.last(), memo.ancestors.last()) {
            parent = last.clone();
            layout_parent = l.layout_parent.clone();
            in_none = l.in_none;
            force = l.force;
            bare = l.bare;
            query = l.query;
            let root = memo.ancestors[0].1.clone();
            root_font = Some(f64::from(root.font_size.specified));
            root_style = Some(root);
        }
        let WalkMemo {
            chain,
            levels,
            ancestors,
            moments,
            filter,
            scratch,
        } = &mut memo;
        // Предки элемента `i` с индексами — контейнеры `@container`; сбросы для псевдоэлементов
        // элемента и каждого предка.
        let (anc, moments) = (Arc::make_mut(ancestors), Arc::make_mut(moments));
        for &i in &scratch[keep..] {
            let f = self.forced.get(i as usize).copied().unwrap_or_default();
            force = force.max(f.sub);
            bare = bare.max(f.sub_bare);
            let pseudo_force = force.max(f.own);
            let own_force = pseudo_force.max(bare).max(f.own_bare);
            if anc.last().is_some_and(|(p, _)| in_shadow_block(tree, i, *p)) {
                layout_parent = LayoutParent { style: Some(parent.clone()), wrapped: true };
            }
            let ctx = Ctx {
                layout_parent: &layout_parent,
                root: root_style.as_ref(),
                in_none,
                force: own_force,
                query,
            };
            let old = self.cache.get(i as usize).and_then(Option::as_ref);
            let (style, since) = match old.filter(|e| e.fresh(&parent, &ctx)) {
                Some(e) => (e.style.clone(), e.since),
                None => {
                    let reads = Reads::default();
                    let attribute = attribute_source(tree, i, &reads);
                    let subst = vars::Env {
                        enabled: &*self.features,
                        quirks: tree.quirks_mode() == QuirksMode::Quirks,
                        env: &self.env_vars,
                        attribute: &attribute,
                    };
                    // Фильтр пополняется предками до пересчитываемого элемента.
                    for (a, _) in &anc[filter.pushed()..] {
                        filter.push(tree, *a);
                    }
                    filter.debug_covers(tree, i);
                    // Предков обходим только у детей ruby.
                    let inlinify = layout_parent.adjusting().is_some_and(ComputedStyle::inlinifies_children)
                        && should_be_inlinified(tree, anc);
                    let mathml = selectors::Element::has_namespace(&tree.element(i), &css::Atom::from(MATHML));
                    let place = Place::new(
                        &layout_parent,
                        in_none,
                        (tree.parent(i).is_none(), mathml, inlinify),
                        theme::widget(tree, i, &*self.features),
                    );
                    let fix = |s: &mut ComputedStyle| {
                        adjust(s, tree.local_name(i), &place, &*self.features);
                        pseudo::adjust_content(s, None);
                    };
                    let inputs = Inputs {
                        media: &self.media,
                        fonts: &self.fonts,
                        system_fonts: &self.system_fonts,
                        subst: &subst,
                        env: self.env.as_ref(),
                        ancestors: anc,
                        metrics: self.metrics.as_ref(),
                        parent: &parent,
                        root: root_style.as_ref(),
                        container_units: &self.container_units,
                        registry: self.registry.as_ref(),
                        document_base: self.document_base.as_deref(),
                        colors: &self.colors,
                        zoom: self.zoom,
                        initial: &self.initial,
                        highlight: false,
                        filter: Some(filter.bloom()),
                        fix: &fix,
                        modal: Modal::of(tree, i),
                        reads: &reads,
                    };
                    let found =
                        collect(&self.rules, &mut self.selector_caches, tree, (i, None), root_font, &inputs);
                    let (s, queried, ready) = shared_or_computed(
                        &mut self.shared,
                        tree,
                        (i, None),
                        Some(place),
                        root_font,
                        &inputs,
                        &self.rules,
                        &found,
                    );
                    let old = self.cache.get(i as usize).and_then(Option::as_ref).map(|e| (e.style.clone(), e.parent.clone(), e.since));
                    let s = self.settle(i, old.as_ref().map_or(Prior::Unread, |o| Prior::Style(&o.0)), s);
                    if let Some(r) = ready {
                        self.shared.put(r, s.clone());
                    }
                    if old.as_ref().is_some_and(|(o, ..)| !o.same_box(&s)) {
                        self.reattached.insert(i);
                    }
                    let since = old
                        .filter(|(o, p, _)| Arc::ptr_eq(o, &s) && Arc::ptr_eq(p, &parent))
                        .map_or(self.clock + 1, |o| o.2);
                    let quiet = |e: &&Entry| {
                        e.at > own_force
                            && (!e.queried || e.at >= query)
                            && Arc::ptr_eq(&e.style, &s)
                            && e.parent.inherits_equal(&parent)
                    };
                    let told = self.cache.get(i as usize).and_then(Option::as_ref).filter(quiet).map_or(self.clock + 1, |e| e.told);
                    if self.cache.len() <= i as usize {
                        self.cache.resize_with(i as usize + 1, || None);
                    }
                    self.cache[i as usize] = Some(Entry {
                        style: s.clone(),
                        parent: parent.clone(),
                        layout_parent: layout_parent.clone(),
                        root: root_style.clone(),
                        in_none,
                        at: self.clock + 1,
                        queried,
                        since,
                        told,
                    });
                    (s, since)
                }
            };
            query = query.max(since).max(f.size);
            moments.push((pseudo_force, query));
            in_none |= is_display(&style, &[ValueId::None]);
            if !is_display(&style, &[ValueId::Contents]) {
                layout_parent = LayoutParent { style: Some(style.clone()), wrapped: false };
            }
            root_font = root_font.or(Some(f64::from(style.font_size.specified)));
            root_style.get_or_insert_with(|| style.clone());
            anc.push((i, style.clone()));
            chain.push(i);
            levels.push(WalkLevel {
                layout_parent: layout_parent.clone(),
                in_none,
                force,
                bare,
                query,
            });
            parent = style;
        }
        debug_assert!(
            memo.chain == memo.scratch
                && memo.levels.len() == memo.chain.len()
                && memo.ancestors.iter().map(|a| a.0).eq(memo.chain.iter().copied())
                && memo.moments.len() == memo.chain.len(),
            "цепочка walk разошлась с пересборкой"
        );
        let walk = Walk {
            style: parent,
            layout_parent,
            in_none,
            ancestors: memo.ancestors.clone(),
            root_font,
            root_style,
            force: memo.moments.last().map_or(force, |m| m.0),
            query,
            moments: memo.moments.clone(),
        };
        self.memo = Some(memo);
        walk
    }
}

/// Какие правила подошли псевдоэлементу; больший включает меньший.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Matched {
    No,
    /// Ни в одном подошедшем правиле нет `content`, а виду он нужен ([`Pseudo::needs_content`]):
    /// псевдоэлемента нет, стиль отдаёт только `getComputedStyle`.
    Boxless,
    /// Blink `HasPseudoElementStyle`.
    Box,
}

/// Что было на месте нового стиля ([`Styles::settle`]).
#[derive(Clone, Copy)]
enum Prior<'a> {
    Style(&'a Arc<ComputedStyle>),
    /// Стиль псевдоэлемента без бокса ([`Matched::Boxless`]): раскладка его не читала.
    Boxless(&'a Arc<ComputedStyle>),
    /// Псевдоэлементу правила подошли впервые или перестали подходить: бокс появился или исчез.
    Rules,
    /// Стиль ещё не вычислялся, а значит, и раскладка его не читала: на неё он не влияет (Blink
    /// `Element::EnsureComputedStyle` вне дерева раскладки ничего не помечает).
    Unread,
}

/// Память `Styles::walk`: цепочка прошлого вызова и состояние обхода после каждого её звена.
#[derive(Default)]
struct WalkMemo {
    /// Цепочка от корня до элемента.
    chain: Vec<u32>,
    levels: Vec<WalkLevel>,
    ancestors: Arc<Vec<(u32, Arc<ComputedStyle>)>>,
    /// Для псевдоэлементов каждого звена: последний сброс и последняя смена контейнеров.
    moments: Arc<Vec<(u64, u64)>>,
    /// Фильтр предков звеньев `chain` (внесены лениво, при первом пересчёте).
    filter: AncestorFilter,
    /// Цепочка текущего вызова.
    scratch: Vec<u32>,
}

/// Состояние обхода после звена цепочки.
struct WalkLevel {
    layout_parent: LayoutParent,
    in_none: bool,
    force: u64,
    bare: u64,
    query: u64,
}

/// Элемент цепочки для каскада псевдоэлемента: его стиль, предки до него включительно, корень.
struct View<'a> {
    style: &'a Arc<ComputedStyle>,
    ancestors: &'a [(u32, Arc<ComputedStyle>)],
    root_font: Option<f64>,
    root: Option<&'a Arc<ComputedStyle>>,
    /// Последний сброс на цепочке хозяина.
    force: u64,
    /// Последняя смена стиля или размера контейнеров: хозяина и его предков.
    query: u64,
}

/// Итог обхода цепочки от корня до элемента включительно.
struct Walk {
    style: Arc<ComputedStyle>,
    /// Ближайший не `display: contents`, начиная с самого элемента.
    layout_parent: LayoutParent,
    /// Элемент или предок — `display: none`.
    in_none: bool,
    ancestors: Arc<Vec<(u32, Arc<ComputedStyle>)>>,
    root_font: Option<f64>,
    root_style: Option<Arc<ComputedStyle>>,
    /// Последний сброс на цепочке, касающийся псевдоэлементов элемента, включая его сброс.
    force: u64,
    /// Последняя смена стиля или размера контейнеров: элемента и его предков.
    query: u64,
    /// Оба момента для каждого из `ancestors`.
    moments: Arc<Vec<(u64, u64)>>,
}

/// Что каскад прочёл помимо объявлений и наследуемого: условия общего стиля
/// (`MatchedPropertiesCache::IsStyleCacheable`, matched_properties_cache.cc:352).
#[derive(Default)]
struct Reads {
    /// Атрибут элемента, размер контейнера или стиль `body`: стиль годен только этому элементу.
    own: Cell<bool>,
    /// Ненаследуемые свойства, взятые у родителя явным `inherit`.
    inherits: RefCell<Vec<PropertyId>>,
    /// `interactivity` задано самому элементу (`!InteractivityIsInherited`).
    interactivity: Cell<bool>,
}

/// Атрибут по имени из `attr()`; прочитанный делает стиль годным только этому элементу.
fn attribute_source<'a, T: StyleTree>(
    tree: &'a T,
    idx: u32,
    reads: &'a Reads,
) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        reads.own.set(true);
        tree.attr_value(idx, name)
    }
}

/// Среда каскада элемента.
struct Inputs<'a> {
    media: &'a Media,
    fonts: &'a FontSettings,
    system_fonts: &'a HashMap<ValueId, SystemFont>,
    subst: &'a vars::Env<'a>,
    /// Медиа-среда документа (основа признаков размера `@container`).
    env: Option<&'a MediaEnv>,
    /// Предки элемента от корня с индексами.
    ancestors: &'a [(u32, Arc<ComputedStyle>)],
    /// Поставщик метрик шрифта, стили родителя и корня (`None` — элемент сам корень).
    metrics: Option<&'a Arc<FontMetricsFn>>,
    parent: &'a Arc<ComputedStyle>,
    root: Option<&'a Arc<ComputedStyle>>,
    /// Отметка [`Styles::container_units`].
    container_units: &'a Cell<bool>,
    /// Подсветка: свойства, не заданные правилами, берутся от родителя, а не только унаследованные.
    highlight: bool,
    /// Фильтр предков элемента (собственных предков, без него самого).
    filter: Option<&'a BloomFilter>,
    /// Реестр пользовательских свойств документа.
    registry: Option<&'a Registry>,
    document_base: Option<&'a str>,
    colors: &'a DocumentColors,
    /// [`Styles::set_layout_zoom`] и начальный стиль при нём.
    zoom: f32,
    initial: &'a ComputedStyle,
    /// Поправки `StyleAdjuster` после применения каскада.
    fix: &'a dyn Fn(&mut ComputedStyle),
    modal: Modal,
    reads: &'a Reads,
}

/// Подошедшее элементу или псевдоэлементу.
struct Found<'a> {
    hits: Vec<Hit>,
    /// Подсказки и атрибут `style`.
    hints: Option<&'a DeclarationBlock>,
    inline: Option<&'a DeclarationBlock>,
    /// Шаг области элемента (`Priority::tree_order`).
    tree_order: u16,
    /// Проверялись ли условия `@container` ([`Entry::queried`]).
    queried: bool,
    /// Есть ли `content` у правила, чей селектор совпал. Условие `@container` не в счёт: Blink
    /// ставит `HasPseudoElementStyle`, не проверяя его (element_rule_collector.cc:686).
    content: bool,
}

impl<'a> Found<'a> {
    /// Что подошло псевдоэлементу `pseudo`.
    fn matched(&self, pseudo: Pseudo) -> Matched {
        if self.hits.is_empty() {
            Matched::No
        } else if pseudo.needs_content() && !self.content {
            Matched::Boxless
        } else {
            Matched::Box
        }
    }

    /// Объявления по возрастанию приоритета.
    fn declarations(
        &self,
        rules: &'a RuleSet,
        pseudo: Option<Pseudo>,
        enabled: &dyn Fn(&str) -> bool,
    ) -> Decls<'a> {
        let mut decls = Decls::default();
        for h in &self.hits {
            let r = rules.rule(h.entry);
            let place = (h.tree_order, r.layer, r.specificity, h.proximity, r.order);
            push(&mut decls, enabled, pseudo, r.block, r.origin, (false, false, r.base), place);
        }
        let layer = rules.unlayered(Origin::Author);
        for (block, attached, order) in [(self.hints, false, 0), (self.inline, true, u32::MAX)] {
            if let Some(b) = block {
                let place = (self.tree_order, layer, 0, 0, order);
                push(&mut decls, enabled, None, b, Origin::Author, (attached, !attached, None), place);
            }
        }
        decls.std.sort_by_key(|d| d.0);
        decls.custom.sort_by_key(|d| d.0);
        decls
    }
}

/// Активации `@scope` у элемента `idx`: номера областей у каждой таблицы свои.
struct SheetScopes<'a, T: StyleTree> {
    tree: &'a T,
    idx: u32,
    sheets: Vec<(&'a SheetRules, Activations<'a, T>)>,
}

impl<'a, T: StyleTree> SheetScopes<'a, T> {
    fn new(tree: &'a T, idx: u32) -> Self {
        SheetScopes { tree, idx, sheets: Vec::new() }
    }

    /// [`Activations::matches`] области `scope` таблицы `sheet`.
    fn matches(
        &mut self,
        sheet: &'a SheetRules,
        scope: u32,
        selector: (&Selector<SelectorImpl>, usize),
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> Option<u32> {
        let at = match self.sheets.iter().position(|(s, _)| std::ptr::eq(*s, sheet)) {
            Some(at) => at,
            None => {
                self.sheets.push((sheet, Activations::new(self.tree, &sheet.scopes, self.idx)));
                self.sheets.len() - 1
            }
        };
        self.sheets[at].1.matches(scope, selector, cx)
    }
}

/// Сопоставление: объявления, подошедшие элементу `idx` или его псевдоэлементу.
fn collect<'a, T: StyleTree>(
    rules: &'a RuleSet,
    caches: &mut SelectorCaches,
    tree: &'a T,
    (idx, pseudo): (u32, Option<Pseudo>),
    root_font: Option<f64>,
    inputs: &Inputs<'_>,
) -> Found<'a> {
    let subst = inputs.subst;
    let el = Stateful::new(tree, idx);
    let mut scopes = SheetScopes::new(tree, idx);
    let queries = crate::container::Env {
        tree,
        ancestors: inputs.ancestors,
        media: inputs.env,
        root_font,
        subst,
        metrics: inputs.metrics,
    };
    let quirks = tree.quirks_mode();
    let mut cx = MatchingContext::new(
        match pseudo {
            Some(p) if !p.is_scrollbar() => MatchingMode::ForStatelessPseudoElement,
            _ => MatchingMode::Normal,
        },
        inputs.filter,
        caches,
        quirks,
        NeedsSelectorFlags::Yes,
        MatchingForInvalidation::No,
    );
    let mut hits: Vec<Hit> = Vec::new();
    let mut queried = false;
    let mut content = false;
    // Записи шага области: хозяин области (`None` — документ) — для `:host` и `::slotted()`
    // (`MatchingContext::current_host`), без признаков ли хозяин (`Kind::Host`).
    // `fast` — отбрасывать записи фильтром предков (`SelectorFilter::FastRejectSelector`): его
    // предки — предки элемента, а у записей `:host` и `::slotted()` цепочка идёт через тень.
    let mut take = |area: TreeRef<'a>, entries: &mut dyn Iterator<Item = u32>, host: Option<u32>, tree_order: u16, fast: bool| {
        let hashed = fast && inputs.filter.is_some();
        cx.current_host = host.map(|h| tree.element(h).opaque());
        for i in entries {
            let (sheet, e) = area.entry(i);
            cx.featureless = matches!(e.kind, Kind::Host { featureless: true });
            // Близость: ближайшая активация `@scope`, при которой селектор совпал.
            let proximity = match e.scope {
                Some(s) => match scopes.matches(sheet, s, (&e.selector, e.host()), &mut cx) {
                    Some(p) => u16::MAX - p.min(u32::from(u16::MAX)) as u16,
                    None => continue,
                },
                None if matches_selector(
                    &e.selector,
                    e.host(),
                    hashed.then(|| e.ancestor_hashes(quirks)),
                    el,
                    &mut cx,
                ) =>
                {
                    0
                }
                None => continue,
            };
            queried |= e.container.is_some();
            content |= e.content;
            if !queries.matches(&sheet.containers, e.container) {
                continue;
            }
            hits.push(Hit { entry: area.id(i), tree_order, proximity });
        }
        cx.featureless = false;
    };
    // Порядок областей — `StyleResolver::MatchAuthorRules` (style_resolver.cc:1086): правила
    // `:host` собственной тени (`MatchHostRules`, :763), `::slotted()` по цепочке слотов от
    // самого глубокого к внешнему (`MatchSlottedRules`, :820), затем область элемента
    // (`MatchElementScopeRules`, :939) с атрибутом `style`. Номер шага — `tree_order`
    // (`BeginAddingAuthorRulesForTreeScope`, match_result.cc:85).
    let mut tree_order = 0u16;
    if let Some(own) = tree.own_shadow_scope(idx) {
        if let Some(area) = rules.tree(own) {
            take(area, &mut area.shadow_entries(true, pseudo), Some(idx), tree_order, false);
        }
        tree_order += 1;
    }
    if let Some(first) = tree.assigned_slot(idx) {
        let mut slots = vec![first];
        while let Some(s) = slots.last().and_then(|&s| tree.assigned_slot(s)) {
            slots.push(s);
        }
        for &slot in slots.iter().rev() {
            let scope = tree.tree_scope(slot);
            let host = tree.scope_host(slot);
            if let Some(area) = rules.tree(scope) {
                take(area, &mut area.shadow_entries(false, pseudo), host, tree_order, false);
            }
            tree_order = tree_order.saturating_add(1);
        }
    }
    let scope = tree.tree_scope(idx);
    // Каждый селектор списка — отдельная запись: правило, совпавшее несколькими селекторами,
    // попадает в каскад с каждой их специфичностью, и побеждает наибольшая (Selectors 4 §17).
    // Правила UA и пользователя и правила области — отдельными проходами, как в Blink
    // (`MatchUARules`, `MatchUserRules`, `MatchAuthorRules`): их порядок между собой решает источник.
    let (tag, id, class) = (tree.local_name(idx), tree.id(idx), tree.class_attribute(idx));
    for area in [ANY_SCOPE, scope].into_iter().filter_map(|s| rules.tree(s)) {
        let mut candidates = area.candidates(pseudo, tag, id, class, &el);
        take(area, &mut candidates, tree.scope_host(idx), tree_order, true);
    }
    // Подсказки и атрибут `style` — только у самого элемента, в его области.
    let element = pseudo.is_none();
    Found {
        hits,
        hints: tree.presentational_hints(idx).filter(|_| element),
        inline: tree.style_attribute(idx).filter(|_| element),
        tree_order,
        queried,
        content,
    }
}

/// Стиль по подошедшему `found`: готовый от элемента с теми же входами или вычисленный; третье —
/// ключ, под которым вычисленный годен другим. `place` — `None`, если стиль зависит от большего,
/// чем входы ключа. Отказы — `MatchedPropertiesCache::IsCacheable`: блоки подсказок и атрибута
/// `style` меняются на месте, а анимации — без смены правил.
#[allow(clippy::too_many_arguments)]
fn shared_or_computed<T: StyleTree>(
    shared: &mut SharedStyles,
    tree: &T,
    (idx, pseudo): (u32, Option<Pseudo>),
    place: Option<Place>,
    root_font: Option<f64>,
    inputs: &Inputs<'_>,
    rules: &RuleSet,
    found: &Found<'_>,
) -> (ComputedStyle, bool, Option<Shared>) {
    let plain = found.hints.is_none() && found.inline.is_none() && tree.animations(idx, pseudo).is_empty();
    let key = place.filter(|_| plain).zip(inputs.root).map(|(place, root)| Key {
        hits: &found.hits,
        local_name: if pseudo.is_none() { tree.local_name(idx) } else { "" },
        place,
        modal: inputs.modal,
        quirks: inputs.subst.quirks,
        parent: inputs.parent,
        root,
    });
    let fresh = || compute(tree, (idx, pseudo), inputs.parent, root_font, inputs, rules, found);
    if let Some(s) = key.as_ref().and_then(|k| shared.get(k)) {
        debug_assert!(fresh().0 == *s, "общий стиль разошёлся с вычисленным");
        SHARED.with(|n| n.set(n.get() + 1));
        return (s.clone(), found.queried, None);
    }
    let (style, queried) = fresh();
    let ready = key.filter(|_| !inputs.reads.own.get());
    (style, queried, ready.map(|k| Shared::new(&k, inputs.reads.inherits.take())))
}

/// Стиль по объявлениям `found`; второе — зависит ли он от контейнеров ([`Entry::queried`]).
/// С анимациями каскад применяется второй раз поверх поправленного базового стиля, и поправки
/// повторяются (`StyleResolver::ResolveStyle`, style_resolver.cc:1444-1468); псевдоэлемент без
/// подошедших правил не анимируется.
fn compute<T: StyleTree>(
    tree: &T,
    (idx, pseudo): (u32, Option<Pseudo>),
    parent: &ComputedStyle,
    root_font: Option<f64>,
    inputs: &Inputs<'_>,
    rules: &RuleSet,
    found: &Found<'_>,
) -> (ComputedStyle, bool) {
    let subst = inputs.subst;
    let queried = found.queried;
    let decls = found.declarations(rules, pseudo, subst.enabled);
    // Объявления пользовательских свойств по имени — по убыванию приоритета.
    let mut custom: HashMap<&str, Vec<CustomDecl<'_>>> = HashMap::new();
    for &(p, origin, d, base) in decls.custom.iter().rev() {
        let layer = (p.level, p.attached, p.layer);
        custom
            .entry(d.name.as_str())
            .or_default()
            .push((origin, layer, d, base));
    }
    let units = Cell::new(false);
    let container = |width: bool| {
        units.set(true);
        inputs.reads.own.set(true);
        let (size, eligible) = crate::container::unit_size(tree, inputs.ancestors, width);
        if eligible {
            inputs.container_units.set(true);
        }
        size
    };
    // `TextLinkColors::TextColor` — вычисленный `color` элемента `body`.
    let body = || {
        inputs.reads.own.set(true);
        let (_, s) = inputs.ancestors.iter().rev().find(|(i, _)| tree.local_name(*i) == "body")?;
        let color = s.get(PropertyId::Color)?;
        Some(serialized(s, color))
    };
    let keyword = |id: ValueId, dark: bool| inputs.colors.resolve(id, dark, body);
    let pass = |animated: Option<(Animated<'_, '_>, CustomSteps<'_, '_>)>| {
        let run = |typed: Option<&Typed<'_>>| {
            let mut resolver = Resolver::new(subst, &parent.vars, &custom, typed);
            if let Some((_, steps)) = animated {
                resolver = resolver.with_animations(steps);
            }
            if inputs.highlight {
                resolver = resolver.with_own();
            }
            // Цикл через `font-size` и `line-height` виден, пока значение под замком: их победители
            // подставляются до пользовательских свойств.
            let locked = match typed {
                Some(_) => locked_values(&decls.std, &mut resolver, writing_mode(&decls.std, parent)),
                None => Vec::new(),
            };
            resolver.apply_custom();
            let animated = animated.map(|(steps, _)| steps);
            let mut style =
                apply(&decls.std, parent, root_font, resolver, inputs, &container, &keyword, animated, &locked);
            (inputs.fix)(&mut style);
            style
        };
        let Some(registry) = inputs.registry else {
            return run(None);
        };
        // Типизированные значения вычисляются от шрифта, строки и схемы самого элемента, а те
        // могут зависеть от других пользовательских свойств (Blink применяет их по очереди в
        // одном проходе): первый проход — от стиля родителя, следующий — от полученного. Цикл
        // между ними исключён (`substitute_locked`), и двух уточнений достаточно.
        let mut from = inputs.parent.clone();
        for _ in 0..2 {
            let (style, used) = typed_run(&run, registry, &from, root_font, inputs, &container, &keyword);
            if !used || same_bases(&from, &style) {
                return style;
            }
            from = Arc::new(style);
        }
        typed_run(&run, registry, &from, root_font, inputs, &container, &keyword).0
    };
    let mut base = pass(None);
    if pseudo.is_some() && found.hits.is_empty() {
        return (base, queried || units.get());
    }
    let mut steps: Vec<(PropertyId, &AnimatedDecl)> = Vec::new();
    let mut custom_steps: HashMap<&str, Vec<&AnimatedDecl>> = HashMap::new();
    for d in tree.animations(idx, pseudo) {
        match &d.prop {
            // `ValidPropertyFilter` второго прохода (`ApplyAnimatedStyle`, :2817-2824); `--*`
            // действуют у всех псевдоэлементов (variable.h).
            AnimatedProp::Standard(p) => {
                if pseudo.is_none_or(|e| e.allows(*p, Origin::Author)) {
                    steps.push((*p, d));
                }
            }
            AnimatedProp::Custom(name) => custom_steps.entry(&**name).or_default().push(d),
        }
    }
    // Уровни — как у обычных свойств (`tracks`).
    custom_steps.retain(|name, own| {
        let important = custom
            .get(name)
            .and_then(|d| d.first())
            .is_some_and(|(_, layer, ..)| layer.0 > ANIMATION_LEVEL);
        let transition = own.iter().any(|d| d.origin == AnimationOrigin::Transition);
        own.retain(|d| (d.origin == AnimationOrigin::Transition) == transition);
        transition || !important
    });
    if steps.is_empty() && custom_steps.is_empty() {
        apply_inertness(&mut base, parent, inputs);
        return (base, queried || units.get());
    }
    let custom_steps = CustomSteps {
        steps: &custom_steps,
        style: &base,
    };
    let mut style = pass(Some(((&base, &steps[..]), custom_steps)));
    // Исходный `display` запоминается один раз, у базового стиля (:1996-2001).
    style.copy_extra("IsOriginalDisplayInlineType", &base);
    if difference(&base, &style) != StyleDifference::None {
        style.base = Some(Arc::new(base));
    }
    apply_inertness(&mut style, parent, inputs);
    (style, queried || units.get())
}

/// `ApplyInertness` (style_resolver.cc:544) — после анимаций; признаки наследуются, заданный
/// элементу `interactivity: inert` потомок словом `auto` не снимает. Второй проход начат с
/// базового стиля, где признаки — ещё родителя.
fn apply_inertness(style: &mut ComputedStyle, parent: &ComputedStyle, inputs: &Inputs<'_>) {
    let inert = Some(&Value::Ident(ValueId::Inert));
    let css = inputs.reads.interactivity.get() && style.get(PropertyId::Interactivity) == inert;
    let modal = inputs.modal == Modal::Itself;
    // Элемент, переходящий к `display: none`.
    let leaving = style
        .base_style()
        .is_some_and(|b| b.get(PropertyId::Display) == Some(&Value::Ident(ValueId::None)));
    let html = if leaving || inputs.modal == Modal::Root { Some(true) } else { modal.then_some(false) };
    let css = if css { Some(true) } else { modal.then_some(false) };
    for (field, value) in [("IsHTMLInert", html), ("IsCSSInert", css)] {
        // Группа копируется только при смене значения.
        if let Some(v) = value.filter(|&v| v != parent.flag(field)) {
            style.set_extra(field, if v { ValueId::True } else { ValueId::False });
        }
    }
}

/// Проход каскада с реестром: длины и цвета типизированных свойств — от стиля `from`
/// (родителя или самого элемента); второе — понадобился ли он.
fn typed_run(
    run: &dyn Fn(Option<&Typed<'_>>) -> ComputedStyle,
    registry: &Registry,
    from: &Arc<ComputedStyle>,
    root_font: Option<f64>,
    inputs: &Inputs<'_>,
    container: &dyn Fn(bool) -> Option<f64>,
    keyword: ColorKeyword<'_>,
) -> (ComputedStyle, bool) {
    fn units(inputs: &Inputs<'_>, s: &Arc<ComputedStyle>) -> FontUnits {
        FontUnits::of(inputs.metrics, s)
    }
    let line = |s: &Arc<ComputedStyle>| LineBase::of(s, inputs.fonts, || units(inputs, s));
    let font = f64::from(from.font_size.specified);
    let root = inputs.root.unwrap_or(from);
    let bases = Bases {
        font,
        root_font: root_font.unwrap_or(font),
        vw: inputs.media.viewport_width,
        vh: inputs.media.viewport_height,
        units: units(inputs, from),
        root_units: units(inputs, root),
        lh: line(from),
        root_lh: line(root),
        containers: ContainerUnits::new(container, writing_mode(&[], from).is_vertical()),
    };
    let typed = Typed {
        registry,
        bases: &bases,
        document_base: inputs.document_base,
        scheme: Scheme { dark: from.dark_scheme(), keyword },
        root: inputs.root.is_none(),
        used: Cell::new(false),
    };
    let style = run(Some(&typed));
    (style, typed.used.get())
}

/// Одинаковы ли у стилей шрифт, строка, направление письма и схема — всё, от чего зависят
/// единицы и цвета типизированных свойств.
fn same_bases(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.font_size == b.font_size
        && a.dark_scheme() == b.dark_scheme()
        && writing_mode(&[], a).is_vertical() == writing_mode(&[], b).is_vertical()
        && PropertyId::all()
            .filter(|p| !p.is_alias() && p.is_longhand())
            .filter(|&p| defines_font(p) || p == PropertyId::LineHeight)
            .all(|p| a.get(p) == b.get(p))
}

/// Подставленное значение объявления `decls[.0]`; `None` — недействительно.
type Locked = (usize, Option<Value>);

/// Значения `font-size` и `line-height` с подстановкой, полученные под их замком
/// (`Resolver::substitute_locked`): от победителя вниз, пока его слово — `revert`.
fn locked_values<'a>(
    decls: &[Decl<'a>],
    resolver: &mut Resolver<'a, '_>,
    mode: crate::logical::Mode,
) -> Vec<Locked> {
    let mut out = Vec::new();
    for prop in [PropertyId::FontSize, PropertyId::LineHeight] {
        let mut skip = Skip::None;
        for (i, &(p, origin, of, d, _)) in decls.iter().enumerate().rev() {
            let layer = (p.level, p.attached, p.layer);
            if of != prop || skip.skips(origin, layer) {
                continue;
            }
            let mut value = Some(&d.value);
            if let Value::Unparsed(_) | Value::PendingSubstitution(..) = &d.value {
                out.push((i, resolver.substitute_locked(prop, &d.value, origin, mode)));
                value = out.last().and_then(|(_, v)| v.as_ref());
            }
            match value {
                Some(Value::Ident(ValueId::Revert)) => skip = Skip::Origin(origin),
                Some(Value::Ident(ValueId::RevertLayer)) => skip = Skip::Layer(layer),
                _ => break,
            }
        }
    }
    out
}

/// Второй проход каскада: поправленный базовый стиль и шаги анимаций longhand-ов в порядке
/// композиции.
type Animated<'b, 'a> = (&'b ComputedStyle, &'b [(PropertyId, &'a AnimatedDecl)]);

/// Заданное значение кадра и контекст его разбора; `None` — нейтральный кадр.
type Frame<'s> = Option<(Value, Context<'s>)>;

/// Анимированное физическое свойство: шаги снизу вверх с кадрами начала и конца.
struct Track<'a, 's> {
    prop: PropertyId,
    steps: Vec<(&'a AnimatedDecl, Frame<'s>, Frame<'s>)>,
}

impl Track<'_, '_> {
    /// Значение стека над базовым `under`; `current` — `currentcolor` цветов, `computed` вычисляет кадр. Шаг с невычислимым кадром
    /// не участвует; `None` — остаётся базовое значение.
    fn value(
        &self,
        under: Option<&Value>,
        current: &dyn Fn() -> Color,
        computed: &dyn Fn(&Value, &Context<'_>) -> Option<Value>,
    ) -> Option<Value> {
        let frame = |f: &Frame<'_>| match f {
            None => Some(None),
            Some((v, ctx)) => computed(v, ctx).map(Some),
        };
        let steps: Vec<AnimatedDecl> = self
            .steps
            .iter()
            .filter_map(|(d, from, to)| {
                Some(AnimatedDecl {
                    prop: self.prop.into(),
                    from: frame(from)?,
                    to: frame(to)?,
                    from_composite: d.from_composite,
                    to_composite: d.to_composite,
                    fraction: d.fraction,
                    origin: d.origin,
                })
            })
            .collect();
        stack(self.prop, under, &steps, current)
    }
}

/// Свойства, которые во втором проходе ставит интерполяция (`StyleCascade::ApplyInterpolationMap`,
/// style_cascade.cc:859-892): уровень верхнего объявления свойства не выше уровня шага; переход
/// не складывается с анимацией того же свойства, а заменяет её.
fn tracks<'a, 's>(
    steps: &[(PropertyId, &'a AnimatedDecl)],
    decls: &[Decl<'a>],
    mode: crate::logical::Mode,
    frame: &mut dyn FnMut(PropertyId, &'a Value) -> Option<(Value, Context<'s>)>,
) -> Vec<Track<'a, 's>> {
    let mut props: Vec<PropertyId> = Vec::new();
    for (p, _) in steps {
        let p = crate::logical::physical(p.resolve(), mode);
        if !props.contains(&p) {
            props.push(p);
        }
    }
    let mut out = Vec::new();
    for prop in props {
        let of = |origin: AnimationOrigin| {
            let of_prop = move |(p, d): &(PropertyId, &'a AnimatedDecl)| {
                d.origin == origin && crate::logical::physical(p.resolve(), mode) == prop
            };
            steps.iter().copied().filter(of_prop).map(|(_, d)| d)
        };
        let important = decls
            .iter()
            .rev()
            .find(|d| crate::logical::physical(d.2, mode) == prop)
            .is_some_and(|d| d.0.level > ANIMATION_LEVEL);
        let mut own: Vec<&'a AnimatedDecl> = of(AnimationOrigin::Transition).collect();
        if own.is_empty() && !important {
            own = of(AnimationOrigin::Animation).collect();
        }
        if own.is_empty() {
            continue;
        }
        let mut end = |v: &'a Option<Value>| match v {
            None => Some(None),
            Some(v) => frame(prop, v).map(Some),
        };
        let steps = own
            .into_iter()
            .filter_map(|d| Some((d, end(&d.from)?, end(&d.to)?)))
            .collect();
        out.push(Track { prop, steps });
    }
    out
}

/// Корень документа: без своего `color` у него начальный цвет схемы, а не цвет стиля документа
/// (`StyleResolver::ApplyBaseStyleNoCache`: объявление источника браузера у `documentElement`).
fn implicit_color(inputs: &Inputs<'_>) -> bool {
    inputs.root.is_none() && !inputs.highlight
}

/// Свойство `p` из анимированных — его фаза вычисления отдельная.
fn take_track<'a, 's>(tracks: &mut Vec<Track<'a, 's>>, p: PropertyId) -> Option<Track<'a, 's>> {
    let at = tracks.iter().position(|t| t.prop == p)?;
    Some(tracks.swap_remove(at))
}

/// Заданное значение кадра `v` свойства `prop` (`CSSInterpolationType::MaybeConvertSingleInternal`,
/// css_interpolation_type.cc:243-312, и `StyleCascade::Resolve` для `revert`): подстановка,
/// CSS-wide слова; `revert` и `revert-layer` — обычный победитель под анимацией без источника
/// автора или с ним. `start` — стиль по умолчанию (унаследованные и начальные значения). `None` —
/// начальное значение не перенесено.
fn keyframe<'a, 's>(
    resolver: &mut Resolver<'a, 's>,
    decls: &[Decl<'a>],
    (prop, mode): (PropertyId, crate::logical::Mode),
    v: &'a Value,
    (parent, start): (&ComputedStyle, &ComputedStyle),
    inputs: &Inputs<'_>,
) -> Option<(Value, Context<'s>)> {
    let size = |n: f32| Value::Numeric(f64::from(n), Unit::Length("px"));
    // Начальная ширина линии в кадре — 3px без усечения (`MaybeConvertInitial`,
    // css_length_interpolation_type.cc).
    let unset = || if line_width(prop) { initial_value(prop) } else { start.get(prop).cloned() };
    let mut below = decls
        .iter()
        .rev()
        .filter(|d| d.0.level < ANIMATION_LEVEL && crate::logical::physical(d.2, mode) == prop);
    // Кадр — источник автора без слоя под ним.
    let (mut value, mut origin, mut base, mut layer) = (v, Origin::Author, None, None);
    loop {
        let substituted;
        let found = match value {
            Value::Unparsed(_) | Value::PendingSubstitution(..) => {
                substituted = resolver
                    .substitute(prop, value, origin, mode)
                    .unwrap_or(Value::Ident(ValueId::Unset));
                &substituted
            }
            v => v,
        };
        let skip = match found {
            Value::Ident(ValueId::Revert) => Skip::Origin(origin),
            Value::Ident(ValueId::RevertLayer) => layer.map_or(Skip::None, Skip::Layer),
            found => {
                let font_size = prop == PropertyId::FontSize;
                let v = match found {
                    // Размер шрифта — заданный, а не вычисленный (`MaybeConvertInherit`,
                    // css_font_size_interpolation_type.cc).
                    Value::Ident(ValueId::Inherit | ValueId::Unset) if font_size => {
                        Some(size(parent.font_size.specified))
                    }
                    Value::Ident(ValueId::Initial) if font_size => {
                        Some(Value::Ident(ValueId::Medium))
                    }
                    Value::PendingSystemFont(id) if font_size => {
                        Some(size(system_font(*id, inputs).size))
                    }
                    Value::Ident(ValueId::Inherit) if prop == PropertyId::Content => {
                        start.get(prop).cloned()
                    }
                    Value::Ident(ValueId::Inherit) => parent.get(prop).cloned(),
                    Value::Ident(ValueId::Currentcolor) if prop == PropertyId::Color => {
                        parent.get(prop).cloned()
                    }
                    Value::Ident(ValueId::Unset) => unset(),
                    // Начальный цвет — по схеме: её знает вычисление (`Env::compute`).
                    v @ Value::Ident(ValueId::Initial) if prop == PropertyId::Color => Some(v.clone()),
                    Value::Ident(ValueId::Initial) => initial_value(prop),
                    Value::PendingSystemFont(id) if prop == PropertyId::FontFamily => {
                        Some(Value::List(
                            css::Sep::Comma,
                            vec![Value::FamilyName(system_font(*id, inputs).family)],
                        ))
                    }
                    Value::PendingSystemFont(_) => initial_value(prop),
                    v => Some(resolve_urls(v, base)),
                };
                return v.map(|v| (v, resolver.context(origin)));
            }
        };
        let next = below.find(|d| !skip.skips(d.1, (d.0.level, d.0.attached, d.0.layer)));
        let Some(&(p, from, _, d, url)) = next else {
            // Ниже объявлений нет — как `unset`.
            let v = if prop == PropertyId::FontSize {
                Some(size(parent.font_size.specified))
            } else if prop == PropertyId::Color && implicit_color(inputs) {
                Some(Value::Ident(ValueId::Initial))
            } else {
                unset()
            };
            return v.map(|v| (v, resolver.context(origin)));
        };
        (value, origin, base) = (&d.value, from, url);
        layer = Some((p.level, p.attached, p.layer));
    }
}

/// Изменённые таблицы набора `old` → `new` (Blink `CompareActiveStyleSheets`,
/// Chromium 157.0.8103.78 active_style_sheets.cc:75): индексы ушедших в `old`, пришедших в `new` и признак «прежний
/// набор — начало нового» (`kActiveSheetsAppended`).
fn changed_sheets(old: &[StyleSheet], new: &[StyleSheet]) -> (Vec<usize>, Vec<usize>, bool) {
    let min = old.len().min(new.len());
    let mut prefix = 0;
    while prefix < min && old[prefix].same(&new[prefix]) {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < min - prefix && old[old.len() - 1 - suffix].same(&new[new.len() - 1 - suffix]) {
        suffix += 1;
    }
    let (om, nm) = (prefix..old.len() - suffix, prefix..new.len() - suffix);
    // Пары одинаковых таблиц середины; остальные — изменённые.
    let mut used = vec![false; om.len()];
    let mut pairs: Vec<usize> = Vec::new();
    let mut added = Vec::new();
    for j in nm {
        match om.clone().find(|&i| !used[i - prefix] && old[i].same(&new[j])) {
            Some(i) => {
                used[i - prefix] = true;
                pairs.push(i);
            }
            None => added.push(j),
        }
    }
    // Общие таблицы переставлены: их место в каскаде иное — изменены все прежние середины.
    let gone = if pairs.windows(2).any(|w| w[0] > w[1]) {
        om.collect()
    } else {
        om.filter(|&i| !used[i - prefix]).collect()
    };
    (gone, added, prefix == old.len())
}

/// Совпадает ли с элементом `idx` (`pseudo` — с его псевдоэлементом) хоть одно правило набора
/// `rules` (Blink `AnyRuleCausesInvalidation`, style_engine.cc:2258, →
/// `ElementRuleCollector::CheckIfAnyRuleMatches`): правила `:host` своей тени, `::slotted()`
/// по цепочке слотов и области элемента, как в [`collect`]. Условия `@container` не
/// проверяются: совпадение без них — сброс с запасом.
fn any_match<'a, T: StyleTree>(
    rules: &'a RuleSet,
    caches: &mut SelectorCaches,
    tree: &'a T,
    idx: u32,
    pseudo: Option<Pseudo>,
) -> bool {
    let own = tree.own_shadow_scope(idx).and_then(|s| rules.tree(s));
    let areas = [ANY_SCOPE, tree.tree_scope(idx)].map(|s| rules.tree(s));
    // Изменённые таблицы — чужой области (Blink обходит только её: `InvalidateForRuleSetChanges`
    // получает `TreeScope`).
    if own.is_none() && areas.iter().all(Option::is_none) && tree.assigned_slot(idx).is_none() {
        return false;
    }
    let el = Stateful::new(tree, idx);
    let mut scopes = SheetScopes::new(tree, idx);
    let mut cx = MatchingContext::new(
        match pseudo {
            Some(p) if !p.is_scrollbar() => MatchingMode::ForStatelessPseudoElement,
            _ => MatchingMode::Normal,
        },
        None,
        caches,
        tree.quirks_mode(),
        NeedsSelectorFlags::Yes,
        MatchingForInvalidation::No,
    );
    let mut any = |area: TreeRef<'a>, entries: &mut dyn Iterator<Item = u32>, host: Option<u32>| {
        cx.current_host = host.map(|h| tree.element(h).opaque());
        let mut hit = false;
        for i in entries {
            let (sheet, e) = area.entry(i);
            cx.featureless = matches!(e.kind, Kind::Host { featureless: true });
            hit = match e.scope {
                Some(s) => scopes.matches(sheet, s, (&e.selector, e.host()), &mut cx).is_some(),
                None => matches_selector(&e.selector, e.host(), None, el, &mut cx),
            };
            if hit {
                break;
            }
        }
        cx.featureless = false;
        hit
    };
    if let Some(area) = own
        && any(area, &mut area.shadow_entries(true, pseudo), Some(idx))
    {
        return true;
    }
    let mut slot = tree.assigned_slot(idx);
    while let Some(s) = slot {
        if let Some(area) = rules.tree(tree.tree_scope(s))
            && any(area, &mut area.shadow_entries(false, pseudo), tree.scope_host(s))
        {
            return true;
        }
        slot = tree.assigned_slot(s);
    }
    let (tag, id, class) = (tree.local_name(idx), tree.id(idx), tree.class_attribute(idx));
    areas.into_iter().flatten().any(|area| {
        let mut candidates = area.candidates(pseudo, tag, id, class, &tree.element(idx));
        any(area, &mut candidates, tree.scope_host(idx))
    })
}

fn is_display(style: &ComputedStyle, ids: &[ValueId]) -> bool {
    matches!(style.get(PropertyId::Display), Some(Value::Ident(id)) if ids.contains(id))
}

/// `ComputedStyle::IsDisplayInlineType`: `inline` и атомарные строчные значения.
fn is_display_inline_type(style: &ComputedStyle) -> bool {
    match style.get(PropertyId::Display) {
        Some(Value::Ident(id)) => matches!(
            id,
            ValueId::Inline
                | ValueId::InlineBlock
                | ValueId::InlineTable
                | ValueId::InlineFlex
                | ValueId::WebkitInlineFlex
                | ValueId::InlineGrid
                | ValueId::InlineGridLanes
                | ValueId::WebkitInlineBox
                | ValueId::Ruby
                | ValueId::Math
        ),
        Some(Value::List(_, l)) => matches!(l.first(), Some(Value::Ident(ValueId::Inline))),
        _ => false,
    }
}

/// `ComputedStyle::BlockifiesChildren` для вычисленного `display` (двухсловные формы `css`
/// приводит к одному слову, кроме `block math` — списка): flex, grid, grid-lanes, math.
/// `layout()` (`IsDisplayLayoutCustom`) не разбирается: `CSSLayoutAPI` в Chrome 157 выключен.
fn blockifies_children(style: &ComputedStyle) -> bool {
    const IDS: [ValueId; 7] = [
        ValueId::Flex,
        ValueId::InlineFlex,
        ValueId::Grid,
        ValueId::InlineGrid,
        ValueId::GridLanes,
        ValueId::InlineGridLanes,
        ValueId::Math,
    ];
    match style.get(PropertyId::Display) {
        Some(Value::Ident(id)) => IDS.contains(id),
        Some(Value::List(_, l)) => l
            .iter()
            .any(|v| matches!(v, Value::Ident(id) if IDS.contains(id))),
        _ => false,
    }
}

/// `EquivalentBlockDisplay` для вычисленного `display`; `None` — уже блочное значение.
fn equivalent_block(display: &Value) -> Option<Value> {
    let id = |i| Some(Value::Ident(i));
    let pair = |a, b| {
        Some(Value::List(
            css::Sep::Space,
            vec![Value::Ident(a), Value::Ident(b)],
        ))
    };
    match display {
        Value::Ident(i) => match i {
            ValueId::Inline
            | ValueId::InlineBlock
            | ValueId::TableRowGroup
            | ValueId::TableHeaderGroup
            | ValueId::TableFooterGroup
            | ValueId::TableRow
            | ValueId::TableColumnGroup
            | ValueId::TableColumn
            | ValueId::TableCell
            | ValueId::TableCaption
            | ValueId::RubyText
            | ValueId::Contents => id(ValueId::Block),
            ValueId::InlineTable => id(ValueId::Table),
            ValueId::WebkitInlineBox => id(ValueId::WebkitBox),
            ValueId::InlineFlex | ValueId::WebkitInlineFlex => id(ValueId::Flex),
            ValueId::InlineGrid => id(ValueId::Grid),
            ValueId::InlineGridLanes => id(ValueId::GridLanes),
            ValueId::ListItem => None,
            ValueId::Math => pair(ValueId::Block, ValueId::Math),
            ValueId::Ruby => pair(ValueId::Block, ValueId::Ruby),
            _ => None,
        },
        // `inline list-item`, `inline flow-root list-item`: без внешнего `inline`.
        Value::List(sep, l) if matches!(l.first(), Some(Value::Ident(ValueId::Inline))) => {
            let rest: Vec<Value> = l[1..].to_vec();
            Some(if rest.len() == 1 {
                rest[0].clone()
            } else {
                Value::List(*sep, rest)
            })
        }
        _ => None,
    }
}

fn blockify(style: &mut ComputedStyle) {
    if let Some(b) = style.get(PropertyId::Display).and_then(equivalent_block) {
        style.put(PropertyId::Display, Some(b));
    }
}

/// `EquivalentInlineDisplay` для вычисленного `display`; `None` — значение не меняется.
fn equivalent_inline(display: &Value) -> Option<Value> {
    Some(Value::Ident(match display {
        Value::Ident(i) => match i {
            ValueId::Block | ValueId::FlowRoot => ValueId::InlineBlock,
            ValueId::Table => ValueId::InlineTable,
            ValueId::WebkitBox => ValueId::WebkitInlineBox,
            ValueId::Flex => ValueId::InlineFlex,
            ValueId::Grid => ValueId::InlineGrid,
            ValueId::GridLanes => ValueId::InlineGridLanes,
            ValueId::ListItem => {
                return Some(Value::List(
                    css::Sep::Space,
                    vec![Value::Ident(ValueId::Inline), display.clone()],
                ));
            }
            _ => return None,
        },
        Value::List(sep, l) => match l[..] {
            [Value::Ident(ValueId::Block), Value::Ident(i @ (ValueId::Math | ValueId::Ruby))] => i,
            [Value::Ident(ValueId::FlowRoot), Value::Ident(ValueId::ListItem)] => {
                let mut v = vec![Value::Ident(ValueId::Inline)];
                v.extend_from_slice(l);
                return Some(Value::List(*sep, v));
            }
            _ => return None,
        },
        _ => return None,
    }))
}

/// Локальные имена элементов, у которых `display: contents` вычисляется в `none`
/// (`AdjustStyleForHTMLElement`, «unbox HTML»).
const UNBOXED: [&str; 14] = [
    "img", "br", "wbr", "meter", "progress", "canvas", "audio", "video", "input", "select",
    "iframe", "textarea", "embed", "object",
];

const MATHML: &str = "http://www.w3.org/1998/Math/MathML";
pub(crate) const HTML: &str = "http://www.w3.org/1999/xhtml";

fn is_overflow(style: &ComputedStyle, p: PropertyId, ids: &[ValueId]) -> bool {
    matches!(style.get(p), Some(Value::Ident(id)) if ids.contains(id))
}

/// `StyleAdjuster::AdjustOverflow`: `visible`/`clip` в паре с прокручиваемым значением —
/// `auto`/`hidden` (`clip` остаётся при `SingleAxisScrollContainers`); у `display: table` —
/// только `hidden`/`visible`.
fn adjust_overflow(style: &mut ComputedStyle, single_axis: bool) {
    use ValueId::{Auto, Clip, Hidden, Visible};
    let (x, y) = (PropertyId::OverflowX, PropertyId::OverflowY);
    let free = |s: &ComputedStyle, p| is_overflow(s, p, &[Clip, Visible]);
    if free(style, x) && free(style, y) {
        return;
    }
    let set = |s: &mut ComputedStyle, p, id| s.put(p, Some(Value::Ident(id)));
    if is_display(style, &[ValueId::Table, ValueId::InlineTable]) {
        for p in [x, y] {
            if !is_overflow(style, p, &[Hidden]) {
                set(style, p, Visible);
            }
        }
        if is_overflow(style, x, &[Visible]) {
            set(style, y, Visible);
        } else if is_overflow(style, y, &[Visible]) {
            set(style, x, Visible);
        }
    } else if !free(style, y) {
        if is_overflow(style, x, &[Visible]) {
            set(style, x, Auto);
        } else if is_overflow(style, x, &[Clip]) && !single_axis {
            set(style, x, Hidden);
        }
    } else if !free(style, x) {
        if is_overflow(style, y, &[Visible]) {
            set(style, y, Auto);
        } else if is_overflow(style, y, &[Clip]) && !single_axis {
            set(style, y, Hidden);
        }
    }
}

/// Ребёнок `idx` элемента `parent` лежит в плоском дереве в блочной обёртке из тени UA: слот
/// содержимого `details` (все, кроме первого `summary`), `div` у `marquee`, окно выбора у `select`
/// без списка. Общий вход блокификации и `InlinifiesChildren`.
fn in_shadow_block<T: StyleTree>(tree: &T, idx: u32, parent: u32) -> bool {
    let name = tree.local_name(parent);
    if !matches!(name, "details" | "marquee" | "select") {
        return false;
    }
    let html = css::Atom::from(HTML);
    let is_html = |el: &T::Element<'_>| el.has_namespace(&html);
    let host = tree.element(parent);
    if !is_html(&host) {
        return false;
    }
    match name {
        "details" => {
            let summary = css::Atom::from("summary");
            let is_summary = |el: &T::Element<'_>| is_html(el) && el.has_local_name(&summary);
            let el = tree.element(idx);
            !is_summary(&el)
                || std::iter::successors(el.prev_sibling_element(), |e| e.prev_sibling_element())
                    .any(|e| is_summary(&e))
        }
        "select" => !is_list_box(tree, &host),
        _ => true,
    }
}

/// `ShouldBeInlinified` (style_adjuster.cc:174): родитель раскладки — не HTML `fieldset` и не медиа.
fn should_be_inlinified<T: StyleTree>(tree: &T, ancestors: &[(u32, Arc<ComputedStyle>)]) -> bool {
    let parent = ancestors.iter().rev().find(|(_, s)| !is_display(s, &[ValueId::Contents]));
    !parent.is_some_and(|(p, _)| {
        matches!(tree.local_name(*p), "fieldset" | "audio" | "video")
            && tree.element(*p).has_namespace(&css::Atom::from(HTML))
    })
}

/// Вычисленный `writing-mode`; прочие слова — `horizontal-tb`.
fn computed_writing_mode(style: &ComputedStyle) -> ValueId {
    use ValueId::{HorizontalTb, SidewaysLr, SidewaysRl, VerticalLr, VerticalRl};
    match style.get(PropertyId::WritingMode) {
        Some(Value::Ident(id @ (VerticalRl | VerticalLr | SidewaysRl | SidewaysLr))) => *id,
        _ => HorizontalTb,
    }
}

/// `!HTMLSelectElement::UsesMenuList()`.
fn is_list_box<T: StyleTree>(tree: &T, el: &T::Element<'_>) -> bool {
    let mut caches = SelectorCaches::default();
    let mut cx = MatchingContext::new(
        MatchingMode::Normal,
        None,
        &mut caches,
        tree.quirks_mode(),
        NeedsSelectorFlags::No,
        MatchingForInvalidation::No,
    );
    el.match_non_ts_pseudo_class(&css::PseudoClass::ListBox, &mut cx)
}

/// Часть `StyleAdjuster`: блокификация `display` (корень, вне потока, `float`, элемент
/// блокифицирующего родителя), поправки `overflow` и по типу HTML-элемента. Флаги — элемент
/// блокифицирующего родителя раскладки (не `display: contents`, не вне потока) —
/// `IsFlexOrGridOrCustomItem`; стиль в поддереве `display: none` (`EnsureComputedStyle`) —
/// `IsEnsuredInDisplayNone`. У ребёнка ruby (`InlinifiesChildren`) в потоке — `float: none`,
/// строчный `display` и `IsInInlinifyingDisplay`; `inlinify` — `ShouldBeInlinified`.
/// Последней — поправка темой (`theme`).
fn adjust(style: &mut ComputedStyle, local_name: &str, place: &Place, enabled: &dyn Fn(&str) -> bool) {
    let &Place { is_root, mathml, inlinify, in_none, blockify: item, parent_mode, widget } = place;
    // `css_identifier_value_mappings.h`: вычисленные `-webkit-flex` и `-webkit-inline-flex` —
    // `flex` и `inline-flex`, заданное значение остаётся словом с префиксом.
    let flex = match style.get(PropertyId::Display) {
        Some(Value::Ident(ValueId::WebkitFlex)) => Some(ValueId::Flex),
        Some(Value::Ident(ValueId::WebkitInlineFlex)) => Some(ValueId::InlineFlex),
        _ => None,
    };
    if let Some(id) = flex {
        style.put(PropertyId::Display, Some(Value::Ident(id)));
    }
    // `StyleResolver::ApplyProperties`: `IsDisplayInlineType` до блокификации; по умолчанию —
    // `true` (computed_style_extra_fields.json5), задаётся только `false`.
    if !is_display_inline_type(style) {
        style.set_extra("IsOriginalDisplayInlineType", ValueId::False);
    }
    if in_none {
        style.set_flag("IsEnsuredInDisplayNone");
    }
    // `AdjustStyleForHTMLElement` (style_adjuster.cc:542, вызов :1139) — только при
    // `display != none`: `img` (:545-549) и «unbox HTML» с `display: contents` → `none`;
    // `textarea`: `overflow: visible` → `auto`.
    if !is_display(style, &[ValueId::None]) {
        if is_display(style, &[ValueId::Contents]) && UNBOXED.contains(&local_name) {
            style.put(PropertyId::Display, Some(Value::Ident(ValueId::None)));
        }
        if local_name == "textarea" {
            for p in [PropertyId::OverflowX, PropertyId::OverflowY] {
                if is_overflow(style, p, &[ValueId::Visible]) {
                    style.put(p, Some(Value::Ident(ValueId::Auto)));
                }
            }
        }
    }
    let out_of_flow = matches!(
        style.get(PropertyId::Position),
        Some(Value::Ident(ValueId::Absolute | ValueId::Fixed))
    );
    let floating = is_overflow(
        style,
        PropertyId::Float,
        &[
            ValueId::Left,
            ValueId::Right,
            ValueId::InlineStart,
            ValueId::InlineEnd,
        ],
    );
    let contents = is_display(style, &[ValueId::Contents]);
    let none = is_display(style, &[ValueId::None]);
    if !none && (is_root || (!contents && (out_of_flow || floating))) {
        blockify(style);
    }
    // `display: math` у элементов не из MathML — `block`/`inline` (style_adjuster.cc:1203-1208).
    if !none && !mathml {
        match style.get(PropertyId::Display) {
            Some(Value::Ident(ValueId::Math)) => {
                style.put(PropertyId::Display, Some(Value::Ident(ValueId::Inline)));
            }
            Some(Value::List(_, l))
                if l.iter().any(|v| matches!(v, Value::Ident(ValueId::Math))) =>
            {
                style.put(PropertyId::Display, Some(Value::Ident(ValueId::Block)));
            }
            _ => {}
        }
    }
    if !none && !contents && item {
        blockify(style);
        if !out_of_flow {
            style.set_flag("IsFlexOrGridOrCustomItem");
        }
    }
    if !none && inlinify && !out_of_flow {
        if floating {
            style.put(PropertyId::Float, Some(Value::Ident(ValueId::None)));
        }
        style.set_flag("IsInInlinifyingDisplay");
        if let Some(d) = style.get(PropertyId::Display).and_then(equivalent_inline) {
            style.put(PropertyId::Display, Some(d));
        }
    }
    // Строчный элемент со своим `writing-mode` (style_adjuster.cc:826; не у псевдоэлементов).
    if !local_name.is_empty()
        && is_display(style, &[ValueId::Inline])
        && parent_mode.is_some_and(|m| m != computed_writing_mode(style))
    {
        style.put(PropertyId::Display, Some(Value::Ident(ValueId::InlineBlock)));
    }
    adjust_overflow(style, enabled("SingleAxisScrollContainers"));
    theme::adjust(style, widget, enabled);
}

/// Объявление в каскаде: ключ, источник, longhand (для `all` — каждый из его развёртки),
/// объявление и адрес таблицы.
type Decl<'a> = (
    Priority,
    Origin,
    PropertyId,
    &'a css::Declaration,
    Option<&'a str>,
);

/// Объявления элемента: longhand-ы и пользовательские свойства.
#[derive(Default)]
struct Decls<'a> {
    std: Vec<Decl<'a>>,
    custom: Vec<(Priority, Origin, &'a css::CustomDeclaration, Option<&'a str>)>,
}

/// Развёртка `all` в каскаде (`ExpandCascade`, `IsInAllExpansion`, cascade_expansion.cc):
/// все видимые странице longhand-ы с `affected_by_all` (без `direction`, `unicode-bidi`),
/// признаки — те же, что при разборе. Объявление `all` хранится в блоке одним (как в Blink) и
/// разворачивается с ключом самого объявления.
fn all_expansion(enabled: &dyn Fn(&str) -> bool) -> impl Iterator<Item = PropertyId> + '_ {
    PropertyId::all().filter(move |p| {
        !p.is_alias() && p.is_longhand() && p.affected_by_all() && p.is_web_exposed(enabled)
    })
}

/// `tree_order` — шаг области (`Priority::tree_order`); `layer` — место слоя для обычных и
/// важных объявлений; `order` — порядок правила;
/// `enabled` — признаки для развёртки `all`; `pseudo` ограничивает свойства правила.
fn push<'a>(
    out: &mut Decls<'a>,
    enabled: &dyn Fn(&str) -> bool,
    pseudo: Option<Pseudo>,
    block: &'a DeclarationBlock,
    origin: Origin,
    (attached, hint, base): (bool, bool, Option<&'a str>),
    (tree_order, layer, specificity, proximity, order): (u16, (u16, u16), u32, u16, u32),
) {
    // У UA и пользователя контекст не учитывается (их правила — во всех областях).
    let tree_order = if origin == Origin::Author { tree_order } else { 0 };
    let priority = |important: bool| Priority {
        level: level(origin, important, hint),
        tree_order: if important { tree_order ^ 0xFFFF } else { tree_order },
        attached,
        layer: if important { layer.1 } else { layer.0 },
        specificity,
        proximity,
        order,
    };
    let allowed = |p| pseudo.is_none_or(|e| e.allows(p, origin));
    for d in block.declarations() {
        let prop = d.property.resolve();
        if prop == PropertyId::All {
            for p in all_expansion(enabled).filter(|p| allowed(*p)) {
                out.std.push((priority(d.important), origin, p, d, base));
            }
        } else if allowed(prop) {
            out.std.push((priority(d.important), origin, prop, d, base));
            // `ApplyWideOverlapping`: части `border-image` младше `-webkit-border-image` — из него.
            if prop == PropertyId::WebkitBorderImage {
                let parts = PropertyId::BorderImage.longhands().iter();
                out.std.extend(parts.map(|&p| (priority(d.important), origin, p, d, base)));
            }
        }
    }
    for d in block.custom_properties() {
        out.custom.push((priority(d.important), origin, d, base));
    }
}

/// Значение победителя для `prop`: проход сверху вниз; `revert` отбрасывает объявления своего
/// источника (§7.3.3), `revert-layer` — своего слоя (§7.3.4); значение с подстановкой
/// разрешается (`resolver`), CSS-wide слово после подстановки действует как заданное.
/// Затем вычисление: сначала `font-size` (база `em` остальных), потом длины прочих свойств.
/// `container` — размер контейнера для `cq*` по оси (`true` — ширина), `keyword` — цвет слов документа.
/// `animated` — второй проход: не заданные каскадом свойства остаются от базового стиля, значения
/// анимированных (`tracks`) считаются перед вычислением зависящих от них. `locked` — уже
/// подставленные значения (`locked_values`).
#[allow(clippy::too_many_arguments)]
fn apply<'a>(
    decls: &[Decl<'a>],
    parent: &ComputedStyle,
    root_font: Option<f64>,
    mut resolver: Resolver<'a, '_>,
    inputs: &Inputs<'_>,
    container: &dyn Fn(bool) -> Option<f64>,
    keyword: ColorKeyword<'_>,
    animated: Option<Animated<'_, 'a>>,
    locked: &[Locked],
) -> ComputedStyle {
    let (media, fonts) = (inputs.media, inputs.fonts);
    let (metrics, parent_arc, root) = (inputs.metrics, inputs.parent, inputs.root);
    let mut style = if inputs.highlight {
        ComputedStyle {
            base: None,
            ..parent.clone()
        }
    } else {
        parent.child(inputs.initial)
    };
    // Стиль по умолчанию второго прохода; размер шрифта каскад считает заново от родителя.
    let start = animated.map(|(base, _)| {
        let start = std::mem::replace(&mut style, base.clone());
        style.font_size = start.font_size;
        if style.no_content {
            // Каскадное `none` до `adjust_content`: она пройдёт и по этому стилю.
            style.put_no_content();
        }
        start
    });
    // Победители: `None` — начальное значение не перенесено; контекст разбора — по источнику
    // объявления (повторный разбор вычисленного `calc()`).
    let mut won: Vec<(PropertyId, Option<Value>, Context<'_>)> = Vec::new();
    let mut done = vec![false; PropertyId::COUNT];
    let mut skip = vec![Skip::None; PropertyId::COUNT];
    let mode = writing_mode(decls, parent);
    let mut author = 0u8;
    let mut quirks = 0u8;
    let mut webkit_border = None;
    for (at, &(p, origin, prop, d, base)) in decls.iter().enumerate().rev() {
        let prop = crate::logical::physical(prop, mode);
        let i = prop.index();
        let layer = (p.level, p.attached, p.layer);
        if done[i] || skip[i].skips(origin, layer) {
            continue;
        }
        if animated.is_some() && animation_property(prop) {
            continue;
        }
        let wide = d.property.resolve() == PropertyId::WebkitBorderImage;
        let substituted;
        let value = match &d.value {
            Value::Unparsed(_) | Value::PendingSubstitution(..) => {
                // Недействительно при вычислении — как `unset` (CSS Variables 1 §3.1).
                substituted = match locked.iter().find(|(i, _)| *i == at) {
                    Some((_, v)) => v.clone(),
                    None => resolver.substitute(if wide { PropertyId::WebkitBorderImage } else { prop }, &d.value, origin, mode),
                }
                .unwrap_or(Value::Ident(ValueId::Unset));
                &substituted
            }
            v => v,
        };
        let v = match value {
            Value::Ident(ValueId::Revert) => {
                skip[i] = Skip::Origin(origin);
                continue;
            }
            Value::Ident(ValueId::RevertLayer) => {
                skip[i] = Skip::Layer(layer);
                continue;
            }
            // Заданный размер шрифта наследуется вместе со значением (`inherit_from`).
            Value::Ident(ValueId::Inherit) if prop == PropertyId::FontSize => None,
            // `Content::ApplyInherit` пуст: остаётся начальное значение.
            Value::Ident(ValueId::Inherit) if prop == PropertyId::Content => None,
            Value::Ident(ValueId::Inherit) => {
                let mut taken = inputs.reads.inherits.borrow_mut();
                if !prop.inherited() && !taken.contains(&prop) {
                    taken.push(prop);
                }
                inherited(prop, parent)
            }
            Value::Ident(ValueId::Initial) if prop == PropertyId::FontSize => {
                Some(Some(Value::Ident(ValueId::Medium)))
            }
            Value::Ident(ValueId::Initial | ValueId::Unset) if line_width(prop) => {
                Some(Some(initial_line_width(inputs.zoom)))
            }
            // Начальный цвет — по схеме: её знает вычисление (`Env::compute`).
            v @ Value::Ident(ValueId::Initial) if prop == PropertyId::Color => Some(Some(v.clone())),
            Value::Ident(ValueId::Initial) => Some(initial_value(prop)),
            Value::Ident(ValueId::Unset) => None,
            // `color: currentcolor` — как `inherit` (CSS Color 4 §6.4).
            Value::Ident(ValueId::Currentcolor) if prop == PropertyId::Color => {
                inherited(prop, parent)
            }
            // Системный шрифт: размер — при вычислении `font-size`, семейство — имя платформы,
            // прочие longhand-ы — начальные (`StyleBuilderConverter`, `IsPendingSystemFontValue`).
            Value::PendingSystemFont(id) if prop == PropertyId::FontFamily => {
                Some(Some(Value::List(
                    css::Sep::Comma,
                    vec![Value::FamilyName(system_font(*id, inputs).family)],
                )))
            }
            Value::PendingSystemFont(_) if prop != PropertyId::FontSize => {
                Some(initial_value(prop))
            }
            // Своего места у `-webkit-border-image` нет: от него — части и ширины рамки.
            v if prop == PropertyId::WebkitBorderImage => {
                webkit_border = Some((v.clone(), resolver.context(origin)));
                None
            }
            v if wide => Some(match border_image_part(prop, v) {
                Some(part) => Some(resolve_urls(part, base)),
                None => initial_value(prop),
            }),
            v => Some(Some(resolve_urls(v, base))),
        };
        done[i] = true;
        if prop == PropertyId::Interactivity && v.is_some() && *value != Value::Ident(ValueId::Inherit) {
            inputs.reads.interactivity.set(true);
        }
        // `Color::Apply…`: `inherit` и `unset` оставляют признак родителя.
        if inputs.highlight && prop == PropertyId::Color && v.is_some() && *value != Value::Ident(ValueId::Inherit) {
            let current = *value == Value::Ident(ValueId::Currentcolor);
            style.set_extra("ColorIsCurrentColor", if current { ValueId::True } else { ValueId::False });
        }
        // `CollectFlags`/`SetComputedStyleFlagsFromAuthorFlags`: победитель автора (не подсказка)
        // у свойств фона, рамки и скруглений.
        if origin == Origin::Author && p.level != level(Origin::Author, false, true) {
            author |= author_flags(prop);
        }
        // `ConvertQuirkyLength`: литерал `__qem`; `inherit` копирует `Length` с признаком.
        quirks |= match value {
            Value::Numeric(_, Unit::QUIRKY_EMS) => margin_bit(prop),
            Value::Ident(ValueId::Inherit) => margin_bit(prop) & parent.margin_quirks,
            _ => 0,
        };
        // `None` — `unset`: значение по умолчанию уже в `style`.
        if let Some(v) = v {
            style.set_url_base(
                prop,
                match value {
                    Value::Ident(ValueId::Inherit) => parent.url_base(prop),
                    _ => base.filter(|_| v.as_ref().is_some_and(has_url)),
                },
            );
            won.push((prop, v, resolver.context(origin)));
        } else if let Some(start) = &start
            && prop != PropertyId::FontSize
        {
            won.push((prop, start.get(prop).cloned(), resolver.context(origin)));
        }
    }
    if !done[PropertyId::Color.index()] && implicit_color(inputs) {
        let initial = Some(Value::Ident(ValueId::Initial));
        won.push((PropertyId::Color, initial, resolver.context(Origin::UserAgent)));
    }
    let mut tracks = match (&start, animated) {
        (Some(start), Some((_, steps))) => tracks(steps, decls, mode, &mut |p, v| {
            keyframe(&mut resolver, decls, (p, mode), v, (parent, start), inputs)
        }),
        _ => Vec::new(),
    };
    if !tracks.is_empty() {
        if tracks.iter().any(|t| t.prop == PropertyId::Interactivity) {
            inputs.reads.interactivity.set(true);
        }
        won.retain(|(p, ..)| tracks.iter().all(|t| t.prop != *p));
    }
    let author_ctx = resolver.context(Origin::Author);
    match resolver.into_vars() {
        Some(v) => style.vars = Arc::new(v),
        // Второй проход начат с набора базового стиля.
        None => style.vars = parent.vars.clone(),
    }
    for (bit, flag) in AUTHOR_FLAGS {
        if author & bit != 0 {
            style.set_flag(flag);
        }
    }
    let parent_font = f64::from(parent.font_size.specified);
    let mut b = Bases {
        font: parent_font,
        // `rem` в `font-size` корня — от начального размера (размер родителя корня).
        root_font: root_font.unwrap_or(parent_font),
        vw: media.viewport_width,
        vh: media.viewport_height,
        // У `font-size` единицы шрифта — от шрифта родителя (`FontSizes` родителя).
        units: FontUnits::of(metrics, parent_arc),
        root_units: FontUnits::of(metrics, root.unwrap_or(parent_arc)),
        // `LineHeightSize` строится от стиля родителя; свой `line-height` — после его
        // вычисления (`StyleResolverState::UpdateLineHeight`).
        lh: LineBase::of(parent, fonts, || FontUnits::of(metrics, parent_arc)),
        root_lh: root.map_or_else(
            || LineBase::of(parent, fonts, || FontUnits::of(metrics, parent_arc)),
            |r| LineBase::of(r, fonts, || FontUnits::of(metrics, r)),
        ),
        containers: ContainerUnits::new(container, mode.is_vertical()),
    };
    let base = animated.map(|(base, _)| base);
    if let Some(t) = take_track(&mut tracks, PropertyId::FontFamily) {
        let under = base.and_then(|s| s.get(PropertyId::FontFamily));
        if let Some(v) = t.value(under, &|| Color::BLACK, &|v, _| Some(v.clone())) {
            won.push((PropertyId::FontFamily, Some(v), author_ctx));
        }
    }
    // Семейство — до размера: `medium` ключевых слов и пересчёт при смене `monospace`.
    if let Some((_, v, _)) = won.iter().find(|(p, ..)| *p == PropertyId::FontFamily) {
        style.put(PropertyId::FontFamily, v.clone());
    }
    let (mono, parent_mono) = (is_monospace(&style), is_monospace(parent));
    let size_won = won.iter().position(|(p, ..)| *p == PropertyId::FontSize);
    if let Some(at) = size_won {
        let (_, v, _) = won.swap_remove(at);
        // Невычислимое значение — как `unset`: остаётся унаследованный размер.
        let size = match v {
            Some(Value::PendingSystemFont(id)) => Some(FontSize {
                specified: system_font(id, inputs).size,
                absolute: true,
                keyword: 0,
            }),
            v => v.and_then(|v| font_size(&v, parent.font_size, &b, media, fonts, mono)),
        };
        if let Some(size) = size {
            style.font_size = size;
        }
    }
    style.font_size = generic_family_change(style.font_size, parent_mono, mono, media, fonts);
    // css_font_size_interpolation_type.cc: нижележащее — заданный размер, проценты — от размера
    // родителя; с процентом размер абсолютен, только если абсолютен у родителя.
    if let Some((t, s)) = take_track(&mut tracks, PropertyId::FontSize).zip(base) {
        let px = |n: f32| Value::Numeric(f64::from(n), Unit::Length("px"));
        let size = |v: &Value| font_size(v, parent.font_size, &b, media, fonts, mono);
        let v = t.value(Some(&px(s.font_size.specified)), &|| Color::BLACK, &|v, ctx| match v {
            Value::Numeric(..) | Value::Math(_) => Some(computed(PropertyId::FontSize, v, &b, ctx)),
            v => size(v).map(|s| px(s.specified)),
        });
        let applied = v.and_then(|v| {
            let length = matches!(v, Value::Numeric(_, Unit::Length(_)));
            size(&v).map(|s| FontSize {
                absolute: length || parent.font_size.absolute,
                ..s
            })
        });
        style.font_size = applied.unwrap_or(s.font_size);
    }
    if animated.is_some() || style.font_size != parent.font_size {
        style.put(
            PropertyId::FontSize,
            Some(font_value(style.font_size, fonts)),
        );
    }
    b.font = f64::from(style.font_size.specified);
    b.root_font = root_font.unwrap_or(b.font);
    let computed_font = computed_font_size(style.font_size, fonts);
    // Схема — до цветов (`color-scheme` — свойство высокого приоритета).
    let mut scheme = won
        .iter()
        .position(|(p, ..)| *p == PropertyId::ColorScheme)
        .map(|at| won.swap_remove(at).1);
    if let Some(t) = take_track(&mut tracks, PropertyId::ColorScheme) {
        let under = base.and_then(|s| s.get(PropertyId::ColorScheme));
        scheme = t.value(under, &|| Color::BLACK, &|v, _| Some(v.clone())).map(Some).or(scheme);
    }
    if let Some(v) = scheme {
        style.put(PropertyId::ColorScheme, v);
        inputs.colors.schemes.apply(&mut style);
    }
    let dark = style.dark_scheme();
    let keyword = |id| keyword(id, dark);
    let value = |p: PropertyId, v: Value, ctx: &Context<'_>, b: &Bases| {
        let colors = Env { dark, keyword: &keyword, bases: Some(b) };
        match p {
            PropertyId::LineHeight => line_height(&v, b, computed_font, ctx),
            p if alpha(p) => opacity(&v, b),
            PropertyId::Content => pseudo::content(image_computed(computed(p, &v, b, ctx), b, &colors)),
            p if font::handles(p) => font::computed(p, &v, b, parent),
            PropertyId::Color => match colors.compute(computed(p, &v, b, ctx)) {
                // Ветвь `light-dark()`: `color: currentcolor` — как `inherit`.
                Value::Ident(ValueId::Currentcolor) => {
                    parent.get(p).cloned().unwrap_or(Value::Ident(ValueId::Canvastext))
                }
                v => from_parent(v, parent, dark),
            },
            p if color_valued(p) => colors.compute(computed(p, &v, b, ctx)),
            PropertyId::Filter | PropertyId::BackdropFilter => filter_computed(computed(p, &v, b, ctx), &colors),
            p if image_slice(p) => slice_computed(&v, b, ctx),
            p if image_valued(p) => image_computed(computed(p, &v, b, ctx), b, &colors),
            p if line_width(p) => border_width(computed(p, &v, b, ctx), inputs.zoom, line_width_max(p)),
            PropertyId::OutlineOffset => outline_offset(computed(p, &v, b, ctx), inputs.zoom),
            p if crate::svg::handles(p) => crate::svg::computed(p, &v, b, ctx),
            // `Resize::ApplyValue` (`TextAreasAreResizable` по умолчанию включено).
            PropertyId::Resize => match computed(p, &v, b, ctx) {
                Value::Ident(ValueId::Auto | ValueId::InternalTextareaAuto) => Value::Ident(ValueId::Both),
                v => v,
            },
            _ => grid::computed(p, computed(p, &v, b, ctx)),
        }
    };
    // Анимированные свойства фазы `of`; итог — биты полей (`margin_bit`), чей признак quirk снят.
    let animate = |style: &mut ComputedStyle, b: &Bases, of: &dyn Fn(PropertyId) -> bool| {
        let mut margins = 0u8;
        for t in tracks.iter().filter(|t| of(t.prop)) {
            let p = t.prop;
            // Цвет считается от `color` этого же стиля (он анимирован раньше прочих).
            let single_color = animates_as_color(p);
            let resolved = |v: Value| if single_color { frame_color(style, v) } else { v };
            // Кадр не округляется и не зажимается: это делает применение итога.
            let frame = |v: &Value, ctx: &Context<'_>| {
                Some(match p {
                    p if alpha(p) => opacity_number(v, b),
                    PropertyId::LineHeight => computed(p, v, b, ctx),
                    p if gap_rule_width(p) => auto_widths(computed(p, v, b, ctx), inputs.zoom),
                    p if line_width(p) || p == PropertyId::OutlineOffset || image_slice(p) => computed(p, v, b, ctx),
                    // Функция от `currentcolor` — от `color` самого элемента, не родителя
                    // (`ResolveCurrentColor`, css_color_interpolation_type.cc:26).
                    PropertyId::Color => match (Env { dark, keyword: &keyword, bases: Some(b) }).compute(computed(p, v, b, ctx)) {
                        Value::Ident(ValueId::Currentcolor) => value(p, v.clone(), ctx, b),
                        v => resolved(v),
                    },
                    p => resolved(value(p, v.clone(), ctx, b)),
                })
            };
            let under = base.and_then(|s| s.get(p));
            let color = under.filter(|_| single_color).map(|v| resolved(v.clone()));
            let shown = t.value(color.as_ref().or(under), &|| text_color(style), &frame);
            if let Some(v) = shown {
                let v = match p {
                    p if gap_rule_width(p) => animated_rule_width(v, inputs.zoom),
                    // `CSSImageSliceInterpolationType`: число среза при анимации дробное.
                    p if image_slice(p) => v,
                    p => value(p, v, &author_ctx, b),
                };
                style.put(p, Some(v));
                style.set_url_base(p, None);
                margins |= margin_bit(p);
            }
        }
        margins
    };
    // Свойства шрифта — до прочих (высокий приоритет Blink): по ним выбирается первичный шрифт,
    // чьи метрики — база `ex`, `ch`, `cap`, `ic` остальных свойств.
    let (font_props, rest): (Vec<_>, Vec<_>) =
        won.into_iter().partition(|(p, ..)| defines_font(*p));
    // Свойства шрифта наследуются: без своих шрифт тот же, что у родителя.
    let own_font = size_won.is_some() || !font_props.is_empty() || animated.is_some();
    for (p, v, ctx) in font_props {
        style.put(p, v.map(|v| value(p, v, &ctx, &b)));
    }
    animate(&mut style, &b, &defines_font);
    let mut own_arc = None;
    if metrics.is_some() && own_font {
        let own = Arc::new(style.clone());
        b.units = FontUnits::of(metrics, &own);
        if root.is_none() {
            b.root_units = FontUnits::of(metrics, &own);
        }
        own_arc = Some(own);
    }
    let (line, rest): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .partition(|(p, ..)| *p == PropertyId::LineHeight);
    for (p, v, ctx) in line {
        style.put(p, v.map(|v| value(p, v, &ctx, &b)));
    }
    animate(&mut style, &b, &|p| p == PropertyId::LineHeight);
    // Шрифт стиля — свой при своих свойствах шрифта, иначе родителя (то же семейство и размер).
    let font_of = own_arc.as_ref().unwrap_or(parent_arc);
    b.lh = LineBase::of(&style, fonts, || FontUnits::of(metrics, font_of));
    if root.is_none() {
        b.root_lh = LineBase::of(&style, fonts, || FontUnits::of(metrics, font_of));
    }
    for (p, v, ctx) in rest {
        style.put(p, v.map(|v| value(p, v, &ctx, &b)));
    }
    // `MapNinePieceImage`: длина ширины `-webkit-border-image` — ещё и ширина рамки, если своей
    // каскад не задаёт (`ApplyMatchResult` идёт позже и её перекрывает); поле — `int`, без
    // подъёма до 1, как в `ConvertBorderWidth`.
    if let Some((v, ctx)) = &webkit_border
        && let Some(Value::List(_, sides)) = border_image_part(PropertyId::BorderImageWidth, v)
    {
        let widths = [PropertyId::BorderTopWidth, PropertyId::BorderRightWidth, PropertyId::BorderBottomWidth, PropertyId::BorderLeftWidth];
        for (n, p) in widths.into_iter().enumerate() {
            // Опущенные стороны: правая — верхняя, нижняя — верхняя, левая — правая.
            let side = sides.get(n).or_else(|| sides.get(n.saturating_sub(2))).unwrap_or(&sides[0]);
            if !done[p.index()]
                && tracks.iter().all(|t| t.prop != p)
                && let Value::Numeric(n, Unit::Length(_)) = computed(p, side, &b, ctx)
            {
                let z = f64::from(inputs.zoom);
                style.put(p, Some(px((n * z).trunc() / z)));
            }
        }
    }
    if tracks.iter().any(|t| t.prop == PropertyId::Color) {
        animate(&mut style, &b, &|p| p == PropertyId::Color);
    }
    quirks &= !animate(&mut style, &b, &|p| {
        !defines_font(p) && !matches!(p, PropertyId::LineHeight | PropertyId::Color)
    });
    style.margin_quirks = quirks;
    style
}

/// Системный шрифт слова: заданный платформой или по умолчанию.
fn system_font(id: ValueId, inputs: &Inputs<'_>) -> SystemFont {
    inputs
        .system_fonts
        .get(&id)
        .cloned()
        .unwrap_or_else(|| default_system_font(id, inputs.media, inputs.fonts))
}

/// `CopyHighlightPropertiesFrom` (computed_style_base.cc.tmpl): у подсветки от стиля хозяина
/// берутся поля с `highlight_style_comes_from_originating_element` — шрифт (`font`), переменные,
/// свойства с этим флагом в css_properties.json5 (`line-height`, `writing-mode`,
/// `forced-color-adjust`…) и `InForcedColorsMode`, `DarkColorScheme` (computed_style_extra_fields
/// .json5); прочее — от родителя подсветки.
fn copy_highlight_properties(parent: &ComputedStyle, host: &ComputedStyle) -> ComputedStyle {
    let mut s = parent.clone();
    for p in PropertyId::all() {
        if !p.is_alias() && p.is_longhand() && (defines_font(p) || p.highlight_from_originating())
        {
            s.put(p, host.get(p).cloned());
        }
    }
    for name in ["InForcedColorsMode", "DarkColorScheme"] {
        s.copy_extra(name, host);
    }
    s.font_size = host.font_size;
    s.vars = host.vars.clone();
    s
}

/// `ColorIsCurrentColor` стиля подсветки: `color` не задан ни ей, ни её родителями или задан
/// `currentcolor`. Начальное значение поля — `true`; у стилей элементов каскад его не ведёт.
fn color_is_current(style: &ComputedStyle) -> bool {
    !matches!(style.extra("ColorIsCurrentColor"), Some(Value::Ident(ValueId::False)))
}

/// Свойство шрифта (`font: true`, `priority: 1` в css_properties.json5) или его ориентации
/// (`writing-mode`, `text-orientation`): вычисляется до свойств с длинами.
fn defines_font(p: PropertyId) -> bool {
    p.name().starts_with("font-")
        || matches!(
            p.name(),
            "-webkit-locale"
                | "-webkit-font-smoothing"
                | "text-rendering"
                | "text-spacing-trim"
                | "writing-mode"
                | "text-orientation"
        )
}

/// Свойства с `StyleBuilderConverter::ConvertAlpha`.
fn alpha(p: PropertyId) -> bool {
    use PropertyId as P;
    matches!(p, P::Opacity | P::FillOpacity | P::StrokeOpacity | P::StopOpacity | P::FloodOpacity)
}

/// Свойство со значением `<image>`.
pub(crate) fn image_valued(p: PropertyId) -> bool {
    matches!(
        p,
        PropertyId::BackgroundImage
            | PropertyId::ListStyleImage
            | PropertyId::BorderImageSource
            | PropertyId::MaskImage
            | PropertyId::WebkitMaskBoxImageSource
    )
}

/// Флаги `ComputedStyle` по свойствам победителей автора.
const AUTHOR_FLAGS: [(u8, &str); 3] = [
    (1, "HasAuthorBackground"),
    (2, "HasAuthorBorder"),
    (4, "HasAuthorBorderRadius"),
];

/// `CSSProperty::kBackground`/`kBorder`/`kBorderRadius` (`is_background`, `is_border`,
/// `is_border_radius` в css_properties.json5) физического longhand-а.
fn author_flags(p: PropertyId) -> u8 {
    use PropertyId as P;
    match p {
        P::BackgroundAttachment
        | P::BackgroundClip
        | P::BackgroundColor
        | P::BackgroundImage
        | P::BackgroundOrigin
        | P::BackgroundPositionX
        | P::BackgroundPositionY
        | P::BackgroundSize => 1,
        P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomLeftRadius
        | P::BorderBottomRightRadius => 2 | 4,
        P::BorderTopColor
        | P::BorderTopStyle
        | P::BorderTopWidth
        | P::BorderRightColor
        | P::BorderRightStyle
        | P::BorderRightWidth
        | P::BorderBottomColor
        | P::BorderBottomStyle
        | P::BorderBottomWidth
        | P::BorderLeftColor
        | P::BorderLeftStyle
        | P::BorderLeftWidth
        | P::BorderImageOutset
        | P::BorderImageRepeat
        | P::BorderImageSlice
        | P::BorderImageSource
        | P::BorderImageWidth => 2,
        _ => 0,
    }
}

/// Есть ли в значении `url()`.
fn has_url(v: &Value) -> bool {
    match v {
        Value::Function(css::ValueId::Url, _) => true,
        Value::Function(_, items) | Value::List(_, items) => items.iter().any(has_url),
        _ => false,
    }
}

/// `url()` в значении — абсолютный адрес от адреса таблицы (`ComputedStyleUtils::
/// ValueForImage`/`CSSURIValue::ComputedCSSValue`); без адреса или при неудаче — как есть.
pub(crate) fn resolve_urls(v: &Value, base: Option<&str>) -> Value {
    let Some(base) = base else {
        return v.clone();
    };
    match v {
        Value::Function(css::ValueId::Url, args) => match args.as_slice() {
            [Value::String(s)] => {
                let abs = untra_url::Url::join(&untra_url::Url::parse(base), s);
                if abs.is_valid() {
                    Value::Function(
                        css::ValueId::Url,
                        vec![Value::String(abs.as_str().to_owned())],
                    )
                } else {
                    v.clone()
                }
            }
            _ => v.clone(),
        },
        Value::List(sep, items) => Value::List(
            *sep,
            items.iter().map(|i| resolve_urls(i, Some(base))).collect(),
        ),
        Value::Function(f, args) => Value::Function(
            *f,
            args.iter().map(|i| resolve_urls(i, Some(base))).collect(),
        ),
        _ => v.clone(),
    }
}

/// Вычисленные изображения (`StyleResolverState::ResolveGradients`): `light-dark()` — ветвь схемы
/// (`none` в ней — `image(transparent)`), у градиентов цвета остановок — `Env::compute`, углы —
/// `deg`, позиции `at` — `ResolvePosition`; то же внутри `image-set()`, разрешения там — `dppx`
/// (`ComputeResolution`, style_image_computed_css_value_builder.cc). Прочие функции не трогаются.
fn image_computed(v: Value, b: &Bases, colors: &Env<'_>) -> Value {
    match v {
        Value::List(sep, l) => Value::List(
            sep,
            l.into_iter().map(|i| image_computed(i, b, colors)).collect(),
        ),
        Value::Function(ValueId::LightDark, args) => match colors.branch(&args) {
            Some(Value::Ident(ValueId::None)) => {
                let transparent = css::Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
                Value::Function(ValueId::Image, vec![Value::Color(transparent)])
            }
            Some(v) => image_computed(v.clone(), b, colors),
            None => Value::Function(ValueId::LightDark, args),
        },
        Value::Function(ValueId::ImageSet, args) => {
            let option = |v: Value| match v {
                Value::List(sep, l) => {
                    Value::List(sep, l.into_iter().map(|i| resolution(image_computed(i, b, colors), b)).collect())
                }
                v => image_computed(v, b, colors),
            };
            Value::Function(ValueId::ImageSet, args.into_iter().map(option).collect())
        }
        Value::Function(f, args) if f.name().ends_with("-gradient") => Value::Function(
            f,
            args.into_iter()
                .map(|a| match a {
                    Value::List(sep, items) => {
                        let at = items
                            .iter()
                            .position(|i| matches!(i, Value::Ident(id) if id.name() == "at"));
                        Value::List(
                            sep,
                            items
                                .into_iter()
                                .enumerate()
                                .map(|(n, i)| match at {
                                    Some(k) if n > k && n <= k + 2 => gradient_position(&i, b),
                                    _ => gradient_leaf(i, b, colors),
                                })
                                .collect(),
                        )
                    }
                    a => gradient_leaf(a, b, colors),
                })
                .collect(),
        ),
        v => v,
    }
}

fn gradient_leaf(v: Value, b: &Bases, colors: &Env<'_>) -> Value {
    match v {
        Value::List(sep, l) => {
            Value::List(sep, l.into_iter().map(|i| gradient_leaf(i, b, colors)).collect())
        }
        v @ (Value::Numeric(_, Unit::Angle(_)) | Value::Math(_)) => gradient_angle(&v, b),
        v => colors.compute(v),
    }
}

/// Часть `border-image`, заданная значением `-webkit-border-image` (`MapNinePieceImage`): срез,
/// ширина и вынос — по месту в списке через `/`, пропущенная раньше сдвигает следующие.
fn border_image_part(prop: PropertyId, v: &Value) -> Option<&Value> {
    let Value::List(_, items) = v else { return None };
    let sides = items.iter().find_map(|i| match i {
        Value::List(css::Sep::Slash, l) => Some(l.as_slice()),
        Value::List(_, l) if !matches!(l[0], Value::Ident(_)) => Some(std::slice::from_ref(i)),
        _ => None,
    });
    match prop {
        PropertyId::BorderImageSource => items.iter().find(|i| !matches!(i, Value::List(..))),
        PropertyId::BorderImageSlice => sides?.first(),
        PropertyId::BorderImageWidth => sides?.get(1),
        PropertyId::BorderImageOutset => sides?.get(2),
        _ => items.iter().find(|i| matches!(i, Value::List(css::Sep::Space, l) if matches!(l[0], Value::Ident(_)))),
    }
}

fn image_slice(p: PropertyId) -> bool {
    matches!(p, PropertyId::BorderImageSlice | PropertyId::WebkitMaskBoxImageSlice)
}

/// `ConvertBorderImageSliceSide`: `calc()` сведён к числу или проценту не меньше 0, число — целое.
fn slice_computed(v: &Value, b: &Bases, ctx: &Context<'_>) -> Value {
    if let Value::List(sep, l) = v {
        return Value::List(*sep, l.iter().map(|v| slice_computed(v, b, ctx)).collect());
    }
    match absolute(v, b, ctx) {
        Value::Numeric(n, Unit::Number) => Value::Numeric(n.max(0.0).round(), Unit::Number),
        Value::Numeric(n, unit) => Value::Numeric(n.max(0.0), unit),
        v => v,
    }
}

/// Свойства с `StyleBuilderConverter::ConvertBorderWidth`.
fn line_width(p: PropertyId) -> bool {
    matches!(
        p,
        PropertyId::BorderTopWidth
            | PropertyId::BorderRightWidth
            | PropertyId::BorderBottomWidth
            | PropertyId::BorderLeftWidth
            | PropertyId::OutlineWidth
            | PropertyId::ColumnRuleWidth
            | PropertyId::RowRuleWidth
    )
}

pub(crate) fn gap_rule_width(p: PropertyId) -> bool {
    matches!(p, PropertyId::ColumnRuleWidth | PropertyId::RowRuleWidth)
}

fn px(x: f64) -> Value {
    Value::Numeric(x, Unit::Length("px"))
}

/// Длина в физических px: произведение приводится к `float` (`ComputeLength<float>`), поэтому
/// повторное вычисление усечённой ширины её не меняет.
fn physical_px(n: f64, zoom: f32) -> f64 {
    f64::from((n * f64::from(zoom)) as f32)
}

/// `ClampLineWidth`: `(0, 1)` → 1, иначе целая часть вниз; `x` и итог — в физических px.
fn clamp_line_width(x: f64, max: f64) -> f64 {
    if x > 0.0 && x < 1.0 { 1.0 } else { x.floor().clamp(0.0, max) }
}

/// Длины и слова ширин — поэлементно в списке (`column-rule-width` — `GapDataList`) и `repeat()`.
fn map_widths(v: Value, f: &dyn Fn(Value) -> Value) -> Value {
    match v {
        Value::List(sep, l) => Value::List(sep, l.into_iter().map(|v| map_widths(v, f)).collect()),
        // Число повторов без единицы и `auto` не меняются.
        Value::Function(ValueId::Repeat, l) => {
            Value::Function(ValueId::Repeat, l.into_iter().map(|v| map_widths(v, f)).collect())
        }
        v => f(v),
    }
}

/// `ConvertBorderWidth` (style_builder_converter.cc:1979): `thin`/`medium`/`thick` — 1/3/5 px, и
/// длина усекаются `ClampLineWidth` (не выше `max`) в физических px, `zoom` на px CSS.
fn border_width(v: Value, zoom: f32, max: f64) -> Value {
    line_widths(v, zoom, max, f64::from(zoom))
}

/// Ширины [`border_width`] в единицах по `unit` физических px.
fn line_widths(v: Value, zoom: f32, max: f64, unit: f64) -> Value {
    let z = f64::from(zoom);
    map_widths(v, &|v| {
        let physical = match v {
            Value::Ident(ValueId::Thin) => z,
            Value::Ident(ValueId::Medium) => 3.0 * z,
            Value::Ident(ValueId::Thick) => 5.0 * z,
            Value::Numeric(n, Unit::Length("px")) => physical_px(n, zoom),
            v => return v,
        };
        px(clamp_line_width(physical, max) / unit)
    })
}

/// Ширины `repeat(auto, …)` кадра усекаются до смешивания, прочие — нет. Blink берёт усечённые
/// физические px за px CSS, и масштаб применяется второй раз (замер 157: `1.5px` при 1.5 на 0 % —
/// `2px`).
fn auto_widths(v: Value, zoom: f32) -> Value {
    let one = |v: Value| match &v {
        Value::Function(ValueId::Repeat, l) if matches!(l.first(), Some(Value::Ident(ValueId::Auto))) => {
            line_widths(v, zoom, line_width_max(PropertyId::ColumnRuleWidth), 1.0)
        }
        _ => v,
    };
    match v {
        Value::List(sep, l) => Value::List(sep, l.into_iter().map(one).collect()),
        v => one(v),
    }
}

/// Итог анимации `column-rule-width` и `row-rule-width` (`SetLengthList` минует
/// `StyleBuilder`): целая часть физических px без правила `(0, 1)` → 1.
pub(crate) fn animated_rule_width(v: Value, zoom: f32) -> Value {
    map_widths(v, &|v| match v {
        Value::Numeric(n, Unit::Length("px")) => px(physical_px(n, zoom).trunc() / f64::from(zoom)),
        v => border_width(v, zoom, line_width_max(PropertyId::ColumnRuleWidth)),
    })
}

/// `ConvertOutlineOffset`: усечение к нулю в физических px, но не до нуля. Уже усечённое
/// (наследование) остаётся как есть.
fn outline_offset(v: Value, zoom: f32) -> Value {
    let Value::Numeric(n, Unit::Length("px")) = v else { return v };
    let z = f64::from(zoom);
    let x = n * z;
    let max = line_width_max(PropertyId::OutlineOffset);
    let physical = if x.round() / z == n {
        x.round()
    } else if x.abs() < 1.0 {
        x.signum()
    } else {
        x.trunc()
    };
    px(physical.clamp(-max, max) / z)
}

/// `initial` и `unset` ширины линии: `ApplyInitial` — 3px, целая часть физических px.
fn initial_line_width(zoom: f32) -> Value {
    let z = f64::from(zoom);
    px((3.0 * z).trunc() / z)
}

/// Начальный стиль: ширины линий без объявлений — `SetZoomedInitialLineWidths`.
fn initial_style(zoom: f32) -> Arc<ComputedStyle> {
    let mut s = ComputedStyle::initial();
    let physical = clamp_line_width(f64::from(3.0 * zoom), line_width_max(PropertyId::OutlineWidth));
    let width = px(physical / f64::from(zoom));
    for p in PropertyId::all().filter(|p| line_width(*p)) {
        if s.get(p) != Some(&width) {
            Arc::make_mut(&mut s).put(p, Some(width.clone()));
        }
    }
    s
}

/// Верхняя граница ширины: `LayoutUnit::Max().ToInt()` у рамок и контура, 65535 у
/// `column-rule-width` и `row-rule-width`.
fn line_width_max(p: PropertyId) -> f64 {
    if matches!(p, PropertyId::ColumnRuleWidth | PropertyId::RowRuleWidth) {
        65535.0
    } else {
        33_554_431.0
    }
}

/// Значение родителя (`inherit`).
fn inherited(prop: PropertyId, parent: &ComputedStyle) -> Option<Option<Value>> {
    Some(parent.get(prop).cloned())
}

/// Направление и режим письма элемента для логических свойств: победители `direction` и
/// `writing-mode` среди объявлений (Blink применяет их первыми), иначе — родителя.
fn writing_mode(decls: &[Decl<'_>], parent: &ComputedStyle) -> crate::logical::Mode {
    let find = |prop: PropertyId| {
        let own = decls
            .iter()
            .rev()
            .find(|(_, _, p, d, _)| *p == prop && matches!(d.value, Value::Ident(_)))
            .and_then(|(_, _, _, d, _)| match &d.value {
                Value::Ident(id) => Some(*id),
                _ => None,
            });
        match own {
            Some(ValueId::Inherit | ValueId::Unset) | None => match parent.get(prop) {
                Some(Value::Ident(id)) => Some(*id),
                _ => None,
            },
            Some(ValueId::Initial | ValueId::Revert | ValueId::RevertLayer) => None,
            other => other,
        }
    };
    crate::logical::Mode::new(find(PropertyId::Direction), find(PropertyId::WritingMode))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Преобразование цветов в списке (`fill: url() red`, `scrollbar-color`) — на значениях
    /// напрямую.
    #[test]
    fn named_colors_inside_lists() {
        let env = Env { dark: false, keyword: &|_| None, bases: None };
        let word = Value::Ident;
        let red = Value::Color(css::named_color(ValueId::Red).unwrap());
        assert_eq!(env.compute(word(ValueId::Red)), red);
        let list = [ValueId::Red, ValueId::Auto, ValueId::Currentcolor].map(word);
        assert_eq!(
            env.compute(Value::List(css::Sep::Space, list.to_vec())),
            Value::List(css::Sep::Space, vec![red, word(ValueId::Auto), word(ValueId::Currentcolor)])
        );
        for p in [PropertyId::CaretColor, PropertyId::ScrollbarColor, PropertyId::TextShadow] {
            assert!(color_valued(p), "{}", p.name());
        }
    }

    /// Имена цветов и системные слова не пересекаются: порядок их разбора в `Env::compute` не виден.
    #[test]
    fn named_and_system_colors_do_not_overlap() {
        let both = |id: &ValueId| {
            css::named_color(*id).is_some()
                && [false, true].iter().any(|d| crate::system_color::system_color(*id, *d).is_some())
        };
        assert_eq!(ValueId::all().filter(both).map(ValueId::name).collect::<Vec<_>>(), Vec::<&str>::new());
        assert!(css::named_color(ValueId::Currentcolor).is_none());
    }

    /// `color` элемента нужен, только если в итоге есть доля `currentcolor`.
    #[test]
    fn animation_asks_for_current_color_only_when_used() {
        let calls = |p: PropertyId, from: Value, to: Value| {
            let n = std::cell::Cell::new(0);
            let d = AnimatedDecl {
                prop: p.into(),
                from: Some(from),
                to: Some(to),
                from_composite: crate::interpolate::Composite::Replace,
                to_composite: crate::interpolate::Composite::Replace,
                fraction: 0.5,
                origin: AnimationOrigin::Animation,
            };
            let current = || {
                n.set(n.get() + 1);
                Color::BLACK
            };
            assert!(stack(p, None, &[d], &current).is_some());
            n.get()
        };
        let number = |n| Value::Numeric(n, Unit::Number);
        let color = |id| Value::Color(css::named_color(id).unwrap());
        assert_eq!(calls(PropertyId::Opacity, number(0.0), number(1.0)), 0);
        assert_eq!(calls(PropertyId::BackgroundColor, color(ValueId::Red), color(ValueId::Blue)), 0);
        assert_eq!(calls(PropertyId::BackgroundColor, color(ValueId::Red), Value::Ident(ValueId::Currentcolor)), 1);
    }

    #[test]
    fn line_width_clamps_lists() {
        let px = |x| Value::Numeric(x, Unit::Length("px"));
        let v = Value::List(
            css::Sep::Space,
            vec![px(1e9), px(0.2), Value::Ident(ValueId::Thick)],
        );
        let Value::List(_, l) = border_width(v, 1.0, line_width_max(PropertyId::ColumnRuleWidth)) else {
            panic!()
        };
        assert_eq!(l, vec![px(65535.0), px(1.0), px(5.0)]);
    }
}
