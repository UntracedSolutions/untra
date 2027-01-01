//! Вычисленные стили документа (ADR 040, задача 4): `style::StyleTree` над деревом DOM,
//! таблица `Styles` документа из `<style>` и атрибутов `style`, инвалидация по версии дерева
//! и вычисленный стиль элемента в порядке `getComputedStyle` (`computed_text`).
//!
//! Плотный индекс — номер элемента документа в порядке плоского дерева ([`flat_tree`]). Данные элементов (имя, `id`, `class`, разобранный
//! `style`) и таблицы `<style>` пересобираются, когда меняется версия дерева
//! (`node::style_version`: вставка, удаление, атрибуты, данные подключённых узлов — в том числе текст
//! `<style>`, состояние форм, цель `:target`); тогда же стили сбрасываются целиком
//! (`Change::All`). Правки атрибутов, текста и состояния форм подключённых элементов — точечные
//! ([`note_dirty`], `DocStyles::apply_pending`): пересобираются данные этих элементов, стили
//! сбрасываются по охвату признака в селекторах. Атрибуты, состояние и псевдоклассы при сопоставлении читаются у узла
//! (`selectors::El`).

use crate::flat_tree;
use crate::node::{self, Node, Quirks, next_in_tree};
use crate::rendering::decided::{self, Edit};
use crate::screenshot::CaptureLayout;
use crate::selectors::El;
use selectors::context::QuirksMode;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Weak};
use untra_bindings::Platform;
use untra_gfx::stages::{self, Stage};
use untra_css::{self as css, Context, DeclarationBlock, MediaEnv, NameMatch, PropertyId};
use untra_js::{Gc, MemberVec, Root, Scope, Trace};
use untra_profile::Profile;
use untra_profile::types as prof;
use std::rc::Rc;
use untra_layout::{
    Child, GfxText, Layout, LayoutTree, LayoutUnit, NaturalSize, NoTextShaping, Repaint, ScrollOffset, ScrollState, ScrollbarHint, ScrollbarWidths,
    TextMeasure, Viewport,
};
use untra_style::{
    Change, ComputedStyle, DomState, Reach, FontSettings, FontUnitMetrics, UserState, Media, Origin, SelectionColors, StyleDifference, StyleSheet, StyleTree, Styles,
    computed_custom_text, computed_text,
};

/// Данные элемента для `StyleTree`.
struct Rec {
    /// Номер записи (`StyleTree::key`): сохраняется при перенумерации
    /// ([`DocStyles::restructure`]), у записи, собранной заново, — новый.
    key: u32,
    local: String,
    id: Option<String>,
    class: Option<String>,
    /// Родительский элемент (плотный индекс); у корня — `None`.
    parent: Option<u32>,
    style: Option<DeclarationBlock>,
    /// Презентационные подсказки (`crate::hints`).
    hints: Option<DeclarationBlock>,
    /// Атрибуты, которые читают тема и раскладка ([`TREE_ATTRIBUTES`]).
    attrs: Vec<(&'static str, String)>,
    /// Область дерева (`StyleTree::tree_scope`): `0` — документ, иначе `key` хозяина + 1.
    scope: u32,
    /// Хозяин теневого корня, где лежит элемент (плотный индекс).
    scope_host: Option<u32>,
    /// У элемента есть теневой корень.
    host: bool,
    /// `<meta>`, действующий на документ ([`document_meta`]), — на момент сборки записи.
    meta: bool,
    /// Слот, которому назначен элемент (плотный индекс).
    slot: Option<u32>,
    /// Выборка анимаций элемента и его псевдоэлементов (`crate::animation`).
    animations: crate::animation::effect::Sampled,
}

/// Атрибуты `StyleTree::attribute` по элементам: тема (`type`, `multiple`, `size`), поля форм
/// (`form::control_by_element`: размер, подсказка, значение, `label` пункта), нумерация списков
/// и квирк `nowrap` ячейки.
const TREE_ATTRIBUTES: &[(&str, &[&str])] = &[
    (
        "input",
        &["type", "size", "value", "placeholder", "multiple", "step", "min", "max"],
    ),
    ("textarea", &["cols", "rows", "placeholder"]),
    ("option", &["label"]),
    ("optgroup", &["label"]),
    ("select", &["multiple", "size"]),
    ("details", &["open"]),
    ("ol", &["start", "reversed"]),
    ("li", &["value"]),
    ("td", &["nowrap"]),
    ("th", &["nowrap"]),
];

/// Атрибуты HTML-элементов, которые раскладка и отрисовка читают мимо стилей и [`TREE_ATTRIBUTES`]:
/// содержимое замещаемых элементов, объединение ячеек, отступ ячеек таблицы ([`ElementMeta`],
/// `hints::Table`).
const LAYOUT_ATTRIBUTES: &[(&str, &[&str])] = &[
    ("img", &["src", "srcset", "sizes", "alt"]),
    ("input", &["src", "alt"]),
    ("source", &["src", "srcset", "sizes", "media", "type"]),
    ("td", &["colspan", "rowspan"]),
    ("th", &["colspan", "rowspan"]),
    ("col", &["span"]),
    ("colgroup", &["span"]),
    ("table", &["cellpadding"]),
    ("iframe", &["src", "srcdoc"]),
    ("embed", &["src", "type"]),
    ("object", &["data", "type"]),
    ("video", &["src", "controls", "poster"]),
    ("audio", &["src", "controls"]),
    ("progress", &["value", "max"]),
    ("meter", &["value", "min", "max", "low", "high", "optimum"]),
];

/// Имена атрибутов из `attr()` в значениях таблиц документа.
#[derive(Default)]
struct AttrNames {
    /// Имя с CSS-экранированием: подходит любой атрибут.
    any: bool,
    /// Строчными.
    names: HashSet<String>,
}

impl AttrNames {
    /// Имена из текста значения.
    fn text(&mut self, text: &str) {
        let lower = text.to_ascii_lowercase();
        for t in lower.split("attr(").skip(1) {
            let t = t.trim_start();
            // Имя с пространством имён (`ns|name`, `*|name`) — по локальной части.
            let end = t.find(|c: char| c == ',' || c == ')' || c.is_ascii_whitespace()).unwrap_or(t.len());
            let name = t[..end].rsplit('|').next().unwrap_or("");
            self.any |= name.contains('\\') || name.contains("/*") || name.is_empty();
            self.names.insert(name.to_owned());
        }
        // Имя функции с экранированием.
        self.any |= lower.match_indices('(').any(|(i, _)| {
            let ident = |c: char| !c.is_ascii() || c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '\\');
            lower[..i].chars().rev().take_while(|&c| ident(c)).any(|c| c == '\\')
        });
    }

    fn block(&mut self, b: &DeclarationBlock) {
        for e in b.entries() {
            let value = match e {
                css::Entry::Property(d) => &d.value,
                css::Entry::Custom(d) => &d.value,
            };
            if let css::Value::Unparsed(t) | css::Value::PendingSubstitution(_, t) = value {
                self.text(t);
            }
        }
    }

    fn rules(&mut self, rules: &[css::Rule]) {
        for r in rules {
            match r {
                css::Rule::Style(s) => {
                    self.block(&s.declarations);
                    self.rules(&s.rules);
                }
                css::Rule::NestedDeclarations(b) => self.block(b),
                css::Rule::Media(m) => self.rules(&m.rules),
                css::Rule::Supports(s) => self.rules(&s.rules),
                css::Rule::LayerBlock(l) => self.rules(&l.rules),
                css::Rule::Unparsed(u) => {
                    if let Some(c) = u.container() {
                        self.rules(&c.rules);
                    } else if let Some(s) = u.scope() {
                        self.rules(&s.rules);
                    } else if let Some(t) = &u.block {
                        self.text(t);
                    }
                }
                css::Rule::Import(_) | css::Rule::Namespace(_) | css::Rule::LayerStatement(_) => {}
            }
        }
    }

    /// Таблица `p` с импортами (`seen` — пройденные ключи).
    fn sheet(&mut self, store: &crate::sheets::Store, p: &crate::sheets::Parsed, seen: &mut HashSet<String>) {
        self.rules(&p.sheet.rules);
        for imp in p.imports.iter().flatten() {
            let k = imp.key();
            if seen.insert(k.to_owned())
                && let Some(i) = store.parsed(k)
            {
                self.sheet(store, &i, seen);
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        self.any || self.names.contains(name) || self.names.contains(&name.to_ascii_lowercase())
    }
}

/// Источник таблицы автора: текст `<style>` и базовый адрес элемента (база `url()` и `@import`)
/// или ключ ресурса окна таблицы `<link>` ([`crate::sheets`]).
#[derive(PartialEq)]
enum Source {
    Inline { text: String, base: Arc<str> },
    Link(String),
    /// Таблица элемента, изменённая через CSSOM (`cssom_sheets::overlay`).
    Cssom(CssomContents),
}

/// Содержимое таблицы CSSOM; равенство — то же содержимое (каждое изменение даёт новое).
struct CssomContents(Arc<crate::sheets::Parsed>);

impl PartialEq for CssomContents {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Действующая таблица автора: источник, атрибут `media` и разобранная таблица `<style>` с
/// ключами её `@import`.
struct Sheet {
    source: Source,
    media: Option<String>,
    inline: Option<Arc<crate::sheets::Parsed>>,
    /// Родитель элемента-владельца (`Rec::key`): корень `@scope` без `<scope-start>`.
    owner_parent: Option<u32>,
    /// Область дерева владельца (`StyleSheet::with_tree_scope`).
    tree_scope: u32,
}

/// Стили документа (в редких данных документа).
pub(crate) struct DocStyles {
    styles: Styles,
    /// Версия стилей (`node::style_version`), при которой собраны `recs` и `sheets`.
    version: u64,
    /// Число точечных сдвигов версии стилей (`node::point_version`) при той же сборке: если
    /// с тех пор версия выросла ровно на столько же, все сдвиги — в `pending` (или у других
    /// документов) и полная пересборка не нужна.
    point: u64,
    /// Точечные правки подключённых элементов с прошлой сборки ([`note_dirty`]).
    pending: Vec<(u32, Dirt)>,
    /// Номер смены таблиц ресурсов ([`sheets_changed`]), учтённой в `sheets`.
    sheet_version: u64,
    /// Номер набора `sheets` ([`Self::load_sheets`]), свой у каждого документа потока: растёт со сменой
    /// списка таблиц автора, их содержимого, `media` или владельца и с приходом таблицы ресурса;
    /// правки дерева и состояния пользователя его не меняют.
    sheet_set: u64,
    /// Состояние (дерево, таблицы, `:hover`/`:focus`, переопределения медиа, окно просмотра),
    /// при котором собраны изображения стилей ([`style_images`]): без изменений повторно не собираются.
    images: Option<ImagesState>,
    /// Части своих полос прокрутки, чьи изображения уже собраны ([`style_images`]).
    bar_parts: Vec<(u32, untra_style::ScrollbarState)>,
    recs: Vec<Rec>,
    /// Следующий свободный `Rec::key`.
    next_key: u32,
    sheets: Vec<Sheet>,
    platform: Platform,
    /// Плотность экрана профиля.
    density: f64,
    /// Порядок `getComputedStyle` для признаков платформы.
    props: Arc<[PropertyId]>,
    /// Прокрутка окна документа (Blink `LocalFrameView` — на документ) между раскладками.
    scroll: ScrollState,
    /// Ожидающая прокрутка к фрагменту (Blink `ElementFragmentAnchor`).
    anchor: Anchor,
    /// `@keyframes` и последний проход CSS-анимаций (`crate::animation::css`).
    css: crate::animation::css::DocCss,
    /// Память прохода CSS-анимаций (`crate::animation::watch`).
    watch: crate::animation::watch::Watch,
    /// Таблицы или среда медиа-запросов сменились: `@keyframes` в `css` — прежние.
    keyframes_stale: bool,
    /// В набор вошла таблица с `@keyframes` ([`keyframes_added`]), полного прохода CSS-анимаций ещё
    /// не было.
    keyframes_added: bool,
    /// Среда, с которой считаются `styles` ([`Self::set_media`]).
    media: Option<(Media, MediaEnv)>,
    /// Номер смены входов стилей документа: растёт при пересборке таблиц и записей (дерево,
    /// таблицы, конец разбора `<style>`) и при смене состояний пользователя (`user`). Размеры
    /// контейнеров его не меняют: они — результат раскладки с этим номером.
    state: u64,
    /// Номер полной пересборки (`full_sync`) и появления `@container` (`load_sheets`): сдвиг
    /// `state` без него — только от состояний пользователя, и раскладку можно сверить по
    /// пересчёту стилей.
    rebuilt: u64,
    /// Состояния пользователя, учтённые в `styles`.
    user: UserSnapshot,
    /// Незакрытые разборщиком `<style>` (плотные индексы).
    open_styles: Vec<u32>,
    /// В таблицах есть `@container`.
    container_queries: bool,
    /// Раскладка снимает размеры контейнеров и ради единиц `cq*` ([`Styles::container_units`]):
    /// с первой такой единицы и до конца документа.
    container_units: bool,
    /// Лист `quirks.css` подключён к текущим `styles` (режим документа при последней пересборке).
    ua_quirks: bool,
    /// Области содержимого контейнеров запросов последней раскладки.
    containers: HashMap<u32, (f64, f64)>,
    /// Последняя раскладка документа (Blink `LayoutView` между `UpdateStyleAndLayout`): живёт,
    /// пока ключ тот же ([`LayoutKey`]).
    layout: Option<CachedLayout>,
    /// Новый набор таблиц после вставки и удаления элементов: передаётся `styles` после
    /// точечных сбросов (их охват — по прежним правилам).
    next_sheets: Option<Vec<StyleSheet>>,
    /// С последней раскладки были правки, которые действуют не только через стиль
    /// ([`Dirt::style_only`]): раскладка годна только при той же версии стилей. Иначе
    /// её годность решает различие пересчитанных стилей (Blink: смена атрибута без
    /// `ParseAttribute` с раскладкой — `SetNeedsStyleRecalc`, раскладка — по `StyleDifference`).
    geometry_moved: bool,
    /// Номер учтённой правки собственного дерева документа; правки других документов его не
    /// меняют, кроме неточечных: после них пересобирается всё.
    edited: u64,
    /// Правки дерева после последней раскладки.
    edits: Edits,
    /// Элементы, снятые с дерева после сборки индекса, в его номерах: даже вернувшийся получает
    /// новый бокс.
    detached: HashSet<u32>,
    /// Раскладка (`CachedLayout::serial`), по которой забыты прижатия областей без бокса.
    boxless_seen: u64,
    /// Имена из `attr()` таблиц набора с номером `sheet_set`; собираются при первой нужде.
    attr_names: Option<(u64, AttrNames)>,
    /// Стили кадра зрителя ([`window_view`]): окну ничего не записывают и загрузок не начинают.
    viewer: bool,
}

/// Правки дерева документа после раскладки ([`DocStyles::layout`]), которых не видно ни в
/// стилях ([`Styles::changed`]), ни в сравнении [`Shape`].
#[derive(Default)]
struct Edits {
    /// Номера элементов «при раскладке → сейчас» по всем перестройкам и полным пересборкам между
    /// раскладками ([`DocStyles::restructure`], [`DocStyles::new_numbers`]); снятые и собранные заново — `None`. Без перестроек номера
    /// прежние.
    elements: Option<Vec<Option<u32>>>,
    /// Элементы со сменой того, что раскладка читает у них самих (`LayoutTree::attribute`,
    /// `LayoutTree::control`), в нынешних номерах.
    inputs: Vec<u32>,
}

impl Edits {
    /// Ещё одна перестройка: `step` — новый номер прежнего элемента.
    fn renumber(&mut self, step: Vec<Option<u32>>) {
        let to = |i: u32| step.get(i as usize).copied().flatten();
        self.inputs = self.inputs.iter().filter_map(|&i| to(i)).collect();
        self.elements = Some(match self.elements.take() {
            Some(m) => m.into_iter().map(|i| i.and_then(to)).collect(),
            None => step,
        });
    }
}

/// Состояния пользователя документа ([`crate::user_state::Targets`]) плотными индексами.
#[derive(Clone, Default, PartialEq)]
struct UserSnapshot {
    /// Элементы с отметкой, по возрастанию.
    hover: Vec<u32>,
    active: Vec<u32>,
    key_active: Option<u32>,
    focus: Option<u32>,
    focus_visible: bool,
    /// Ближайший оставшийся предок элемента в фокусе, снятого с поддеревом при точечной
    /// перестройке ([`DocStyles::restructure`]): его цепочка `:focus-within` ещё учтена в стилях
    /// (Blink `Document::SetFocusedElement` → `SetHasFocusWithinUpToAncestor(false)`,
    /// element.cc:9386, по предкам снятого элемента).
    focus_within_rest: Option<u32>,
}

impl UserSnapshot {
    fn of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>) -> UserSnapshot {
        let t = crate::user_state::Targets::of(cx, doc);
        let mut marked = |hover| {
            let mut out = Vec::new();
            t.marked(cx, hover, |cx, n| out.extend(dense(cx, nodes, n)));
            out.sort_unstable();
            out
        };
        let (hover, active) = (marked(true), marked(false));
        let mut at = |n: Option<Gc<'s, Node>>| n.and_then(|n| dense(cx, nodes, n));
        UserSnapshot {
            hover,
            active,
            key_active: at(t.key_active),
            focus: at(t.focus),
            focus_visible: t.focus_visible,
            focus_within_rest: None,
        }
    }

    /// Элементы, чьё состояние отличается от `new` (Blink: `PseudoStateChanged` каждого).
    fn changed(&self, new: &UserSnapshot, recs: &[Rec], mut f: impl FnMut(u32, UserState)) {
        let chain = |mut n: Option<u32>| {
            let mut out = Vec::new();
            while let Some(i) = n {
                out.push(i);
                n = recs.get(i as usize).and_then(|r| r.parent);
            }
            out
        };
        for (a, b, state) in [(&self.hover, &new.hover, UserState::Hover), (&self.active, &new.active, UserState::Active)] {
            let only = |a: &[u32], b: &[u32]| a.iter().copied().filter(|i| b.binary_search(i).is_err()).collect::<Vec<_>>();
            only(a, b).into_iter().chain(only(b, a)).for_each(|i| f(i, state));
        }
        if self.focus != new.focus || self.focus_within_rest.is_some() {
            let (a, b) = (chain(self.focus.or(self.focus_within_rest)), chain(new.focus));
            let common = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
            a[..a.len() - common].iter().chain(&b[..b.len() - common]).for_each(|&i| f(i, UserState::FocusWithin));
        }
        for (a, b, state) in [
            (self.key_active, new.key_active, UserState::Active),
            (self.focus, new.focus, UserState::Focus),
            (self.focus.filter(|_| self.focus_visible), new.focus.filter(|_| new.focus_visible), UserState::FocusVisible),
        ] {
            if a != b {
                a.into_iter().chain(b).for_each(|i| f(i, state));
            }
        }
    }
}

/// Входы раскладки (Blink `NeedsLayout`/`NeedsStyleRecalc`): дерево, атрибуты, данные узлов,
/// состояние форм и `:target` — версия дерева; `:hover`/`:focus` — номер смены состояний;
/// таблицы `<style>` — тоже версия дерева (их текст — данные узлов); окно просмотра, медиа-среда
/// (в ней переопределения DevTools) и шрифты профиля; режим причуд.
#[derive(PartialEq)]
struct LayoutKey {
    version: u64,
    sheets: u64,
    state: u64,
    rebuilt: u64,
    viewport: (u32, u32),
    media: Media,
    env: MediaEnv,
    fonts: FontsKey,
    /// Версия граней `@font-face` окна (`fonts::Registry::version`): пришедшая грань — перемер.
    faces: u64,
    scrollbars: ScrollbarWidths,
    /// Полосы окна есть (нет — у верхнего документа при печати).
    window_bars: bool,
    /// [`layout_zoom`]: у рамок при печати меняется только он, если носитель и раньше был `print`.
    zoom: f32,
    quirks: QuirksMode,
    /// Состояние изображений (`image_size::epoch`); смена только собственных размеров
    /// ([`image_changes`]) раскладку не повторяет или перекладывает её точечно.
    images: u64,
}

/// Профиль, со шрифтами которого сделана раскладка: равенство — по `Profile::fonts`. Профиль на месте
/// не меняется, поэтому у того же указателя карту семейств сравнивать не нужно; указателем ключ
/// владеет, и адрес другому профилю не достанется.
#[derive(Clone)]
struct FontsKey(Arc<Profile>);

impl FontsKey {
    fn same(&self, p: &Arc<Profile>) -> bool {
        Arc::ptr_eq(&self.0, p) || {
            #[cfg(test)]
            FONTS_COMPARED.with(|n| n.set(n.get() + 1));
            self.0.fonts == p.fonts
        }
    }
}

impl PartialEq for FontsKey {
    fn eq(&self, o: &FontsKey) -> bool {
        self.same(&o.0)
    }
}

#[cfg(test)]
thread_local! {
    /// Сравнения шрифтов по значению в [`FontsKey::same`].
    static FONTS_COMPARED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Раскладка и плоское дерево, по которому она построена.
struct CachedLayout {
    key: LayoutKey,
    layout: Layout,
    shape: Shape,
    /// Стили после раскладки изменились только для отрисовки (`StyleDifference::Paint`):
    /// геометрия годна, а цвета и оформление, взятые раскладкой из стилей, — нет; отрисовка
    /// раскладывает заново.
    paint_stale: bool,
    /// Правки, которые раскладка учла ([`ViewEnv::ready`]).
    known: u64,
    /// Для зрителя при `paint_stale`: части отрисовки, снятые до того, как незаметная правка сменила
    /// номера элементов или сбросила стили ([`DocStyles::keep_repaint`]).
    repaint: Option<Repaint>,
    /// Стили контейнеров с полосой и их предков ([`bar_boxes`]): после полной пересборки прежние
    /// стили в [`Styles`] уже неизвестны.
    boxes: Vec<(u32, Arc<ComputedStyle>)>,
    /// Номер раскладки потока ([`layout_count_for_testing`]), давшей `layout`.
    serial: u64,
}

#[cfg(feature = "testing")]
thread_local! {
    /// [`refuse_repaint_for_testing`].
    static REFUSE_REPAINT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Только для тестов (cargo-feature `testing`): части отрисовки готовой раскладки со сменой цветов не
/// сопоставляются ([`Layout::repaint`] — `None`), и съём ждёт следующей раскладки.
#[cfg(feature = "testing")]
pub fn refuse_repaint_for_testing(on: bool) {
    REFUSE_REPAINT.set(on);
}

#[cfg(feature = "testing")]
thread_local! {
    /// [`layout_profile_for_testing`].
    static LAYOUT_PROFILE: RefCell<Option<Arc<Profile>>> = const { RefCell::new(None) };
}

/// Только для тестов (cargo-feature `testing`): раскладки потока — с профилем `p` вместо профиля окна.
#[cfg(feature = "testing")]
pub fn layout_profile_for_testing(p: Option<Arc<Profile>>) {
    LAYOUT_PROFILE.set(p);
}

thread_local! {
    /// Смены состояний `:hover`/`:focus` (Blink `Element::PseudoStateChanged`).
    static PSEUDO_STATE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Смены таблиц ресурсов и предпочитаемого набора ([`sheets_changed`]).
    static SHEETS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Последний выданный [`DocStyles::sheet_set`].
    static SHEET_SETS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Число раскладок на потоке (Blink `LocalFrameView::LayoutCountForTesting`).
    static LAYOUTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PARTIAL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Число проходов [`layout_dyn`] на потоке.
    static PASSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Число полных пересборок стилей документа на потоке ([`DocStyles::sync`]).
    static STYLE_REBUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Число точечных обновлений стилей документа на потоке ([`DocStyles::apply_pending`]).
    static POINT_UPDATES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Число элементов, пройденных сверкой CSS-анимаций на потоке ([`animation_pass`]).
    static ANIMATION_VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Число сбросов стилей элементов по охвату на потоке ([`DocStyles::invalidate_targets`]).
    static INVALIDATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Смена элемента под указателем или в фокусе (Blink `Element::SetHovered`, `SetFocused` →
/// `PseudoStateChanged`): входы `:hover`/`:focus` стилей и раскладки.
pub(crate) fn pseudo_state_changed() -> Edit {
    PSEUDO_STATE.with(|v| v.set(v.get().wrapping_add(1)));
    Edit::recorded()
}

/// Таблица ресурса разобрана или задан предпочитаемый набор (Blink
/// `StyleEngine::SetNeedsActiveStyleUpdate`): набор таблиц документов собирается заново.
pub(crate) fn sheets_changed() -> Edit {
    SHEETS.with(|v| v.set(v.get().wrapping_add(1)));
    Edit::recorded()
}

/// Номера смен потока вне `node::style_version`: таблицы ресурсов, `:hover`/`:focus`.
pub(crate) fn shared_versions() -> (u64, u64) {
    (SHEETS.with(std::cell::Cell::get), PSEUDO_STATE.with(std::cell::Cell::get))
}

/// Отпечаток сохранённой прокрутки документа `doc` ([`ScrollState::digest`]); стилей ещё нет — 0.
/// Раскладку не считает.
pub(crate) fn scroll_digest<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> u64 {
    doc.rare(cx).map_or(0, |r| r.styles.with(cx, |s| s.as_ref().map_or(0, |s| s.scroll.digest())))
}

/// Число раскладок документа на потоке (Blink `LocalFrameView::LayoutCountForTesting`): запросы
/// геометрии без изменений между ними раскладку не повторяют.
pub fn layout_count_for_testing() -> u64 {
    LAYOUTS.with(std::cell::Cell::get)
}

/// Из [`layout_count_for_testing`] — частичные (`untra_layout::relayout_partial`).
#[doc(hidden)]
pub fn partial_layout_count_for_testing() -> u64 {
    PARTIAL.with(std::cell::Cell::get)
}

/// Число проверок раскладки документов на потоке, в том числе заставших её годной.
#[doc(hidden)]
pub fn layout_pass_count_for_testing() -> u64 {
    PASSES.with(std::cell::Cell::get)
}

/// Число полных пересборок стилей документа на потоке: кадры и запросы без изменений между
/// ними стили не пересобирают.
pub fn style_rebuild_count_for_testing() -> u64 {
    STYLE_REBUILDS.with(std::cell::Cell::get)
}

/// Число вычисленных стилей элементов и псевдоэлементов на потоке
/// (`untra_style::recalc_count_for_testing`): сброс пересчитывает только затронутые.
pub fn style_recalc_count_for_testing() -> u64 {
    untra_style::recalc_count_for_testing()
}

/// Число точечных обновлений стилей документа на потоке (правки элементов без полной пересборки).
pub fn style_point_update_count_for_testing() -> u64 {
    POINT_UPDATES.with(std::cell::Cell::get)
}

/// Число элементов, пройденных сверкой CSS-анимаций на потоке: чтения стиля без изменений между
/// ними предков не обходят.
pub fn animation_visit_count_for_testing() -> u64 {
    ANIMATION_VISITS.with(std::cell::Cell::get)
}

/// Ещё `n` элементов пройдено сверкой CSS-анимаций ([`animation_visit_count_for_testing`]).
pub(crate) fn count_animation_visits(n: u64) {
    ANIMATION_VISITS.with(|v| v.set(v.get() + n));
}

/// Число сбросов стилей элементов точечными обновлениями на потоке: одна правка многих соседей
/// сбрасывает каждого не больше постоянного числа раз.
pub fn style_invalidation_count_for_testing() -> u64 {
    INVALIDATIONS.with(std::cell::Cell::get)
}

/// Якорь фрагмента документа (Blink `LocalFrameView::fragment_anchor_`): узел «indicated
/// part» — цель `:target` документа или сам документ (`#top`, пустой фрагмент).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Anchor {
    None,
    Target,
    Document,
}

/// Дерево для каскада: узлы документа по плотному индексу и их данные.
struct Tree<'a, 's, 'i> {
    cx: &'a RefCell<&'a mut Scope<'s, 'i>>,
    nodes: &'a MemberVec<Node>,
    recs: &'a [Rec],
    quirks: QuirksMode,
    /// Области содержимого контейнеров запросов по последней раскладке.
    containers: &'a HashMap<u32, (f64, f64)>,
    /// Модальный корень: нужен каждому элементу, а за время обхода не меняется.
    modal: OnceCell<Option<u32>>,
}

impl<'a, 's, 'i> StyleTree for Tree<'a, 's, 'i> {
    type Element<'b>
        = El<'a, 's, 'i>
    where
        Self: 'b;

    fn element(&self, idx: u32) -> El<'a, 's, 'i> {
        let n = self.nodes.get(&self.cx.borrow(), idx as usize).expect("плотный индекс в пределах документа");
        El { n, cx: self.cx }
    }

    fn local_name(&self, idx: u32) -> &str {
        &self.recs[idx as usize].local
    }

    fn id(&self, idx: u32) -> Option<&str> {
        self.recs[idx as usize].id.as_deref()
    }

    fn class_attribute(&self, idx: u32) -> Option<&str> {
        self.recs[idx as usize].class.as_deref()
    }

    fn parent(&self, idx: u32) -> Option<u32> {
        self.recs[idx as usize].parent
    }

    fn style_attribute(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.recs[idx as usize].style.as_ref()
    }

    fn presentational_hints(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.recs[idx as usize].hints.as_ref()
    }

    fn animations(&self, idx: u32, pseudo: Option<untra_style::Pseudo>) -> &[untra_style::AnimatedDecl] {
        self.recs[idx as usize].animations.iter().find(|(p, _)| *p == pseudo).map_or(&[], |(_, d)| d)
    }

    fn attribute(&self, idx: u32, name: &str) -> Option<&str> {
        self.recs[idx as usize].attrs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    /// Читает узел, а не [`Rec::attrs`]: имя в `attr()` любое.
    fn attr_value(&self, idx: u32, name: &str) -> Option<String> {
        let cx = &mut self.cx.borrow_mut();
        let n = self.nodes.get(cx, idx as usize)?;
        if crate::element::ignores_attr_case(cx, n) {
            n.attribute(cx, &name.to_ascii_lowercase())
        } else {
            n.attribute(cx, name)
        }
    }

    fn user_state(&self, el: &El<'a, 's, 'i>, state: UserState) -> bool {
        crate::user_state::matches(&mut self.cx.borrow_mut(), el.n, state)
    }

    fn in_top_layer(&self, idx: u32) -> bool {
        let cx = &mut self.cx.borrow_mut();
        self.nodes.get(cx, idx as usize).is_some_and(|n| crate::top_layer::in_top_layer(cx, n))
    }

    fn modal_root(&self) -> Option<u32> {
        *self.modal.get_or_init(|| {
            let cx = &mut self.cx.borrow_mut();
            let doc = self.nodes.get(cx, 0).and_then(|n| node::doc_of(cx, n))?;
            let dialog = crate::top_layer::modal_root(cx, doc)?;
            dense(cx, self.nodes, dialog)
        })
    }

    fn container_size(&self, idx: u32) -> Option<(f64, f64)> {
        self.containers.get(&idx).copied()
    }

    fn key(&self, idx: u32) -> u32 {
        self.recs[idx as usize].key
    }

    fn tree_scope(&self, idx: u32) -> u32 {
        self.recs[idx as usize].scope
    }

    fn scope_host(&self, idx: u32) -> Option<u32> {
        self.recs[idx as usize].scope_host
    }

    fn own_shadow_scope(&self, idx: u32) -> Option<u32> {
        let r = &self.recs[idx as usize];
        r.host.then_some(r.key + 1)
    }

    fn assigned_slot(&self, idx: u32) -> Option<u32> {
        self.recs[idx as usize].slot
    }

    fn quirks_mode(&self) -> QuirksMode {
        self.quirks
    }
}

/// Платформа статуса признаков Blink для ОС профиля (как у `untra-page`).
pub(crate) fn platform_of(p: &Profile) -> Platform {
    match p.meta.os.family {
        prof::OsFamily::Linux => Platform::Linux,
        prof::OsFamily::Windows => Platform::Win,
    }
}

/// Путь к ресурсам `html.css` внутри каталога данных Chromium.
const UA_SUBDIR: &str = "third_party/blink/renderer/core/html/resources";

/// Каталог данных Chromium (`chromium-data`, ADR 040 п. 1: файлы читаются с диска, не
/// встраиваются): `$UNTRA_DATA_DIR`, затем рядом с исполняемым файлом (`<exe_dir>/chromium-data`,
/// `<exe_dir>/../share/untra/chromium-data`), затем каталог исходников (разработка). Ищется
/// один раз на процесс; ошибка перечисляет проверенные пути.
fn data_dir() -> Result<&'static std::path::Path, String> {
    use std::path::PathBuf;
    static DIR: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let mut tried: Vec<PathBuf> = Vec::new();
        if let Some(d) = std::env::var_os("UNTRA_DATA_DIR") {
            tried.push(PathBuf::from(d));
        }
        if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)) {
            tried.push(exe_dir.join("chromium-data"));
            tried.push(exe_dir.join("../share/untra/chromium-data"));
        }
        tried.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../third_party/chromium-data")));
        match tried.iter().find(|d| d.join(UA_SUBDIR).join("html.css").is_file()) {
            Some(d) => Ok(d.clone()),
            None => Err(format!(
                "user agent stylesheet ({UA_SUBDIR}/html.css) not found in Chromium data directories: {}",
                tried.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
            )),
        }
    })
    .as_ref()
    .map(PathBuf::as_path)
    .map_err(Clone::clone)
}

/// Файлы таблицы агента по ОС профиля (Blink `CSSDefaultStyleSheets`: `html.css`, затем
/// `LayoutTheme::ExtraDefaultStyleSheet` — `input_multiple_fields.css`, у Linux ещё `linux.css`).
fn ua_files(platform: Platform) -> &'static [&'static str] {
    match platform {
        Platform::Linux => &["html.css", "input_multiple_fields.css", "linux.css"],
        _ => &["html.css", "input_multiple_fields.css"],
    }
}

type UaResult = Result<Arc<css::StyleSheet>, String>;

thread_local! {
    /// Разобранная таблица агента по платформе: читается и разбирается один раз на поток.
    static UA_SHEETS: RefCell<Vec<(Platform, UaResult)>> = const { RefCell::new(Vec::new()) };
}

/// Разобранная таблица агента пользователя для платформы (тот же текст и режим, что
/// `untra_style::load_user_agent_sheet`; разобранная таблица переиспользуется всеми
/// документами потока: `untra_style::StyleSheet` не клонируется).
fn ua_parsed(platform: Platform) -> UaResult {
    UA_SHEETS.with(|t| {
        if let Some((_, r)) = t.borrow().iter().find(|(p, _)| *p == platform) {
            return r.clone();
        }
        let r = (|| {
            let dir = data_dir()?.join(UA_SUBDIR);
            let mut text = String::new();
            for f in ua_files(platform) {
                let path = dir.join(f);
                let part = std::fs::read_to_string(&path).map_err(|e| format!("user agent stylesheet {}: {e}", path.display()))?;
                // Файл может не кончаться переводом строки: правила соседних файлов не сливаются.
                text.push_str(&part);
                text.push('\n');
            }
            let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
            let ctx = Context { enabled: &enabled, ua_sheet: true, quirks: false };
            Ok(Arc::new(css::parse_stylesheet(&text, &ctx)))
        })();
        t.borrow_mut().push((platform, r.clone()));
        r
    })
}

thread_local! {
    /// `quirks.css` по платформе: читается и разбирается лениво, при первом документе в режиме quirks.
    static UA_QUIRKS: RefCell<Vec<(Platform, UaResult)>> = const { RefCell::new(Vec::new()) };
}

/// Лист `quirks.css` (Blink `CSSDefaultStyleSheets::quirks_style_sheet_`: отдельный лист, разбор
/// `ParseUASheet` — режим UA, без `@namespace`).
fn ua_quirks_parsed(platform: Platform) -> UaResult {
    UA_QUIRKS.with(|t| {
        if let Some((_, r)) = t.borrow().iter().find(|(p, _)| *p == platform) {
            return r.clone();
        }
        let r = (|| {
            let path = data_dir()?.join(UA_SUBDIR).join("quirks.css");
            let text = std::fs::read_to_string(&path).map_err(|e| format!("user agent stylesheet {}: {e}", path.display()))?;
            let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
            let ctx = Context { enabled: &enabled, ua_sheet: true, quirks: false };
            Ok(Arc::new(css::parse_stylesheet(&text, &ctx)))
        })();
        t.borrow_mut().push((platform, r.clone()));
        r
    })
}

/// Ключ кеша замера текста: настройки шрифтов профиля и правила Windows.
#[derive(Clone, PartialEq)]
struct TextKey {
    fonts: prof::Fonts,
    windows: bool,
    locale: Option<prof::Locale>,
}

/// Запись кеша замера текста.
struct TextEntry {
    key: TextKey,
    measure: Rc<Option<GfxText>>,
}

thread_local! {
    /// Замер текста по настройкам шрифтов профиля (ADR 003, 040): `Fonts` `gfx` (fontconfig,
    /// HarfBuzz) создаются один раз на поток для каждых различных настроек `fonts` профиля.
    static TEXT: RefCell<Vec<TextEntry>> = const { RefCell::new(Vec::new()) };
}

/// Готовое по шрифтам одного профиля: чтение стиля и раскладка не строят [`TextKey`].
struct ProfileFonts {
    /// `Weak` держит адрес занятым: пока запись жива, по нему не окажется другого профиля, а сам
    /// профиль неизменяем (`Arc::get_mut` при живой `Weak` не даётся).
    profile: Weak<Profile>,
    measure: OnceCell<Rc<Option<GfxText>>>,
    /// Единицы шрифта медиа-среды ([`initial_font_sizes`]).
    initial: OnceCell<css::FontSizes>,
}

thread_local! {
    /// По записи на живой профиль потока; записи ушедших профилей снимает следующая новая.
    static PROFILE_FONTS: RefCell<Vec<Rc<ProfileFonts>>> = const { RefCell::new(Vec::new()) };
    /// Построенные ключи [`TextKey`] ([`font_key_count_for_testing`]).
    static FONT_KEYS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Число копий настроек шрифтов профиля (ключей кеша замера) на потоке: чтения стиля при том же
/// профиле их не копируют.
pub fn font_key_count_for_testing() -> u64 {
    FONT_KEYS.with(std::cell::Cell::get)
}

fn profile_fonts(p: &Arc<Profile>) -> Rc<ProfileFonts> {
    PROFILE_FONTS.with(|t| {
        let mut t = t.borrow_mut();
        if let Some(e) = t.iter().find(|e| std::ptr::eq(e.profile.as_ptr(), Arc::as_ptr(p))) {
            return e.clone();
        }
        t.retain(|e| e.profile.strong_count() > 0);
        let e = Rc::new(ProfileFonts {
            profile: Arc::downgrade(p),
            measure: OnceCell::new(),
            initial: OnceCell::new(),
        });
        t.push(e.clone());
        e
    })
}

/// Замер текста для профиля `p` — только шрифты из `p.fonts` (`GfxText`); `None`, если Skia не
/// создала shaper: тогда раскладка явно идёт без шрифтов ([`ProfileText`]).
pub(crate) fn text_measure(p: &Arc<Profile>) -> Rc<Option<GfxText>> {
    let windows = p.meta.os.family == prof::OsFamily::Windows;
    profile_fonts(p).measure.get_or_init(|| measure_for(&p.fonts, windows, Some(&p.locale))).clone()
}

fn measure_for(fonts: &prof::Fonts, windows: bool, locale: Option<&prof::Locale>) -> Rc<Option<GfxText>> {
    TEXT.with(|t| {
        FONT_KEYS.with(|n| n.set(n.get() + 1));
        let key = TextKey { fonts: fonts.clone(), windows, locale: locale.cloned() };
        if let Some(e) = t.borrow().iter().find(|e| e.key == key) {
            return e.measure.clone();
        }
        let m = Rc::new(GfxText::new(fonts).map(|g| g.windows_rules(windows).han_locales(locale)));
        t.borrow_mut().push(TextEntry { key, measure: m.clone() });
        m
    })
}

/// Метрики первичного шрифта стиля для `ex`, `ch`, `cap`, `ic`, `lh` (Blink
/// `CSSToLengthConversionData::FontSizes`, css_to_length_conversion_data.cc:95-189): высота x —
/// при `HasXHeight`, `ZeroInlineSize` и `IdeographicInlineSize` по ориентации шрифта стиля
/// (`kVerticalUpright` — продвижение по вертикали). `cap` — `SkFontMetrics::fCapHeight` (OS/2
/// `sCapHeight`), при нуле — высота чернил «H». Шрифты — только профиля (грани `@font-face`
/// документа не учитываются, `SPEC.md`, долг).
fn font_units(p: &Arc<Profile>, style: &ComputedStyle) -> Option<FontUnitMetrics> {
    let m = text_measure(p);
    let font = (*m).as_ref()?.font(style)?;
    let upright = vertical_upright(style);
    let zoom = layout_zoom(p.screen.device_pixel_ratio);
    Some(FontUnitMetrics {
        x_height: font.has_x_height().then(|| f64::from(font.x_height())),
        zero_width: Some(f64::from(font.zero_inline_size(upright))),
        // `SimpleFontData::PlatformInit`: `fCapHeight` (OS/2 `sCapHeight`); нет её — чернила «H».
        cap_height: match font.cap_height() {
            h if h > 0.0 => f64::from(h),
            _ => font.measure_text("H", Default::default()).actual_bounding_box_ascent,
        },
        ideographic_width: font.ideographic_inline_size(upright).map(f64::from),
        // `FontMetrics::LineSpacing`: та же величина, что раскладка берёт для `line-height: normal`.
        line_spacing: f64::from(font.metrics_at(zoom).line_spacing) / f64::from(zoom),
    })
}

/// Ориентация шрифта `kVerticalUpright` (`ComputedStyle::ComputeFontOrientation`,
/// computed_style.cc:3203): `vertical-rl`/`vertical-lr` с `text-orientation: upright`;
/// `sideways-*` и горизонтальное письмо — горизонтальная типографика.
fn vertical_upright(style: &ComputedStyle) -> bool {
    use css::{Value, ValueId as K};
    matches!(style.get(PropertyId::WritingMode), Some(Value::Ident(K::VerticalRl | K::VerticalLr)))
        && matches!(style.get(PropertyId::TextOrientation), Some(Value::Ident(K::Upright)))
}

/// Размеры единиц шрифта медиазапросов и дескрипторов `@font-face` (Blink `MediaValues`,
/// media_values.cc:236-281; `FontFace::EnsureLengthResolver`): метрики шрифта начального стиля
/// документа (`untra_style::initial_font_sizes`) — тем же поставщиком, что и каскад
/// (`font_units`).
pub(crate) fn initial_font_sizes(p: &Arc<Profile>) -> css::FontSizes {
    *profile_fonts(p).initial.get_or_init(|| {
        let profile = p.clone();
        let metrics: Arc<untra_style::FontMetricsFn> = Arc::new(move |style| font_units(&profile, style));
        let d = &p.fonts.defaults;
        let family = d.standard_setting.as_deref().unwrap_or(&d.standard);
        untra_style::initial_font_sizes(&media_of(p, (0, 0)), &font_settings_of(p), Some(family), Some(&metrics))
    })
}

/// `LayoutZoomFactor` документа при плотности экрана `density` из профиля. Переопределение
/// `Emulation.setDeviceMetricsOverride` его не меняет (`SetCompositorDeviceScaleFactorOverride`,
/// dev_tools_emulator.cc:340): другим становится только `devicePixelRatio`. При печати — 1
/// (`InitialZoom` при `Document::Printing`).
fn layout_zoom(density: f64) -> f32 {
    if crate::emulation::printing() { 1.0 } else { density as f32 }
}

/// Таблица стилей документа со средой профиля: признаки платформы, настройки и стандартное
/// семейство шрифтов, метрики шрифтов профиля.
fn new_styles(sheets: Vec<StyleSheet>, (registered, base): (Registered, String), profile: &Arc<Profile>, platform: Platform, links: untra_style::LinkColors, prev: Option<&Styles>) -> Styles {
    let media = media_of(profile, profile_viewport(profile));
    let mut styles = match prev {
        Some(prev) => Styles::new_after(prev, sheets, media),
        None => Styles::new(sheets, media),
    };
    styles.set_features(move |name: &str| untra_bindings::runtime_enabled(name, platform));
    styles.set_font_settings(font_settings_of(profile));
    styles.set_layout_zoom(layout_zoom(profile.screen.device_pixel_ratio));
    let defaults = &profile.fonts.defaults;
    styles.set_standard_font_family(Some(
        defaults.standard_setting.as_deref().unwrap_or(&defaults.standard),
    ));
    let (selection, theme) = (selection_colors(profile, platform), theme_colors(profile));
    let profile = profile.clone();
    styles.set_font_metrics(move |style| font_units(&profile, style));
    styles.set_link_colors(links);
    // Blink `LayoutTheme::FocusRingColor` с цветом рамки браузера: замеры Chrome 157 linux и Windows
    // (`outline-color` кнопки и ссылки в фокусе, `page/tests/it/color_scheme.tsv`) совпали.
    if matches!(platform, Platform::Linux | Platform::Win) {
        let gray = |v| css::Rgba { r: v, g: v, b: v, a: 1.0 };
        styles.set_focus_ring_color(gray(16.0), gray(238.0));
    }
    if let Some((light, dark)) = selection {
        styles.set_selection_colors(light, dark);
    }
    if let Some((light, dark)) = theme {
        styles.set_theme_colors(light, dark);
    }
    styles.set_document_base(&base);
    styles.set_registered(registered);
    styles
}

/// `Highlight` и `HighlightText` в светлой и тёмной схеме: раздел профиля `system_colors`, без него у
/// Linux — съёмка Chrome 157.0.8103.78 (`getComputedStyle`, headless; SPEC `style`), у прочих ОС это
/// настройка ПК — неизвестны.
pub(crate) fn selection_colors(p: &Profile, platform: Platform) -> Option<(SelectionColors, SelectionColors)> {
    let Some(c) = &p.system_colors else {
        let linux = SelectionColors {
            highlight: css::Rgba { r: 0.0, g: 65.0, b: 198.0, a: 0.8 },
            text: css::Rgba { r: 255.0, g: 255.0, b: 255.0, a: 1.0 },
        };
        return (platform == Platform::Linux).then_some((linux, linux));
    };
    let scheme = |c: &untra_profile::types::SelectionColors| {
        Some(SelectionColors { highlight: profile_color(&c.highlight)?, text: profile_color(&c.highlight_text)? })
    };
    Some((scheme(&c.light)?, scheme(&c.dark)?))
}

fn profile_color(text: &str) -> Option<css::Rgba> {
    let [r, g, b, a] = untra_profile::types::css_hex(text)?.map(f64::from);
    Some(css::Rgba { r, g, b, a: a / 255.0 })
}

/// Цвета темы ОС в светлой и тёмной схеме: раздел профиля `theme_colors`. Их получает страница; у
/// `OffscreenCanvas` в Blink `ColorProvider` нет (`Canvas2DRecorderContext::GetColorProvider`), и раздел к
/// нему не относится.
pub(crate) fn theme_colors(p: &Profile) -> Option<(untra_style::ThemeColors, untra_style::ThemeColors)> {
    let c = p.theme_colors.as_ref()?;
    let scheme = |c: &untra_profile::types::ThemeWords| {
        Some(untra_style::ThemeColors {
            button_face: profile_color(&c.button_face)?,
            gray_text: profile_color(&c.gray_text)?,
            link_text: profile_color(&c.link_text)?,
            active_text: profile_color(&c.active_text)?,
            visited_text: profile_color(&c.visited_text)?,
        })
    };
    Some((scheme(&c.light)?, scheme(&c.dark)?))
}

/// Регистрации `CSS.registerProperty` документа по имени (Blink
/// `PropertyRegistry::registered_properties_`).
pub(crate) type Registered = std::collections::BTreeMap<String, untra_style::Registration>;

fn registered_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Registered {
    doc.rare(cx).map(|r| r.registered.with(cx, |m| m.clone())).unwrap_or_default()
}

/// Регистрации документа и его `baseURI`, от которого вычисляются их `url()`.
fn registry_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> (Registered, String) {
    (registered_of(cx, doc), <Node as untra_bindings::NodeMethods<crate::Dom>>::base_uri(doc, cx))
}

/// Регистрирует свойство в документе (Blink `PropertyRegistry::RegisterProperty` и
/// `StyleEngine::PropertyRegistryChanged`): все стили пересчитываются. Имя ещё не занято.
pub(crate) fn register_property<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: String, registration: untra_style::Registration) {
    let rare = doc.ensure_rare(cx);
    rare.registered.with(cx, |m| m.insert(name, registration));
    let (registered, base) = registry_of(cx, doc);
    rare.styles.with(cx, |s| {
        if let Some(st) = s {
            st.styles.set_document_base(&base);
            st.styles.set_registered(registered);
            st.state += 1;
            st.images = None;
            st.watch.all();
            st.css.settle(None, None);
        }
    });
    crate::rendering::order(cx, doc);
}

/// Занято ли имя прежней `CSS.registerProperty` (Blink `IsInRegisteredPropertySet`).
pub(crate) fn is_registered<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: &str) -> bool {
    doc.rare(cx).is_some_and(|r| r.registered.with(cx, |m| m.contains_key(name)))
}

/// Замер текста раскладки по шрифтам профиля и граням документа (`selector`): `Fonts` берутся из
/// [`text_measure`] при первом замере, страница без текста fontconfig не поднимает. Нет shaper —
/// явно `NoTextShaping` с высотой строки 0.
struct ProfileText<'p> {
    profile: &'p Arc<Profile>,
    selector: &'p dyn untra_layout::FontSelector,
    measure: OnceCell<Rc<Option<GfxText>>>,
}

impl<'p> ProfileText<'p> {
    fn new(profile: &'p Arc<Profile>, selector: &'p dyn untra_layout::FontSelector) -> Self {
        ProfileText { profile, selector, measure: OnceCell::new() }
    }

    fn with<R>(&self, f: impl FnOnce(&dyn TextMeasure) -> R) -> R {
        match self.measure.get_or_init(|| text_measure(self.profile)).as_ref() {
            Some(t) => f(&t.with_selector(self.selector).zoomed(self.layout_zoom())),
            None => f(&NoTextShaping { line_height: LayoutUnit::ZERO }),
        }
    }
}

impl TextMeasure for ProfileText<'_> {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        self.with(|m| m.width(text, style))
    }

    fn metrics(&self, style: &ComputedStyle) -> untra_layout::FontMetrics {
        self.with(|m| m.metrics(style))
    }

    fn layout_zoom(&self) -> f32 {
        layout_zoom(self.profile.screen.device_pixel_ratio)
    }

    fn x_height(&self, style: &ComputedStyle) -> Option<f32> {
        self.with(|m| m.x_height(style))
    }

    fn em_ascent(&self, style: &ComputedStyle) -> Option<f32> {
        self.with(|m| m.em_ascent(style))
    }

    fn used_fonts(&self, text: &str, style: &ComputedStyle) -> Vec<untra_layout::FontMetrics> {
        self.with(|m| m.used_fonts(text, style))
    }

    /// Правило ширины знака — по ОС профиля (`Font::char_widths`); без шрифтов — `None`.
    fn char_widths(&self, style: &ComputedStyle) -> Option<(f32, f32)> {
        let m = self.measure.get_or_init(|| text_measure(self.profile));
        let font = (**m).as_ref()?.font(style)?;
        Some(font.char_widths(self.profile.meta.os.family))
    }
}

/// Проверка при создании страницы: таблица агента для ОС профиля найдена и прочитана
/// (иначе — текст ошибки с проверенными путями).
pub fn check_user_agent_sheet(profile: &Profile) -> Result<(), String> {
    ua_parsed(platform_of(profile)).map(|_| ())
}

/// Таблица агента для каскада; ошибка — у вызывающего (стилей без неё нет). `quirks` — режим
/// документа полный quirks (limited quirks лист не подключает, Blink `Document::InQuirksMode`).
fn ua_sheets(platform: Platform, quirks: bool) -> Result<Vec<StyleSheet>, String> {
    let mut v = vec![StyleSheet::new(Origin::UserAgent, ua_parsed(platform)?)];
    if quirks {
        v.push(StyleSheet::new(Origin::UserAgent, ua_quirks_parsed(platform)?));
    }
    Ok(v)
}

/// Внутренние размеры окна браузера из профиля (с переопределением DevTools, ADR 059) — окно
/// просмотра верхнего уровня.
pub(crate) fn profile_viewport(p: &Profile) -> (u32, u32) {
    let w = &crate::emulation::screen(p).window;
    (w.inner_width, w.inner_height)
}

/// Настройки шрифта из профиля: `fonts.default_sizes.fixed` — `medium` для `monospace`
/// (Blink `Settings::DefaultFixedFontSize`).
fn font_settings_of(p: &Profile) -> FontSettings {
    FontSettings {
        default_fixed_font_size: i32::try_from(p.fonts.default_sizes.fixed).unwrap_or(0),
        ..FontSettings::default()
    }
}

/// Среда стилей из профиля: окно просмотра `vp` (`Window::viewport_size`), шрифт по умолчанию —
/// `fonts.default_sizes.standard` (Blink `Settings::DefaultFontSize`).
fn media_of(p: &Profile, vp: (u32, u32)) -> Media {
    Media {
        viewport_width: f64::from(vp.0),
        viewport_height: f64::from(vp.1),
        default_font_size: f64::from(p.fonts.default_sizes.standard),
    }
}

/// Окно просмотра медиа-запросов и `vw`/`vh` документа окна `w` с раскладкой `vp`: при печати —
/// [`crate::Window::media_viewport`]. Одно на раскладку, чтения стиля и сверку анимаций: иначе правила
/// печати применяются к ним по-разному, а каждая смена сбрасывает стили.
fn media_viewport<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>, vp: (u32, u32)) -> (u32, u32) {
    crate::emulation::print_media().and_then(|_| crate::Window::media_viewport(w, cx)).unwrap_or(vp)
}

/// Медиа-среда (`MediaValues`) из профиля с окном просмотра `vp` (`Window::viewport_size`). Что профиль не задаёт, — значения окна Chrome на
/// настольной ОС: тип `screen`, режим `browser`, окно `normal`, изменяемый размер, без
/// сегментов, сценарии включены, быстрое обновление, 3D включено. Единицы шрифта — по метрикам
/// шрифта начального стиля документа ([`initial_font_sizes`]). Переопределения DevTools (ADR 059) — поверх профиля: экран, тип носителя, признаки медиа;
/// эмуляция касания — указатель `coarse` без наведения (Blink
/// `DevToolsEmulator::SetTouchEventEmulationEnabled`). `scheme` — предпочтение документа
/// ([`crate::color_scheme::preferred`]).
pub(crate) fn media_env_of(p: &Arc<Profile>, quirks: bool, vp: (u32, u32), scheme: prof::ColorScheme) -> MediaEnv {
    let e = crate::emulation::current();
    let screen = crate::emulation::screen(p);
    let vp = css::Size { width: f64::from(vp.0), height: f64::from(vp.1) };
    let mq = &p.features.media_queries;
    let pointer = |k: prof::PointerKind| match k {
        prof::PointerKind::None => css::PointerType::None,
        prof::PointerKind::Coarse => css::PointerType::Coarse,
        prof::PointerKind::Fine => css::PointerType::Fine,
    };
    let (primary_pointer, any_pointer, primary_hover, any_hover) = match e.touch_points {
        Some(_) => (prof::PointerKind::Coarse, prof::PointerKind::Coarse, prof::HoverKind::None, prof::HoverKind::None),
        None => (p.input.pointer, p.input.any_pointer, p.input.hover, p.input.any_hover),
    };
    let m = &e.media;
    MediaEnv {
        media_type: e.media_type.clone().unwrap_or_else(|| "screen".into()),
        strict_mode: !quirks,
        viewport: vp,
        small_viewport: vp,
        large_viewport: vp,
        dynamic_viewport: vp,
        vertical_writing: false,
        font: initial_font_sizes(p),
        device_width: i32::try_from(screen.width).unwrap_or(i32::MAX),
        device_height: i32::try_from(screen.height).unwrap_or(i32::MAX),
        device_pixel_ratio: screen.device_pixel_ratio,
        // `ScreenInfo::depth_per_component`: глубина цвета на три компонента.
        color_bits_per_component: i32::try_from(p.screen.color_depth / 3).unwrap_or(0),
        monochrome_bits_per_component: 0,
        color_gamut: match m.color_gamut.unwrap_or(mq.color_gamut) {
            prof::ColorGamut::Srgb => css::ColorGamut::Srgb,
            prof::ColorGamut::P3 => css::ColorGamut::P3,
            prof::ColorGamut::Rec2020 => css::ColorGamut::Rec2020,
        },
        device_supports_hdr: mq.dynamic_range == prof::DynamicRange::High,
        three_d_enabled: true,
        primary_pointer: pointer(primary_pointer),
        available_pointers: css::Pointers {
            none: any_pointer == prof::PointerKind::None,
            coarse: any_pointer == prof::PointerKind::Coarse,
            fine: any_pointer == prof::PointerKind::Fine,
        },
        primary_hover: match primary_hover {
            prof::HoverKind::None => css::HoverType::None,
            prof::HoverKind::Hover => css::HoverType::Hover,
        },
        available_hovers: css::Hovers {
            none: any_hover == prof::HoverKind::None,
            hover: any_hover == prof::HoverKind::Hover,
        },
        display_mode: css::DisplayMode::Browser,
        window_show_state: css::WindowShowState::Normal,
        resizable: true,
        color_scheme: match scheme {
            prof::ColorScheme::Light => css::ColorScheme::Light,
            prof::ColorScheme::Dark => css::ColorScheme::Dark,
        },
        contrast: match m.contrast.unwrap_or(mq.prefers_contrast) {
            prof::Contrast::NoPreference => css::Contrast::NoPreference,
            prof::Contrast::More => css::Contrast::More,
            prof::Contrast::Less => css::Contrast::Less,
            prof::Contrast::Custom => css::Contrast::Custom,
        },
        reduced_motion: m.reduced_motion.unwrap_or(mq.prefers_reduced_motion == prof::ReducedMotion::Reduce),
        reduced_data: m.reduced_data.unwrap_or(false),
        reduced_transparency: m.reduced_transparency.unwrap_or(mq.prefers_reduced_transparency == prof::ReducedTransparency::Reduce),
        forced_colors: m.forced_colors.unwrap_or(mq.forced_colors == prof::ForcedColors::Active),
        inverted_colors: mq.inverted_colors == Some(prof::InvertedColors::Inverted),
        navigation_controls: css::NavigationControls::None,
        horizontal_viewport_segments: 1,
        vertical_viewport_segments: 1,
        device_posture: css::DevicePosture::Continuous,
        scripting: css::Scripting::Enabled,
        update: css::Update::Fast,
    }
}

/// Таблица элемента `style` (HTML или SVG): `type` пустой или `text/css` (Blink
/// `StyleElement::IsCSS`), текст — дочерние текстовые узлы.
pub(crate) fn style_sheet_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<(String, Option<String>)> {
    let q = n.qual_name()?;
    let html = q.ns == html5ever::ns!(html);
    if &*q.local != "style" || !(html || q.ns == html5ever::ns!(svg)) {
        return None;
    }
    let ty = n.attribute(cx, "type").unwrap_or_default();
    if !ty.is_empty() && !ty.eq_ignore_ascii_case("text/css") {
        return None;
    }
    Some((node::child_text_content(cx, n), n.attribute(cx, "media")))
}

impl DocStyles {
    fn new(profile: &Arc<Profile>, registry: (Registered, String)) -> Result<Self, String> {
        let platform = platform_of(profile);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let styles = new_styles(ua_sheets(platform, false)?, registry, profile, platform, Default::default(), None);
        Ok(DocStyles {
            styles,
            version: u64::MAX,
            point: 0,
            pending: Vec::new(),
            sheet_version: SHEETS.with(std::cell::Cell::get),
            sheet_set: 0,
            images: None,
            bar_parts: Vec::new(),
            recs: Vec::new(),
            next_key: 0,
            sheets: Vec::new(),
            platform,
            density: profile.screen.device_pixel_ratio,
            props: css::computable(&enabled).into(),
            scroll: ScrollState::default(),
            anchor: Anchor::None,
            state: 0,
            rebuilt: 0,
            user: UserSnapshot::default(),
            open_styles: Vec::new(),
            container_queries: false,
            container_units: false,
            containers: HashMap::new(),
            layout: None,
            css: crate::animation::css::DocCss::default(),
            watch: crate::animation::watch::Watch::default(),
            keyframes_stale: true,
            keyframes_added: false,
            media: None,
            ua_quirks: false,
            next_sheets: None,
            geometry_moved: true,
            edited: 0,
            edits: Edits::default(),
            detached: HashSet::new(),
            boxless_seen: 0,
            attr_names: None,
            viewer: false,
        })
    }

    /// Данные элементов и таблицы — по текущей версии дерева, стили — по текущим состояниям
    /// `:hover`/`:focus` (сбрасываются целиком).
    fn sync<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        nodes: &MemberVec<Node>,
        profile: &Arc<Profile>,
        quirks: bool,
    ) -> Result<(), String> {
        self.styles.set_link_colors(crate::link_colors::of(cx, doc));
        // Без реестра база не нужна; у появившегося её ставят `sync_sheets` и `register_property`.
        if self.styles.has_registry() {
            self.styles.set_document_base(&<Node as untra_bindings::NodeMethods<crate::Dom>>::base_uri(doc, cx));
        }
        let sheets = SHEETS.with(std::cell::Cell::get);
        // `</style>` разобран без смены дерева (Blink `FinishParsingChildren`).
        let closed = self.open_styles.iter().any(|&i| nodes.get(cx, i as usize).is_none_or(|n| !style_parsing(cx, n)));
        let moved = self.version != node::style_version();
        let point = self.point_moves();
        if moved {
            self.keep_repaint(cx, doc, nodes, profile, quirks);
        }
        // Режим причуд — во флагах документа, их сдвиг точечный.
        let quirks_changed = self.ua_quirks != quirks;
        // Пришла или изменилась таблица (Blink `SetNeedsActiveStyleUpdate`).
        let resheet = self.sheet_version != sheets;
        if (moved && !point) || quirks_changed {
            let why = [(moved, "version"), (resheet, "sheets"), (closed, "closed"), (quirks_changed, "quirks")];
            let why: Vec<&str> = why.iter().filter(|w| w.0).map(|w| w.1).collect();
            return self.full_sync(cx, doc, nodes, profile, quirks, &why.join("+"));
        }
        // Порядок — правки дерева и состояния пользователя, затем таблицы: первые сбрасывают
        // элементы, с которыми прежние правила совпадают иначе, чем до правок; вторые — совпавшие с
        // правилами изменённых таблиц уже в новом дереве.
        let owner = |i: u32| self.recs.get(i as usize).is_some_and(|r| matches!(r.local.as_str(), "style" | "link"));
        let owners = self.pending.iter().any(|&(i, _)| owner(i));
        if moved && self.pending.is_empty() {
            // Сдвиги только от других документов (без окна, кадров): дерево и стили этого — те же,
            // раскладка годна.
            let old = self.version;
            self.synced();
            if let Some(c) = self.layout.as_mut().filter(|c| c.key.version == old) {
                c.key.version = self.version;
            }
        } else if moved {
            let t0 = std::time::Instant::now();
            let structure = self.pending.iter().any(|(_, d)| matches!(d, Dirt::Children(..) | Dirt::Inserted));
            if !self.pending.iter().all(|(_, d)| d.style_only()) {
                self.geometry_moved = true;
            }
            if structure && let Err(why) = self.restructure(cx, doc, nodes, quirks) {
                return self.full_sync(cx, doc, nodes, profile, quirks, &format!("structure, {why}"));
            }
            if !self.apply_pending(cx, nodes, quirks) {
                return self.full_sync(cx, doc, nodes, profile, quirks, "pending");
            }
            POINT_UPDATES.with(|n| n.set(n.get() + 1));
            let what = if structure { "structure" } else { "point" };
            node::trace(|| format!("style {what} {}ms", t0.elapsed().as_millis()));
            self.synced();
            self.state += 1;
            self.edited += 1;
        }
        let user = UserSnapshot::of(cx, doc, nodes);
        if self.user != user {
            let qm = crate::selectors::quirks_of(cx, doc);
            let DocStyles { styles, recs, user: old, containers, watch, .. } = self;
            let mut reset = false;
            let cell = RefCell::new(&mut *cx);
            let tree = Tree { cx: &cell, nodes, recs, quirks: qm, containers, modal: OnceCell::new() };
            let mut in_has = Vec::new();
            old.changed(&user, recs, |i, state| {
                if styles.state_changed(&tree, i, state) {
                    reset = true;
                    // Охват сброса (элемент, поддерево или всё — у соседей) `Styles` не сообщает.
                    watch.all();
                }
                if styles.user_state_in_has(&tree, i, state) {
                    in_has.push(i);
                }
            });
            let anchors = styles.has_targets(&tree, recs.len() as u32, &in_has, &[]);
            reset |= !anchors.is_empty();
            self.invalidate_targets(anchors);
            self.user = user;
            // Состояние без селекторов с ним стилей не трогает.
            if reset {
                self.state += 1;
            }
        }
        if resheet || closed || owners || self.next_sheets.is_some() {
            self.sync_sheets(cx, doc, nodes, quirks, resheet)?;
        }
        Ok(())
    }

    /// Смена набора таблиц при учтённых правках дерева (Blink `StyleEngine::UpdateActiveStyle` →
    /// `ApplyRuleSetChanges`): данные элементов прежние, стили сбрасываются по правилам изменённых
    /// таблиц ([`Self::apply_sheets`]). Без `resheet` тот же набор ничего не меняет.
    fn sync_sheets<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        nodes: &MemberVec<Node>,
        quirks: bool,
        resheet: bool,
    ) -> Result<(), String> {
        // База — и при том же наборе: `@property` внутри `@media` включит следующая смена среды.
        self.styles.set_document_base(&<Node as untra_bindings::NodeMethods<crate::Dom>>::base_uri(doc, cx));
        let open = std::mem::take(&mut self.open_styles);
        self.open_styles =
            open.into_iter().filter(|&i| nodes.get(cx, i as usize).is_some_and(|n| style_parsing(cx, n))).collect();
        let sheets = match self.next_sheets.take() {
            Some(sheets) => sheets,
            None => {
                let window = node::window_of(cx, doc);
                let found = self.found_sheets(cx, doc, nodes, window);
                if !resheet && self.same_sheets(&found) {
                    return Ok(());
                }
                self.load_sheets(cx, window, found, quirks).inspect_err(|_| {
                    // Набор загружен не весь: следующая сборка — полная.
                    self.sheets.clear();
                    self.version = u64::MAX;
                })?
            }
        };
        self.sheet_version = SHEETS.with(std::cell::Cell::get);
        self.state += 1;
        if !self.apply_sheets(cx, doc, nodes, sheets) {
            self.containers.clear();
            self.rebuilt += 1;
            self.geometry_moved = true;
        }
        Ok(())
    }

    /// Зависит ли стиль элемента `idx` (`pseudo` — его псевдоэлемента) от размеров контейнеров:
    /// есть ли контейнер размера среди предков в плоском дереве, для псевдоэлемента — и сам элемент
    /// (Blink `ElementLayoutUpgrade::ShouldUpgrade`, `ComputedStyle::IsInterleavingRoot`). Предки
    /// идут от корня: стиль верхнего контейнера и всех над ним раскладки не требует, а ниже него
    /// стили не вычисляются. Вид бокса не важен ([`size_container`] его проверяет): у ставшего
    /// строчным в `containers` остаётся прежний размер до раскладки. После `sync`, при текущей
    /// среде медиа-запросов.
    fn in_size_container<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, idx: u32, pseudo: bool) -> bool {
        let first = if pseudo { Some(idx) } else { self.recs[idx as usize].parent };
        let quirks = crate::selectors::quirks_of(cx, doc);
        let window = node::window_of(cx, doc);
        let mut memo = window.map(|w| w.size_containers().take()).unwrap_or_default();
        memo.at((self.version, self.state, layout_count_for_testing()), &self.media, self.recs.len());
        let DocStyles { styles, recs, containers, .. } = self;
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs, quirks, containers, modal: OnceCell::new() };
        let found = memo.find(first, |i| recs[i as usize].parent, |i| untra_style::container_axes(&styles.resolve(&tree, i)).is_some());
        // Ленивое состояние, заведённое при сопоставлении, стили не меняет.
        self.version = node::style_version();
        memo.moved(self.version);
        if let Some(w) = window {
            w.size_containers().set(memo);
        }
        found
    }

    /// [`Self::in_size_container`] для узла `el`; узел вне индекса стиля не получает.
    fn in_container<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, el: Gc<'s, Node>, pseudo: bool) -> bool {
        dense(cx, nodes, el).is_some_and(|idx| self.in_size_container(cx, doc, nodes, idx, pseudo))
    }

    /// Сборка снята с текущих версий стилей: сдвиги до этого момента учтены.
    fn synced(&mut self) {
        self.version = node::style_version();
        self.point = node::point_version();
        self.pending.clear();
    }

    /// Номера элементов, чьи данные переживают смену плотного индекса: смещения прокрутки и память
    /// убранных анимацией псевдоэлементов.
    fn held(&self) -> Vec<u32> {
        let mut held: Vec<u32> = self.scroll.elements().map(|(i, _)| i).chain(self.css.cleared_elements()).collect();
        held.sort_unstable();
        held.dedup();
        held
    }

    /// Элементы [`DocStyles::held`] перед сменой индекса `nodes`.
    fn hold(&self, cx: &mut Scope<'_, '_>, nodes: &MemberVec<Node>) -> Vec<(u32, Root<Node>)> {
        self.held().into_iter().filter_map(|i| Some((i, Root::new(nodes.get(cx, i as usize)?)))).collect()
    }

    /// Индекс `nodes` сменился: данные `held` — на новые номера. Элемент, ушедший из плоского
    /// дерева (не назначен слоту), остался в документе: его смещение ждёт в
    /// `NodeRare::scrolled_aside`, память псевдоэлементов уходит вместе с его боксом.
    fn place<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, held: &[(u32, Root<Node>)]) {
        let aside = &doc.ensure_rare(cx).scrolled_aside;
        if held.is_empty() && aside.is_empty(cx) {
            return;
        }
        let back = aside.drain(cx);
        let mut to = HashMap::new();
        let scrolled: HashMap<u32, ScrollOffset> = self.scroll.elements().collect();
        for (i, n) in held {
            let n = n.get(cx);
            if let Some(j) = dense(cx, nodes, n) {
                to.insert(*i, j);
            } else if let Some(&o) = scrolled.get(i) {
                aside.keep(cx, n, o);
            }
        }
        self.renumber_held(|i| to.get(&i).copied());
        for (n, o) in back {
            let n = n.get(cx);
            match dense(cx, nodes, n) {
                Some(j) => self.scroll.restore(Some(j), o),
                None => aside.keep(cx, n, o),
            }
        }
    }

    /// Новые номера элементов прежнего индекса `nodes`, чьи боксы переживут полную пересборку, —
    /// до неё. `None` — элемента нет или бокс новый: он или предок снят ([`Self::detached`]),
    /// сменил родителя в плоском дереве (Blink `Node::FlatTreeParentChanged`) или вид бокса
    /// ([`Styles::reattached`]). Записи, которой нет, — после прерванной [`Self::restructure`]:
    /// индекс уже новый.
    fn new_numbers<'s>(&self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>) -> Vec<Option<u32>> {
        let mut to = vec![None; nodes.len(cx)];
        let mut next = 0;
        let mut cur = flat_tree::next(cx, doc, doc);
        while let Some(n) = cur {
            if n.is_element() {
                if let Some(old) = dense(cx, nodes, n) {
                    let parent = flat_tree::parent(cx, n).and_then(|p| dense(cx, nodes, p));
                    let same = !self.detached.contains(&old)
                        && !self.styles.reattached().contains(&old)
                        && self.recs.get(old as usize).is_none_or(|r| r.parent == parent)
                        && parent.is_none_or(|p| to[p as usize].is_some());
                    to[old as usize] = same.then_some(next);
                }
                next += 1;
            }
            cur = flat_tree::next(cx, n, doc);
        }
        to
    }

    /// Данные [`DocStyles::held`] — на новые номера; `None` — забыть.
    fn renumber_held(&mut self, to: impl Fn(u32) -> Option<u32>) {
        self.scroll.renumber(&to);
        self.css.renumber(&to);
    }

    /// Полная пересборка (`why` — причина для следа): плотные индексы, данные элементов,
    /// таблицы; стили сбрасываются целиком.
    fn full_sync<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        nodes: &MemberVec<Node>,
        profile: &Arc<Profile>,
        quirks: bool,
        why: &str,
    ) -> Result<(), String> {
        STYLE_REBUILDS.with(|n| n.set(n.get() + 1));
        let t0 = std::time::Instant::now();
        let held = self.hold(cx, nodes);
        let step = self.layout.is_some().then(|| self.new_numbers(cx, doc, nodes));
        collect_elements(cx, doc, nodes);
        self.detached.clear();
        if let Some(step) = step {
            self.edits.renumber(step);
        }
        self.place(cx, doc, nodes, &held);
        // Набор, собранный при вставке, уже в `sheets`: каскад — по нему.
        if let Some(sheets) = self.next_sheets.take() {
            self.styles = new_styles(sheets, registry_of(cx, doc), profile, self.platform, crate::link_colors::of(cx, doc), Some(&self.styles));
        }
        self.watch.all();
        let resheet = self.sheet_version != SHEETS.with(std::cell::Cell::get);
        self.rebuild(cx, doc, nodes, profile, quirks, resheet)?;
        node::trace(|| format!("style rebuild {why} {}ms", t0.elapsed().as_millis()));
        self.synced();
        self.sheet_version = SHEETS.with(std::cell::Cell::get);
        self.user = UserSnapshot::of(cx, doc, nodes);
        self.state += 1;
        self.edited += 1;
        // Плотные индексы новые, стили сброшены целиком.
        self.containers.clear();
        self.rebuilt += 1;
        self.geometry_moved = true;
        Ok(())
    }

    /// Точечные правки `pending` (Blink `StyleEngine::AttributeChangedForElement`,
    /// `ClassChangedForElement`, `IdChangedForElement`, `PseudoStateChanged`, текст —
    /// `:empty`): данные изменённых элементов пересобираются, стили сбрасываются у них, у
    /// следующих соседей или целиком — по месту признака в селекторах (`Styles::*_reach`);
    /// поддерево сброшенного пересчитывается по смене стиля родителя. `false` — правка вне
    /// точечной (`<base>`, `<meta>`, состояние таблицы ячеек): нужна полная пересборка.
    fn apply_pending<'s>(&mut self, cx: &mut Scope<'s, '_>, nodes: &MemberVec<Node>, quirks: bool) -> bool {
        let platform = self.platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        let hints_ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let mut tables: HashMap<u32, crate::hints::Table> = HashMap::new();
        let pending = std::mem::take(&mut self.pending);
        let mut targets: Vec<(u32, Reach)> = Vec::new();
        // Элементы со сменой признака из аргумента `:has()`; родители со сменой детей.
        let (mut in_has, mut parents) = (Vec::new(), Vec::new());
        // Смена признака из `S` в `:nth-*(of S)`: элемент и охват детей его родителя.
        let mut nth: Vec<(u32, Reach)> = Vec::new();
        // Охват каждой правки — для следа.
        let mut reaches: Vec<Reach> = Vec::with_capacity(pending.len());
        for (idx, dirt) in &pending {
            let idx = *idx;
            let Some(n) = nodes.get(cx, idx as usize) else { return false };
            let Some(rec) = self.recs.get(idx as usize) else { return false };
            // Базовый адрес, язык документа и общие подсказки ячеек таблицы. Смену детей разобрал
            // `restructure`, набор таблиц после правки `<style>` и `<link>` — `sync_sheets`.
            if !matches!(dirt, Dirt::Children(..)) && matches!(rec.local.as_str(), "base" | "meta" | "table") {
                return false;
            }
            if reassigns_slots(&rec.local, dirt) {
                return false;
            }
            let mut reach = Reach::None;
            let mut target = idx;
            let mut has = false;
            // Выбранность и вид списка меняются сразу у нескольких пунктов `select`.
            let list = matches!(rec.local.as_str(), "select" | "option" | "optgroup");
            let field = list || matches!(rec.local.as_str(), "input" | "textarea");
            let mut input = match dirt {
                Dirt::Attr(name) => field && !style_only_attribute(name),
                Dirt::Data(_) | Dirt::Form => field,
                _ => false,
            };
            match dirt {
                Dirt::Attr(name) => {
                    let name = name.as_str();
                    // Подсказки, атрибуты дерева, `style` и `attr()` в значениях — у самого
                    // элемента; его поддерево пересчитается, если его стиль изменится.
                    reach = Reach::Subject;
                    let id = n.attribute(cx, "id");
                    let class = n.attribute(cx, "class");
                    let attrs = tree_attributes(cx, n);
                    let hints = presentational_hints(cx, n, nodes, &mut tables, &hints_ctx);
                    let rec = &mut self.recs[idx as usize];
                    if name == "style" {
                        rec.style = n.attribute(cx, "style").map(|t| css::parse_declaration_list(&t, &ctx));
                    }
                    if rec.class != class {
                        let (a, b) = (rec.class.as_deref().unwrap_or(""), class.as_deref().unwrap_or(""));
                        let tokens = |s: &str| s.split(crate::hints::is_html_space).filter(|t| !t.is_empty()).map(str::to_owned).collect::<HashSet<_>>();
                        let (a, b) = (tokens(a), tokens(b));
                        for c in a.symmetric_difference(&b) {
                            let r = self.styles.class_reach(c);
                            if r == Reach::All {
                                node::trace(|| format!("reach-all class:{c} sel:{}", self.styles.class_all_by(c).unwrap_or("?")));
                            }
                            reach = reach.max(r);
                            has |= self.styles.class_in_has(c);
                            nth.extend(self.styles.class_nth(c).map(|r| (idx, r)));
                        }
                    }
                    if rec.id != id {
                        for v in [&rec.id, &id].into_iter().flatten() {
                            reach = reach.max(self.styles.id_reach(v));
                            has |= self.styles.id_in_has(v);
                            nth.extend(self.styles.id_nth(v).map(|r| (idx, r)));
                        }
                    }
                    let r = self.styles.attribute_reach(name);
                    if r == Reach::All {
                        node::trace(|| format!("reach-all attr:{name} sel:{}", self.styles.attribute_all_by(name).unwrap_or("?")));
                    }
                    reach = reach.max(r);
                    has |= self.styles.attribute_in_has(name);
                    nth.extend(self.styles.attribute_nth(name).map(|r| (idx, r)));
                    rec.id = id;
                    rec.class = class;
                    input |= rec.attrs != attrs;
                    rec.attrs = attrs;
                    rec.hints = hints;
                    let local = rec.local.clone();
                    for &s in attr_states(name) {
                        reach = reach.max(self.own_state(s, list, &mut has));
                    }
                    let local = local.as_str();
                    // Выбранность пунктов — у всего `select`; группа переключателей и кнопка по
                    // умолчанию формы — у других полей.
                    if matches!(local, "option" | "optgroup") && matches!(name, "selected" | "disabled") {
                        target = select_of(&self.recs, idx).unwrap_or(idx);
                    }
                    if (matches!(local, "input" | "button") && matches!(name, "checked" | "name" | "type" | "form"))
                        || (local == "form" && name == "id")
                    {
                        self.others(&mut targets, &[DomState::Checked, DomState::Indeterminate, DomState::Default]);
                    }
                }
                Dirt::Data(text) => {
                    if *text {
                        self.styles.text_inserted(idx);
                    }
                    if self.recs[idx as usize].local == "textarea" {
                        reach = self.own_state(DomState::PlaceholderShown, list, &mut has);
                    }
                    reach = reach.max(self.own_state(DomState::Empty, false, &mut has));
                }
                Dirt::Form => {
                    reach = Reach::Subject;
                    for s in [DomState::Checked, DomState::Indeterminate, DomState::PlaceholderShown] {
                        reach = reach.max(self.own_state(s, list, &mut has));
                    }
                    let local = self.recs[idx as usize].local.clone();
                    if local == "option" {
                        target = select_of(&self.recs, idx).unwrap_or(idx);
                    }
                    if local == "input" && crate::forms::input_type(cx, n) == "radio" {
                        self.others(&mut targets, &[DomState::Checked, DomState::Indeterminate]);
                    }
                }
                // Blink `CheckForSiblingStyleChanges`: `:empty` родителя; положение детей среди
                // соседей и якоря `:has()` — ниже, по флагам сопоставления.
                Dirt::Children(empty, _) => {
                    if *empty {
                        reach = self.own_state(DomState::Empty, false, &mut has);
                    }
                    parents.push(idx);
                }
                Dirt::Content(text) => {
                    if *text {
                        self.styles.text_inserted(idx);
                    }
                }
                // Поддерево собрано заново (`restructure`).
                Dirt::Inserted => {
                    reaches.push(Reach::None);
                    continue;
                }
                Dirt::State(states) => {
                    reach = Reach::Subject;
                    self.recs[idx as usize].animations = crate::animation::effect::sampled(cx, n);
                    for &s in *states {
                        reach = reach.max(self.own_state(s, list, &mut has));
                    }
                }
                Dirt::Animation => {
                    reach = Reach::Subject;
                    self.recs[idx as usize].animations = crate::animation::effect::sampled(cx, n);
                }
            }
            if has {
                in_has.push(idx);
            }
            if input {
                // Пункты показывает их `select`.
                self.edits.inputs.push(select_of(&self.recs, idx).unwrap_or(idx));
            }
            // Другой элемент (`select` пункта) — с поддеревом: в нём сам элемент.
            if target != idx && reach != Reach::None {
                reach = reach.max(Reach::Element);
            }
            targets.push((target, reach));
            reaches.push(reach);
        }
        if !in_has.is_empty() || !parents.is_empty() || !nth.is_empty() {
            parents.sort_unstable();
            parents.dedup();
            let DocStyles { styles, recs, containers, .. } = self;
            let cell = RefCell::new(&mut *cx);
            let quirks = if quirks { QuirksMode::Quirks } else { QuirksMode::NoQuirks };
            let tree = Tree { cx: &cell, nodes, recs, quirks, containers, modal: OnceCell::new() };
            for (idx, dirt) in &pending {
                if let Dirt::Children(_, Spot::New { gaps, ends }) = dirt
                    && !gaps.is_empty()
                {
                    let kids: Vec<u32> = children(recs, *idx).collect();
                    targets.extend(styles.child_targets(&tree, &kids, gaps, ends));
                }
            }
            let anchors = styles.has_targets(&tree, recs.len() as u32, &in_has, &parents);
            if let Some(r) = styles.has_nth() {
                nth.extend(anchors.iter().filter(|&&(_, a)| a != Reach::All).map(|&(a, _)| (a, r)));
            }
            targets.extend(anchors);
            // Счёт `:nth-*(of S)` у соседей по обе стороны (Blink `PossiblyScheduleNthPseudoInvalidations`):
            // дети родителя, если сопоставлялись с `:nth-*(of …)`. У назначенного слоту соседи по
            // дереву узлов — в разных слотах плоского дерева: как у `Reach::Siblings`, всё.
            nth.sort_unstable();
            nth.dedup();
            targets.extend(nth_targets(recs, &nth, |kids| styles.nth_of_marked(&tree, kids)));
        }
        node::trace(|| format!("reach {} nth:{} targets:{} {}", reach_summary(&pending, &reaches), nth.len(), targets.len(), style_totals(&self.styles, self.recs.len())));
        self.invalidate_targets(targets);
        true
    }

    /// Правила собраны и соответствуют таблицам: по ним можно судить, что правка стиля не меняет.
    fn rules_current(&self) -> bool {
        self.version != u64::MAX && self.next_sheets.is_none() && self.sheet_version == SHEETS.with(std::cell::Cell::get)
    }

    /// Есть ли псевдокласс `s` в правилах.
    fn state_matters(&self, s: DomState) -> bool {
        self.styles.state_reach(s) != Reach::None
    }

    /// Есть ли в правилах атрибут `name` или разница его значений `old` и `new` (классы, `id`), в
    /// том числе внутри `:has()` и `:nth-*(of S)`, или `attr()` с ним.
    fn attr_in_rules(&mut self, w: Option<Gc<'_, crate::Window>>, name: &html5ever::QualName, old: Option<&str>, new: Option<&str>) -> bool {
        let (st, local) = (&self.styles, &*name.local);
        if st.attribute_reach(local) != Reach::None || st.attribute_in_has(local) || st.attribute_nth(local).is_some() {
            return true;
        }
        if name.ns == html5ever::ns!() {
            if local == "class" {
                let tokens = |s: Option<&str>| {
                    s.unwrap_or("").split(crate::hints::is_html_space).filter(|t| !t.is_empty()).map(str::to_owned).collect::<HashSet<_>>()
                };
                let hit = |c: &String| st.class_reach(c) != Reach::None || st.class_in_has(c) || st.class_nth(c).is_some();
                if tokens(old).symmetric_difference(&tokens(new)).any(hit) {
                    return true;
                }
            }
            if local == "id"
                && [old, new].into_iter().flatten().any(|v| st.id_reach(v) != Reach::None || st.id_in_has(v) || st.id_nth(v).is_some())
            {
                return true;
            }
            if attr_states(local).iter().any(|&s| self.state_matters(s)) {
                return true;
            }
        }
        let set = self.sheet_set;
        if self.attr_names.as_ref().is_none_or(|(k, _)| *k != set) {
            let mut names = AttrNames::default();
            if let Some(w) = w {
                w.with_sheets(|store| {
                    let mut seen = HashSet::new();
                    for s in &self.sheets {
                        let root = match &s.source {
                            Source::Inline { .. } | Source::Cssom(_) => s.inline.clone(),
                            Source::Link(key) => store.parsed(key),
                        };
                        if let Some(root) = root {
                            names.sheet(store, &root, &mut seen);
                        }
                    }
                });
            }
            self.attr_names = Some((set, names));
        }
        self.attr_names.as_ref().is_some_and(|(_, n)| n.has(local))
    }

    /// Охват смены состояния `s` у самого элемента; `has` — состояние есть и в аргументе
    /// `:has()`. `list` — смена у `select` и его пунктов: она задевает и другие пункты, поэтому
    /// якоря ищутся везде.
    fn own_state(&self, s: DomState, list: bool, has: &mut bool) -> Reach {
        if list {
            return self.styles.state_reach(s);
        }
        *has |= self.styles.state_in_has(s);
        self.styles.own_state_reach(s)
    }

    /// Сброс стилей по охвату (`Reach`) у каждого элемента `targets`.
    fn invalidate_targets(&mut self, targets: Vec<(u32, Reach)>) {
        let mut seen = HashSet::new();
        let mut count = 0;
        for (t, reach) in targets {
            count += u64::from(reach != Reach::None);
            match reach {
                Reach::None => {}
                Reach::Subject => self.invalidate(t, Change::Own),
                Reach::Element => self.invalidate(t, Change::Element),
                Reach::Siblings => {
                    // Соседи хозяина — в разных слотах плоского дерева.
                    if self.recs[t as usize].slot.is_some() || self.recs[t as usize].parent.is_none() {
                        self.invalidate(0, Change::All);
                        continue;
                    }
                    for j in unseen_siblings(&self.recs, t, &mut seen) {
                        count += 1;
                        self.invalidate(j, Change::Element);
                    }
                }
                Reach::All => self.invalidate(0, Change::All),
            }
        }
        INVALIDATIONS.with(|n| n.set(n.get() + count));
    }

    /// Сброс в `styles` и в поиске анимаций.
    fn invalidate(&mut self, idx: u32, change: Change) {
        match change {
            Change::Own => self.watch.own(idx),
            Change::Element => self.watch.subtree(idx),
            Change::All => self.watch.all(),
        }
        self.styles.invalidate(idx, change);
    }

    /// Среда расчёта стилей: смена сбрасывает их и действующие `@keyframes`.
    fn set_media(&mut self, media: Media, env: MediaEnv) {
        if !self.media.as_ref().is_some_and(|(m, e)| *m == media && *e == env) {
            self.media = Some((media, env.clone()));
            self.keyframes_stale = true;
            self.watch.all();
        }
        self.styles.set_media(media);
        self.styles.set_layout_zoom(layout_zoom(self.density));
        self.styles.set_media_env(env);
    }

    /// Собирает `@keyframes` документа, если сменились таблицы или среда ([`Self::set_media`]).
    fn refresh_keyframes(&mut self, window: &crate::Window, quirks: bool) {
        let Some((_, env)) = &self.media else { return };
        // На время прохода `css` — у него.
        if !self.keyframes_stale || self.css.busy {
            return;
        }
        self.keyframes_stale = false;
        let platform = self.platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        let sources = self.sheets.iter().filter_map(|s| {
            let sheet = match &s.source {
                Source::Link(key) => window.with_sheets(|t| t.parsed(key)),
                _ => s.inline.clone(),
            };
            Some((sheet?, s.media.clone(), s.tree_scope))
        });
        self.css.refresh(window, sources.collect(), SHEETS.with(std::cell::Cell::get), env, &ctx);
    }

    /// Прочитан стиль `style` элемента `idx` (`None` — его псевдоэлемента), а CSS-анимаций у
    /// документа нет: `true` — чтение встретило `animation-name`, нужен [`animation_pass`].
    fn first_animation<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        nodes: &MemberVec<Node>,
        quirks: QuirksMode,
        idx: u32,
        style: Option<&Arc<ComputedStyle>>,
    ) -> bool {
        if self.css.is_empty() || self.css.busy || self.css.named {
            return false;
        }
        let DocStyles { styles, recs, containers, watch, container_queries, .. } = self;
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs, quirks, containers, modal: OnceCell::new() };
        self.css.named = watch.chain(styles, &tree, idx, style, *container_queries);
        self.css.named
    }

    /// Вставка и удаление элементов без смены набора таблиц (Blink `ContainerNode::ChildrenChanged`:
    /// `SetNeedsStyleRecalc` вставленного поддерева, `CheckForSiblingStyleChanges` родителя): плотный
    /// индекс — заново по плоскому дереву, данные и стили оставшихся элементов переносятся на новые
    /// индексы; вставленные (новые, перенесённые, [`Dirt::Inserted`]) собираются заново вместе с
    /// поддеревом; правки `pending` — на новые индексы (у удалённых и вставленных — отбрасываются),
    /// смена детей разбирается в [`Self::apply_pending`]. Номер (`Rec::key`), а с ним область
    /// тени и владелец таблицы у оставшихся прежние: их таблицы — те же. `Err` — нужна полная
    /// пересборка: вставка или удаление корня, `head`, `body`, `<base>`, слота, пунктов и групп полей
    /// формы, действующего на документ `<meta>` ([`document_meta`]) или правка атрибута `<meta>`,
    /// смена назначения слотам ([`reassigns_slots`]). Причина — в `Err`, для следа.
    fn restructure<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, quirks: bool) -> Result<(), String> {
        if self.ua_quirks != quirks {
            return Err("quirks".to_string());
        }
        // Переназначенный собирается заново или выпадает из плоского дерева, и запись о нём
        // теряется, а соседи по дереву узлов (`[slot=n] + span`) остаются на месте.
        if self.pending.iter().any(|(i, d)| self.recs.get(*i as usize).is_none_or(|r| reassigns_slots(&r.local, d))) {
            return Err("slot".to_string());
        }
        // Правка атрибута `<meta>` — полная пересборка, даже если он тут же снят или перенесён.
        let meta_attr = |(i, d): &(u32, Dirt)| matches!(d, Dirt::Attr(_)) && self.recs[*i as usize].local == "meta";
        if self.pending.iter().any(meta_attr) {
            return Err("meta attribute".to_string());
        }
        // Прежний индекс каждого элемента в новом порядке (до перезаписи `style_index`).
        let mut list: Vec<Option<u32>> = Vec::with_capacity(self.recs.len());
        let mut cur = flat_tree::next(cx, doc, doc);
        while let Some(n) = cur {
            if n.is_element() {
                let i = n.style_index.get(cx);
                list.push(nodes.get(cx, i as usize).is_some_and(|x| Gc::ptr_eq(x, n)).then_some(i));
            }
            cur = flat_tree::next(cx, n, doc);
        }
        let mut to = vec![u32::MAX; self.recs.len()];
        for (j, old) in list.iter().enumerate() {
            if let Some(i) = old {
                to[*i as usize] = j as u32;
            }
        }
        // Элемент в фокусе снят с поддеревом: цепочку `:focus-within` сбрасывают его оставшиеся
        // предки (прежние записи до их замены).
        let focus_rest = self.user.focus.filter(|&i| to[i as usize] == u32::MAX).and_then(|i| {
            let mut p = self.recs.get(i as usize).and_then(|r| r.parent);
            while let Some(q) = p {
                if to[q as usize] != u32::MAX {
                    return Some(to[q as usize]);
                }
                p = self.recs.get(q as usize).and_then(|r| r.parent);
            }
            None
        });
        let banned = |r: &Rec| {
            r.meta
                || matches!(
                    r.local.as_str(),
                    "html" | "head" | "body" | "base" | "slot" | "select" | "option" | "optgroup" | "fieldset" | "legend"
                )
        };
        // Поля и формы: группа переключателей и кнопка по умолчанию — у других полей.
        let form = |local: &str| matches!(local, "input" | "button" | "form");
        let mut fields = false;
        for (i, r) in self.recs.iter().enumerate() {
            if to[i] == u32::MAX {
                if banned(r) {
                    return Err(format!("removed {}", r.local));
                }
                fields |= form(&r.local);
            }
        }
        let held = self.hold(cx, nodes);
        forget_elements(cx, nodes);
        // Тот же обход: дерево с первого не менялось.
        let mut cur = flat_tree::next(cx, doc, doc);
        while let Some(n) = cur {
            if n.is_element() {
                n.style_index.set(cx, nodes.len(cx) as u32);
                nodes.push(cx, n);
            }
            cur = flat_tree::next(cx, n, doc);
        }
        self.place(cx, doc, nodes, &held);
        let platform = self.platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        let hints_ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let mut tables: HashMap<u32, crate::hints::Table> = HashMap::new();
        let inserted: HashSet<u32> = self.pending.iter().filter(|(_, d)| *d == Dirt::Inserted).map(|(i, _)| *i).collect();
        let mut parents: Vec<Option<u32>> = Vec::with_capacity(list.len());
        let mut fresh: Vec<bool> = Vec::with_capacity(list.len());
        let mut from: Vec<Option<u32>> = Vec::with_capacity(list.len());
        for (j, prev) in list.iter().enumerate() {
            let Some(n) = nodes.get(cx, j) else { return Err("index".to_string()) };
            let parent = flat_tree::parent(cx, n).and_then(|p| dense(cx, nodes, p));
            let kept = prev.filter(|&i| {
                !inserted.contains(&i)
                    && !parent.is_some_and(|p| fresh[p as usize])
                    && self.recs[i as usize].parent.map(|q| to[q as usize]) == parent
            });
            parents.push(parent);
            fresh.push(kept.is_none());
            from.push(kept);
        }
        // До отказов ниже и один раз: полная пересборка после них видит уже новый индекс, её перенос
        // ([`Self::new_numbers`]) тогда тождествен.
        self.detached.clear();
        self.styles.remap(&from);
        self.edits.renumber(to.iter().map(|&j| Some(j).filter(|&j| j != u32::MAX && !fresh[j as usize])).collect());
        let mut old: Vec<Option<Rec>> = std::mem::take(&mut self.recs).into_iter().map(Some).collect();
        self.open_styles.clear();
        for (j, prev) in list.iter().enumerate() {
            let Some(n) = nodes.get(cx, j) else { return Err("index".to_string()) };
            let (parent, kept) = (parents[j], from[j]);
            let rec = match kept.and_then(|i| old[i as usize].take()) {
                Some(mut r) => {
                    // Слот назначенного — его плоский родитель; хозяин области — предок
                    // по плоскому дереву, он тоже сохранён.
                    r.slot = r.slot.and(parent);
                    r.scope_host = r.scope_host.map(|h| to[h as usize]);
                    r.parent = parent;
                    r
                }
                None => {
                    let r = Rec::of(cx, n, self.next_key, nodes, &self.recs, &mut tables, &ctx, &hints_ctx);
                    self.next_key += 1;
                    // Перенесённый действовал до снятия, как бы его ни переименовали вне дерева.
                    let moved = prev.and_then(|i| old[i as usize].as_ref()).is_some_and(|r| r.meta);
                    if banned(&r) || moved {
                        return Err(format!("inserted {}", r.local));
                    }
                    fields |= form(&r.local);
                    r
                }
            };
            self.recs.push(rec);
            if style_parsing(cx, n) {
                self.open_styles.push(j as u32);
            }
        }
        let window = node::window_of(cx, doc);
        let found = self.found_sheets(cx, doc, nodes, window);
        if !self.same_sheets(&found) {
            // Вставлен или снят `<style>`/`<link>`: сброс по правилам изменённых таблиц
            // (`StyleEngine::ApplyRuleSetChanges`) вместо полной пересборки.
            match self.load_sheets(cx, window, found, quirks) {
                Ok(sheets) => self.next_sheets = Some(sheets),
                Err(_) => {
                    // Пересборка загрузит набор заново и вернёт ошибку.
                    self.sheets.clear();
                    return Err("sheets".to_string());
                }
            }
        }
        self.watch.remap(&from);
        self.containers = from
            .iter()
            .enumerate()
            .filter_map(|(j, f)| Some((j as u32, *self.containers.get(&(*f)?)?)))
            .collect();
        let map = |i: u32| Some(to[i as usize]).filter(|&j| j != u32::MAX);
        let user = &mut self.user;
        for v in [&mut user.hover, &mut user.active] {
            *v = v.iter().filter_map(|&i| map(i)).collect();
            v.sort_unstable();
        }
        user.key_active = user.key_active.and_then(map);
        user.focus = user.focus.and_then(map);
        user.focus_within_rest = focus_rest.or(user.focus_within_rest.and_then(map));
        let mut spots = self.spots(&to, &fresh, &inserted);
        self.pending = std::mem::take(&mut self.pending)
            .into_iter()
            .filter(|(_, d)| *d != Dirt::Inserted)
            .filter_map(|(i, d)| map(i).filter(|&j| !fresh[j as usize]).map(|j| (j, d)))
            .map(|(j, d)| match d {
                // Все места правок родителя — у первой его записи.
                Dirt::Children(empty, _) => (j, Dirt::Children(empty, spots.remove(&j).unwrap_or_default())),
                d => (j, d),
            })
            .collect();
        if fields {
            let mut targets = Vec::new();
            self.others(&mut targets, &[DomState::Checked, DomState::Indeterminate, DomState::Default]);
            self.invalidate_targets(targets);
        }
        Ok(())
    }

    /// Места вставок и удалений среди детей каждого родителя из `pending` в новой нумерации
    /// (`to` — новый номер прежнего, `fresh` — элемент собран заново, `inserted` — прежние номера
    /// вставленных): оставшиеся дети порядка между собой не меняют, поэтому место удаления —
    /// сразу после ближайшего оставшегося соседа перед удалённым. Сосед неизвестен — место любое.
    fn spots(&self, to: &[u32], fresh: &[bool], inserted: &HashSet<u32>) -> HashMap<u32, Spot> {
        let kept = |i: u32| to.get(i as usize).copied().filter(|&j| j != u32::MAX && !fresh[j as usize]);
        let mut gone: HashMap<u32, Option<u32>> = HashMap::new();
        let mut removals: HashMap<u32, Vec<Option<u32>>> = HashMap::new();
        for (i, d) in &self.pending {
            let Dirt::Children(_, spot) = d else { continue };
            let Some(j) = kept(*i) else { continue };
            let list = removals.entry(j).or_default();
            if let Spot::Removed { child, prev } = spot {
                gone.insert(*child, *prev);
                list.push(*prev);
            }
        }
        let place = |mut prev: Option<u32>, kids: &[u32]| loop {
            let Some(q) = prev else { return Some(0) };
            if inserted.contains(&q) {
                return None;
            }
            if let Some(j) = kept(q) {
                return kids.binary_search(&j).ok().map(|k| k + 1);
            }
            prev = *gone.get(&q)?;
        };
        let spot = |(j, list): (u32, Vec<Option<u32>>)| {
            let kids: Vec<u32> = children(&self.recs, j).collect();
            let mut gaps: Vec<usize> =
                kids.iter().enumerate().filter(|&(_, &c)| fresh[c as usize]).map(|(k, _)| k + 1).collect();
            for prev in list {
                match place(prev, &kids) {
                    Some(k) => gaps.push(k),
                    None => gaps.extend(0..=kids.len()),
                }
            }
            gaps.sort_unstable();
            gaps.dedup();
            let old = || kids.iter().copied().filter(|&c| !fresh[c as usize]);
            let ends = old().next().into_iter().chain(old().next_back()).collect();
            (j, Spot::New { gaps, ends })
        };
        removals.into_iter().map(spot).collect()
    }

    /// Сброс всех полей `input` и `button` с охватом состояний `states` в селекторах (у соседей —
    /// и их следующих соседей): группа переключателей (`:indeterminate`, выбор в группе) и кнопка
    /// по умолчанию формы (`:default`) зависят от других полей (Blink `RadioButtonGroup`,
    /// `HTMLFormElement::ResetDefaultButton` — `PseudoStateChanged` каждому).
    fn others(&self, targets: &mut Vec<(u32, Reach)>, states: &[DomState]) {
        let reach = states.iter().map(|&s| self.styles.state_reach(s)).max().unwrap_or_default();
        if reach == Reach::None {
            return;
        }
        for (i, r) in self.recs.iter().enumerate() {
            if matches!(r.local.as_str(), "input" | "button") {
                targets.push((i as u32, reach));
            }
        }
    }

    /// Пересборка данных элементов и таблиц по элементам `nodes`. При смене набора таблиц,
    /// пришедших таблицах ресурсов (`resheet`) или смене режима причуд `Styles` строится заново,
    /// при том же наборе — сбрасывается целиком.
    fn rebuild<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        nodes: &MemberVec<Node>,
        profile: &Arc<Profile>,
        quirks: bool,
        resheet: bool,
    ) -> Result<(), String> {
        let platform = self.platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        // Подсказки разбираются в `kHTMLStandardMode` при любом режиме документа.
        let hints_ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        self.next_key = 0;
        self.recs.clear();
        let window = node::window_of(cx, doc);
        self.open_styles.clear();
        // Состояние таблиц (`Table::of`) по плотному индексу — на время прохода.
        let mut tables: HashMap<u32, crate::hints::Table> = HashMap::new();
        for i in 0..nodes.len(cx) {
            let Some(n) = nodes.get(cx, i) else { break };
            let key = self.next_key;
            self.next_key += 1;
            let rec = Rec::of(cx, n, key, nodes, &self.recs, &mut tables, &ctx, &hints_ctx);
            self.recs.push(rec);
            if style_parsing(cx, n) {
                self.open_styles.push(i as u32);
            }
        }
        let found = self.found_sheets(cx, doc, nodes, window);
        let same = self.same_sheets(&found);
        // Пришла таблица ресурса (импорт `<style>`): набор тот же, но таблицы каскада — новые.
        if same && !resheet && self.ua_quirks == quirks {
            // `collect_elements` перенумеровал элементы, записи стилей прежней нумерации (элементов
            // и псевдоэлементов, в том числе за концом нового дерева) чужие — все элементы новые
            // для `Styles` (`remap`), правила остаются.
            self.styles.remap(&vec![None; self.recs.len()]);
            self.styles.invalidate(0, Change::All);
            self.styles.set_page_color_schemes(crate::color_scheme::page_flags(cx, doc, &ctx));
            return Ok(());
        }
        let sheets = self.load_sheets(cx, window, found, quirks)?;
        self.styles = new_styles(sheets, registry_of(cx, doc), profile, platform, crate::link_colors::of(cx, doc), Some(&self.styles));
        self.styles.set_page_color_schemes(crate::color_scheme::page_flags(cx, doc, &ctx));
        self.ua_quirks = quirks;
        Ok(())
    }

    /// Таблицы каскада набора `found`: UA, затем автора (разборы `<style>` прежнего набора
    /// переиспользуются); обновляет `sheets` и `container_queries`.
    fn load_sheets<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        window: Option<Gc<'s, crate::Window>>,
        found: Vec<FoundSheet>,
        quirks: bool,
    ) -> Result<Vec<StyleSheet>, String> {
        let platform = self.platform;
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        self.keyframes_stale = true;
        if !self.viewer {
            self.sheet_set = SHEET_SETS.with(|n| {
                n.set(n.get() + 1);
                n.get()
            });
        }
        let mut old = std::mem::take(&mut self.sheets);
        for (source, media, owner_parent, tree_scope) in found {
            let (text, base) = match &source {
                Source::Inline { text, base } => (text, base),
                Source::Cssom(c) => {
                    let inline = Some(c.0.clone());
                    self.sheets.push(Sheet { source, media, inline, owner_parent, tree_scope });
                    continue;
                }
                Source::Link(_) => {
                    self.sheets.push(Sheet { source, media, inline: None, owner_parent, tree_scope });
                    continue;
                }
            };
            let reuse = old.iter().position(|s| s.source == source);
            let parsed = match (reuse.and_then(|k| old.swap_remove(k).inline), window) {
                (Some(parsed), _) => parsed,
                (None, Some(w)) if self.viewer => crate::sheets::viewed_inline_sheet(cx, w, text, base, quirks),
                (None, Some(w)) => crate::sheets::inline_sheet(cx, w, text, base, quirks),
                (None, None) => Arc::new(crate::sheets::Parsed {
                    url: base.to_string(),
                    sheet: Arc::new(css::parse_stylesheet(text, &ctx)),
                    imports: Vec::new(),
                    bad_import: false,
                    referrer_policy: None,
                    isolated: false,
                }),
            };
            self.sheets.push(Sheet { source, media, inline: Some(parsed), owner_parent, tree_scope });
        }
        // Таблицы `<style>` окна — только действующие (остальные при смене текста разберутся заново).
        if let Some(w) = window.filter(|_| !self.viewer) {
            let used: HashSet<(&str, &str)> = self
                .sheets
                .iter()
                .filter_map(|s| match &s.source {
                    Source::Inline { text, base } => Some((text.as_str(), &**base)),
                    Source::Link(_) | Source::Cssom(_) => None,
                })
                .collect();
            w.with_sheets(|st| st.retain_inline(|t, b| used.contains(&(t, b))));
        }
        let queried = std::mem::take(&mut self.container_queries);
        let mut sheets = ua_sheets(platform, quirks)?;
        for s in &self.sheets {
            // Атрибут `media` — условие всей таблицы (Blink `CSSStyleSheet::SetMediaQueries`).
            let media = match s.media.as_deref() {
                Some(m) if !m.trim().is_empty() => css::MediaList::parse(m, &ctx),
                _ => css::MediaList::default(),
            };
            let Some(w) = window else { continue };
            self.container_queries |= w.with_sheets(|st| {
                let root = match &s.source {
                    Source::Inline { .. } | Source::Cssom(_) => s.inline.clone(),
                    Source::Link(key) => st.parsed(key),
                };
                root.is_some_and(|r| sheet_has_container(st, &r, &mut HashSet::new()))
            });
            let sheet = match (&s.source, &s.inline) {
                (Source::Inline { .. } | Source::Cssom(_), Some(root)) => {
                    Some(w.with_sheets(|st| crate::sheets::cascade_sheet(st, root, media)))
                }
                (Source::Link(key), _) => {
                    w.with_sheets(|st| st.parsed(key).map(|root| crate::sheets::cascade_sheet(st, &root, media)))
                }
                (Source::Inline { .. } | Source::Cssom(_), None) => None,
            };
            sheets.extend(sheet.map(|t| t.with_owner_parent(s.owner_parent).with_tree_scope(s.tree_scope)));
        }
        // Без `@container` размеры контейнеров не снимаются: первое условие требует раскладки, даже
        // если прочитанные ею стили те же.
        if self.container_queries && !queried {
            self.containers.clear();
            self.rebuilt += 1;
        }
        Ok(sheets)
    }

    /// Стили зависят от размеров контейнеров: условия `@container` или единицы `cq*`.
    fn needs_containers(&self) -> bool {
        self.container_queries || self.container_units || self.styles.container_units()
    }

    /// Все сдвиги версии с прошлой сборки — точечные (Blink: `SetNeedsStyleRecalc` элементов без
    /// `SetNeedsActiveStyleUpdate` и без смены дерева).
    fn point_moves(&self) -> bool {
        self.version != u64::MAX
            && node::style_version().wrapping_sub(self.version) == node::point_version().wrapping_sub(self.point)
    }

    /// Правок дерева и таблиц с прошлой сборки нет: [`Self::sync`] учтёт только сдвиги версии от
    /// других документов и состояния пользователя.
    fn settled(&self, quirks: bool) -> bool {
        self.point_moves()
            && self.pending.is_empty()
            && self.next_sheets.is_none()
            && self.open_styles.is_empty()
            && self.sheet_version == SHEETS.with(std::cell::Cell::get)
            && self.ua_quirks == quirks
    }

    /// Правок, меняющих картинку, с последней раскладки не было, но она отстала от стилей, а сборка
    /// вот-вот сменит номера элементов или сбросит стили, которых никто потом не спросит
    /// ([`Styles::cached`]): части отрисовки из стилей снимаются для зрителя заранее. Страницам без
    /// зрителя не нужно.
    fn keep_repaint<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, profile: &Profile, quirks: bool) {
        if !decided::has_viewer() || self.edits.elements.is_some() {
            return;
        }
        let known = decided::known(node::window_of(cx, doc));
        let Some(c) = self.layout.as_mut().filter(|c| c.paint_stale && c.repaint.is_none() && c.known == known) else { return };
        let qm = if quirks { QuirksMode::Quirks } else { crate::selectors::quirks_of(cx, doc) };
        let cell = RefCell::new(&mut *cx);
        let tree = LTree {
            tree: Tree { cx: &cell, nodes, recs: &self.recs, quirks: qm, containers: &self.containers, modal: OnceCell::new() },
            shape: &c.shape,
            scrollbars: c.key.scrollbars,
            window_bars: c.key.window_bars,
            language: language_of(profile),
            elements: None,
        };
        c.repaint = fresh_paint(&c.layout, &tree, &self.styles);
    }

    /// Обновление стилей без раскладки: Blink пересчитывает свои полосы прокрутки при каждом
    /// ([`Layout::restyle_bars`]). Страницам без своих полос не нужно.
    fn restyle_bars<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, profile: &Profile, quirks: QuirksMode) {
        let rebuilt = self.rebuilt;
        if !self.styles.updated() {
            return;
        }
        let Some(c) = self.layout.as_mut().filter(|c| c.key.rebuilt == rebuilt && c.layout.scrollbar_hint().has_custom()) else { return };
        let elements = self.edits.elements.as_deref();
        // После вставки и удаления дерево раскладки уже не то.
        let shape = elements.map(|_| Shape::of(cx, doc, nodes));
        let cell = RefCell::new(&mut *cx);
        let tree = LTree {
            tree: Tree { cx: &cell, nodes, recs: &self.recs, quirks, containers: &self.containers, modal: OnceCell::new() },
            shape: shape.as_ref().unwrap_or(&c.shape),
            scrollbars: c.key.scrollbars,
            window_bars: c.key.window_bars,
            language: language_of(profile),
            elements: None,
        };
        self.styles.update(&tree);
        c.layout.restyle_bars(&tree, &mut self.styles, elements);
    }

    /// [`Self::restyle_bars`] перед чтением стиля элемента `el` (его `pseudo`) — если ради него стили обновил бы
    /// Blink ([`Styles::flushes`]).
    fn restyle_bars_for<'s>(&mut self, cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, pseudo: Option<untra_style::Pseudo>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, profile: &Profile) {
        if !self.layout.as_ref().is_some_and(|c| c.layout.scrollbar_hint().has_custom()) {
            return;
        }
        let Some(idx) = dense(cx, nodes, el) else { return };
        let recs = &self.recs;
        if self.styles.flushes(idx, pseudo, |i| recs.get(i as usize)?.parent) {
            let quirks = crate::selectors::quirks_of(cx, doc);
            self.restyle_bars(cx, doc, nodes, profile, quirks);
        }
    }

    /// Раскладка после правок с прошлой (`untra_layout::relayout_partial`) по новому дереву
    /// `shape`; окно, среда и шрифты прежние, стили сверены (`Styles::refresh`). `Err` —
    /// причина полной раскладки.
    fn relayout_edits<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        nodes: &MemberVec<Node>,
        env: &LayoutEnv<'_>,
        shape: &Shape,
    ) -> Result<Layout, String> {
        let &LayoutEnv { quirks, viewport, text, language, scrollbars, window_bars } = env;
        if self.containers_missing() {
            return Err("full:containers".into());
        }
        let Some(c) = self.layout.as_mut() else { return Err("full:first".into()) };
        let elements = self.edits.elements.as_deref();
        if !shape.same_frame(&c.shape, elements) {
            return Err("full:frame".into());
        }
        let bars = all_bars(&c.layout, elements);
        // Полосы пересозданных боксов ушли, а частичная берёт подсказку прошлой раскладки целиком.
        if kept_bars(bars.clone(), self.styles.reattached(), &self.recs) != bars {
            return Err("full:scrollbars".into());
        }
        let mut styled = self.styles.changed().to_vec();
        styled.sort_unstable();
        styled.dedup();
        // Сменилось почти всё: сохранять нечего.
        if styled.len() * 2 > self.recs.len() {
            return Err("full:styles".into());
        }
        // Размеры изображений стилей спрашивает только сборка боксов: у сохранённых они прежние.
        let to = |i: u32| elements.map_or(Some(i), |m| m.get(i as usize).copied().flatten());
        let mut kept = Vec::new();
        for asked in c.shape.style_images.borrow().iter() {
            let Some(host) = to(asked.host) else { continue };
            let Some(el) = nodes.get(cx, host as usize) else { continue };
            if crate::style_image::natural_of_url(cx, el, &asked.url) != asked.size {
                return Err("full:style image".into());
            }
            kept.push(AskedImage { host, ..asked.clone() });
        }
        let ShapeChanges { texts, mut children, natural } = shape.changes(&c.shape, elements);
        children.extend(&self.edits.inputs);
        // Тексты пунктов, в том числе скрытых, раскладка читает у самого `select`
        // (`form::control_by_element`). Раскладка не дошла до элемента: правка его детей — дело
        // ближайшего, до которого дошла (`<style>` в `<head>`), а стиль самого считать незачем.
        for e in &mut children {
            *e = select_of(&self.recs, *e).unwrap_or(*e);
            while !self.styles.asked(*e)
                && let Some(up) = self.recs[*e as usize].parent
            {
                *e = up;
            }
        }
        children.sort_unstable();
        children.dedup();
        let change = untra_layout::Change { elements, texts: texts.as_deref(), styled: &styled, children: &children, natural: &natural };
        let cell = RefCell::new(&mut *cx);
        let tree = LTree {
            tree: Tree { cx: &cell, nodes, recs: &self.recs, quirks, containers: &self.containers, modal: OnceCell::new() },
            shape,
            scrollbars,
            window_bars,
            language,
            elements: None,
        };
        let layout = untra_layout::relayout_partial(&mut c.layout, &tree, &mut self.styles, viewport, text, &change)
            .map_err(|why| format!("refused:{why:?}"))?;
        // Обязана совпасть с полной (ADR 137): расхождение — не названная правка или ошибка ядра.
        #[cfg(debug_assertions)]
        {
            let asked = shape.style_images.borrow().len();
            let full = untra_layout::layout_with_hint(&tree, &mut self.styles, viewport, text, &bars);
            shape.style_images.borrow_mut().truncate(asked);
            let wrong = layout_difference(&tree, &layout, &full);
            assert!(wrong.is_none(), "частичная раскладка (первая) и полная: {}\n  правка: {change:?}", wrong.unwrap_or_default());
        }
        let mut asked = shape.style_images.borrow_mut();
        kept.retain(|k| !asked.iter().any(|a| a.host == k.host && a.url == k.url));
        asked.append(&mut kept);
        drop(asked);
        Ok(layout)
    }

    /// Полная раскладка дерева `shape` с полосами `hint` (`partial` — готовая первая) и число её
    /// проходов. Blink раскладывает контейнер раньше стилей его потомков
    /// (`StyleEngine::UpdateStyleAndLayoutTreeForSizeContainer`); здесь — повтор стилей и
    /// раскладки, пока размеры контейнеров меняются: проход на уровень вложенности.
    fn layout_passes<'s>(
        &mut self,
        cx: &mut Scope<'s, '_>,
        nodes: &MemberVec<Node>,
        env: &LayoutEnv<'_>,
        shape: &Shape,
        hint: &ScrollbarHint,
        mut partial: Option<Layout>,
    ) -> (Layout, usize) {
        let &LayoutEnv { quirks, viewport, text, language, scrollbars, window_bars } = env;
        let mut passes = 0;
        loop {
            let cell = RefCell::new(&mut *cx);
            let tree = LTree { tree: Tree { cx: &cell, nodes, recs: &self.recs, quirks, containers: &self.containers, modal: OnceCell::new() }, shape, scrollbars, window_bars, language, elements: None };
            let layout = partial.take().unwrap_or_else(|| {
                shape.style_images.borrow_mut().clear();
                untra_layout::layout_with_hint(&tree, &mut self.styles, viewport, text, hint)
            });
            if !self.needs_containers() {
                return (layout, passes);
            }
            self.container_units |= self.styles.container_units();
            let (sizes, resized) = container_sizes(&layout, &tree, &mut self.styles, &self.containers);
            passes += 1;
            if !resized.is_empty() && passes >= container_passes(&sizes, &self.recs) {
                return (layout, passes);
            }
            self.containers = sizes;
            if resized.is_empty() {
                return (layout, passes);
            }
            // Раскладка прочитала текущие стили: повтор нужен, только если размеры их сменили.
            self.styles.baseline();
            self.styles.containers_resized(&resized);
            resized.iter().for_each(|&i| self.watch.subtree(i));
            let cell = RefCell::new(&mut *cx);
            let tree = Tree { cx: &cell, nodes, recs: &self.recs, quirks, containers: &self.containers, modal: OnceCell::new() };
            if self.styles.refresh(&tree) == StyleDifference::None {
                return (layout, passes);
            }
            self.images = None;
        }
    }

    /// Единица `cq*` встретилась после раскладки, не снимавшей размеры контейнеров.
    fn containers_missing(&self) -> bool {
        self.styles.container_units() && !self.container_units && !self.container_queries
    }

    /// Новый набор таблиц `sheets` в прежних `styles` (те же плотные индексы): сброс по правилам
    /// изменённых таблиц ([`Styles::set_sheets`]). `false` — сброшены все стили.
    fn apply_sheets<'s>(&mut self, cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>, sheets: Vec<StyleSheet>) -> bool {
        let qm = crate::selectors::quirks_of(cx, doc);
        let DocStyles { styles, recs, containers, .. } = self;
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs, quirks: qm, containers, modal: OnceCell::new() };
        let t0 = std::time::Instant::now();
        let kept = styles.set_sheets(&tree, sheets);
        self.watch.all();
        node::trace(|| format!("style sheets {} {}ms", if kept { "rules" } else { "all" }, t0.elapsed().as_millis()));
        kept
    }

    /// Действующие таблицы автора документа (источник, `media`, родитель владельца, область
    /// дерева) по текущим `recs`.
    fn found_sheets<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        nodes: &MemberVec<Node>,
        window: Option<Gc<'s, crate::Window>>,
    ) -> Vec<FoundSheet> {
        let mut found: Vec<FoundSheet> = Vec::new();
        let key = |i: u32| self.recs.get(i as usize).map(|r| r.key);
        // Таблицы документа — отдельным проходом по DOM-дереву документа (Blink `TreeOrderedList`,
        // `DocumentStyleSheetCollection`): порядок каскада — документный, неназначенные дети хозяина
        // тоже в счёте, `<style>`/`<link>` теневых корней не входят (`next_in_tree` в корни не ходит);
        // владелец — DOM-родитель (`OwnerParentOrShadowHostElement`), не слот.
        if let Some(w) = window {
            let mut set = match self.viewer {
                true => Preferred::Viewer(w.with_sheets(|s| s.preferred().map(str::to_owned))),
                false => Preferred::Window,
            };
            loop {
                let unset = set.name(&w).is_none();
                let mut cur = next_in_tree(cx, doc, doc);
                while let Some(n) = cur {
                    if n.is_element()
                        && matches!(n.qual_name().map(|q| &*q.local), Some("style" | "link"))
                        && let Some((source, media)) = candidate(cx, n, w, false, &mut set)
                    {
                        let owner = n.parent(cx).filter(|p| p.is_element()).and_then(|p| dense(cx, nodes, p)).and_then(key);
                        found.push((source, media, owner, 0));
                    }
                    cur = next_in_tree(cx, n, doc);
                }
                // Предпочитаемый набор задал `<style>` этого прохода, а в Blink он известен до отбора:
                // таблицы раньше в дереве отбираются заново.
                if !unset || set.name(&w).is_none() {
                    break;
                }
                found.clear();
            }
            // Принятые таблицы — после таблиц дерева (Blink `ActiveStyleSheetsForScope`:
            // `adoptedStyleSheets` в конце набора области).
            for (c, media) in crate::cssom_sheets::adopted_for_cascade(cx, doc) {
                found.push((Source::Cssom(CssomContents(c)), media, None, 0));
            }
            // Таблицы теневых корней (Blink `ShadowTreeStyleSheetCollection`) — по хозяевам в
            // порядке плоского дерева, внутри корня — в порядке его дерева (вложенные корни —
            // у своих хозяев); владелец у ребёнка корня — хозяин
            // (`OwnerParentOrShadowHostElement`).
            for h in 0..self.recs.len() {
                if !self.recs[h].host {
                    continue;
                }
                let host_key = self.recs[h].key;
                let Some(host) = nodes.get(cx, h) else { break };
                let Some(root) = crate::shadow::root_at(cx, host) else { continue };
                let mut cur = next_in_tree(cx, root, root);
                while let Some(n) = cur {
                    if n.is_element()
                        && matches!(n.qual_name().map(|q| &*q.local), Some("style" | "link"))
                        && let Some((source, media)) = candidate(cx, n, w, true, &mut set)
                    {
                        let owner = match n.parent(cx) {
                            Some(p) if p.is_element() => dense(cx, nodes, p).and_then(key),
                            _ => Some(host_key),
                        };
                        found.push((source, media, owner, host_key + 1));
                    }
                    cur = next_in_tree(cx, n, root);
                }
                for (c, media) in crate::cssom_sheets::adopted_for_cascade(cx, root) {
                    found.push((Source::Cssom(CssomContents(c)), media, None, host_key + 1));
                }
            }
        }
        found
    }

    /// Набор `found` — тот же, что в `sheets`.
    fn same_sheets(&self, found: &[FoundSheet]) -> bool {
        found.len() == self.sheets.len()
            && found.iter().zip(&self.sheets).all(|((t, m, o, sc), s)| {
                *t == s.source && *m == s.media && *o == s.owner_parent && *sc == s.tree_scope
            })
    }
}

/// Таблица-кандидат набора: источник, `media`, родитель владельца (`Rec::key`), область дерева.
type FoundSheet = (Source, Option<String>, Option<u32>, u32);

impl Rec {
    /// Данные элемента `n` с номером `key` (`recs` — записи элементов раньше него в порядке
    /// плоского дерева).
    #[allow(clippy::too_many_arguments)]
    fn of<'s>(
        cx: &mut Scope<'s, '_>,
        n: Gc<'s, Node>,
        key: u32,
        nodes: &MemberVec<Node>,
        recs: &[Rec],
        tables: &mut HashMap<u32, crate::hints::Table>,
        ctx: &Context<'_>,
        hints_ctx: &Context<'_>,
    ) -> Rec {
        // Родитель в плоском дереве (наследование: назначенный узел — от слота, узел
        // тени — от хозяина); предок всегда раньше в порядке плоского дерева.
        let owner_parent = flat_tree::parent(cx, n).and_then(|p| dense(cx, nodes, p));
        let style = n.attribute(cx, "style").map(|t| css::parse_declaration_list(&t, ctx));
        let hints = presentational_hints(cx, n, nodes, tables, hints_ctx);
        // Область: у ребёнка теневого корня — номер хозяина + 1, иначе — как у DOM-родителя (он
        // раньше в порядке плоского дерева: хозяин назначенного узла, слот запасного
        // содержимого); у ребёнка хозяина плоский родитель — назначенный слот.
        let (scope, scope_host, slot) = match n.parent(cx) {
            Some(p) if p.is_shadow_root() => {
                let host = crate::shadow::host_of(cx, p).and_then(|h| dense(cx, nodes, h));
                let scope = host.and_then(|h| recs.get(h as usize)).map_or(0, |r| r.key + 1);
                (scope, host, None)
            }
            Some(p) if p.is_element() => {
                let of = dense(cx, nodes, p).and_then(|d| recs.get(d as usize));
                let (scope, host) = of.map_or((0, None), |r| (r.scope, r.scope_host));
                let slot = if crate::shadow::root_at(cx, p).is_some() { owner_parent } else { None };
                (scope, host, slot)
            }
            _ => (0, None, None),
        };
        let host = crate::shadow::root_at(cx, n).is_some();
        let local = n.qual_name().map(|q| q.local.to_string()).unwrap_or_default();
        if local == "input" {
            crate::forms::create_shadow(cx, n);
        }
        let meta = local == "meta" && document_meta(n.attribute(cx, "name").as_deref(), n.attribute(cx, "http-equiv").is_some());
        Rec {
            key,
            local,
            id: n.attribute(cx, "id"),
            class: n.attribute(cx, "class"),
            parent: owner_parent,
            style,
            hints,
            attrs: tree_attributes(cx, n),
            scope,
            scope_host,
            host,
            meta,
            slot,
            animations: crate::animation::effect::sampled(cx, n),
        }
    }
}

/// Точечная правка подключённого элемента ([`node::StyleDirt`]).
#[derive(Clone, Debug, PartialEq)]
enum Dirt {
    Attr(String),
    /// Сменились данные; `true` — среди правок есть вставка текста ([`Styles::text_inserted`]).
    Data(bool),
    /// Вставлен (текст — `true`) или удалён текст или комментарий прямо в теневом корне хозяина: стили
    /// прежние (`:empty` хозяина смотрит на его собственных детей), раскладка — нет.
    Content(bool),
    Form,
    /// Вставлен или удалён ребёнок-элемент; `true` — мог смениться `:empty` родителя.
    Children(bool, Spot),
    /// Элемент вставлен заново (поддерево собирается заново, [`DocStyles::restructure`]).
    Inserted,
    /// Сменились псевдоклассы состояния элемента (Blink `PseudoStateChanged`); пустой список —
    /// стиль самого элемента (инертность, Blink `SetNeedsStyleRecalc(kLocalStyleChange)`).
    State(&'static [DomState]),
    /// Сменилась выборка анимаций элемента.
    Animation,
}

impl Dirt {
    /// Действует на раскладку только через стиль: её годность решает различие стилей.
    fn style_only(&self) -> bool {
        match self {
            Dirt::Attr(name) => style_only_attribute(name),
            Dirt::Animation => true,
            _ => false,
        }
    }
}

/// Место вставки или удаления среди детей.
#[derive(Clone, Debug, Default, PartialEq)]
enum Spot {
    /// Вставка или удаление ребёнка вне индекса: место — по новому дереву; либо места уже у
    /// другой записи того же родителя.
    #[default]
    None,
    /// Удалён ребёнок из индекса; `prev` — ближайший сосед перед ним из индекса (номера прежние).
    Removed { child: u32, prev: Option<u32> },
    /// После [`DocStyles::restructure`]: места правок (номер ребёнка сразу после места) и крайние
    /// из прежних детей — для [`Styles::child_targets`].
    New { gaps: Vec<usize>, ends: Vec<u32> },
}

/// Сколько правок каждого вида с каким охватом — для следа инвалидации.
fn reach_summary(pending: &[(u32, Dirt)], reaches: &[Reach]) -> String {
    let mut n = std::collections::BTreeMap::new();
    for ((_, d), r) in pending.iter().zip(reaches) {
        let d = match d {
            Dirt::Children(empty, _) => format!("Children({empty})"),
            d => format!("{d:?}"),
        };
        *n.entry(format!("{d}:{r:?}")).or_insert(0u32) += 1;
    }
    n.iter().map(|(k, c)| format!("{k}x{c}")).collect::<Vec<_>>().join(" ")
}

/// Накопленные счётчики стилей потока для следа: пересчитано, из них изменилось, элементов.
fn style_totals(styles: &Styles, elements: usize) -> String {
    format!("recalcs:{} changed:{} elements:{elements}", untra_style::recalc_count_for_testing(), styles.generation())
}

/// Атрибут без своего действия на раскладку (её дерево их не читает, Blink
/// `Element::ParseAttribute` их для раскладки не разбирает): `class`, `style` — через стиль,
/// `title`, `role`, `aria-*`, `data-*` — только через селекторы. Действие
/// `title` у `<style>` и `<link>` на набор таблиц учитывает `sync_sheets`, у `<base>`, `<meta>` и
/// `<table>` правка любого атрибута ведёт к полной пересборке (`apply_pending`).
fn style_only_attribute(name: &str) -> bool {
    matches!(name, "class" | "style" | "title" | "role") || name.starts_with("aria-") || name.starts_with("data-")
}

/// Правка `dirt` элемента `local` меняет назначение слотам, а с ним плоское дерево.
fn reassigns_slots(local: &str, dirt: &Dirt) -> bool {
    matches!(dirt, Dirt::Attr(name) if name == "slot" || (local == "slot" && name == "name"))
}

/// `<meta>` действует на документ, а не только на селекторы: любой `http-equiv` или имя, которое
/// разбирает Blink `HTMLMetaElement::ProcessContent` (html/html_meta_element.cc:676-760; там же
/// пустое имя — ничего, регистр не важен). Остальные имена оттуда стилей не касаются:
/// `monetization` — счётчик, `application-title` — заголовок окна.
fn document_meta(name: Option<&str>, http_equiv: bool) -> bool {
    const NAMES: &[&str] = &[
        "viewport",
        "color-scheme",
        "supports-reduced-motion",
        "text-scale",
        "handheldfriendly",
        "mobileoptimized",
        "theme-color",
        "referrer",
        "responsive-embedded-sizing",
    ];
    http_equiv || name.is_some_and(|n| NAMES.iter().any(|x| n.eq_ignore_ascii_case(x)))
}

/// Элемент действует на весь документ и без бокса: таблица `<style>` или `<link>`, `<base>`,
/// действующий `<meta>`.
pub(crate) fn acts_on_document<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    if n.is_html_element("link") {
        return n.attribute(cx, "rel").is_some_and(|r| r.split(crate::hints::is_html_space).any(|t| t.eq_ignore_ascii_case("stylesheet")));
    }
    if n.is_html_element("meta") {
        let name = n.attribute(cx, "name");
        return document_meta(name.as_deref(), n.attribute(cx, "http-equiv").is_some());
    }
    n.is_html_element("base") || crate::cssom_sheets::is_style(&n)
}

/// Смена атрибута `name` элемента `el` действует на весь документ ([`acts_on_document`]).
pub(crate) fn attr_acts_on_document<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &html5ever::QualName, old: Option<&str>) -> bool {
    if name.ns != html5ever::ns!() {
        return false;
    }
    let local = &*name.local;
    if crate::cssom_sheets::owns_sheet(&el) {
        let link = el.is_html_element("link");
        return crate::sheets::is_source_attr(link, local) && (local == "rel" || acts_on_document(cx, el));
    }
    if el.is_html_element("base") {
        return local == "href";
    }
    el.is_html_element("meta")
        && matches!(local, "name" | "content" | "http-equiv" | "media")
        && (acts_on_document(cx, el) || local == "http-equiv" || (local == "name" && document_meta(old, false)))
}

/// Смена атрибута `name` показанного элемента `el` документа `doc` с `old` на нынешнее значение
/// может сменить стиль или раскладку: `style`, презентационный атрибут, вход темы, бокса или
/// содержимого элемента, имя, класс, `id` или состояние из правил ([`DocStyles::attr_in_rules`]). Стилей
/// не считает; правила ещё не собраны — `true`.
pub(crate) fn attr_matters<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>, name: &html5ever::QualName, old: Option<&str>) -> bool {
    let Some(q) = el.qual_name() else { return false };
    let (tag, local) = (&*q.local, &*name.local);
    let own = name.ns == html5ever::ns!();
    if own && local == "style" || attr_acts_on_document(cx, el, name, old) {
        return true;
    }
    if q.ns == html5ever::ns!(html) {
        let input_type = if tag == "input" { crate::forms::input_type(cx, el) } else { "" };
        let read = |t: &[(&str, &[&str])]| own && t.iter().any(|(l, names)| *l == tag && names.contains(&local));
        if crate::hints::presentational(tag, name, input_type) || read(TREE_ATTRIBUTES) || read(LAYOUT_ATTRIBUTES) {
            return true;
        }
    } else if !style_only_attribute(local) && local != "id" {
        // SVG и MathML: атрибуты геометрии и отрисовки отдельно не перечислены.
        return true;
    }
    // `attr()` в `style` самого элемента.
    if el.attribute(cx, "style").is_some_and(|s| {
        let mut n = AttrNames::default();
        n.text(&s);
        n.has(local)
    }) {
        return true;
    }
    let new = el.with_attrs(cx, |a| a.iter().find(|x| node::same_name(&x.name, name)).map(|x| x.value.clone()));
    let w = node::window_of(cx, doc);
    let Some(rare) = doc.rare(cx) else { return true };
    rare.styles.with(cx, |st| match st {
        Some(st) if st.rules_current() => st.attr_in_rules(w, name, old, new.as_deref()),
        _ => true,
    })
}

/// Один из псевдоклассов `states` есть в правилах документа `doc`; правила не собраны — `true`.
pub(crate) fn states_matter<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, states: &[DomState]) -> bool {
    let Some(rare) = doc.rare(cx) else { return true };
    rare.styles.with(cx, |st| match st {
        Some(st) if st.rules_current() => states.iter().any(|&s| st.state_matters(s)),
        _ => true,
    })
}

/// Псевдоклассы состояния DOM, которые читают атрибут `name` (`selectors::El`).
fn attr_states(name: &str) -> &'static [DomState] {
    use DomState as S;
    match name {
        "disabled" => &[S::Disabled, S::ReadWrite],
        "checked" => &[S::Checked, S::Default, S::Indeterminate],
        "selected" => &[S::Checked, S::Default],
        "required" => &[S::Required],
        "readonly" | "contenteditable" => &[S::ReadWrite],
        "placeholder" => &[S::PlaceholderShown],
        "value" => &[S::PlaceholderShown, S::Indeterminate],
        "type" => &[S::Checked, S::Disabled, S::Required, S::ReadWrite, S::Default, S::Indeterminate, S::PlaceholderShown, S::ListBox],
        "href" => &[S::Link],
        "lang" => &[S::Lang],
        "dir" => &[S::Dir],
        "multiple" | "size" => &[S::ListBox, S::Checked],
        "open" => &[S::Open],
        "form" => &[S::Default, S::Indeterminate],
        "name" => &[S::Indeterminate],
        _ => &[],
    }
}

/// Дети элемента `p` по плоскому дереву: поддерево `p` — отрезок после `p`, где родитель элемента
/// не меньше `p`.
fn children(recs: &[Rec], p: u32) -> impl Iterator<Item = u32> + '_ {
    (p + 1..recs.len() as u32)
        .take_while(move |&j| recs[j as usize].parent.is_some_and(|q| q >= p))
        .filter(move |&j| recs[j as usize].parent == Some(p))
}

/// Следующие соседи элемента `t` по плоскому дереву: плотный порядок — прямой обход, поддерево
/// родителя `p` — отрезок после `p`, где родитель элемента не меньше `p`.
fn following_siblings(recs: &[Rec], t: u32) -> impl Iterator<Item = u32> + '_ {
    let p = recs[t as usize].parent;
    (t + 1..recs.len() as u32)
        .take_while(move |&j| matches!((recs[j as usize].parent, p), (Some(q), Some(p)) if q >= p))
        .filter(move |&j| recs[j as usize].parent == p)
}

/// Элемент `t` и его следующие соседи до первого из `seen` (все они туда добавляются): соседи
/// после элемента из `seen` уже там. Каждый сосед — один раз, сколько бы их ни сменилось.
fn unseen_siblings(recs: &[Rec], t: u32, seen: &mut HashSet<u32>) -> Vec<u32> {
    std::iter::once(t).chain(following_siblings(recs, t)).take_while(|&j| seen.insert(j)).collect()
}

/// Сбросы после смены признака из `S` в `:nth-*(of S)` у элементов `nth`: дети каждого родителя —
/// один раз, с наибольшим охватом (больший `Reach` включает меньший), если `marked` — среди них
/// есть сопоставлявшиеся с `:nth-*(of …)`. Назначенный слоту — `Reach::Siblings`.
fn nth_targets(recs: &[Rec], nth: &[(u32, Reach)], marked: impl Fn(&[u32]) -> bool) -> Vec<(u32, Reach)> {
    let mut out = Vec::new();
    let mut parents: BTreeMap<u32, Reach> = BTreeMap::new();
    for &(t, r) in nth {
        match (recs[t as usize].slot, recs[t as usize].parent) {
            (Some(_), _) => out.push((t, Reach::Siblings)),
            (None, Some(p)) => {
                let e = parents.entry(p).or_default();
                *e = r.max(*e);
            }
            (None, None) => {}
        }
    }
    for (p, r) in parents {
        let kids: Vec<u32> = children(recs, p).collect();
        if marked(&kids) {
            out.extend(kids.into_iter().map(|c| (c, r)));
        }
    }
    out
}

/// Правка `dirt` подключённого элемента `el` (`node::bump_dirty`): записывается в стили его
/// документа, если элемент — в их плотном индексе. `false` — не записана (стили документа не
/// собраны, записей больше, чем элементов): нужна полная пересборка.
pub(crate) fn note_dirty<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, dirt: node::StyleDirt<'_>) -> bool {
    let dirt = match dirt {
        node::StyleDirt::Attr(n) => Dirt::Attr(n.to_owned()),
        node::StyleDirt::Data => Dirt::Data(false),
        node::StyleDirt::Form => Dirt::Form,
        node::StyleDirt::State(s) => Dirt::State(s),
        node::StyleDirt::Animation => Dirt::Animation,
    };
    note(cx, el, dirt, None)
}

/// Вставка (`insert`) или удаление ребёнка `child` у подключённого `parent` (`node::detach`,
/// `node::insert`; Blink `ContainerNode::ChildrenChanged`): текст и комментарий — данные
/// родителя-элемента ([`note_dirty`]), у документа стилей не меняют; элемент — смена детей
/// родителя ([`Dirt::Children`]), вставленный элемент из индекса — ещё и [`Dirt::Inserted`]
/// (менялся вне документа). Ребёнок теневого корня — ребёнок хозяина в плоском дереве, соседи по
/// дереву узлов у него те же; `:empty` хозяина от него не зависит (Blink
/// `ShadowRoot::ChildrenChanged`, dom/shadow_root.cc:529-547: вставленный узел, соседи внутри
/// корня, якоря `:has()` от хозяина); текст и комментарий там стилей не меняют
/// ([`Dirt::Content`]). `false` — нужна полная пересборка: ребёнок документа, хозяина или слота,
/// ребёнок теневого корня со слотом в поддереве, в том числе вне плоского дерева (смена
/// назначения слотам и плоского дерева, Blink `SlotAssignment::RecalcAssignment`).
pub(crate) fn note_structure<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>, insert: bool) -> bool {
    if !insert && !child.is_char_data() {
        forget_held(cx, child);
    }
    let host = if parent.is_shadow_root() { crate::shadow::host_of(cx, parent) } else { None };
    if host.is_none() && crate::shadow::any() && (parent.is_html_element("slot") || crate::shadow::root_at(cx, parent).is_some()) {
        return false;
    }
    let in_root = host.is_some();
    let text = insert && child.is_text();
    let parent = host.unwrap_or(parent);
    if in_root {
        if child.is_char_data() {
            return note(cx, parent, Dirt::Content(text), None);
        }
        let mut cur = Some(child);
        while let Some(n) = cur {
            if n.is_html_element("slot") {
                return false;
            }
            cur = next_in_tree(cx, n, child);
        }
    }
    if child.is_char_data() {
        return parent.is_document() || (parent.is_element() && note(cx, parent, Dirt::Data(text), None));
    }
    if !child.is_element() || !parent.is_element() {
        // Документ без собранных стилей (`DOMParser`, `createHTMLDocument`; Blink: без `LayoutView`
        // стилей не считает): записывать нечего, стили других документов не задеты.
        return parent.is_document() && !parent.rare(cx).is_some_and(|r| styles_built(cx, r));
    }
    // `:empty` родителя меняется, только если других детей, которые его снимают, нет (Blink
    // `CheckForEmptyStyleChange`); дети ещё прежние.
    let mut empty = !in_root;
    let mut c = if in_root { None } else { parent.first_child(cx) };
    while let Some(n) = c {
        if !Gc::ptr_eq(n, child) && (n.is_element() || (n.is_text() && !n.data(cx).is_empty())) {
            empty = false;
            break;
        }
        c = n.next_sibling(cx);
    }
    let spot = if insert { Spot::None } else { removed_spot(cx, child) };
    note(cx, parent, Dirt::Children(empty, spot), insert.then_some(child))
}

/// Снимаемое поддерево `child` (ещё в дереве) теряет данные [`DocStyles::held`], даже если тут же
/// вернётся (Blink `Element::RemovedFrom` → `SetSavedLayerScrollOffset(ScrollOffset())`).
fn forget_held<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) {
    let Some(doc) = Node::owner_document(child, cx) else { return };
    let Some(rare) = doc.rare(cx) else { return };
    if let Some(idx) = dense(cx, &rare.style_elements, child) {
        rare.styles.with(cx, |st| {
            if let Some(st) = st.as_mut() {
                st.detached.insert(idx);
            }
        });
    }
    let records = held_count(cx, doc, rare);
    if records == 0 {
        return;
    }
    #[cfg(debug_assertions)]
    let inside = held_nodes(cx, doc, rare).iter().filter(|n| within(cx, n.get(cx), child)).count();
    let clamped = crate::rendering::clamped_count(cx, doc) > 0;
    let forget = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
        if let Some(i) = dense(cx, &rare.style_elements, n) {
            rare.styles.with(cx, |st| {
                if let Some(st) = st.as_mut() {
                    st.scroll.forget(i);
                    st.css.forget(i);
                }
            });
        }
        rare.scrolled_aside.take(cx, n);
        if clamped {
            crate::rendering::forget_clamped(cx, n);
        }
    };
    match held_under(cx, doc, rare, child, records) {
        Some(nodes) => {
            for n in nodes {
                let n = n.get(cx);
                forget(cx, n);
            }
        }
        None => {
            let mut cur = Some(child);
            while let Some(n) = cur {
                forget(cx, n);
                cur = crate::shadow::next_including(cx, n, child);
            }
        }
    }
    // Сверка с перебором всех записей: забыты ровно те, что внутри.
    #[cfg(debug_assertions)]
    {
        assert_eq!(held_count(cx, doc, rare), records - inside, "забыты не те смещения");
        assert!(!held_nodes(cx, doc, rare).iter().any(|n| within(cx, n.get(cx), child)), "смещение снятого осталось");
    }
}

/// Сколько записей в [`held_nodes`].
fn held_count<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, rare: Gc<'s, node::NodeRare>) -> usize {
    let held = rare.styles.with(cx, |st| st.as_ref().map_or(0, |st| st.scroll.len() + st.css.cleared_elements().len()));
    held + rare.scrolled_aside.len(cx) + crate::rendering::clamped_count(cx, doc)
}

/// Узлы документа `doc`, о которых есть что забывать: [`DocStyles::held`], смещения вне плоского
/// дерева, ждущие события прижатия; узел — столько раз, сколько у него записей.
fn held_nodes<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, rare: Gc<'s, node::NodeRare>) -> Vec<Root<Node>> {
    let held: Vec<u32> = rare.styles.with(cx, |st| {
        st.as_ref().map_or_else(Vec::new, |st| st.scroll.elements().map(|(i, _)| i).chain(st.css.cleared_elements()).collect())
    });
    let mut all: Vec<Root<Node>> = held.into_iter().filter_map(|i| Some(Root::new(rare.style_elements.get(cx, i as usize)?))).collect();
    all.extend(rare.scrolled_aside.all(cx).into_iter().map(|(n, _)| n));
    all.extend(crate::rendering::clamped_nodes(cx, doc));
    all
}

/// Узлы [`held_nodes`] (их `records`) внутри `child`; `None` — само поддерево `child` меньше: его
/// обход идёт рядом с подъёмом от записей, и кончился первым.
fn held_under<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    rare: Gc<'s, node::NodeRare>,
    child: Gc<'s, Node>,
    records: usize,
) -> Option<Vec<Root<Node>>> {
    let mut cur = child;
    for _ in 0..records {
        cur = crate::shadow::next_including(cx, cur, child)?;
    }
    let mut inside = Vec::new();
    for root in held_nodes(cx, doc, rare) {
        let mut up = Some(root.get(cx));
        while let Some(n) = up {
            if Gc::ptr_eq(n, child) {
                inside.push(root);
                break;
            }
            up = parent_or_host(cx, n);
            cur = crate::shadow::next_including(cx, cur, child)?;
        }
    }
    Some(inside)
}

/// Прижатые области `moved` (по возрастанию номера, окно — `None` — первое) в порядке конца их
/// раскладки, как у Blink: вложенная раньше внешней, окно — последнее.
fn inner_first(moved: Vec<(Option<u32>, ScrollOffset)>, recs: &[Rec]) -> Vec<(Option<u32>, ScrollOffset)> {
    let inside = |el: u32, of: Option<u32>| {
        of.is_none_or(|of| std::iter::successors(recs[el as usize].parent, |&p| recs[p as usize].parent).any(|p| p == of))
    };
    let mut out = Vec::with_capacity(moved.len());
    let mut open: Vec<(Option<u32>, ScrollOffset)> = Vec::new();
    for m in moved {
        while let (Some(o), Some(el)) = (open.last(), m.0) {
            if inside(el, o.0) {
                break;
            }
            out.extend(open.pop());
        }
        open.push(m);
    }
    out.extend(open.into_iter().rev());
    out
}

/// `n` — `root` или его потомок, в том числе в теневых деревьях.
#[cfg(debug_assertions)]
fn within<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, root) {
            return true;
        }
        cur = parent_or_host(cx, n);
    }
    false
}

/// Родитель узла, у теневого корня — хозяин.
fn parent_or_host<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    match n.parent(cx) {
        Some(p) => Some(p),
        None => crate::shadow::host_of(cx, n),
    }
}

/// Сохранённое смещение узла `n` (документ — окно) без раскладки.
pub(crate) fn saved_scroll<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, n: Gc<'s, Node>) -> Option<ScrollOffset> {
    let rare = doc.rare(cx)?;
    let el = if n.is_document() { None } else { Some(dense(cx, &rare.style_elements, n)?) };
    rare.styles.with(cx, |st| st.as_ref().map(|st| st.scroll.get(el)))
}

/// Прокрученное в документе `doc` (сам документ — окно) без раскладки, в том числе вне плоского
/// дерева: смещение вернётся с боксом.
pub(crate) fn scrolled<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Vec<(Root<Node>, ScrollOffset)> {
    let Some(rare) = doc.rare(cx) else { return Vec::new() };
    let (window, elements) = rare.styles.with(cx, |st| {
        st.as_ref().map_or_else(Default::default, |st| (st.scroll.get(None), st.scroll.elements().collect::<Vec<_>>()))
    });
    let mut all = Vec::new();
    if window != ScrollOffset::default() {
        all.push((Root::new(doc), window));
    }
    for (i, at) in elements {
        all.extend(rare.style_elements.get(cx, i as usize).map(|n| (Root::new(n), at)));
    }
    all.extend(rare.scrolled_aside.all(cx));
    all
}

/// Прокрутка документа окна `w` — снова `was` ([`scrolled`]) без зажима; меняются только области с
/// боксом. Области вне `was` — в начало, при `all` ложном — только окно. Возвращает сдвинутые узлы.
pub(crate) fn restore_scrolled<'s>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, crate::Window>,
    was: &[(Root<Node>, ScrollOffset)],
    all: bool,
) -> Vec<Root<Node>> {
    window_layout(cx, w, |_, _| ());
    let doc = w.document(cx);
    let Some(rare) = doc.rare(cx) else { return Vec::new() };
    let mut to: Vec<(Option<u32>, ScrollOffset)> = Vec::new();
    for (n, at) in was {
        let n = n.get(cx);
        let el = dense(cx, &rare.style_elements, n);
        if n.is_document() || el.is_some() {
            to.push((el, *at));
        }
    }
    let moved = window_layout(cx, w, |l, scroll| {
        let known: HashSet<Option<u32>> = to.iter().map(|t| t.0).collect();
        let now = std::iter::once(None).chain(scroll.elements().filter(|_| all).map(|(i, _)| Some(i)));
        to.extend(now.filter(|el| !known.contains(el)).map(|el| (el, ScrollOffset::default())).collect::<Vec<_>>());
        to.retain(|&(el, at)| el.is_none_or(|el| l.is_scroll_container(el)) && scroll.get(el) != at);
        for &(el, at) in &to {
            scroll.restore(el, at);
        }
        to
    });
    let nodes = &rare.style_elements;
    moved
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(el, _)| Some(Root::new(el.map_or(Some(doc), |i| nodes.get(cx, i as usize))?)))
        .collect()
}

/// `@keyframes` в таблицах документа ещё не встречались; документ без собранных стилей ждёт сборки.
pub(crate) fn keyframes_unknown<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some(rare) = doc.rare(cx) else { return false };
    rare.styles.with(cx, |st| st.as_ref().is_some_and(|st| !st.keyframes_added && st.css.is_empty()))
}

/// В набор документа входит таблица `sheet`; `true` — с ней появились первые `@keyframes`.
pub(crate) fn keyframes_added<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, sheet: &Arc<crate::sheets::Parsed>) -> bool {
    let Some(w) = node::window_of(cx, doc) else { return false };
    if !keyframes_unknown(cx, doc) || !crate::animation::css::sheet_has_keyframes(&w, sheet) {
        return false;
    }
    note_keyframes(cx, doc);
    true
}

/// В таблице документа появилось правило `@keyframes`.
pub(crate) fn note_keyframes<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(rare) = doc.rare(cx) else { return };
    rare.styles.with(cx, |st| {
        if let Some(st) = st.as_mut() {
            st.keyframes_added = true;
        }
    });
}

/// Место удаляемого `child` (ещё в дереве). Соседи вне индекса (вставлены после сборки)
/// пропускаются; их больше [`LATER_WALK`] — сосед неизвестен (номер вне индекса).
fn removed_spot<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) -> Spot {
    let Some(rare) = Node::owner_document(child, cx).and_then(|d| d.rare(cx)) else { return Spot::None };
    let Some(idx) = dense(cx, &rare.style_elements, child) else { return Spot::None };
    let mut cur = child;
    for _ in 0..LATER_WALK {
        let Some(n) = crate::tree::previous_element_sibling(cx, cur) else {
            return Spot::Removed { child: idx, prev: None };
        };
        if let Some(i) = dense(cx, &rare.style_elements, n) {
            return Spot::Removed { child: idx, prev: Some(i) };
        }
        cur = n;
    }
    Spot::Removed { child: idx, prev: Some(u32::MAX) }
}

/// Запись `dirt` элемента `el` и [`Dirt::Inserted`] элемента `inserted` в стили документа `el`.
/// Документ без редких данных стилей не имеет — запись не нужна. Элемент вне плотного индекса,
/// подключённый после сборки ([`inserted_later`]), соберётся заново с поддеревом
/// ([`DocStyles::restructure`]) — запись не нужна; вне плоского дерева (неназначенный ребёнок
/// хозяина, запасное содержимое занятого слота) он может менять таблицы документа и совпадение
/// селекторов у других — полная пересборка.
fn note<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, dirt: Dirt, inserted: Option<Gc<'s, Node>>) -> bool {
    let Some(doc) = Node::owner_document(el, cx) else { return false };
    let Some(rare) = doc.rare(cx) else { return true };
    if !styles_built(cx, rare) {
        return true;
    }
    let indexed = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
        let idx = n.style_index.get(cx);
        rare.style_elements.get(cx, idx as usize).is_some_and(|x| Gc::ptr_eq(x, n)).then_some(idx)
    };
    let idx = indexed(cx, el);
    let inserted = inserted.and_then(|n| indexed(cx, n));
    let later = idx.is_none() && inserted_later(cx, el, &rare.style_elements);
    rare.styles.with(cx, |s| match s.as_mut() {
        Some(st) if st.version != u64::MAX && st.pending.len() <= st.recs.len().max(64) => {
            let Some(idx) = idx else { return later };
            let known = match (st.pending.last_mut(), &dirt) {
                (Some((i, Dirt::Data(was))), Dirt::Data(text)) | (Some((i, Dirt::Content(was))), Dirt::Content(text)) if *i == idx => {
                    *was |= *text;
                    true
                }
                (last, _) => last.is_some_and(|(i, d)| *i == idx && *d == dirt),
            };
            if !known {
                st.pending.push((idx, dirt));
            }
            st.pending.extend(inserted.map(|i| (i, Dirt::Inserted)));
            true
        }
        _ => false,
    })
}

/// Элемент `el` вне плотного индекса `nodes` — в поддереве, вставленном после сборки: ближайший
/// предок из индекса держит детей в плоском дереве сам (не хозяин и не слот), и его смена детей
/// уже записана. Подъём ограничен: глубже [`LATER_WALK`] — полная пересборка.
fn inserted_later<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, nodes: &MemberVec<Node>) -> bool {
    if !crate::shadow::any() {
        return true;
    }
    let mut cur = el;
    for _ in 0..LATER_WALK {
        let Some(p) = cur.parent(cx) else {
            // Хозяин из индекса: вставка в его корень записана у него же ([`Dirt::Children`],
            // `restructure` соберёт вставленное заново) или полной пересборкой ([`note_structure`]);
            // хозяин вне индекса — вопрос к его предкам.
            match crate::shadow::host_of(cx, cur) {
                Some(h) if dense(cx, nodes, h).is_none() => {
                    cur = h;
                    continue;
                }
                _ => return true,
            }
        };
        if p.is_element() && dense(cx, nodes, p).is_some() {
            return !p.is_html_element("slot") && crate::shadow::root_at(cx, p).is_none();
        }
        cur = p;
    }
    false
}

/// Предел подъёма [`inserted_later`] (как у связности для версии стилей, `node.rs`).
const LATER_WALK: u32 = 128;

/// Стили документа собирались (Blink: у документа без `LayoutView` их нет); пока они взяты
/// сборкой, плотный индекс не пуст.
fn styles_built<'s>(cx: &mut Scope<'s, '_>, rare: Gc<'s, crate::node::NodeRare>) -> bool {
    rare.styles.with(cx, |s| s.is_some()) || rare.style_elements.len(cx) > 0
}

/// `style` ещё открыт у разборщика (Blink `StyleElement::created_by_parser_`).
fn style_parsing<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    n.is_html_element("style") && n.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_parsing))
}

/// Есть ли `@container` в таблице `p` или её импортах (`seen` — пройденные ключи).
fn sheet_has_container(store: &crate::sheets::Store, p: &crate::sheets::Parsed, seen: &mut HashSet<String>) -> bool {
    has_container(&p.sheet.rules)
        || p.imports.iter().flatten().any(|imp| {
            let k = imp.key();
            seen.insert(k.to_owned()) && store.parsed(k).is_some_and(|i| sheet_has_container(store, &i, seen))
        })
}

fn has_container(rules: &[css::Rule]) -> bool {
    rules.iter().any(|r| match r {
        css::Rule::Style(s) => has_container(&s.rules),
        css::Rule::Media(m) => has_container(&m.rules),
        css::Rule::Supports(s) => has_container(&s.rules),
        css::Rule::LayerBlock(l) => has_container(&l.rules),
        css::Rule::Unparsed(u) => u.container().is_some() || u.scope().is_some_and(|s| has_container(&s.rules)),
        _ => false,
    })
}

/// Имя предпочитаемого набора таблиц при сборке набора: у страницы — записанное в окне, у зрителя
/// ([`window_view`]) — своя копия, окно её не видит.
enum Preferred {
    Window,
    Viewer(Option<String>),
}

impl Preferred {
    fn name(&self, w: &crate::Window) -> Option<String> {
        match self {
            Preferred::Window => w.with_sheets(|s| s.preferred().map(str::to_owned)),
            Preferred::Viewer(name) => name.clone(),
        }
    }

    /// Blink `StyleEngine::SetPreferredStylesheetSetNameIfNotSet` (пустое имя не задаёт).
    fn set_if_not_set(&mut self, w: &crate::Window, title: &str) {
        match self {
            Preferred::Window => {
                if let Some(edit) = w.with_sheets(|s| s.set_preferred_if_not_set(title)) {
                    edit.silent("набор, давший имя, собирается сейчас");
                }
            }
            Preferred::Viewer(name) if name.is_none() && !title.is_empty() => *name = Some(title.to_owned()),
            Preferred::Viewer(_) => {}
        }
    }
}

/// Таблица-кандидат элемента `n` в наборе документа окна `w` (Blink `StyleSheetCandidate`), если
/// она действует (`CSSStyleSheet::CanBeActivated`): `title` не скрипт-включённого `link` —
/// только предпочитаемого набора; `alternate` без `title` не действует. `<link>` в наборе, когда
/// таблица загружена со всеми импортами (Blink `IsEnabledAndLoading` пропускает грузящиеся).
/// `<style>` с `title` задаёт предпочитаемый набор, если он не задан (Blink
/// `StyleEngine::CreateSheet`; здесь — при сборке набора в порядке дерева). В теневом дереве
/// (`shadow`) `<style>` действует всегда и набор не задаёт, `<link>` сравнивается с пустым
/// набором (`CSSStyleSheet::CanBeActivated`, css_style_sheet.cc:738; style_engine.cc:1263).
fn candidate<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, w: Gc<'s, crate::Window>, shadow: bool, set: &mut Preferred) -> Option<(Source, Option<String>)> {
    let title = n.attribute(cx, "title").unwrap_or_default();
    let (source, media, alternate, via_script) = if n.is_html_element("link") {
        let key = crate::sheets::link_sheet(cx, n, &w)?;
        let alternate = n.attribute(cx, "rel").is_some_and(|r| r.split(crate::subresources::is_html_space).any(|t| t.eq_ignore_ascii_case("alternate")));
        let via_script = n.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.enabled_via_script));
        (Source::Link(key), n.attribute(cx, "media"), alternate, via_script)
    } else {
        // Blink `StyleElement::ProcessStyleSheet`: до `</style>` таблицы нет.
        if style_parsing(cx, n) {
            return None;
        }
        let (text, media) = style_sheet_of(cx, n)?;
        let base = crate::cssom_sheets::style_base(cx, n);
        if shadow {
            return with_overlay(cx, n, Source::Inline { text, base }, media);
        }
        set.set_if_not_set(&w, &title);
        (Source::Inline { text, base }, media, false, false)
    };
    let preferred =
        if shadow { String::new() } else { set.name(&w).unwrap_or_default() };
    if !via_script && !title.is_empty() && title != preferred {
        return None;
    }
    if alternate && title.is_empty() {
        return None;
    }
    with_overlay(cx, n, source, media)
}

/// Таблица CSSOM элемента вместо источника (Blink: изменённое содержимое `CSSStyleSheet`
/// элемента; выключенная таблица не действует).
fn with_overlay<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, source: Source, media: Option<String>) -> Option<(Source, Option<String>)> {
    use crate::cssom_sheets::{Overlay, SheetKey};
    let same = |k: &SheetKey| match (k, &source) {
        (SheetKey::Inline { text: a, base: b }, Source::Inline { text, base }) => a == text && b == base,
        (SheetKey::Link(a), Source::Link(b)) => a == b,
        _ => false,
    };
    match crate::cssom_sheets::overlay(cx, n, same) {
        Overlay::Source => Some((source, media)),
        Overlay::Disabled => None,
        Overlay::Contents(c) => Some((Source::Cssom(CssomContents(c)), media)),
    }
}

/// Значения [`TREE_ATTRIBUTES`] HTML-элемента `n`.
fn tree_attributes<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Vec<(&'static str, String)> {
    let Some(q) = n.qual_name().filter(|q| q.ns == html5ever::ns!(html)) else { return Vec::new() };
    let Some((_, names)) = TREE_ATTRIBUTES.iter().find(|(l, _)| *l == &*q.local) else { return Vec::new() };
    names.iter().filter_map(|a| Some((*a, n.attribute(cx, a)?))).collect()
}

/// Презентационные подсказки HTML-элемента (`hints::collect`): ближайшая таблица-предок
/// (`FindParentTable`) — для ячеек, секций и `colgroup`, её состояние кэшируется в `tables`
/// по плотному индексу; `background` — относительно документа.
fn presentational_hints<'s>(
    cx: &mut Scope<'s, '_>,
    n: Gc<'s, Node>,
    nodes: &MemberVec<Node>,
    tables: &mut HashMap<u32, crate::hints::Table>,
    ctx: &Context<'_>,
) -> Option<DeclarationBlock> {
    let q = n.qual_name()?;
    let svg_root = q.ns == html5ever::ns!(svg) && &*q.local == "svg" && is_outermost_svg(cx, n);
    if q.ns != html5ever::ns!(html) && !svg_root {
        return None;
    }
    let local = &*q.local;
    let table = if matches!(local, "td" | "th" | "tbody" | "thead" | "tfoot" | "colgroup") {
        let mut cur = n.parent(cx);
        loop {
            match cur {
                Some(p) if p.is_html_element("table") => break Some(table_of(cx, p, nodes, tables)),
                Some(p) => cur = p.parent(cx),
                None => break None,
            }
        }
    } else {
        None
    };
    let input_type = if local == "input" { crate::forms::input_type(cx, n) } else { "" };
    let background_url = n.attribute(cx, "background").and_then(|v| {
        let url = v.trim_matches(crate::hints::is_html_space);
        if url.is_empty() {
            return None;
        }
        node::encoding_parse_url(cx, n, url).ok().map(|u| u.as_str().to_owned())
    });
    n.with_attrs(cx, |attrs| {
        let subject = crate::hints::Subject {
            local,
            attrs,
            input_type,
            table,
            background_url: background_url.as_deref(),
            svg_root,
        };
        crate::hints::collect(&subject, ctx)
    })
}

/// Состояние таблицы `t` из кэша прохода; таблица вне плотного индекса не кэшируется.
fn table_of<'s>(
    cx: &mut Scope<'s, '_>,
    t: Gc<'s, Node>,
    nodes: &MemberVec<Node>,
    tables: &mut HashMap<u32, crate::hints::Table>,
) -> crate::hints::Table {
    let idx = t.style_index.get(cx);
    let indexed = nodes.get(cx, idx as usize).is_some_and(|x| Gc::ptr_eq(x, t));
    if indexed && let Some(&v) = tables.get(&idx) {
        return v;
    }
    let v = t.with_attrs(cx, |a| crate::hints::Table::of(a));
    if indexed {
        tables.insert(idx, v);
    }
    v
}

/// Сбрасывает плотный индекс стилей документа.
fn forget_elements(cx: &mut Scope<'_, '_>, list: &MemberVec<Node>) {
    for i in (0..list.len(cx)).rev() {
        list.remove(cx, i);
    }
}

/// Элементы документа в порядке дерева (плотный индекс) — в `out` вместо прежних; номер
/// записывается в элемент.
fn collect_elements<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, out: &MemberVec<Node>) {
    forget_elements(cx, out);
    // Плоское дерево (Blink `FlatTreeTraversal::Next`, обход `StyleEngine::RecalcStyle` идёт по
    // `LayoutTreeBuilderTraversal`): в теневые корни входит, неназначенные дети хозяев — вне его.
    let mut cur = flat_tree::next(cx, doc, doc);
    let mut i = 0u32;
    while let Some(n) = cur {
        if n.is_element() {
            out.push(cx, n);
            n.style_index.set(cx, i);
            i += 1;
        }
        cur = flat_tree::next(cx, n, doc);
    }
}

/// Вычисленный стиль элемента для `getComputedStyle`.
#[derive(Clone)]
pub struct ComputedStyleView {
    style: Arc<ComputedStyle>,
    props: Arc<[PropertyId]>,
    platform: Platform,
}

impl ComputedStyleView {
    /// Имена в порядке `getComputedStyle`: свойства (`ComputableProperties`, видимость — по
    /// признакам платформы профиля), затем пользовательские (`GetVariableNames`).
    pub fn names(&self) -> Vec<String> {
        self.props
            .iter()
            .map(|p| p.name().to_string())
            .chain(self.style.custom_property_names().map(str::to_string))
            .collect()
    }

    /// Число имён `names()` без сборки списка (`length`).
    pub fn name_count(&self) -> usize {
        self.props.len() + self.style.custom_property_names().len()
    }

    /// Имя по индексу в порядке `names()` без сборки списка (`item`).
    pub fn name_at(&self, index: usize) -> Option<String> {
        match self.props.get(index) {
            Some(p) => Some(p.name().to_string()),
            None => self.style.custom_property_name_at(index - self.props.len()).map(str::to_string),
        }
    }

    /// Значение свойства по имени (`getPropertyValue`): longhand и shorthand —
    /// `computed_text` без используемых значений раскладки, `--*` — `computed_custom_text`.
    /// `None` — имя не свойство, значение не сериализуется (Blink — пустая строка) или не перенесено.
    pub fn value(&self, name: &str) -> Option<String> {
        let platform = self.platform;
        let enabled = move |n: &str| untra_bindings::runtime_enabled(n, platform);
        match PropertyId::parse_name(name, &enabled, false)? {
            NameMatch::Variable => computed_custom_text(&self.style, name),
            NameMatch::Property(p) => {
                computed_text(&self.style, p.resolve(), None)
            }
        }
    }

    /// Пары «имя — значение» в порядке `getComputedStyle`.
    pub fn entries(&self) -> Vec<(String, Option<String>)> {
        self.names().into_iter().map(|n| {
            let v = self.value(&n);
            (n, v)
        }).collect()
    }

    /// Свойства CDP `CSS.getComputedStyleForNode` (Blink `InspectorCSSAgent::getComputedStyleForNode`):
    /// видимые длинные свойства в порядке `CSSPropertyID`, без алиасов и дескрипторов.
    pub(crate) fn inspector_properties(&self) -> Vec<PropertyId> {
        let platform = self.platform;
        let enabled = move |n: &str| untra_bindings::runtime_enabled(n, platform);
        PropertyId::all()
            .filter(|p| !p.is_alias() && !p.is_shorthand() && p.is_property() && p.is_web_exposed(&enabled))
            .collect()
    }

    /// Значение без анимаций (`CSSPropertyRef` по `GetBaseComputedStyle`).
    pub(crate) fn base_value(&self, p: PropertyId) -> Option<String> {
        computed_text(self.style.base_style().unwrap_or(&self.style), p, None)
    }

    /// Сам вычисленный стиль.
    pub fn style(&self) -> &Arc<ComputedStyle> {
        &self.style
    }
}

/// Вычисленный стиль элемента документа окна с профилем (среда и шрифты — из профиля).
/// `None` — не элемент, элемент вне документа, у документа нет окна с профилем или нет
/// таблицы агента (стилей без неё не бывает; `untra-page` не создаёт страницу без неё —
/// [`check_user_agent_sheet`]).
pub fn computed_style<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<ComputedStyleView> {
    computed_with(cx, el, None)
}

/// Blink `ComputedStyle::IsInert` узла (у текста — родителя в плоском дереве).
pub(crate) fn is_inert<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let el = if n.is_element() { Some(n) } else { crate::flat_tree::parent(cx, n) };
    el.and_then(|e| computed_style(cx, e)).is_some_and(|v| v.style().is_inert())
}

/// Вычисленный стиль псевдоэлемента `pseudo` элемента (`getComputedStyle(el, '::before')`, Blink
/// `Element::EnsureComputedStyle(pseudo_id)`, css_computed_style_declaration.cc:179): есть и без
/// правил псевдоэлемента. `None` — как у [`computed_style`].
pub(crate) fn computed_pseudo_style<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    pseudo: untra_style::Pseudo,
) -> Option<ComputedStyleView> {
    computed_with(cx, el, Some((pseudo, false)))
}

/// Стиль псевдоэлемента `pseudo`, только если его правила подошли элементу (Blink
/// `HadNoMatchedProperties`, style_resolver.cc:1452): без подошедших правил стиль псевдоэлемента —
/// наследованный от элемента с начальными остальными свойствами (`content: normal`), его не
/// считаем. `None` — ещё и хозяин в поддереве `display: none`, и как у [`computed_style`].
pub(crate) fn computed_pseudo_matched<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    pseudo: untra_style::Pseudo,
) -> Option<ComputedStyleView> {
    computed_with(cx, el, Some((pseudo, true)))
}

/// [`computed_style`] элемента (`pseudo` — `None`) или его псевдоэлемента; у псевдоэлемента
/// `true` — только при подошедших правилах ([`computed_pseudo_matched`]).
fn computed_with<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    pseudo: Option<(untra_style::Pseudo, bool)>,
) -> Option<ComputedStyleView> {
    if !el.is_element() {
        return None;
    }
    let _t = stages::span(Stage::Style);
    let doc = Node::owner_document(el, cx)?;
    let window = node::window_of(cx, doc)?;
    let profile = window.profile()?.clone();
    crate::color_scheme::from_owner(cx, window);
    crate::match_media::before_style(cx, window);
    let mut vp = crate::Window::style_viewport(window, cx)?;
    let mut media_vp = media_viewport(cx, window, vp);
    let quirks = doc.quirks(cx) == Quirks::Full;
    // Blink `PostStyleUpdateScope::Apply`: уходящие элементы слоя с `overlay: none` уходят до
    // чтения стилей (их стиль считается здесь же, до взятия стилей документа).
    crate::top_layer::remove_finished(cx, doc);
    {
        let _p = crate::frame_view::passive();
        crate::animation::css::update_read(cx, doc, el);
    }
    let rare = doc.ensure_rare(cx);
    let mut st = match rare.styles.with(cx, Option::take) {
        Some(st) => st,
        None => Box::new(DocStyles::new(&profile, registry_of(cx, doc)).ok()?),
    };
    let nodes = &rare.style_elements;
    st.sync(cx, doc, nodes, &profile, quirks).ok()?;
    // Blink `ParentLayoutUpgrade`: родитель кадра раскладывается до чтения стиля, только если от
    // его раскладки зависят таблицы кадра или размер владельца; иначе размер вида — готовый.
    let frame = crate::frame_view::active(cx, window);
    if frame {
        let set = st.sheet_set;
        rare.styles.with(cx, |s| *s = Some(st));
        let upgrade = crate::frame_view::parent_layout_upgrade(cx, window, set);
        if upgrade {
            vp = crate::Window::viewport_size(window, cx)?;
            media_vp = media_viewport(cx, window, vp);
        }
        st = rare.styles.with(cx, Option::take)?;
        if upgrade {
            st.sync(cx, doc, nodes, &profile, quirks).ok()?;
        }
    }
    st.set_media(media_of(&profile, media_vp), media_env_of(&profile, quirks, media_vp, crate::color_scheme::preferred(cx, window)));
    st.restyle_bars_for(cx, el, pseudo.map(|(p, _)| p), doc, nodes, &profile);
    // Стили с `@container` и `cq*` зависят от раскладки, но только внутри контейнера размера (Blink
    // `UpdateStyleAndLayoutTreeForElement`, `ElementLayoutUpgrade::ShouldUpgrade`); вне его `cq*`
    // берут размер окна.
    let mut layout = st.needs_containers() && st.in_container(cx, doc, nodes, el, pseudo.is_some());
    let style = loop {
        if layout {
            rare.styles.with(cx, |s| *s = Some(st));
            if frame {
                vp = crate::Window::viewport_size(window, cx)?;
                media_vp = media_viewport(cx, window, vp);
            }
            layout_with(cx, doc, &profile, vp, false, None, |_, _, _, _| ())?;
            st = rare.styles.with(cx, Option::take)?;
            st.set_media(media_of(&profile, media_vp), media_env_of(&profile, quirks, media_vp, crate::color_scheme::preferred(cx, window)));
        }
        let idx = el.style_index.get(cx);
        if !nodes.get(cx, idx as usize).is_some_and(|n| Gc::ptr_eq(n, el)) {
            st.synced();
            rare.styles.with(cx, |s| *s = Some(st));
            return None;
        }
        let qm = crate::selectors::quirks_of(cx, doc);
        let style = {
            let cell = RefCell::new(&mut *cx);
            let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
            match pseudo {
                Some((p, false)) => Some(st.styles.resolve_pseudo(&tree, idx, p)),
                Some((p, true)) => st.styles.pseudo_matched(&tree, idx, p),
                None => Some(st.styles.resolve(&tree, idx)),
            }
        };
        // Первая `cq*` документа встретилась в самом этом стиле: внутри контейнера он считается
        // заново с размерами.
        if layout || !st.containers_missing() || !st.in_container(cx, doc, nodes, el, pseudo.is_some()) {
            break style;
        }
        layout = true;
    };
    st.refresh_keyframes(&window, quirks);
    let (idx, qm) = (el.style_index.get(cx), crate::selectors::quirks_of(cx, doc));
    let first = st.first_animation(cx, nodes, qm, idx, style.as_ref().filter(|_| pseudo.is_none()));
    // Ленивое состояние, заведённое при сопоставлении, стили не меняет.
    st.version = node::style_version();
    if first {
        rare.styles.with(cx, |s| *s = Some(st));
        return computed_with(cx, el, pseudo);
    }
    let view = style.map(|style| ComputedStyleView { style, props: st.props.clone(), platform: st.platform });
    rare.styles.with(cx, |s| *s = Some(st));
    view
}

/// Схема стиля `s` владельца кадра: тёмная ли и без схем ли у него и страницы; `None` — он внутри
/// `display: none`.
fn owner_scheme(s: &ComputedStyle) -> Option<(bool, bool)> {
    (!s.ensured_in_display_none()).then(|| (s.dark_scheme(), s.normal_scheme()))
}

/// [`owner_scheme`] элемента `el` с пересчётом его стиля.
pub(crate) fn fresh_scheme<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(bool, bool)> {
    owner_scheme(&computed_style(cx, el)?.style)
}

/// [`owner_scheme`] элемента `el` из готового стиля; `None` — ещё и стиля нет.
pub(crate) fn ready_scheme<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(bool, bool)> {
    let doc = Node::owner_document(el, cx)?;
    let rare = doc.rare(cx)?;
    let idx = dense(cx, &rare.style_elements, el)?;
    rare.styles.with(cx, |st| owner_scheme(st.as_ref()?.styles.cached(idx)?))
}

/// Blink `ElementLayoutUpgrade::ShouldUpgrade` владельца кадра `w`: он сам или его предок —
/// контейнер размера, а стили документа родителя от раскладки зависят. Родитель в другом процессе
/// — `false`; сам процесс считается последним: он дороже остальных проверок. Но несобранные правки
/// родителя (таблицы, `@import`) кадр другого процесса не собирает — тогда процесс первый.
pub(crate) fn frame_owner_in_container<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>) -> bool {
    let (Some(owner), Some(parent)) = (crate::frame_geometry::owner(cx, w), w.parent_window(cx)) else { return false };
    let doc = parent.document(cx);
    let quirks = doc.quirks(cx) == Quirks::Full;
    let rare = doc.ensure_rare(cx);
    let settled = rare.styles.with(cx, |s| s.as_ref().filter(|st| st.settled(quirks)).map(|st| st.needs_containers()));
    match settled {
        Some(false) => return false,
        None if !crate::frame_view::in_process(cx, w) => return false,
        _ => {}
    }
    let Some(profile) = parent.profile().cloned() else { return false };
    let Some(vp) = crate::Window::style_viewport(parent, cx) else { return false };
    let vp = media_viewport(cx, parent, vp);
    let mut st = match rare.styles.with(cx, Option::take) {
        Some(st) => st,
        None => match DocStyles::new(&profile, registry_of(cx, doc)) {
            Ok(st) => Box::new(st),
            Err(_) => return false,
        },
    };
    let nodes = &rare.style_elements;
    let mut inside = false;
    if st.sync(cx, doc, nodes, &profile, quirks).is_ok() && st.needs_containers() {
        st.set_media(media_of(&profile, vp), media_env_of(&profile, quirks, vp, crate::color_scheme::preferred(cx, parent)));
        inside = st.in_container(cx, doc, nodes, owner, true);
    }
    rare.styles.with(cx, |s| *s = Some(st));
    inside && (settled.is_none() || crate::frame_view::in_process(cx, w))
}

/// Среди регистраций свойств документа `doc` есть зависящая от окна (Blink
/// `StyleEngine::HasViewportDependentPropertyRegistrations`): от `CSS.registerProperty` или
/// действующего `@property` из `declared`.
pub(crate) fn viewport_registrations<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, declared: &[String]) -> bool {
    let Some(rare) = doc.rare(cx) else { return false };
    let units = |r: &untra_style::Registration| r.initial.as_ref().is_some_and(|v| crate::frame_view::viewport_units(&v.value));
    rare.registered.with(cx, |m| m.values().any(units))
        || (!declared.is_empty()
            && rare.styles.with(cx, |s| s.as_ref().is_some_and(|st| declared.iter().any(|n| st.styles.registration(n).is_some()))))
}

/// То же по `id` элемента документа (для проверок и CLI).
pub fn computed_style_by_id<'s>(cx: &mut Scope<'s, '_>, document: Gc<'s, Node>, id: &str) -> Option<ComputedStyleView> {
    let el = crate::document::element_by_id(cx, document, id)?;
    computed_style(cx, el)
}

/// Изображения свойств стиля (Blink `ElementStyleResources::LoadPendingImages`): свойство и режим
/// CORS загрузки (`true` — `anonymous`: `mask-image`, `shape-outside`). Порядок загрузок —
/// [`crate::image_order`].
const IMAGE_PROPERTIES: &[(&str, bool)] = &[
    ("background-image", false),
    ("content", false),
    ("cursor", false),
    ("list-style-image", false),
    ("border-image-source", false),
    ("-webkit-box-reflect", false),
    ("-webkit-mask-box-image-source", false),
    ("mask-image", true),
    ("shape-outside", true),
];

/// `url()` стиля: текст, загрузка с CORS `anonymous`, адрес таблицы.
type StyleUrl = (String, bool, Option<String>);

/// Состояние, при котором собраны изображения стилей (`DocStyles::images`).
type ImagesState = (u64, u64, u64, u64, (u32, u32));

/// `url()` свойств элемента: свойство и его адреса.
type ElementUrls = Vec<(PropertyId, Vec<StyleUrl>)>;

/// Изображение стиля: адрес, загрузка с CORS `anonymous`, адрес таблицы с `url()`
/// (`ComputedStyle::url_base`).
pub(crate) struct StyleImage {
    pub(crate) url: url::Url,
    pub(crate) cors: bool,
    pub(crate) base: Option<String>,
}

/// Элемент с боксом и его стили для загрузки шрифтов ([`crate::fonts`]): `pseudo` — стили
/// `::before`/`::after`, у которых есть бокс.
pub(crate) struct Shown {
    pub(crate) idx: u32,
    pub(crate) style: Arc<ComputedStyle>,
    pub(crate) pseudo: Vec<Arc<ComputedStyle>>,
}

/// `url()` изображений в свойствах `props` вычисленного стиля.
fn style_urls(style: &ComputedStyle, props: &[(PropertyId, bool)]) -> ElementUrls {
    let mut urls: ElementUrls = Vec::new();
    for &(p, cors) in props {
        let mut of: Vec<StyleUrl> = Vec::new();
        if let Some(v) = style.get(p) {
            collect_urls(v, &mut |u| of.push((u.to_owned(), cors, style.url_base(p).map(str::to_owned))));
        }
        if !of.is_empty() {
            urls.push((p, of));
        }
    }
    urls
}

/// Изображения стилей элементов документа `doc`, которым Blink загружает ресурсы стиля
/// (`StyleResolverState::LoadPendingResources`): элемент не `display: none` и не внутри
/// поддерева `display: none` (у таких стиля нет или он «ensured» и ресурсов не грузит). Адреса —
/// абсолютные (`url()` таблицы — от её адреса; оставшиеся относительными, из атрибута `style`, —
/// от базового адреса элемента), без `url(#…)` (ресурс SVG документа) и `data:`; каждый
/// адрес с режимом CORS — один раз, в порядке дерева, содержимое контейнеров — после остального
/// (`container_order`). В `shown` — стили таких элементов по плотному индексу (триггер загрузки
/// шрифтов, [`crate::fonts`]).
pub(crate) fn style_images<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, shown: &mut Vec<Shown>) -> Vec<StyleImage> {
    let _t = stages::span(Stage::StyleImages);
    let mut out: Vec<StyleImage> = Vec::new();
    let Some(window) = node::window_of(cx, doc) else { return out };
    let Some(profile) = window.profile().cloned() else { return out };
    let Some(vp) = crate::Window::viewport_size(window, cx) else { return out };
    let media_vp = media_viewport(cx, window, vp);
    let quirks = doc.quirks(cx) == Quirks::Full;
    let props: Vec<(PropertyId, bool)> =
        IMAGE_PROPERTIES.iter().filter_map(|&(n, cors)| Some((PropertyId::from_name(n)?, cors))).collect();
    let (display, none) = (PropertyId::from_name("display"), css::ValueId::None);
    crate::animation::css::update(cx, doc, None);
    let rare = doc.ensure_rare(cx);
    let mut st = match rare.styles.with(cx, Option::take) {
        Some(st) => st,
        None => match DocStyles::new(&profile, registry_of(cx, doc)) {
            Ok(st) => Box::new(st),
            Err(_) => return out,
        },
    };
    let nodes = &rare.style_elements;
    let mut found: Vec<(u32, ElementUrls)> = Vec::new();
    let t0 = std::time::Instant::now();
    let state = || {
        let (sheets, pseudo) = (SHEETS.with(std::cell::Cell::get), PSEUDO_STATE.with(std::cell::Cell::get));
        (node::style_version(), sheets, pseudo, crate::emulation::changes(), vp)
    };
    let fresh = st.open_styles.is_empty() && st.images == Some(state());
    let mut synced = !fresh && st.sync(cx, doc, nodes, &profile, quirks).is_ok();
    // Blink откладывает стили потомков контейнера до его раскладки (`SkipStyleRecalcForContainer`):
    // ресурсов правил, выбранных без размера контейнера, он не просит.
    // Какие свои полосы есть, тоже известно после раскладки.
    let bars = (fresh || synced) && st.styles.has_scrollbar_rules();
    let (mut laid, mut bar_parts) = (false, Vec::new());
    if bars || synced && st.needs_containers() {
        rare.styles.with(cx, |s| *s = Some(st));
        let parts = layout_with(cx, doc, &profile, vp, false, None, |l, _, _, _| if bars { l.scrollbar_parts() } else { Vec::new() });
        laid = parts.is_some();
        synced &= laid;
        bar_parts = parts.unwrap_or_default();
        st = match rare.styles.with(cx, Option::take) {
            Some(st) => st,
            None => return out,
        };
    }
    if synced {
        st.set_media(media_of(&profile, media_vp), media_env_of(&profile, quirks, media_vp, crate::color_scheme::preferred(cx, window)));
        let qm = crate::selectors::quirks_of(cx, doc);
        let mut hidden = vec![false; st.recs.len()];
        let top = top_layer_of(cx, doc, nodes);
        // Ближайший предок-контейнер элемента; сам элемент — контейнер.
        let mut container: Vec<Option<u32>> = vec![None; st.recs.len()];
        let mut is_container = vec![false; st.recs.len()];
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
        // `::after` стоит после поддерева хозяина (Blink `Element::RecalcStyle`): ждёт здесь, пока
        // обход не выйдет из поддерева.
        let mut after: Vec<(u32, ElementUrls)> = Vec::new();
        use untra_style::Pseudo;
        for i in 0..st.recs.len() {
            while let Some(&(h, _)) = after.last() {
                let mut up = st.recs[i].parent;
                while up.is_some_and(|u| u != h) {
                    up = st.recs[up.unwrap_or(0) as usize].parent;
                }
                if up.is_some() {
                    break;
                }
                found.extend(after.pop());
            }
            if st.recs[i].parent.is_some_and(|p| hidden[p as usize]) {
                hidden[i] = true;
                continue;
            }
            let style = st.styles.resolve(&tree, i as u32);
            if display.and_then(|d| style.get(d)).is_some_and(|v| matches!(v, css::Value::Ident(id) if *id == none)) {
                hidden[i] = true;
                continue;
            }
            // `::before`/`::after` с боксом (`PseudoElementLayoutObjectIsNeeded`): их `content` — текст.
            let pseudo: Vec<Arc<ComputedStyle>> = [Pseudo::Before, Pseudo::After]
                .into_iter()
                .filter_map(|p| st.styles.pseudo_box(&tree, i as u32, p))
                .collect();
            // Ресурсы стиля псевдоэлемента грузятся до проверки бокса (`StyleResolver::ResolveStyle`,
            // `LoadPendingResources`): `content: none` их не отменяет, `display: none` — отменяет.
            // Стиля без подошедших правил нет (`HadNoMatchedProperties`, style_resolver.cc:1452).
            // `::backdrop` — только у верхнего слоя (`CanGeneratePseudoElement`, element.cc:11832).
            let backdrop = top.contains(&(i as u32)).then_some(Pseudo::Backdrop);
            let pseudo_urls: Vec<ElementUrls> = [backdrop, Some(Pseudo::Before), Some(Pseudo::After)]
                .into_iter()
                .map(|p| {
                    let Some(p) = p else { return Vec::new() };
                    let Some(ps) = st.styles.pseudo_matched(&tree, i as u32, p) else { return Vec::new() };
                    let off = display.and_then(|d| ps.get(d)).is_some_and(|v| matches!(v, css::Value::Ident(id) if *id == none));
                    if off { Vec::new() } else { style_urls(&ps, &props) }
                })
                .collect();
            shown.push(Shown { idx: i as u32, style: style.clone(), pseudo });
            is_container[i] = size_container(&style);
            if let Some(p) = st.recs[i].parent {
                container[i] = if is_container[p as usize] { Some(p) } else { container[p as usize] };
            }
            let urls = style_urls(&style, &props);
            if !urls.is_empty() {
                found.push((i as u32, urls));
            }
            // Порядок: элемент, `::backdrop`, `::before`, потомки, `::after` (element.cc:5572).
            let mut pu = pseudo_urls.into_iter();
            found.extend(pu.by_ref().take(2).filter(|u| !u.is_empty()).map(|urls| (i as u32, urls)));
            if let Some(urls) = pu.next().filter(|u| !u.is_empty()) {
                after.push((i as u32, urls));
            }
        }
        while let Some(e) = after.pop() {
            found.push(e);
        }
        if is_container.contains(&true) {
            found = container_order(found, &container);
        }
        for (i, &h) in hidden.iter().enumerate() {
            if let Some(n) = nodes.get(cx, i)
                && n.displayed.get(cx) == h
            {
                n.displayed.set(cx, !h);
            }
        }
    }
    // Стиль частей Blink вычисляет при создании полос, после стилей дерева
    // (`CustomScrollbar::GetScrollbarPseudoElementStyle`); `display: none` загрузку отменяет.
    if synced || laid && st.bar_parts != bar_parts {
        let quirks = crate::selectors::quirks_of(cx, doc);
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks, containers: &st.containers, modal: OnceCell::new() };
        for &(i, part) in &bar_parts {
            let Some(s) = st.styles.scrollbar_part(&tree, i, part) else { continue };
            let off = display.and_then(|d| s.get(d)).is_some_and(|v| matches!(v, css::Value::Ident(id) if *id == none));
            let urls = if off { Vec::new() } else { style_urls(&s, &props) };
            if !urls.is_empty() {
                found.push((i, urls));
            }
        }
        st.bar_parts = bar_parts;
        st.synced();
    }
    // Неудачная синхронизация не закрепляется: следующий вызов повторит сбор.
    if synced {
        // Ленивое состояние, заведённое при сопоставлении, стили не меняет.
        st.synced();
        st.images = Some(state());
        node::trace(|| format!("images {} elements {}ms {}", shown.len(), t0.elapsed().as_millis(), style_totals(&st.styles, st.recs.len())));
    }
    rare.styles.with(cx, |s| *s = Some(st));
    let mut seen: HashSet<StyleUrl> = HashSet::new();
    for (i, mut urls) in found {
        let Some(el) = nodes.get(cx, i as usize) else { continue };
        // Ожидающие свойства (Blink `ElementStyleResources::IsPending`): адрес ещё не встречался.
        urls.retain(|(_, of)| of.iter().any(|u| !seen.contains(u)));
        for p in crate::image_order::load_order(urls.iter().map(|u| u.0).collect()) {
            let Some((_, of)) = urls.iter().find(|u| u.0 == p) else { continue };
            for (text, cors, base) in of {
                seen.insert((text.clone(), *cors, base.clone()));
                if text.starts_with('#') {
                    continue;
                }
                let Ok(url) = node::encoding_parse_url(cx, el, text) else { continue };
                let Some(url) = crate::address::to_boundary(&url) else { continue };
                if url.scheme() != "data" && !out.iter().any(|i| i.url == url && i.cors == *cors) {
                    out.push(StyleImage { url, cors: *cors, base: base.clone() });
                }
            }
        }
    }
    out
}

/// Корни действующих таблиц автора документа `doc` по порядку набора и их атрибут `media`
/// (грани `@font-face`, [`crate::fonts`]); набор — как при последнем обновлении стилей.
pub(crate) fn author_sheets<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Vec<(Arc<crate::sheets::Parsed>, Option<String>)> {
    let Some(w) = node::window_of(cx, doc) else { return Vec::new() };
    let rare = doc.ensure_rare(cx);
    type SheetSource = (Option<Arc<crate::sheets::Parsed>>, Option<String>, Option<String>);
    let sources: Vec<SheetSource> = rare.styles.with(cx, |st| {
        st.as_ref().map_or_else(Vec::new, |st| {
            let link = |s: &Sheet| match &s.source {
                Source::Link(key) => Some(key.clone()),
                Source::Inline { .. } | Source::Cssom(_) => None,
            };
            st.sheets.iter().map(|s| (s.inline.clone(), link(s), s.media.clone())).collect()
        })
    });
    sources
        .into_iter()
        .filter_map(|(inline, key, media)| Some((inline.or_else(|| w.with_sheets(|st| st.parsed(key.as_deref()?)))?, media)))
        .collect()
}

/// Контейнер запросов размера: `container-type` не `normal` и ограничение размера к боксу
/// применимо (Blink `LayoutObject::IsEligibleForSizeContainment`: не строчный и не табличный).
fn size_container(style: &ComputedStyle) -> bool {
    use css::ValueId as K;
    if matches!(style.get(PropertyId::ContainerType), None | Some(css::Value::Ident(K::Normal))) {
        return false;
    }
    let display = PropertyId::from_name("display").and_then(|d| style.get(d));
    !matches!(display, None | Some(css::Value::Ident(K::Inline | K::Contents | K::Ruby)))
        && !matches!(display, Some(css::Value::Ident(id)) if id.name().contains("table") && id.name() != "table-caption")
}

/// Порядок загрузок при контейнерах (и без правил `@container`): сначала элементы вне контейнеров,
/// затем, по ходу раскладки, потомки каждого контейнера, вложенные контейнеры — после своего
/// внешнего (снято в Chrome 157, `page/tests/it/stylesheets.rs`). `container` — ближайший контейнер
/// элемента.
fn container_order<T>(found: Vec<(u32, T)>, container: &[Option<u32>]) -> Vec<(u32, T)> {
    // Путь контейнеров от внешнего: элементы без общего пути — по порядку дерева контейнеров,
    // короткий путь — раньше своих продолжений.
    let path = |i: u32| {
        let mut p = Vec::new();
        let mut c = container[i as usize];
        while let Some(k) = c {
            p.push(k);
            c = container[k as usize];
        }
        p.reverse();
        p
    };
    let mut found = found;
    found.sort_by_cached_key(|f| path(f.0));
    found
}

/// Адреса `url()` значения: слои, аргументы функций (`cross-fade()`), элементы `cursor`.
/// `image-set()` не выбирается (долг: выбор варианта по плотности и типу — Blink
/// `CSSImageSetValue::GetBestOption`).
fn collect_urls(v: &css::Value, f: &mut impl FnMut(&str)) {
    match v {
        css::Value::Function(css::ValueId::Url, args) => {
            if let [css::Value::String(s)] = args.as_slice() {
                f(s);
            }
        }
        css::Value::Function(id, _) if id.name().ends_with("image-set") => {}
        css::Value::Function(_, items) | css::Value::List(_, items) => {
            for i in items {
                collect_urls(i, f);
            }
        }
        _ => {}
    }
}

/// Изображение `url()` псевдоэлемента, спрошенное раскладкой: хозяин, адрес, ключ загрузки
/// (`None` — `data:`) и полученный размер.
#[derive(Clone)]
struct AskedImage {
    host: u32,
    url: String,
    key: Option<String>,
    size: Option<NaturalSize>,
}

/// Плоское дерево документа для раскладки: дети элементов по плотному индексу (текстовые узлы —
/// номерами в `texts`), корень, `document.body`, HTML-элементы.
struct Shape {
    children: Vec<Vec<Child>>,
    texts: Vec<String>,
    root: Option<u32>,
    body: Option<u32>,
    /// Документ — вложенный кадр.
    framed: bool,
    html: Vec<bool>,
    /// Данные атрибутов элементов для раскладки (`ElementMeta`), по плотному индексу.
    meta: Vec<ElementMeta>,
    /// Изображения `url()` псевдоэлементов, спрошенные раскладкой.
    style_images: RefCell<Vec<AskedImage>>,
    /// Элементы верхнего слоя по порядку списка ([`top_layer_of`]).
    top_layer: Vec<u32>,
}

/// Входы раскладки помимо дерева и стилей.
struct LayoutEnv<'a> {
    quirks: QuirksMode,
    viewport: Viewport,
    text: &'a dyn TextMeasure,
    /// `LTree::language`.
    language: &'a str,
    scrollbars: ScrollbarWidths,
    window_bars: bool,
}

/// Ближайший предок-`select` элемента `idx` (пункт, группа пунктов или их содержимое).
fn select_of(recs: &[Rec], idx: u32) -> Option<u32> {
    let up = |i: &u32| recs.get(*i as usize)?.parent;
    std::iter::successors(up(&idx), up).find(|&p| recs[p as usize].local == "select")
}

/// Полосы прошлой раскладки `prev` по нынешним номерам элементов (`elements` — [`Edits::elements`]).
fn all_bars(prev: &Layout, elements: Option<&[Option<u32>]>) -> ScrollbarHint {
    let hint = prev.scrollbar_hint();
    elements.map_or_else(|| hint.clone(), |m| hint.renumbered(m))
}

/// Стили контейнеров с полосой в раскладке `layout` и их предков, прочитанные ею.
fn bar_boxes(layout: &Layout, styles: &Styles, recs: &[Rec]) -> Vec<(u32, Arc<ComputedStyle>)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for i in layout.scrollbar_hint().shown() {
        for k in std::iter::successors(Some(i), |&k| recs[k as usize].parent).take_while(|&k| seen.insert(k)) {
            out.extend(styles.cached(k).map(|s| (k, s.clone())));
        }
    }
    out
}

/// Элементы из `boxes` ([`bar_boxes`]) в нынешних номерах (`to`), чей бокс новый: `display` или
/// `content` не те, что у раскладки (Blink `ComputedStyle::NeedsReattachLayoutTree`).
fn reboxed(boxes: &[(u32, Arc<ComputedStyle>)], to: impl Fn(u32) -> Option<u32>, styles: &mut Styles, tree: &Tree<'_, '_, '_>) -> HashSet<u32> {
    let mut anew = HashSet::new();
    for (i, was) in boxes {
        let Some(j) = to(*i) else { continue };
        let now = styles.resolve(tree, j);
        if !was.same_box(&now) {
            anew.insert(j);
        }
    }
    anew
}

/// Полосы `all` без поддеревьев `anew`, чьи боксы Blink создаёт заново ([`Styles::reattached`],
/// [`reboxed`]).
fn kept_bars(all: ScrollbarHint, anew: &HashSet<u32>, recs: &[Rec]) -> ScrollbarHint {
    if anew.is_empty() || all == all.window_only() {
        return all;
    }
    let mut kept: Vec<Option<u32>> = Vec::with_capacity(recs.len());
    // Записи — в порядке обхода плоского дерева: родитель раньше детей.
    for (i, r) in (0u32..).zip(recs) {
        kept.push((!anew.contains(&i) && r.parent.is_none_or(|p| kept[p as usize].is_some())).then_some(i));
    }
    #[cfg(debug_assertions)]
    for (i, k) in (0u32..).zip(&kept) {
        let mut up = std::iter::successors(Some(i), |&k| recs[k as usize].parent);
        assert_eq!(k.is_none(), up.any(|k| anew.contains(&k)), "полоса {i} и её предки");
    }
    all.renumbered(&kept)
}

/// Первое отличие раскладки `got` от `want` того же дерева во всём, что раскладка отдаёт наружу.
#[cfg(debug_assertions)]
fn layout_difference(tree: &LTree<'_, '_, '_>, got: &Layout, want: &Layout) -> Option<String> {
    let s = ScrollState::default();
    let differ = |what: String, a: String, b: String| (a != b).then(|| format!("{what}\n  {a}\n  {b}"));
    let row = |l: &Layout, e: u32| {
        format!(
            "{:?} {:?} {:?} прокрутка {:?} клиент {:?} сетка {:?} отступы {:?}",
            l.border_box(e),
            l.client_rects(&s, e),
            l.box_model(&s, e),
            l.scroll_size(tree, e),
            l.client_size(tree, e),
            l.grid_tracks(e),
            l.used_insets(e),
        )
    };
    let (a, b) = (got.paint(tree, &s), want.paint(tree, &s));
    let frame = |l: &Layout, n: usize| {
        format!("{:?} {:?} полосы {:?} отрисовка {n}", l.viewport(), l.content_viewport(), l.scrollbar_hint().window_only())
    };
    (0..tree.shape.children.len() as u32)
        .find_map(|e| differ(format!("элемент {e} {}", tree.local_name(e)), row(got, e), row(want, e)))
        .or_else(|| {
            let text = |l: &Layout, i| format!("{:?}", l.text_rects(&s, i));
            (0..tree.shape.texts.len() as u32).find_map(|i| differ(format!("текст {i}"), text(got, i), text(want, i)))
        })
        .or_else(|| {
            a.iter().zip(&b).enumerate().find_map(|(i, (a, b))| differ(format!("отрисовка {i}"), format!("{a:?}"), format!("{b:?}")))
        })
        .or_else(|| differ("окно".into(), frame(got, a.len()), frame(want, b.len())))
}

/// Плотные индексы элементов верхнего слоя документа по порядку списка
/// (`Document::TopLayerElements`).
fn top_layer_of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>) -> Vec<u32> {
    if !crate::top_layer::any(cx, doc) {
        return Vec::new();
    }
    crate::top_layer::elements(cx, doc).iter().filter_map(|e| { let e = e.get(cx); dense(cx, nodes, e) }).collect()
}

/// Разобранные атрибуты элемента, нужные раскладке таблиц и замещаемых элементов.
#[derive(Clone, Default, PartialEq)]
struct ElementMeta {
    /// Запасное содержимое изображения (`LayoutTree::image_fallback`).
    fallback: Option<untra_layout::ImageFallback>,
    colspan: Option<u32>,
    rowspan: Option<u32>,
    span: Option<u32>,
    replaced: Option<NaturalSize>,
}

/// Blink `ParseHTMLClampedNonNegativeInteger` (html_parser_idioms.cc:223; HTML «rules for parsing
/// non-negative integers»): пробелы, необязательный `+`, цифры, хвост игнорируется; `-0` — 0,
/// остальные отрицательные и значения без цифр — ошибка (`None`); переполнение — `max`.
fn parse_clamped(input: &str, min: u32, max: u32) -> Option<u32> {
    let s = input.trim_start_matches(crate::hints::is_html_space);
    let (neg, s) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let mut v: u64 = 0;
    for b in s.bytes().take(digits) {
        v = (v * 10 + u64::from(b - b'0')).min(u64::from(u32::MAX) + 1);
    }
    if neg && v != 0 {
        return None;
    }
    // Значение, не помещающееся в `unsigned` (`kOverflowMax`), — `max`.
    Some(if v > u64::from(u32::MAX) { max } else { (v as u32).clamp(min, max) })
}

/// `SVGElement::IsOutermostSVGSVGElement` (svg_element.cc:118) для `svg`: без родителя и прямой
/// ребёнок `foreignObject` — внешний; иначе внешний, когда родитель не элемент SVG (корень тени
/// и HTML-родитель — не SVG). Деревья `use` не строятся.
pub(crate) fn is_outermost_svg<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    match el.parent(cx).and_then(|p| p.qual_name().map(|q| (q.ns == html5ever::ns!(svg), q.local.clone()))) {
        Some((true, local)) => &*local == "foreignObject",
        _ => true,
    }
}

/// Длина `width`/`height` корня SVG в пикселях (Blink `SVGSVGElement::IntrinsicWidth`,
/// svg_svg_element.cc:658): процент, ошибка разбора и отсутствие атрибута (по умолчанию `100%`) —
/// нет размера. Единицы `em`/`ex`/`rem` требуют шрифта элемента, который здесь неизвестен, —
/// тоже нет размера (долг `SPEC.md`).
pub(crate) fn svg_length(value: Option<&str>) -> Option<f32> {
    let v = value?.trim_matches(crate::hints::is_html_space);
    let b = v.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    i = digits(i);
    if b.get(i) == Some(&b'.') {
        i = digits(i + 1);
    }
    // Экспонента — только если за `e` идёт число (иначе это единица `em`/`ex`).
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let j = i + 1 + usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            i = digits(j);
        }
    }
    let (num, unit) = v.split_at(i);
    let n: f32 = num.parse().ok().filter(|n: &f32| n.is_finite())?;
    let scale = match unit {
        "" | "px" => 1.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "in" => 96.0,
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        _ => return None,
    };
    Some((n * scale).max(0.0))
}

/// Размеры по числам пары `viewBox` (`minx miny w h`, разделители — пробелы и запятые).
pub(crate) fn view_box_ratio(value: Option<&str>) -> Option<f32> {
    let nums: Vec<f32> = value?
        .split(|c: char| crate::hints::is_html_space(c) || c == ',')
        .filter(|t| !t.is_empty())
        .map(|t| t.parse::<f32>())
        .collect::<Result<_, _>>()
        .ok()?;
    let [_, _, w, h] = nums[..] else { return None };
    (w > 0.0 && h > 0.0).then_some(w / h)
}

impl ElementMeta {
    /// Данные элемента `el` (Blink: `html_table_cell_element.cc:45`, `html_table_col_element.cc:65`,
    /// `LayoutObjectIsNeeded` и `GetNaturalDimensions` замещаемых элементов).
    fn of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> ElementMeta {
        let mut m = ElementMeta::default();
        let Some(q) = el.qual_name() else { return m };
        let local: &str = &q.local;
        if q.ns == html5ever::ns!(svg) {
            if local == "svg" && is_outermost_svg(cx, el) {
                // Blink `LayoutSVGRoot::UnscaledNaturalSizingInfo` (layout_svg_root.cc:68).
                let w = svg_length(el.attribute(cx, "width").as_deref());
                let h = svg_length(el.attribute(cx, "height").as_deref());
                let ratio = match (w, h) {
                    (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
                    _ => view_box_ratio(el.attribute(cx, "viewBox").as_deref()),
                };
                m.replaced = Some(NaturalSize { width: w, height: h, ratio });
            }
            return m;
        }
        if q.ns != html5ever::ns!(html) {
            return m;
        }
        match local {
            "td" | "th" => {
                m.colspan = Some(el.attribute(cx, "colspan").and_then(|v| parse_clamped(&v, 1, 1000)).unwrap_or(1));
                m.rowspan = Some(el.attribute(cx, "rowspan").and_then(|v| parse_clamped(&v, 0, 65534)).unwrap_or(1));
            }
            "col" | "colgroup" => {
                m.span = Some(el.attribute(cx, "span").and_then(|v| parse_clamped(&v, 1, 1000)).unwrap_or(1));
            }
            "img" => {
                m.replaced = Some(crate::image_size::natural_of(cx, el));
                m.fallback = crate::image_size::fallback_of(cx, el, false);
            }
            "input" if el.attribute(cx, "type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => {
                m.replaced = Some(NaturalSize::fixed(0.0, 0.0));
                m.fallback = crate::image_size::fallback_of(cx, el, true);
            }
            "video" | "iframe" => m.replaced = Some(NaturalSize::NONE),
            // `HTMLMediaElement::CreateLayoutObject` → `LayoutMedia : LayoutImage` без
            // изображения — 0×0 (размер даёт таблица агента: `audio { width: 300px; height: 54px }`).
            "audio" => m.replaced = Some(NaturalSize::fixed(0.0, 0.0)),
            "embed" => {
                // `HTMLEmbedElement::LayoutObjectIsNeeded` (html_embed_element.cc:182): нужен `src`
                // или `type`; внутри `video`/`audio` бокса нет (`LayoutMedia::IsChildAllowed`).
                let mut media = false;
                let mut p = el.parent(cx);
                while let Some(a) = p {
                    media |= a.is_html_element("video") || a.is_html_element("audio");
                    p = a.parent(cx);
                }
                if !media && (el.attribute(cx, "src").is_some() || el.attribute(cx, "type").is_some()) {
                    m.replaced = Some(NaturalSize::NONE);
                }
            }
            // `HTMLPlugInElement::CreateLayoutObject`: без запасного содержимого
            // (`HTMLObjectElement::HasFallbackContent`: дети — только пробельный текст и `param`)
            // — `LayoutEmbeddedObject` без собственных размеров, в том числе без `data`
            // (`UpdatePluginInternal` → `RenderFallbackContent` только при запасном содержимом).
            // Содержимое `data` не загружается: с запасным содержимым — оно (`SPEC.md`).
            "object" => {
                let mut fallback = false;
                let mut c = el.first_child(cx);
                while let Some(ch) = c {
                    fallback |= if ch.is_text() {
                        !ch.data(cx).chars().all(crate::hints::is_html_space)
                    } else {
                        !ch.is_html_element("param")
                    };
                    c = ch.next_sibling(cx);
                }
                if !fallback {
                    m.replaced = Some(NaturalSize::NONE);
                }
            }
            "canvas" => {
                // `HTMLCanvasElement::OnWidthOrHeightAssigned` (html_canvas_element.cc:861):
                // значение ≤ 0x7fffffff, иначе 300×150.
                let side = |cx: &mut Scope<'s, '_>, name: &str, default: u32| {
                    el.attribute(cx, name)
                        .and_then(|v| parse_clamped(&v, 0, u32::MAX).filter(|&n| n <= 0x7fff_ffff))
                        .unwrap_or(default)
                };
                let w = side(cx, "width", 300);
                let h = side(cx, "height", 150);
                m.replaced = Some(NaturalSize::fixed(w as f32, h as f32));
            }
            _ => {}
        }
        m
    }
}

/// Смена изображений после раскладки `c` (Blink `LayoutImage::ImageChanged`, layout_image.cc:139):
/// элементы, у которых изменился только собственный размер, с их новыми данными. `None` —
/// изменилось другое (запасное содержимое, прочие данные элемента, размеры `url()`
/// псевдоэлементов): нужна новая раскладка.
fn image_changes<'s>(cx: &mut Scope<'s, '_>, nodes: &MemberVec<Node>, c: &CachedLayout) -> Option<Vec<(usize, ElementMeta)>> {
    let mut natural = Vec::new();
    for (i, m) in c.shape.meta.iter().enumerate() {
        if m.replaced.is_none() && m.fallback.is_none() {
            continue;
        }
        let el = nodes.get(cx, i)?;
        let now = ElementMeta::of(cx, el);
        if now == *m {
            continue;
        }
        if (ElementMeta { replaced: m.replaced, ..now.clone() }) != *m {
            return None;
        }
        natural.push((i, now));
    }
    for asked in c.shape.style_images.borrow().iter() {
        let el = nodes.get(cx, asked.host as usize)?;
        if crate::style_image::natural_of_url(cx, el, &asked.url) != asked.size {
            return None;
        }
    }
    Some(natural)
}

/// Изображения показанных элементов — те же, что у раскладки `c`. Прочие (вне документа, внутри
/// `display: none`) двигают счётчик `image_size::epoch`, но раскладку не меняют и кадра не
/// заказывают ([`crate::rendering::image_changed`]).
fn shown_images_same<'s>(cx: &mut Scope<'s, '_>, nodes: &MemberVec<Node>, c: &CachedLayout, elements: Option<&[Option<u32>]>) -> bool {
    let metas = c.shape.meta.iter().enumerate().filter(|(_, m)| m.replaced.is_some() || m.fallback.is_some());
    for (i, m) in metas {
        // Снятый элемент показан не был: его снятие картинку меняло бы.
        let Some(i) = renumbered(elements, i as u32) else { continue };
        let Some(el) = nodes.get(cx, i as usize) else { return false };
        if el.displayed.get(cx) && ElementMeta::of(cx, el) != *m {
            return false;
        }
    }
    c.shape.style_images.borrow().iter().all(|asked| {
        let Some(host) = renumbered(elements, asked.host) else { return true };
        nodes.get(cx, host as usize).is_some_and(|el| crate::style_image::natural_of_url(cx, el, &asked.url) == asked.size)
    })
}

/// Подходит ли под `f` хоть один элемент документа `doc`, картинку `key` которого брала его последняя
/// раскладка: `content: url()` (Blink: его бокс — наблюдатель `ImageResourceContent`). `img` ждёт свою
/// загрузку сам. После пересборки стилей номера раскладки неизвестны: вместо хозяина — корневой элемент.
/// `f` только читает: заказ кадра — после обхода.
pub(crate) fn image_used<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    key: &str,
    f: impl Fn(&mut Scope<'s, '_>, Gc<'s, Node>) -> bool,
) -> bool {
    let Some(rare) = doc.rare(cx) else { return false };
    let asked = rare.styles.with(cx, |s| {
        let st = s.as_deref()?;
        let c = st.layout.as_ref()?;
        let known = c.key.rebuilt == st.rebuilt;
        let now = |i: u32| renumbered(st.edits.elements.as_deref(), i);
        let images = c.shape.style_images.borrow();
        let mut hosts = images.iter().filter(|a| a.key.as_deref() == Some(key)).map(|a| a.host);
        Some(if known {
            (false, hosts.filter_map(now).collect())
        } else {
            (hosts.next().is_some(), Vec::new())
        })
    });
    let Some((root, users)) = asked else { return false };
    let nodes = &rare.style_elements;
    users.into_iter().any(|i: u32| nodes.get(cx, i as usize).is_some_and(|el| f(cx, el)))
        || root && crate::document::document_element(cx, doc).is_some_and(|el| f(cx, el))
}

/// Нынешний номер элемента `i` раскладки; `elements` — [`Edits::elements`].
fn renumbered(elements: Option<&[Option<u32>]>, i: u32) -> Option<u32> {
    elements.map_or(Some(i), |m| m.get(i as usize).copied().flatten())
}

/// Номера элементов раскладки, отставшей от нынешнего списка, в обе стороны.
struct Numbers<'a> {
    /// Номер раскладки → нынешний ([`Edits::elements`]).
    now: &'a [Option<u32>],
    /// Нынешний → номер раскладки; `None` — раскладка элемента не знает.
    then: Vec<Option<u32>>,
}

impl<'a> Numbers<'a> {
    /// `len` — длина нынешнего списка.
    fn new(now: &'a [Option<u32>], len: usize) -> Self {
        let mut then = vec![None; len];
        for (i, j) in now.iter().enumerate() {
            if let Some(t) = j.and_then(|j| then.get_mut(j as usize)) {
                *t = Some(i as u32);
            }
        }
        Numbers { now, then }
    }

    fn then(&self, i: u32) -> Option<u32> {
        self.then.get(i as usize).copied().flatten()
    }
}

/// Плотный индекс элемента документа или `None` (не в `nodes`).
fn dense<'s>(cx: &mut Scope<'s, '_>, nodes: &MemberVec<Node>, el: Gc<'s, Node>) -> Option<u32> {
    let idx = el.style_index.get(cx);
    nodes.get(cx, idx as usize).is_some_and(|n| Gc::ptr_eq(n, el)).then_some(idx)
}

impl Shape {
    fn of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, nodes: &MemberVec<Node>) -> Shape {
        let n = nodes.len(cx);
        let framed = crate::node::window_of(cx, doc).is_some_and(|w| w.parent_window(cx).is_some());
        let mut sh = Shape { children: Vec::with_capacity(n), texts: Vec::new(), root: None, body: None, framed, html: Vec::with_capacity(n), meta: Vec::with_capacity(n), style_images: RefCell::default(), top_layer: top_layer_of(cx, doc, nodes) };
        for i in 0..n {
            let Some(el) = nodes.get(cx, i) else { break };
            sh.html.push(el.is_html_element_any_ns());
            sh.meta.push(ElementMeta::of(cx, el));
            let mut kids = Vec::new();
            let mut c = flat_tree::first_child(cx, el);
            while let Some(ch) = c {
                if ch.is_element() {
                    if let Some(k) = dense(cx, nodes, ch) {
                        kids.push(Child::Element(k));
                    }
                } else if ch.is_text() {
                    kids.push(Child::Text(sh.texts.len() as u32));
                    sh.texts.push(ch.data(cx));
                }
                c = flat_tree::next_sibling(cx, ch);
            }
            sh.children.push(kids);
        }
        sh.root = crate::document::document_element(cx, doc).and_then(|e| dense(cx, nodes, e));
        sh.body = <Node as untra_bindings::DocumentMethods<crate::Dom>>::body(doc, cx).and_then(|e| dense(cx, nodes, e));
        sh
    }

    /// Номер в `texts` текстового узла `t`: текстовые дети элемента-родителя в порядке дерева.
    fn text_id<'s>(&self, cx: &mut Scope<'s, '_>, nodes: &MemberVec<Node>, t: Gc<'s, Node>) -> Option<u32> {
        let parent = flat_tree::parent(cx, t).filter(|p| p.is_element())?;
        let p = dense(cx, nodes, parent)?;
        let mut nth = 0;
        let mut c = flat_tree::first_child(cx, parent);
        loop {
            let ch = c?;
            if Gc::ptr_eq(ch, t) {
                break;
            }
            if ch.is_text() {
                nth += 1;
            }
            c = flat_tree::next_sibling(cx, ch);
        }
        self.children.get(p as usize)?.iter().filter_map(|k| match *k {
            Child::Text(i) => Some(i),
            Child::Element(_) => None,
        }).nth(nth)
    }
}

/// Различие двух [`Shape`] для частичной раскладки ([`untra_layout::Change`]).
struct ShapeChanges {
    texts: Option<Vec<Option<u32>>>,
    children: Vec<u32>,
    natural: Vec<u32>,
}

impl Shape {
    /// Что сменилось после `old`; `elements` — номера прежних элементов в этом дереве
    /// ([`Edits::elements`]).
    fn changes(&self, old: &Shape, elements: Option<&[Option<u32>]>) -> ShapeChanges {
        let to = |i: u32| elements.map_or(Some(i), |m| m.get(i as usize).copied().flatten());
        let (mut children, mut natural) = (Vec::new(), Vec::new());
        let mut texts = vec![None; old.texts.len()];
        for (i, was) in old.children.iter().enumerate() {
            let Some(j) = to(i as u32) else { continue };
            let k = j as usize;
            let now = &self.children[k];
            let same = was.len() == now.len()
                && was.iter().zip(now).all(|p| match p {
                    (Child::Element(a), Child::Element(b)) => to(*a) == Some(*b),
                    (Child::Text(a), Child::Text(b)) => old.texts[*a as usize] == self.texts[*b as usize],
                    _ => false,
                });
            let (m, n) = (&old.meta[i], &self.meta[k]);
            let resized = m != n
                && m.replaced.is_some()
                && n.replaced.is_some()
                && ElementMeta { replaced: m.replaced, ..n.clone() } == *m;
            if !same || old.html[i] != self.html[k] || (m != n && !resized) {
                children.push(j);
                continue;
            }
            if resized {
                natural.push(j);
            }
            for p in was.iter().zip(now) {
                if let (Child::Text(a), Child::Text(b)) = p {
                    texts[*a as usize] = Some(*b);
                }
            }
        }
        let kept = texts.len() == self.texts.len() && texts.iter().enumerate().all(|(i, t)| *t == Some(i as u32));
        ShapeChanges { texts: (!kept).then_some(texts), children, natural }
    }

    /// Корень, `body` и верхний слой — те же элементы, что в `old`.
    fn same_frame(&self, old: &Shape, elements: Option<&[Option<u32>]>) -> bool {
        let to = |i: u32| elements.map_or(Some(i), |m| m.get(i as usize).copied().flatten());
        self.root == old.root.and_then(to)
            && self.body == old.body.and_then(to)
            && self.top_layer.len() == old.top_layer.len()
            && old.top_layer.iter().zip(&self.top_layer).all(|(&a, &b)| to(a) == Some(b))
    }
}

/// Дерево раскладки: каскад ([`Tree`]) и плоское дерево ([`Shape`]).
pub(crate) struct LTree<'a, 's, 'i> {
    tree: Tree<'a, 's, 'i>,
    shape: &'a Shape,
    scrollbars: ScrollbarWidths,
    window_bars: bool,
    /// Основной язык профиля (`navigator.language`): надписи полей форм.
    language: &'a str,
    /// Раскладка отстала от нынешнего списка элементов: `shape` — в её номерах, стили и узлы — в нынешних.
    /// Номера раскладки на нынешние переводят только `parent` и [`LTree::with_element`]; остальное, что
    /// читает `tree` (`local_name`, `attribute`, `control`, `style_image`), понимает `idx` как нынешний.
    elements: Option<&'a Numbers<'a>>,
}

impl<'a, 's, 'i> StyleTree for LTree<'a, 's, 'i> {
    type Element<'b>
        = El<'a, 's, 'i>
    where
        Self: 'b;

    fn element(&self, idx: u32) -> El<'a, 's, 'i> {
        self.tree.element(idx)
    }
    fn local_name(&self, idx: u32) -> &str {
        self.tree.local_name(idx)
    }
    fn id(&self, idx: u32) -> Option<&str> {
        self.tree.id(idx)
    }
    fn class_attribute(&self, idx: u32) -> Option<&str> {
        self.tree.class_attribute(idx)
    }
    fn parent(&self, idx: u32) -> Option<u32> {
        match self.elements {
            None => self.tree.parent(idx),
            Some(n) => n.then(self.tree.parent(renumbered(Some(n.now), idx)?)?),
        }
    }
    fn style_attribute(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.tree.style_attribute(idx)
    }
    fn presentational_hints(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.tree.presentational_hints(idx)
    }
    fn animations(&self, idx: u32, pseudo: Option<untra_style::Pseudo>) -> &[untra_style::AnimatedDecl] {
        self.tree.animations(idx, pseudo)
    }
    fn attribute(&self, idx: u32, name: &str) -> Option<&str> {
        self.tree.attribute(idx, name)
    }
    fn attr_value(&self, idx: u32, name: &str) -> Option<String> {
        self.tree.attr_value(idx, name)
    }
    fn user_state(&self, el: &El<'a, 's, 'i>, state: UserState) -> bool {
        self.tree.user_state(el, state)
    }
    fn in_top_layer(&self, idx: u32) -> bool {
        self.tree.in_top_layer(idx)
    }
    fn modal_root(&self) -> Option<u32> {
        self.tree.modal_root()
    }
    fn container_size(&self, idx: u32) -> Option<(f64, f64)> {
        self.tree.container_size(idx)
    }
    fn key(&self, idx: u32) -> u32 {
        self.tree.key(idx)
    }
    fn tree_scope(&self, idx: u32) -> u32 {
        self.tree.tree_scope(idx)
    }
    fn scope_host(&self, idx: u32) -> Option<u32> {
        self.tree.scope_host(idx)
    }
    fn own_shadow_scope(&self, idx: u32) -> Option<u32> {
        self.tree.own_shadow_scope(idx)
    }
    fn assigned_slot(&self, idx: u32) -> Option<u32> {
        self.tree.assigned_slot(idx)
    }
    fn quirks_mode(&self) -> QuirksMode {
        self.tree.quirks_mode()
    }
}

impl<'s, 'i> LTree<'_, 's, 'i> {
    /// `f` над узлом элемента `idx` (картинки отрисовки, [`crate::paint_images`]); `None` — узла нет.
    pub(crate) fn with_element<R>(&self, idx: u32, f: impl FnOnce(&mut Scope<'s, 'i>, Gc<'s, Node>) -> R) -> Option<R> {
        let mut cx = self.tree.cx.borrow_mut();
        let cx = &mut **cx;
        let el = self.tree.nodes.get(cx, renumbered(self.elements.map(|n| n.now), idx)? as usize)?;
        Some(f(cx, el))
    }
}

impl LayoutTree for LTree<'_, '_, '_> {
    fn document_element(&self) -> Option<u32> {
        self.shape.root
    }
    fn top_layer(&self) -> &[u32] {
        &self.shape.top_layer
    }
    fn body(&self) -> Option<u32> {
        self.shape.body
    }
    fn is_html_element(&self, idx: u32) -> bool {
        self.shape.html[idx as usize]
    }
    fn children(&self, idx: u32) -> impl Iterator<Item = Child> + '_ {
        self.shape.children[idx as usize].iter().copied()
    }
    fn text(&self, id: u32) -> &str {
        &self.shape.texts[id as usize]
    }
    fn replaced(&self, idx: u32) -> Option<NaturalSize> {
        self.shape.meta[idx as usize].replaced
    }
    fn image_fallback(&self, idx: u32) -> Option<untra_layout::ImageFallback> {
        self.shape.meta[idx as usize].fallback.clone()
    }
    fn style_image(&self, host: u32, url: &str) -> Option<NaturalSize> {
        let mut cx = self.tree.cx.borrow_mut();
        let cx = &mut **cx;
        let el = self.tree.nodes.get(cx, host as usize)?;
        let size = crate::style_image::natural_of_url(cx, el, url);
        let key = crate::style_image::key_of_url(cx, el, url);
        self.shape.style_images.borrow_mut().push(AskedImage { host, url: url.to_owned(), key, size });
        size
    }
    /// Поле по живому состоянию формы (`forms.rs`): значение `input`/`textarea` (грязное после
    /// ввода и `.value`) и выбор `select`, а не атрибуты.
    fn control(&self, idx: u32) -> Option<untra_layout::Control> {
        enum Live {
            Value(String),
            Selected(Vec<u32>),
        }
        let live = {
            let mut cx = self.tree.cx.borrow_mut();
            let cx = &mut **cx;
            let nodes = self.tree.nodes;
            let el = nodes.get(cx, idx as usize)?;
            if el.is_html_element("input") {
                Some(Live::Value(crate::forms::input_value(cx, el)))
            } else if el.is_html_element("textarea") {
                Some(Live::Value(crate::forms::textarea_value(cx, el)))
            } else if el.is_html_element("select") {
                let mut picked = Vec::new();
                if crate::forms::is_multiple(cx, el) {
                    let mut opts = Vec::new();
                    crate::forms::each_option(cx, el, |cx, _, o| {
                        if crate::forms::own_selectedness(cx, o) {
                            opts.push(o);
                        }
                        true
                    });
                    picked.extend(opts.into_iter().filter_map(|o| dense(cx, nodes, o)));
                } else {
                    let i = crate::forms::selected_index(cx, el);
                    if let Some(o) = usize::try_from(i).ok().and_then(|i| crate::forms::option_at(cx, el, i)) {
                        picked.extend(dense(cx, nodes, o));
                    }
                }
                Some(Live::Selected(picked))
            } else {
                None
            }
        };
        let state = match &live {
            Some(Live::Value(v)) => untra_layout::FieldState::Value(v),
            Some(Live::Selected(s)) => untra_layout::FieldState::Selected(s),
            None => untra_layout::FieldState::Attributes,
        };
        untra_layout::control_with(self, idx, state)
    }
    fn colspan(&self, idx: u32) -> u32 {
        self.shape.meta[idx as usize].colspan.unwrap_or(1)
    }
    fn rowspan(&self, idx: u32) -> u32 {
        self.shape.meta[idx as usize].rowspan.unwrap_or(1)
    }
    fn col_span(&self, idx: u32) -> u32 {
        self.shape.meta[idx as usize].span.unwrap_or(1)
    }
    fn scrollbars(&self) -> ScrollbarWidths {
        self.scrollbars
    }
    fn window_scrollbars(&self) -> bool {
        self.window_bars
    }
    fn outermost_main_frame(&self) -> bool {
        !self.shape.framed
    }
    fn language(&self) -> &str {
        self.language
    }
}

/// `ScrollbarThemeAura` `kThinProportion` (у `auto` — 1).
const THIN_PROPORTION: f32 = 2.0 / 3.0;

/// Толщина полос прокрутки, занимающих место, в CSS px (Blink `ScrollbarTheme::ScrollbarThickness`
/// при `scale_from_dip` — DPR профиля, делённая на DPR): у Windows и Linux —
/// `ScrollbarThemeFluent`, `ClampRound(track * Proportion * scale)`.
/// `screen.scrollbar_thickness` профиля 0 — полосы накладные: места не занимают.
fn scrollbar_widths(p: &Profile) -> ScrollbarWidths {
    let track = p.screen.scrollbar_thickness as f32;
    let dpr = p.screen.device_pixel_ratio as f32;
    if track <= 0.0 || dpr.is_nan() || dpr <= 0.0 {
        return ScrollbarWidths::default();
    }
    let css = |device: f32| LayoutUnit::from_f32(device / dpr);
    ScrollbarWidths { auto: css((track * dpr).round()), thin: css((track * THIN_PROPORTION * dpr).round()) }
}

/// Состояние, от которого зависят CSS-анимации документа.
fn animation_key(vp: (u32, u32)) -> crate::animation::css::Key {
    (node::style_version(), SHEETS.with(std::cell::Cell::get), PSEUDO_STATE.with(std::cell::Cell::get), vp)
}

/// В документе встречен `animation-name` ([`crate::animation::css::DocCss::named`]).
pub(crate) fn animation_named<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some(rare) = doc.rare(cx) else { return false };
    rare.styles.with(cx, |st| st.as_ref().is_some_and(|st| st.css.named))
}

/// Документу известны `@keyframes`, в том числе ещё не собранные проходом.
pub(crate) fn animation_rules<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some(rare) = doc.rare(cx) else { return false };
    rare.styles.with(cx, |st| st.as_ref().is_some_and(|st| !st.css.is_empty() || st.keyframes_added))
}

/// Последний проход CSS-анимаций ещё в силе ([`animation_keep`]).
pub(crate) fn animation_settled<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some(rare) = doc.rare(cx) else { return false };
    rare.styles.with(cx, |st| {
        st.as_ref().is_some_and(|st| !st.container_queries && st.css.key.is_some_and(|k| k == animation_key(k.3)))
    })
}

/// Проход CSS-анимаций нужно повторить: сменилось то, чего нет в [`animation_key`].
pub(crate) fn animation_unsettle<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(rare) = doc.rare(cx) else { return };
    rare.styles.with(cx, |st| {
        if let Some(st) = st.as_mut() {
            st.css.settle(None, None);
        }
    });
}

/// Стили сдвинула только выборка анимаций: проход остаётся в силе.
pub(crate) fn animation_keep<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(rare) = doc.rare(cx) else { return };
    rare.styles.with(cx, |st| {
        if let Some(k) = st.as_mut().and_then(|st| st.css.key.as_mut()) {
            *k = animation_key(k.3);
        }
    });
}

/// Есть ли бокс у элемента `idx`, сверенного последним проходом, или у его псевдоэлемента `pseudo`
/// (`"::before"`; `""` — сам элемент) без `animation-name`.
pub(crate) fn animation_boxed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, idx: u32, pseudo: &str) -> bool {
    use crate::animation::{css::pseudo_text, watch::PSEUDOS};
    let p = PSEUDOS.into_iter().find(|p| pseudo_text(Some(*p)) == pseudo);
    let Some(rare) = doc.rare(cx) else { return false };
    (p.is_some() || pseudo.is_empty())
        && rare.styles.with(cx, |st| st.as_ref().is_some_and(|st| st.watch.boxed(idx, p)))
}

/// Стили для CSS-анимаций документа (`CSSAnimations::CalculateAnimationUpdate` зовёт пересчёт
/// стиля): элементы и псевдоэлементы с `animation-name`; заново проверяются только те, чей стиль мог
/// смениться, остальные — из памяти ([`crate::animation::watch::Watch`]). `only` — лишь этот элемент и его
/// предки. `None` — менять нечего. Состояние уходит вызывающему до [`animation_done`].
pub(crate) fn animation_pass<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    only: Option<Gc<'s, Node>>,
    running: bool,
) -> Option<crate::animation::css::Pass> {
    use crate::animation::css::{Animated, Pass, Shown};
    let window = node::window_of(cx, doc)?;
    let profile = window.profile()?.clone();
    let vp = crate::Window::viewport_size(window, cx)?;
    let media_vp = media_viewport(cx, window, vp);
    let quirks = doc.quirks(cx) == Quirks::Full;
    let rare = doc.ensure_rare(cx);
    let mut st = match rare.styles.with(cx, Option::take) {
        Some(st) => st,
        None => Box::new(DocStyles::new(&profile, registry_of(cx, doc)).ok()?),
    };
    let nodes = &rare.style_elements;
    let key = animation_key(vp);
    if only.is_none() && !st.css.busy {
        st.keyframes_added = false;
    }
    if st.css.busy
        || st.css.key == Some(key)
        || only.and_then(|el| dense(cx, nodes, el)).is_some_and(|i| st.css.is_checked(key, i))
        || st.sync(cx, doc, nodes, &profile, quirks).is_err()
    {
        rare.styles.with(cx, |s| *s = Some(st));
        return None;
    }
    st.set_media(media_of(&profile, media_vp), media_env_of(&profile, quirks, media_vp, crate::color_scheme::preferred(cx, window)));
    st.refresh_keyframes(&window, quirks);
    if st.css.is_empty() {
        if !running && st.open_styles.is_empty() {
            st.css.key = Some(animation_key(vp));
        }
        if !running {
            rare.styles.with(cx, |s| *s = Some(st));
            return None;
        }
    } else if st.container_queries && only.is_none_or(|el| st.in_container(cx, doc, nodes, el, true)) {
        // Одному элементу — только если он сам или предок — контейнер размера (Blink
        // `ElementLayoutUpgrade::ShouldUpgrade`).
        st.css.busy = true;
        rare.styles.with(cx, |s| *s = Some(st));
        let done = layout_with(cx, doc, &profile, vp, false, None, |_, _, _, _| ());
        st = rare.styles.with(cx, Option::take)?;
        st.css.busy = false;
        if done.is_none() {
            rare.styles.with(cx, |s| *s = Some(st));
            return None;
        }
    }
    st.set_media(media_of(&profile, media_vp), media_env_of(&profile, quirks, media_vp, crate::color_scheme::preferred(cx, window)));
    let qm = crate::selectors::quirks_of(cx, doc);
    let top = top_layer_of(cx, doc, nodes);
    // Без `@keyframes` отменяется всё: нужен весь документ.
    let only = only.filter(|_| !st.css.is_empty());
    let first = !running && !st.css.named;
    let visited: Option<Vec<u32>> = only.map(|el| {
        let known = dense(cx, nodes, el);
        let mut chain: Vec<u32> = std::iter::successors(known, |&i| st.recs[i as usize].parent).collect();
        chain.reverse();
        chain
    });
    let (mut found, mut held) = (Vec::new(), Vec::new());
    {
        let DocStyles { styles, recs, containers, watch, css, container_queries: queries, .. } = &mut *st;
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs, quirks: qm, containers, modal: OnceCell::new() };
        watch.top_layer(top);
        match &visited {
            Some(chain) if !first => watch.visit_all(styles, &tree, chain.iter().copied(), *queries),
            _ => watch.sweep(styles, &tree, recs.len() as u32, *queries),
        }
        let carriers: Vec<u32> = match &visited {
            Some(chain) => chain.iter().copied().filter(|i| watch.carriers().contains(i)).collect(),
            None => watch.carriers().iter().copied().collect(),
        };
        for i in carriers {
            let rec = &recs[i as usize];
            let scopes = [rec.host.then(|| rec.key + 1), Some(rec.scope)];
            for c in watch.of(i) {
                if let Some(p) = c.pseudo.filter(|&p| c.shown == Shown::Boxed && css.cleared(i, p, &c.base)) {
                    held.push((i, p));
                    continue;
                }
                let parent = if c.pseudo.is_some() { Some(i) } else { rec.parent };
                let parent = parent.map(|p| styles.resolve(&tree, p));
                found.push(Animated { idx: i, pseudo: c.pseudo, style: c.base.clone(), parent, scopes, shown: c.shown });
            }
        }
    }
    // Ленивое состояние, заведённое при сопоставлении, стили не меняет.
    st.synced();
    if first || visited.is_none() {
        st.css.named = !st.watch.carriers().is_empty();
    }
    if first && !st.css.named {
        if st.open_styles.is_empty() {
            st.css.key = Some(animation_key(vp));
        }
        rare.styles.with(cx, |s| *s = Some(st));
        return None;
    }
    let css = st.css.take();
    rare.styles.with(cx, |s| *s = Some(st));
    Some(Pass { css, found, visited, held })
}

/// Конец прохода по элементам `visited` (`None` — весь документ): `settled` — он ничего не изменил.
pub(crate) fn animation_done<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    mut css: crate::animation::css::DocCss,
    visited: Option<Vec<u32>>,
    settled: bool,
) {
    let vp = node::window_of(cx, doc).and_then(|w| crate::Window::viewport_size(w, cx));
    let rare = doc.ensure_rare(cx);
    rare.styles.with(cx, |st| {
        let Some(st) = st.as_mut() else { return };
        css.settle(vp.filter(|_| settled && st.open_styles.is_empty()).map(animation_key), visited);
        st.css = css;
    });
}

/// Стили документа `doc` окна с профилем `profile` на время `f` (создаются при первом
/// обращении); `None` — нет таблицы агента.
fn with_doc_styles<'s, R>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    profile: &Arc<Profile>,
    f: impl FnOnce(&mut Scope<'s, '_>, &mut DocStyles) -> R,
) -> Option<R> {
    let rare = doc.ensure_rare(cx);
    let mut st = match rare.styles.with(cx, Option::take) {
        Some(st) => st,
        None => Box::new(DocStyles::new(profile, registry_of(cx, doc)).ok()?),
    };
    let r = f(cx, &mut st);
    rare.styles.with(cx, |s| *s = Some(st));
    Some(r)
}

/// Blink `LocalFrameView::ProcessUrlFragment` → `ElementFragmentAnchor::TryCreate` с
/// `should_scroll`: найден узел фрагмента (`target` — элемент цели `:target`, иначе документ) —
/// якорь документа заменяется; не найден — прежний остаётся.
pub(crate) fn install_anchor<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>, element: bool) {
    let Some(profile) = w.profile().cloned() else { return };
    let doc = w.document(cx);
    with_doc_styles(cx, doc, &profile, |_, st| st.anchor = if element { Anchor::Target } else { Anchor::Document });
}

/// Смещение прокрутки окна `w` (`scrollX`, `scrollY`; Blink `LocalDOMWindow::scrollX` после
/// `UpdateStyleAndLayout`): раскладка документа, зажим сохранённого смещения в её диапазон и
/// якорь фрагмента ([`invoke_anchor`]). Без профиля или таблицы агента, без прокрутки и якоря —
/// `(0, 0)` без раскладки (зажим нуля — ноль).
pub(crate) fn window_scroll<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>) -> (i32, i32) {
    let Some(profile) = w.profile().cloned() else { return (0, 0) };
    let doc = w.document(cx);
    let idle = doc.rare(cx).is_none_or(|r| {
        r.styles.with(cx, |s| s.as_ref().is_none_or(|s| s.anchor == Anchor::None && s.scroll.window() == ScrollOffset::default()))
    });
    if idle {
        return (0, 0);
    }
    let Some(vp) = crate::Window::viewport_size(w, cx) else { return (0, 0) };
    layout_with(cx, doc, &profile, vp, false, None, |l, _, scroll, _| {
        let o = l.window_scroll(scroll);
        (o.x, o.y)
    })
    .unwrap_or((0, 0))
}

/// Запрос CSSOM View к элементу `el` (Blink `Document::UpdateStyleAndLayoutForNode` перед
/// `Element::GetBoundingClientRect`, `clientWidth`, `offsetTop` и т. п.): раскладка документа
/// элемента по требованию, затем `f` с плотным индексом элемента. `None` — не элемент, элемент
/// вне дерева документа, у документа нет окна с профилем или таблицы агента.
pub(crate) fn element_layout<'s, R>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    f: impl FnOnce(&Layout, &LTree<'_, '_, '_>, &ScrollState, u32) -> R,
) -> Option<R> {
    let mut f = Some(f);
    let mut out = None;
    element_layout_dyn(cx, el, &mut |l, tree, scroll, idx| {
        if let Some(f) = f.take() {
            out = Some(f(l, tree, scroll, idx));
        }
    });
    out
}

/// [`element_layout`] с изменяемой прокруткой документа (`scrollTop =`, прокрутка колесом).
pub(crate) fn element_scroll_layout<'s, R>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    f: impl FnOnce(&Layout, &LTree<'_, '_, '_>, &mut ScrollState, u32) -> R,
) -> Option<R> {
    let mut f = Some(f);
    let mut out = None;
    element_layout_dyn(cx, el, &mut |l, tree, scroll, idx| {
        if let Some(f) = f.take() {
            out = Some(f(l, tree, scroll, idx));
        }
    });
    out
}

/// Необобщённое тело [`element_layout`] и [`element_scroll_layout`]: одна копия на все запросы
/// (обёртки отличаются только `f`). `f` вызывается не больше раза — когда элемент в документе.
fn element_layout_dyn<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    f: &mut dyn FnMut(&Layout, &LTree<'_, '_, '_>, &mut ScrollState, u32),
) -> Option<()> {
    if !el.is_element() {
        return None;
    }
    let doc = Node::owner_document(el, cx)?;
    let window = node::window_of(cx, doc)?;
    let profile = window.profile()?.clone();
    let vp = crate::Window::viewport_size(window, cx)?;
    layout_dyn(cx, doc, &profile, vp, false, Some(el), &mut |l, tree, scroll, idx| {
        if let Some(idx) = idx {
            f(l, tree, scroll, idx);
        }
    });
    Some(())
}

/// Проверка попадания по списку в документе `doc` (Blink `TreeScope::ElementsFromPoint`:
/// раскладка, затем `LayoutView::HitTest`): элементы под точкой окна `x`, `y` сверху вниз
/// (`Layout::hit_test`), плотными индексами ([`style_element`]). `None` — у документа нет окна с профилем или таблицы агента (Blink:
/// нет кадра) либо точка вне окна.
pub(crate) fn elements_at_point<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, x: f64, y: f64) -> Option<Vec<u32>> {
    elements_in_view(cx, doc, (x, y), (x.round(), y.round()))
}

/// [`elements_at_point`] для события мыши: точка в окне проверяется с точностью `LayoutUnit`, а не
/// целого пикселя (Blink `event_handling_util::ContentPointFromRootFrame`).
pub(crate) fn elements_at_mouse<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, x: f64, y: f64) -> Option<Vec<u32>> {
    let unit = |v| untra_layout::LayoutUnit::from_f64_round(v).to_f64();
    elements_in_view(cx, doc, (x, y), (unit(x), unit(y)))
}

/// Элементы под точкой, если точка `edge` (она же, округлённая) — в окне.
fn elements_in_view<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, at: (f64, f64), edge: (f64, f64)) -> Option<Vec<u32>> {
    hits_in_view(cx, doc, at, edge).map(|(hits, _)| hits)
}

/// Под точкой мыши `at` — `::backdrop` диалога `target`, а не его содержимое. Цепочки `:hover` и
/// `:active` тогда начинаются с псевдоэлемента и на нём же кончаются (Blink
/// `HitTestResult::InnerPossiblyPseudoElement`): ни у одного элемента отметки нет.
pub(crate) fn over_backdrop<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, at: (f64, f64)) -> bool {
    let Some(doc) = Node::owner_document(target, cx) else { return false };
    crate::top_layer::modal_root(cx, doc).is_some_and(|d| Gc::ptr_eq(d, target))
        && hits_in_view(cx, doc, at, at).is_some_and(|(_, backdrop)| backdrop)
}

/// Тело [`elements_in_view`]; второе — верхней под точкой оказалась подложка.
fn hits_in_view<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, (x, y): (f64, f64), edge: (f64, f64)) -> Option<(Vec<u32>, bool)> {
    let window = node::window_of(cx, doc)?;
    let profile = window.profile()?.clone();
    let vp = crate::Window::viewport_size(window, cx)?;
    let dialog = crate::top_layer::modal_root(cx, doc);
    // Внутри `dialog` — его индекс, клиентская область и прокрутка окна; `None` — бокса у него нет.
    let (inside, mut hits, dialog) = layout_with(cx, doc, &profile, vp, false, dialog, |l, tree, scroll, idx| {
        let boxed = idx.filter(|&i| dialog.is_some() && l.border_box(i).is_some());
        let view = client_area(l, tree);
        let o = l.window_scroll(scroll);
        (point_in_view(l, tree, edge), l.hit_test(tree, scroll, x, y), boxed.map(|i| (i, view, (f64::from(o.x), f64::from(o.y)))))
    })?;
    if !inside {
        return None;
    }
    let mut backdrop = false;
    if let Some((idx, view, scroll)) = dialog
        && let Some(el) = style_element(cx, doc, idx)
        // Инертный сам (`inert`) диалог точку не берёт и подложкой: у стиля псевдоэлемента признака
        // диалога нет — его снимает `apply_inertness`.
        && !is_inert(cx, el)
        && let Some(style) = computed_pseudo_matched(cx, el, untra_style::Pseudo::Backdrop)
        && crate::backdrop::contains(style.style(), view, scroll, (x, y))
    {
        // Всё вне диалога инертно и в список не попало: подложка — под его содержимым.
        backdrop = hits.is_empty();
        if hits.last() != Some(&idx) {
            hits.push(idx);
        }
    }
    Some((hits, backdrop))
}

/// Точка окна `x`, `y` над полосой прокрутки корня документа `doc`: в окне (`innerWidth` ×
/// `innerHeight`), но вне его клиентской области ([`elements_at_point`] её не находит). Толщина
/// полос — из раскладки (профиль); у накладных полос (0) таких точек нет.
pub(crate) fn point_over_root_scrollbar<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, x: f64, y: f64) -> bool {
    let Some(window) = node::window_of(cx, doc) else { return false };
    let Some(profile) = window.profile().cloned() else { return false };
    let Some(vp) = crate::Window::viewport_size(window, cx) else { return false };
    // Точка уже целая в корневом окне; в кадре она может быть дробной (Blink: `LayoutUnit`).
    let unit = |v| untra_layout::LayoutUnit::from_f64_round(v).to_f64();
    let (rx, ry) = (unit(x), unit(y));
    let in_window = rx >= 0.0 && ry >= 0.0 && rx < f64::from(vp.0) && ry < f64::from(vp.1);
    in_window
        && layout_with(cx, doc, &profile, vp, false, None, |l, tree, _, _| !point_in_view(l, tree, (rx, ry)))
            .unwrap_or(false)
}

/// `PointInFrameContentIfVisible`: точка, округлённая вызывающим, в окне без полос прокрутки
/// (`VisibleContentRect(kExcludeScrollbars)` — `clientWidth`/`Height` элемента прокрутки окна).
fn point_in_view(l: &Layout, tree: &LTree<'_, '_, '_>, (x, y): (f64, f64)) -> bool {
    let (w, h) = client_area(l, tree);
    x >= 0.0 && y >= 0.0 && x < w && y < h
}

/// Клиентская область окна — без полос прокрутки.
fn client_area(l: &Layout, tree: &LTree<'_, '_, '_>) -> (f64, f64) {
    let view = if tree.quirks_mode() == QuirksMode::Quirks { tree.body() } else { tree.document_element() };
    let (w, h) = match view {
        Some(e) => {
            let s = l.client_size(tree, e);
            (s.width, s.height)
        }
        None => (l.content_viewport().width, l.content_viewport().height),
    };
    (w.to_f64(), h.to_f64())
}

/// Элемент документа `doc` по плотному индексу последней раскладки.
pub(crate) fn style_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, idx: u32) -> Option<Gc<'s, Node>> {
    doc.rare(cx)?.style_elements.get(cx, idx as usize)
}

/// Цепочка `el` и его `Layout::offset_parent` вверх: плотный индекс и смещение каждого (`offset_position_at`)
/// от своего родителя смещения. Первый — сам элемент.
fn offset_chain<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Vec<(u32, untra_layout::PhysicalOffset)>> {
    element_layout(cx, el, |l, tree, scroll, i| {
        let mut out = vec![(i, l.offset_position_at(tree, scroll, i))];
        let mut cur = i;
        while let Some(p) = l.offset_parent(tree, cur) {
            out.push((p, l.offset_position_at(tree, scroll, p)));
            cur = p;
        }
        out
    })
}

/// Элемент `n` виден из `el` по областям дерева: его область — область `el` или область-предок
/// (через хозяев).
fn scope_visible<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    let scope = node::root_of(cx, n);
    let mut root = node::root_of(cx, el);
    loop {
        if Gc::ptr_eq(root, scope) {
            return true;
        }
        match crate::shadow::host_of(cx, root) {
            Some(h) => root = node::root_of(cx, h),
            None => return false,
        }
    }
}

/// Индекс в цепочке первого (после самого элемента) видимого из `el` предка смещения или длина цепочки.
fn first_visible<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, chain: &[(u32, untra_layout::PhysicalOffset)]) -> usize {
    let Some(rare) = Node::owner_document(el, cx).and_then(|d| d.rare(cx)) else { return chain.len() };
    for (k, (idx, _)) in chain.iter().enumerate().skip(1) {
        if rare.style_elements.get(cx, *idx as usize).is_some_and(|n| scope_visible(cx, el, n)) {
            return k;
        }
    }
    chain.len()
}

/// `offsetParent` элемента `el` (Blink `HTMLElement::unclosedOffsetParent` → `LayoutObject::
/// OffsetParent(base = el)`, layout_object.cc:4942): предки, чья область дерева не входит в области-
/// предки `el` (его корень, корень хозяина этого корня и т. д.), пропускаются — закрытый теневой
/// корень узлом не выдаётся; подъём продолжается `Layout::offset_parent` от пропущенного предка
/// (особенности `position: fixed` при пропуске Blink — `in_position_fixed` — не переносятся: долг).
pub(crate) fn offset_parent<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let chain = offset_chain(cx, el)?;
    let k = first_visible(cx, el, &chain);
    let (idx, _) = chain.get(k)?;
    Node::owner_document(el, cx)?.rare(cx)?.style_elements.get(cx, *idx as usize)
}

/// `offsetTop` и `offsetLeft` (Blink `HTMLElement::OffsetTopOrLeft`, html_element.cc:4397): сумма
/// смещений элемента и пропущенных предков смещения (скрытых областью дерева) до видимого,
/// которого отдаёт [`offset_parent`]; округление — по сумме (`AdjustedOffsetForZoom(LayoutUnit)`).
pub(crate) fn offset_top_left<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(i32, i32)> {
    let chain = offset_chain(cx, el)?;
    let k = first_visible(cx, el, &chain);
    let mut it = chain[..k].iter().map(|(_, p)| *p);
    let first = it.next()?;
    let sum = it.fold(first, |a, b| a + b);
    Some((sum.top.round(), sum.left.round()))
}

pub(crate) fn offset_top<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> i32 {
    offset_top_left(cx, el).map_or(0, |p| p.0)
}

pub(crate) fn offset_left<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> i32 {
    offset_top_left(cx, el).map_or(0, |p| p.1)
}

/// Раскладка документа узла `node` (элемента или текста) для геометрии автоматизации: `f`
/// получает раскладку, прокрутку и [`LayoutNode`]. `None` — узел не элемент и не текст, вне
/// дерева документа, у документа нет окна с профилем или таблицы агента.
pub(crate) fn node_layout<'s, R>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    f: impl FnOnce(&Layout, &mut ScrollState, LayoutNode) -> R,
) -> Option<R> {
    scroll_layout(cx, node, |l, _, scroll, n| f(l, scroll, n))
}

/// [`node_layout`] с деревом раскладки (смещения контейнеров по индексу: `scrollIntoView`).
pub(crate) fn scroll_layout<'s, R>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    f: impl FnOnce(&Layout, &LTree<'_, '_, '_>, &mut ScrollState, LayoutNode) -> R,
) -> Option<R> {
    if !node.is_element() && !node.is_text() {
        return None;
    }
    let text = node.is_text();
    let doc = Node::owner_document(node, cx)?;
    let window = node::window_of(cx, doc)?;
    let profile = window.profile()?.clone();
    let vp = crate::Window::viewport_size(window, cx)?;
    layout_with(cx, doc, &profile, vp, false, Some(node), |l, tree, scroll, idx| {
        let idx = idx?;
        Some(f(l, tree, scroll, if text { LayoutNode::Text(idx) } else { LayoutNode::Element(idx) }))
    })
    .flatten()
}

/// Раскладка документа окна `w` и его прокрутка на время `f` (прокрутка окна из автоматизации).
/// `None` — нет профиля, окна просмотра или таблицы агента.
pub(crate) fn window_layout<'s, R>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, crate::Window>,
    f: impl FnOnce(&Layout, &mut ScrollState) -> R,
) -> Option<R> {
    let profile = w.profile()?.clone();
    let doc = w.document(cx);
    let vp = crate::Window::viewport_size(w, cx)?;
    layout_with(cx, doc, &profile, vp, false, None, |l, _, scroll, _| f(l, scroll))
}

/// Раскладка документа окна `w` с деревом и прокруткой для геометрии (без отрисовки). `None` —
/// нет профиля, окна просмотра или таблицы агента.
pub(crate) fn window_tree<'s, R>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, crate::Window>,
    f: impl FnOnce(&Layout, &LTree<'_, '_, '_>, &mut ScrollState) -> R,
) -> Option<R> {
    let profile = w.profile()?.clone();
    let doc = w.document(cx);
    let vp = crate::Window::viewport_size(w, cx)?;
    layout_with(cx, doc, &profile, vp, false, None, |l, tree, scroll, _| f(l, tree, scroll))
}

/// Раскладка документа окна `w` для отрисовки (`crate::screenshot`): `f` получает раскладку,
/// дерево и прокрутку. `vp` — окно просмотра вместо `Window::viewport_size` (снимок за пределами
/// окна). `None` — нет профиля, окна просмотра или таблицы агента.
pub(crate) fn window_paint<'s, R>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, crate::Window>,
    vp: Option<(u32, u32)>,
    f: impl FnOnce(&Layout, &LTree<'_, '_, '_>, &mut ScrollState) -> R,
) -> Option<R> {
    let profile = w.profile()?.clone();
    let doc = w.document(cx);
    let vp = match vp {
        Some(vp) => vp,
        None => crate::Window::viewport_size(w, cx)?,
    };
    layout_with(cx, doc, &profile, vp, true, None, |l, tree, scroll, _| f(l, tree, scroll))
}

/// Список элементов кадра зрителя ([`window_view`]): список страницы остаётся её собственным.
#[derive(Trace)]
struct ViewedElements {
    nodes: MemberVec<Node>,
}

/// Кадр зрителя на время съёма: по выходу, в том числе при панике, страница получает назад свои
/// стили документа и прежние номера элементов.
struct Viewed<'a, 's, 'i> {
    cx: &'a mut Scope<'s, 'i>,
    rare: Option<Gc<'s, node::NodeRare>>,
    page: Option<Box<DocStyles>>,
    /// Элементы, перенумерованные ради кадра, и их прежние номера.
    list: Option<Gc<'s, ViewedElements>>,
    numbers: Vec<u32>,
}

impl Drop for Viewed<'_, '_, '_> {
    fn drop(&mut self) {
        let cx = &mut *self.cx;
        if let Some(list) = self.list {
            for (i, &n) in self.numbers.iter().enumerate() {
                if let Some(el) = list.nodes.get(cx, i) {
                    el.style_index.set(cx, n);
                }
            }
        }
        if let (Some(rare), Some(st)) = (self.rare, self.page.take()) {
            rare.styles.with(cx, |s| *s = Some(st));
        }
    }
}

/// Части отрисовки раскладки `layout` по нынешним стилям; `None` — их не сопоставить.
fn fresh_paint(layout: &Layout, tree: &LTree<'_, '_, '_>, styles: &Styles) -> Option<Repaint> {
    #[cfg(feature = "testing")]
    if REFUSE_REPAINT.get() {
        return None;
    }
    layout.repaint(tree, styles)
}

/// Основной язык профиля.
fn language_of(p: &Profile) -> &str {
    p.locale.languages.first().map_or("en-US", String::as_str)
}

/// Среда раскладки документа окна для зрителя.
struct ViewEnv<'a> {
    profile: &'a Arc<Profile>,
    vp: (u32, u32),
    quirks: bool,
    qm: QuirksMode,
    media: Media,
    env: MediaEnv,
    scrollbars: ScrollbarWidths,
    window_bars: bool,
}

impl<'a> ViewEnv<'a> {
    fn of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>, profile: &'a Arc<Profile>, vp: (u32, u32)) -> Self {
        let doc = w.document(cx);
        let quirks = doc.quirks(cx) == Quirks::Full;
        let media_vp = media_viewport(cx, w, vp);
        ViewEnv {
            profile,
            vp,
            quirks,
            qm: crate::selectors::quirks_of(cx, doc),
            media: media_of(profile, media_vp),
            env: media_env_of(profile, quirks, media_vp, crate::color_scheme::preferred(cx, w)),
            scrollbars: scrollbar_widths(profile),
            window_bars: !(crate::emulation::printing() && crate::Window::top_with_profile(w, cx)),
        }
    }

    /// Раскладка, которую документ посчитал сам, если её картинка — нынешняя: стили и дерево с неё не
    /// менялись либо все правки после неё картинки не меняют, что решил заказ кадра
    /// ([`crate::rendering::decided`]). Во втором случае её номера элементов могли устареть
    /// ([`Edits::elements`]).
    fn ready<'s, 'c>(&self, cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>, nodes: &MemberVec<Node>, st: &'c DocStyles) -> Option<&'c CachedLayout> {
        let c = st.layout.as_ref()?;
        let doc = w.document(cx);
        let elements = st.edits.elements.as_deref();
        let settled = st.settled(self.quirks);
        let same_picture = !settled || c.key.version != st.version || c.key.state != st.state;
        let current = if same_picture {
            c.known == decided::known(Some(w))
        } else {
            !st.containers_missing()
        };
        let (version, sheets, state, rebuilt) = match same_picture {
            true => (c.key.version, c.key.sheets, c.key.state, c.key.rebuilt),
            false => (st.version, st.sheet_version, st.state, st.rebuilt),
        };
        let key = LayoutKey {
            version,
            sheets,
            state,
            rebuilt,
            viewport: self.vp,
            media: self.media,
            env: self.env.clone(),
            fonts: FontsKey(self.profile.clone()),
            faces: w.with_fonts(|r| r.version()),
            scrollbars: self.scrollbars,
            window_bars: self.window_bars,
            zoom: layout_zoom(self.profile.screen.device_pixel_ratio),
            quirks: self.qm,
            images: c.key.images,
        };
        let top_layer: Option<Vec<u32>> = c.shape.top_layer.iter().map(|&i| renumbered(elements, i)).collect();
        (current
            && st.anchor == Anchor::None
            && c.key == key
            && top_layer.is_some_and(|t| t == top_layer_of(cx, doc, nodes))
            && UserSnapshot::of(cx, doc, nodes) == st.user
            && (key.images == crate::image_size::epoch() || shown_images_same(cx, nodes, c, elements)))
        .then_some(c)
    }
}

/// Номера правок, стилей и раскладки документа `doc`: те же — картинка его боксов та же.
/// Ничего не считает.
pub(crate) fn picture_revision<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<(u64, u64, u64)> {
    let of = |st: &DocStyles| (st.edited, st.styles.generation(), st.layout.as_ref().map_or(0, |c| c.serial));
    doc.rare(cx)?.styles.with(cx, |s| s.as_deref().map(of))
}

/// Готова ли раскладка документа окна `w` с видом `vp` для [`window_view`]. Ничего не считает.
pub(crate) fn view_ready<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>, vp: (u32, u32)) -> bool {
    let (Some(profile), Some(rare)) = (w.profile().cloned(), w.document(cx).rare(cx)) else { return false };
    let _passive = crate::frame_view::passive();
    let env = ViewEnv::of(cx, w, &profile, vp);
    let Some(page) = rare.styles.with(cx, Option::take) else { return false };
    let mut viewed = Viewed { cx, rare: Some(rare), page: Some(page), list: None, numbers: Vec::new() };
    let Viewed { cx, page, .. } = &mut viewed;
    page.as_deref().is_some_and(|st| env.ready(cx, w, &rare.style_elements, st).is_some())
}

/// Раскладка документа окна `w` для кадра зрителя (`--show`): то же, что [`window_paint`], но
/// странице не заметна. Нет шагов [`layout_dyn`], меняющих страницу: удаления из верхнего слоя,
/// прохода CSS-анимаций, зажима прокрутки и срабатывания якоря (оба — на копии), загрузок
/// шрифтов и `@import`, событий, раскладки родителя кадра. Готовая раскладка страницы рисуется
/// как есть, при `paint_stale` — с частями отрисовки из уже пересчитанных стилей
/// ([`Layout::repaint`]): метка остаётся странице. Если раскладка отстала от документа, кадр раскладывают отдельные стили, которые страница
/// не получает (Blink такого чтения не знает: там кадр — следствие её собственного цикла); при
/// [`CaptureLayout::Ready`] вместо этого `Some(None)`. `None` — нет профиля, окна просмотра или
/// таблицы агента. `vp` — размер вида кадра по раскладке родителя вместо готового.
pub(crate) fn window_view<'s, R>(
    cx: &mut Scope<'s, '_>,
    w: Gc<'s, crate::Window>,
    vp: Option<(u32, u32)>,
    layout: CaptureLayout,
    f: impl FnOnce(&Layout, Option<&Repaint>, &LTree<'_, '_, '_>, &ScrollState) -> R,
) -> Option<Option<R>> {
    let profile = w.profile()?.clone();
    let doc = w.document(cx);
    let _passive = crate::frame_view::passive();
    let vp = match vp {
        Some(vp) => vp,
        None => crate::Window::viewport_size(w, cx)?,
    };
    let env = ViewEnv::of(cx, w, &profile, vp);
    let ViewEnv { quirks, qm, scrollbars, window_bars, .. } = env;
    let language = language_of(&profile);

    let rare = doc.rare(cx);
    let page = rare.and_then(|r| r.styles.with(cx, Option::take));
    let mut viewed = Viewed { cx, rare, page, list: None, numbers: Vec::new() };
    let Viewed { cx, rare, page, list, numbers } = &mut viewed;
    let cx = &mut **cx;

    let mut scroll = page.as_ref().map(|st| st.scroll.clone()).unwrap_or_default();
    let anchor = page.as_ref().map_or(Anchor::None, |st| st.anchor);
    if let (Some(rare), Some(st)) = (*rare, page.as_deref())
        && let Some(c) = env.ready(cx, w, &rare.style_elements, st)
    {
        let nodes = &rare.style_elements;
        let elements = st.edits.elements.as_deref().map(|now| Numbers::new(now, st.recs.len()));
        let elements = elements.as_ref();
        // Смещения страницы — в номерах раскладки.
        if let Some(n) = elements {
            scroll.renumber(|i| n.then(i));
        }
        c.layout.clamp_scroll(&mut scroll);
        let cell = RefCell::new(&mut *cx);
        let tree = LTree { tree: Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() }, shape: &c.shape, scrollbars, window_bars, language, elements };
        // Свежего стиля нельзя сопоставить тексту — раскладка не годится. Номера сменились или стили
        // сброшены — части отрисовки сняты до этого ([`DocStyles::keep_repaint`]) и заново не считаются:
        // смена стилей, видная отрисовке, снятое сбрасывает.
        let now = (c.paint_stale && c.repaint.is_none() && elements.is_none()).then(|| fresh_paint(&c.layout, &tree, &st.styles)).flatten();
        let fresh = c.repaint.as_ref().or(now.as_ref());
        if !c.paint_stale || fresh.is_some() {
            return Some(Some(f(&c.layout, fresh, &tree, &scroll)));
        }
    }
    if layout == CaptureLayout::Ready {
        return Some(None);
    }

    let own = Gc::new(cx, ViewedElements { nodes: MemberVec::new() });
    *list = Some(own);
    let nodes = &own.nodes;
    let mut cur = flat_tree::next(cx, doc, doc);
    while let Some(n) = cur {
        if n.is_element() {
            numbers.push(n.style_index.get(cx));
            nodes.push(cx, n);
            n.style_index.set(cx, numbers.len() as u32 - 1);
        }
        cur = flat_tree::next(cx, n, doc);
    }
    // Смещения страницы — в номерах кадра.
    let mut to = HashMap::new();
    for (i, _) in scroll.elements() {
        let n = rare.and_then(|r| r.style_elements.get(cx, i as usize));
        to.extend(n.and_then(|n| dense(cx, nodes, n)).map(|j| (i, j)));
    }
    scroll.renumber(|i| to.get(&i).copied());
    for (n, o) in rare.map_or_else(Vec::new, |r| r.scrolled_aside.all(cx)) {
        if let Some(j) = dense(cx, nodes, n.get(cx)) {
            scroll.restore(Some(j), o);
        }
    }
    let mut st = DocStyles::new(&profile, registry_of(cx, doc)).ok()?;
    st.viewer = true;
    st.styles.set_link_colors(crate::link_colors::of(cx, doc));
    st.rebuild(cx, doc, nodes, &profile, quirks, false).ok()?;
    st.set_media(env.media, env.env);
    // Полосы — как у страницы: элементы её раскладки — в номерах кадра.
    let hint = page.as_deref().zip(*rare).and_then(|(page, rare)| Some((page, rare, page.layout.as_ref()?)));
    let hint = hint.map(|(page, rare, c)| {
        let now: Vec<Option<u32>> = (0..rare.style_elements.len(cx))
            .map(|i| rare.style_elements.get(cx, i).and_then(|n| dense(cx, nodes, n)))
            .collect();
        let elements = page.edits.elements.as_deref();
        let to = |i: u32| elements.map_or(Some(i), |m| *m.get(i as usize)?).and_then(|i| *now.get(i as usize)?);
        let anew = {
            let cell = RefCell::new(&mut *cx);
            let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
            reboxed(&c.boxes, to, &mut st.styles, &tree)
        };
        kept_bars(all_bars(&c.layout, elements).renumbered(&now), &anew, &st.recs)
    });
    // Нет у страницы сбросов после её раскладки — полосы эти стили уже прочли.
    if page.as_deref().is_some_and(|p| p.styles.cached(0).is_some()) {
        st.styles.laid_out();
    }
    let selector = crate::fonts::ViewedFonts::new(w);
    let text = ProfileText::new(&profile, &selector);
    let viewport = Viewport { width: LayoutUnit::from_f64(f64::from(vp.0)), height: LayoutUnit::from_f64(f64::from(vp.1)) };
    let shape = Shape::of(cx, doc, nodes);
    let env = LayoutEnv { quirks: qm, viewport, text: &text, language, scrollbars, window_bars };
    let (mut layout, _) = st.layout_passes(cx, nodes, &env, &shape, &hint.unwrap_or_default(), None);
    // Первая `cq*` встретилась в самой раскладке: контейнеры снимает следующая.
    if st.containers_missing() {
        layout = st.layout_passes(cx, nodes, &env, &shape, layout.scrollbar_hint(), None).0;
    }
    layout.clamp_scroll(&mut scroll);
    let anchor = match anchor {
        Anchor::None => None,
        Anchor::Target => crate::document::css_target(cx, doc),
        Anchor::Document => crate::document::document_element(cx, doc),
    };
    if let Some(el) = anchor.and_then(|n| dense(cx, nodes, n)) {
        let cell = RefCell::new(&mut *cx);
        let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
        let margin = crate::node_geometry::margin_of(&st.styles.resolve(&tree, el));
        crate::node_geometry::scroll_anchor(&layout, &mut scroll, el, margin);
    }
    let cell = RefCell::new(&mut *cx);
    let tree = LTree { tree: Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() }, shape: &shape, scrollbars, window_bars, language, elements: None };
    Some(Some(f(&layout, None, &tree, &scroll)))
}

/// Узел раскладки: элемент (плотный индекс) или текст (номер текста).
#[derive(Clone, Copy)]
pub(crate) enum LayoutNode {
    Element(u32),
    Text(u32),
}

/// Начало поля отступа элемента `el` в координатах окна (Blink
/// `MouseEvent::ComputeRelativePosition`: первый фрагмент рамки и ширины левой и верхней
/// рамок, `clientLeft`/`clientTop`). `None` — бокса нет.
pub(crate) fn padding_origin<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(f64, f64)> {
    element_layout(cx, el, |l, _, scroll, i| {
        let r = l.client_rects(scroll, i).into_iter().next()?;
        let c = l.client_position(i);
        Some((r.offset.left.to_f64() + c.left.to_f64(), r.offset.top.to_f64() + c.top.to_f64()))
    })
    .flatten()
}

/// Предел повторов раскладки по `@container`: проход окончательно задаёт размеры одного уровня
/// вложенности контейнеров, ещё один — их подтверждает. Больше бывает, только если размер
/// контейнера зависит от содержимого (`container-type` не ограничивает его — долг `layout`).
fn container_passes(sizes: &HashMap<u32, (f64, f64)>, recs: &[Rec]) -> usize {
    let depth = |i: u32| std::iter::successors(Some(i), |&n| recs[n as usize].parent).filter(|n| sizes.contains_key(n)).count();
    sizes.keys().map(|&i| depth(i)).max().unwrap_or(0) + 2
}

/// Размеры области содержимого контейнеров запросов (`container-type` не `normal`) с боксом и
/// контейнеры, у которых против `old` размер появился, исчез или сменился по доступной запросам
/// оси (`ContainerQueryEvaluator::SizeContainerChanged`: у `inline-size` — только строчной).
fn container_sizes(
    l: &Layout,
    tree: &LTree<'_, '_, '_>,
    styles: &mut Styles,
    old: &HashMap<u32, (f64, f64)>,
) -> (HashMap<u32, (f64, f64)>, Vec<u32>) {
    let mut out = HashMap::new();
    let mut resized = Vec::new();
    let scroll = ScrollState::default();
    // Под `display: none` боксов нет, стили там считаются по запросу.
    let display = PropertyId::from_name("display");
    let mut hidden = vec![false; tree.tree.recs.len()];
    for i in 0..tree.tree.recs.len() as u32 {
        if tree.tree.recs[i as usize].parent.is_some_and(|p| hidden[p as usize]) {
            hidden[i as usize] = true;
            continue;
        }
        let style = styles.resolve(tree, i);
        hidden[i as usize] = matches!(display.and_then(|d| style.get(d)), Some(css::Value::Ident(css::ValueId::None)));
        if !size_container(&style) {
            continue;
        }
        if let Some(b) = l.box_model(&scroll, i) {
            let side = |size: LayoutUnit, edges: [LayoutUnit; 4]| edges.iter().fold(size.to_f64(), |s, e| s - e.to_f64()).max(0.0);
            let w = side(b.border_box.size.width, [b.border.left, b.border.right, b.padding.left, b.padding.right]);
            let h = side(b.border_box.size.height, [b.border.top, b.border.bottom, b.padding.top, b.padding.bottom]);
            let seen = |(w, h): (f64, f64)| untra_style::container_axes(&style).map(|(x, y)| (x.then_some(w), y.then_some(h)));
            if old.get(&i).is_none_or(|&o| seen(o) != seen((w, h))) {
                resized.push(i);
            }
            out.insert(i, (w, h));
        }
    }
    resized.extend(old.keys().filter(|i| !out.contains_key(i)));
    resized.sort_unstable();
    (out, resized)
}

/// [`layout_dyn`] с результатом `f`. `None` — `f` не вызвана (нет таблицы агента).
fn layout_with<'s, R>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    profile: &Arc<Profile>,
    vp: (u32, u32),
    paint: bool,
    el: Option<Gc<'s, Node>>,
    f: impl FnOnce(&Layout, &LTree<'_, '_, '_>, &mut ScrollState, Option<u32>) -> R,
) -> Option<R> {
    let mut f = Some(f);
    let mut out = None;
    layout_dyn(cx, doc, profile, vp, paint, el, &mut |l, tree, scroll, idx| {
        if let Some(f) = f.take() {
            out = Some(f(l, tree, scroll, idx));
        }
    });
    out
}

/// Чтение готовой раскладки в [`layout_dyn`]: раскладка, дерево, прокрутка, плотный индекс элемента.
type LayoutRead<'a> = dyn FnMut(&Layout, &LTree<'_, '_, '_>, &mut ScrollState, Option<u32>) + 'a;

/// Раскладка документа `doc` (окно просмотра `vp` — `Window::viewport_size`, текст — по шрифтам
/// профиля, [`text_measure`]), затем зажим прокрутки и якорь фрагмента, затем `f` (с плотным
/// индексом элемента `el`, если он в документе). Как Blink `Document::UpdateStyleAndLayout`:
/// раскладка повторяется, только если изменился её вход ([`LayoutKey`]), иначе — прежняя.
/// Необобщённое тело: одна копия на всех вызывающих, результат `f` уносят обёртки
/// ([`layout_with`]); `f` вызывается не больше раза.
fn layout_dyn<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    profile: &Arc<Profile>,
    vp: (u32, u32),
    paint: bool,
    el: Option<Gc<'s, Node>>,
    f: &mut LayoutRead<'_>,
) {
    #[cfg(feature = "testing")]
    let swapped = LAYOUT_PROFILE.with_borrow(Clone::clone);
    #[cfg(feature = "testing")]
    let profile = swapped.as_ref().unwrap_or(profile);
    PASSES.with(|n| n.set(n.get() + 1));
    if let Some(w) = node::window_of(cx, doc) {
        crate::match_media::before_style(cx, w);
    }
    // `vp` прочитан вызывающим: внутри прохода размер вида готов, и родителя кадра он повторно не
    // раскладывает — иначе цена чтения удваивается на каждом уровне вложенности.
    let _ready = crate::frame_view::passive();
    crate::top_layer::remove_finished(cx, doc);
    crate::animation::css::update(cx, doc, None);
    // Правки прохода анимаций в этот расчёт входят.
    let known = decided::known(node::window_of(cx, doc));
    let quirks = doc.quirks(cx) == Quirks::Full;
    let complete = doc.ready(cx) == untra_bindings::DocumentReadyState::Complete;
    let target = crate::document::css_target(cx, doc);
    let root = crate::document::document_element(cx, doc);
    let qm = crate::selectors::quirks_of(cx, doc);
    let window = node::window_of(cx, doc);
    // Версия — до раскладки: грань, ушедшая в ошибку во время неё, требует перемера.
    let faces = window.map_or(0, |w| w.with_fonts(|r| r.version()));
    let selector = window.map(crate::fonts::DocFonts::new);
    let selector: &dyn untra_layout::FontSelector = match &selector {
        Some(s) => s,
        None => &untra_layout::NoFontFaces,
    };
    // Медиа и `vw`/`vh` при печати — по листу вниз до целых px, раскладка — вверх.
    let media_vp = window.map_or(vp, |w| media_viewport(cx, w, vp));
    let scheme = window.map_or(profile.features.media_queries.prefers_color_scheme, |w| crate::color_scheme::preferred(cx, w));
    // Верхний документ при печати — без полос окна, кадры и контейнеры — с полосами.
    let window_bars = !(crate::emulation::printing() && window.is_some_and(|w| crate::Window::top_with_profile(w, cx)));
    // Якорь фрагмента сдвинул область: конец прокрутки (метка поддельного движения мыши).
    let mut anchored = false;
    // Прижатые раскладкой смещения: документ — окно.
    let mut clamped: Vec<(Root<Node>, ScrollOffset)> = Vec::new();
    let mut boxless: Vec<Root<Node>> = Vec::new();
    with_doc_styles(cx, doc, profile, |cx, st| {
        let rare = doc.ensure_rare(cx);
        let nodes = &rare.style_elements;
        let sync = stages::span(Stage::Style);
        st.sync(cx, doc, nodes, profile, quirks).ok()?;
        drop(sync);
        // Первая `cq*` требует раскладки, снимающей размеры контейнеров, как первое `@container`.
        if st.containers_missing() {
            st.containers.clear();
            st.rebuilt += 1;
        }
        let media = media_of(profile, media_vp);
        let env = media_env_of(profile, quirks, media_vp, scheme);
        st.set_media(media, env.clone());
        let scrollbars = scrollbar_widths(profile);
        let language = language_of(profile);
        let (version, rebuilt, moved) = (st.version, st.rebuilt, st.geometry_moved);
        let images = crate::image_size::epoch();
        // Окно, среда и шрифты раскладки, набор элементов без полной пересборки.
        let zoom = layout_zoom(profile.screen.device_pixel_ratio);
        let same_env = |k: &LayoutKey| {
            k.rebuilt == rebuilt
                && k.viewport == vp
                && k.media == media
                && k.env == env
                && k.quirks == qm
                && k.fonts.same(profile)
                && k.faces == faces
                && k.scrollbars == scrollbars
                && k.window_bars == window_bars
                && k.zoom == zoom
        };
        let same_but_images = |k: &LayoutKey| (k.version == version || !moved) && same_env(k);
        // Blink `LayoutImage::ImageChanged`: смена изображения раскладку не трогает, пока
        // запасное содержимое прежнее, а новый собственный размер раскладке не нужен; иначе
        // заново — только боксы изображений и их предки (`relayout_natural`).
        let mut natural = None;
        if let Some(c) = st.layout.as_mut()
            && c.key.images != images
            && same_but_images(&c.key)
        {
            natural = image_changes(cx, nodes, c);
            if natural.as_ref().is_some_and(|n| n.iter().all(|(i, _)| c.layout.sized_without_natural(*i as u32))) {
                for (i, m) in natural.take().unwrap_or_default() {
                    c.shape.meta[i] = m;
                }
                node::trace(|| "layout images kept".to_string());
                c.key.images = images;
            }
        }
        let same = |k: &LayoutKey| same_but_images(k) && k.images == images;
        let top_layer = top_layer_of(cx, doc, nodes);
        // Отрисовке нужны и стили, взятые раскладкой, а не только геометрия.
        let usable = |c: &CachedLayout| {
            same(&c.key) && !(paint && c.paint_stale) && c.shape.top_layer == top_layer && !c.layout.bars_moved()
        };
        let mut fresh =
            st.layout.as_ref().is_some_and(|c| usable(c) && c.key.state == st.state && c.key.sheets == st.sheet_version);
        // Сброс от смены состояния пользователя (`:hover`…): раскладка годна, если пересчёт
        // прочитанных ею стилей не требует раскладки (Blink `StyleDifference` без
        // `NeedsLayout`, computed_style.cc:409 `ComputeDifference`); различие только для
        // отрисовки помечает её стили устаревшими.
        let usable_but_images = |c: &CachedLayout| same_but_images(&c.key) && !(paint && c.paint_stale);
        let mut refreshed = false;
        if !fresh && st.layout.as_ref().is_some_and(usable_but_images) {
            let cell = RefCell::new(&mut *cx);
            let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
            let t = stages::span(Stage::Style);
            let t0 = std::time::Instant::now();
            let diff = st.styles.refresh(&tree);
            refreshed = true;
            drop(t);
            node::trace(|| format!("style diff {diff:?} {}ms {}", t0.elapsed().as_millis(), style_totals(&st.styles, st.recs.len())));
            if !diff.needs_layout() && !st.containers_missing() {
                if let Some(c) = st.layout.as_mut() {
                    c.paint_stale |= diff.needs_paint();
                    if diff.needs_paint() {
                        c.repaint = None;
                    }
                }
                st.restyle_bars(cx, doc, nodes, profile, qm);
                // После метки и полос: отрисовке раскладка с прежними стилями не годится.
                fresh = st.layout.as_ref().is_some_and(usable);
                // Ленивое состояние, заведённое при сопоставлении, стили не меняет.
                st.synced();
                if let Some(c) = st.layout.as_mut() {
                    c.key.state = st.state;
                    c.key.version = st.version;
                    c.key.sheets = st.sheet_version;
                }
            }
        }
        let mut reason = None;
        if !fresh {
            let why = || {
                let Some(c) = st.layout.as_ref() else {
                    return "layout first".to_string();
                };
                let k = &c.key;
                let why = [
                    (k.version != st.version, "version"),
                    (k.sheets != st.sheet_version, "sheets"),
                    (k.state != st.state, "state"),
                    (k.viewport != vp, "viewport"),
                    (k.media != media, "media"),
                    (k.env != env, "env"),
                    (k.quirks != qm, "quirks"),
                    (k.images != images, "images"),
                    (!k.fonts.same(profile), "fonts"),
                    (k.faces != faces, "faces"),
                    (k.scrollbars != scrollbars, "scrollbars"),
                    (k.window_bars != window_bars, "window bars"),
                    (k.zoom != zoom, "zoom"),
                    (paint && c.paint_stale, "paint"),
                    (c.layout.bars_moved(), "bars"),
                ];
                let why: Vec<&str> = why.iter().filter(|w| w.0).map(|w| w.1).collect();
                format!("layout {}", why.join("+"))
            };
            node::trace(why);
            reason = stages::enabled().then(why);
            let t0 = std::time::Instant::now();
            let viewport = Viewport { width: LayoutUnit::from_f64(f64::from(vp.0)), height: LayoutUnit::from_f64(f64::from(vp.1)) };
            let text = ProfileText::new(profile, selector);
            // Изменились только собственные размеры изображений: дерево боксов прошлой раскладки
            // с её результатами, заново — их боксы и предки (Blink `ImageChanged` →
            // `SetNeedsLayoutAndIntrinsicWidthsRecalc`). С запросами контейнеров размеры
            // контейнеров меняют стили — полная раскладка.
            let incremental = natural.filter(|_| !st.needs_containers());
            if let Some(natural) = incremental
                && let Some(c) = st.layout.as_mut()
                && same_but_images(&c.key)
                && c.key.state == st.state
                && c.key.sheets == st.sheet_version
                && !(paint && c.paint_stale)
                && c.shape.top_layer == top_layer
            {
                let changed: Vec<u32> = natural.iter().map(|(i, _)| *i as u32).collect();
                for (i, m) in natural {
                    c.shape.meta[i] = m;
                }
                let cell = RefCell::new(&mut *cx);
                let tree = LTree { tree: Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() }, shape: &c.shape, scrollbars, window_bars, language, elements: None };
                if let Some(layout) = untra_layout::relayout_natural(&mut c.layout, &tree, &mut st.styles, viewport, &text, &changed) {
                    c.boxes = bar_boxes(&layout, &st.styles, &st.recs);
                    c.layout = layout;
                    c.key.images = images;
                    c.key.version = st.version;
                    fresh = true;
                    st.geometry_moved = false;
                    LAYOUTS.with(|n| n.set(n.get() + 1));
                    c.serial = layout_count_for_testing();
                    node::trace(|| format!("layout images relayout {} {}ms", changed.len(), t0.elapsed().as_millis()));
                    if stages::enabled() {
                        stages::report(&format!("{} relayout {}", reason.as_deref().unwrap_or("layout"), changed.len()), t0.elapsed());
                    }
                }
            }
        }
        // Дерево для цикла проходов: частичная от него отказалась или идёт в нём первой.
        let mut shape = None;
        // Частичная, после которой ещё сверяются размеры контейнеров запросов: первый проход.
        let mut partial = None;
        if !fresh && st.layout.as_ref().is_some_and(|c| same_env(&c.key)) {
            let t0 = std::time::Instant::now();
            if !refreshed {
                let cell = RefCell::new(&mut *cx);
                let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
                let _t = stages::span(Stage::Style);
                st.styles.refresh(&tree);
            }
            let sh = Shape::of(cx, doc, nodes);
            let viewport = Viewport { width: LayoutUnit::from_f64(f64::from(vp.0)), height: LayoutUnit::from_f64(f64::from(vp.1)) };
            let text = ProfileText::new(profile, selector);
            let env = LayoutEnv { quirks: qm, viewport, text: &text, language, scrollbars, window_bars };
            let how = match st.relayout_edits(cx, nodes, &env, &sh) {
                // Признак — после раскладки: первую `cq*` мог посчитать новый бокс.
                Ok(layout) if st.needs_containers() => {
                    partial = Some(layout);
                    shape = Some(sh);
                    "partial, containers".to_string()
                }
                Ok(layout) => {
                    st.styles.baseline();
                    st.styles.laid_out();
                    st.geometry_moved = false;
                    st.edits = Edits::default();
                    st.synced();
                    if let Some(c) = st.layout.as_mut() {
                        c.key.version = st.version;
                        c.key.sheets = st.sheet_version;
                        c.key.state = st.state;
                        c.key.images = images;
                        c.boxes = bar_boxes(&layout, &st.styles, &st.recs);
                        c.layout = layout;
                        c.shape = sh;
                        c.paint_stale = false;
                        c.repaint = None;
                        c.serial = layout_count_for_testing() + 1;
                    }
                    fresh = true;
                    LAYOUTS.with(|n| n.set(n.get() + 1));
                    PARTIAL.with(|n| n.set(n.get() + 1));
                    "partial".to_string()
                }
                Err(why) => {
                    shape = Some(sh);
                    why
                }
            };
            node::trace(|| format!("layout {how} {}us", t0.elapsed().as_micros()));
            if stages::enabled() {
                stages::report(&format!("{} {how} {}us", reason.as_deref().unwrap_or("layout"), t0.elapsed().as_micros()), t0.elapsed());
            }
        }
        if !fresh {
            let t0 = std::time::Instant::now();
            let shape = shape.unwrap_or_else(|| Shape::of(cx, doc, nodes));
            let viewport = Viewport { width: LayoutUnit::from_f64(f64::from(vp.0)), height: LayoutUnit::from_f64(f64::from(vp.1)) };
            let text = ProfileText::new(profile, selector);
            // Полосы живут между раскладками, пока жив бокс (Blink `PaintLayerScrollableArea`):
            // длинный документ не раскладывается сначала без полосы, а содержимое, которому
            // полоса нужна только из-за неё самой, её сохраняет.
            let hint = st.layout.as_ref().map(|c| {
                let elements = st.edits.elements.as_deref();
                let mut anew = st.styles.reattached().clone();
                // Пересборка забыла прежние стили: смену вида бокса видно только по раскладке.
                if c.key.rebuilt != st.rebuilt {
                    let cell = RefCell::new(&mut *cx);
                    let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
                    let to = |i: u32| elements.map_or(Some(i), |m| *m.get(i as usize)?);
                    anew.extend(reboxed(&c.boxes, to, &mut st.styles, &tree));
                }
                kept_bars(all_bars(&c.layout, elements), &anew, &st.recs)
            });
            let hint = hint.unwrap_or_default();
            let pass = LayoutEnv { quirks: qm, viewport, text: &text, language, scrollbars, window_bars };
            let (layout, passes) = st.layout_passes(cx, nodes, &pass, &shape, &hint, partial);
            LAYOUTS.with(|n| n.set(n.get() + 1));
            node::trace(|| format!("layout done {}ms passes:{passes} {}", t0.elapsed().as_millis(), style_totals(&st.styles, st.recs.len())));
            if stages::enabled() {
                stages::report(&format!("{} ({} элементов)", reason.as_deref().unwrap_or("layout"), nodes.len(cx)), t0.elapsed());
            }
            // Раскладка прочитала текущие стили: различие отсчитывается от них.
            st.styles.baseline();
            st.styles.laid_out();
            st.geometry_moved = false;
            st.edits = Edits::default();
            // Ленивое состояние, заведённое при сопоставлении, стили не меняет.
            st.synced();
            let key = LayoutKey { version: st.version, sheets: st.sheet_version, state: st.state, rebuilt: st.rebuilt, viewport: vp, media, env, fonts: FontsKey(profile.clone()), faces, scrollbars, window_bars, zoom, quirks: qm, images };
            let boxes = bar_boxes(&layout, &st.styles, &st.recs);
            st.layout = Some(CachedLayout { key, layout, shape, paint_stale: false, known, repaint: None, boxes, serial: layout_count_for_testing() });
        }
        let cached = st.layout.as_mut()?;
        cached.known = known;
        let cached = &*cached;
        // Blink `ElementFragmentAnchor::Invoke`: прокручивается цель, у документа — корень.
        let anchor = match st.anchor {
            Anchor::None => None,
            Anchor::Target => Some(target.and_then(|t| dense(cx, nodes, t))),
            Anchor::Document => Some(root.and_then(|r| dense(cx, nodes, r))),
        };
        // Текстовый узел — номер текста раскладки, элемент — плотный индекс.
        let idx = match el {
            Some(e) if e.is_text() => cached.shape.text_id(cx, nodes, e),
            Some(e) => dense(cx, nodes, e),
            None => None,
        };
        let l = &cached.layout;
        clamped = inner_first(l.clamp_scroll(&mut st.scroll), &st.recs)
            .into_iter()
            .filter_map(|(el, from)| Some((Root::new(el.map_or(Some(doc), |i| nodes.get(cx, i as usize))?), from)))
            .collect();
        // Боксы меняет только новая раскладка: пока она та же, терять нечего.
        let relaid = std::mem::replace(&mut st.boxless_seen, cached.serial) != cached.serial;
        if relaid || cfg!(debug_assertions) {
            for n in crate::rendering::clamped_nodes(cx, doc) {
                let at = n.get(cx);
                let el = dense(cx, nodes, at);
                if !at.is_document() && !el.is_some_and(|el| l.is_scroll_container(el)) {
                    debug_assert!(relaid, "область потеряла бокс без новой раскладки");
                    boxless.push(n);
                }
            }
        }
        if let Some(el) = anchor {
            if let Some(el) = el {
                let margin = {
                    let cell = RefCell::new(&mut *cx);
                    let tree = Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() };
                    crate::node_geometry::margin_of(&st.styles.resolve(&tree, el))
                };
                anchored = crate::node_geometry::scroll_anchor(l, &mut st.scroll, el, margin);
            }
            // Якорь живёт до первого вызова после загрузки документа (`IsLoadCompleted`).
            if complete {
                st.anchor = Anchor::None;
            }
        }
        let cell = RefCell::new(&mut *cx);
        let tree = LTree { tree: Tree { cx: &cell, nodes, recs: &st.recs, quirks: qm, containers: &st.containers, modal: OnceCell::new() }, shape: &cached.shape, scrollbars, window_bars, language, elements: None };
        f(l, &tree, &mut st.scroll, idx);
        Some(())
    });
    // Загрузки граней, которые начал шейпинг.
    if let Some(w) = window {
        crate::fonts::layout_done(cx, w);
    }
    if anchored {
        crate::user_state::scroll_finished(cx, doc);
    }
    for n in &boxless {
        let n = n.get(cx);
        crate::rendering::forget_clamped(cx, n);
    }
    for (n, from) in &clamped {
        let n = n.get(cx);
        crate::rendering::scroll_clamped(cx, n, *from);
    }
    crate::focus::clear_if_needed(cx, doc);
}

#[cfg(test)]
#[path = "../../gfx/src/testfonts.rs"]
pub(crate) mod testfonts;

#[cfg(test)]
mod tests {
    use super::testfonts;
    use super::{Rec, parse_clamped, scrollbar_widths, svg_length, text_measure, view_box_ratio};
    use std::rc::Rc;
    use std::sync::Arc;
    use untra_layout::{LayoutUnit, TextMeasure};
    use untra_style::ComputedStyle;

    /// Раздел профиля: каждый цвет — на своём месте. Без него цвет есть только у Linux.
    #[test]
    fn selection_colors_of_the_profile() {
        use untra_bindings::Platform;
        use untra_profile::types::{SelectionColors, SystemColors};
        let mut p = untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).expect("профиль");
        assert_eq!(super::selection_colors(&p, Platform::Win), None);
        assert_eq!(super::selection_colors(&p, Platform::Mac), None);
        assert!(super::selection_colors(&p, Platform::Linux).is_some());
        let pair = |h: &str, t: &str| SelectionColors { highlight: h.into(), highlight_text: t.into() };
        p.system_colors = Some(SystemColors { light: pair("#010000", "#020000"), dark: pair("#030000", "#04000033") });
        for platform in [Platform::Win, Platform::Linux] {
            let (light, dark) = super::selection_colors(&p, platform).expect("цвета");
            let all = [light.highlight, light.text, dark.highlight, dark.text].map(|c| (c.r, c.a));
            assert_eq!(all, [(1.0, 1.0), (2.0, 1.0), (3.0, 1.0), (4.0, 0.2)]);
        }
    }

    /// Раздел темы профиля: каждый цвет — на своём месте; без раздела цветов нет.
    #[test]
    fn theme_colors_of_the_profile() {
        use untra_profile::types::{ThemeColors, ThemeWords};
        let mut p = untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).expect("профиль");
        assert!(super::theme_colors(&p).is_some());
        p.theme_colors = None;
        assert_eq!(super::theme_colors(&p), None);
        let words = |n: u8| {
            let c = |i: u8| format!("#{:02x}0000", n + i);
            ThemeWords { button_face: c(0), gray_text: c(1), link_text: c(2), active_text: c(3), visited_text: c(4) }
        };
        p.theme_colors = Some(ThemeColors { light: words(1), dark: words(11) });
        let (light, dark) = super::theme_colors(&p).expect("цвета");
        let all = [light, dark].map(|c| [c.button_face, c.gray_text, c.link_text, c.active_text, c.visited_text].map(|c| c.r));
        assert_eq!(all, [[1.0, 2.0, 3.0, 4.0, 5.0], [11.0, 12.0, 13.0, 14.0, 15.0]]);
    }

    fn rec(parent: Option<u32>) -> Rec {
        Rec {
            key: parent.map_or(0, |p| p + 1),
            local: "div".into(),
            id: None,
            class: None,
            parent,
            style: None,
            hints: None,
            attrs: Vec::new(),
            scope: 0,
            scope_host: None,
            host: false,
            meta: false,
            slot: None,
            animations: Vec::new(),
        }
    }

    /// Смена признака из `S` в `:nth-*(of S)` и охвата `Reach::Siblings` у каждого из соседей: число
    /// сбросов — по числу соседей, а не его квадрату.
    #[test]
    fn sibling_targets_are_linear() {
        use super::{nth_targets, unseen_siblings};
        use std::cell::Cell;
        use std::collections::HashSet;
        use untra_style::Reach;
        for n in [8, 64] {
            // 0 html и два списка: у первого `n` пунктов с ребёнком, у второго — два пункта.
            let mut recs = vec![rec(None), rec(Some(0))];
            let mut items = Vec::new();
            for _ in 0..n {
                items.push(recs.len() as u32);
                recs.push(rec(Some(1)));
                recs.push(rec(items.last().copied()));
            }
            let list = recs.len() as u32;
            recs.extend([rec(Some(0)), rec(Some(list)), rec(Some(list))]);
            let mut nth: Vec<_> = items.iter().map(|&i| (i, if i == items[1] { Reach::Element } else { Reach::Subject })).collect();
            nth.push((list + 1, Reach::Subject));
            let calls = Cell::new(0);
            let got = nth_targets(&recs, &nth, |_| {
                calls.set(calls.get() + 1);
                true
            });
            let mut want: Vec<_> = items.iter().map(|&i| (i, Reach::Element)).collect();
            want.extend([(list + 1, Reach::Subject), (list + 2, Reach::Subject)]);
            assert_eq!((got, calls.get()), (want, 2));
            assert!(nth_targets(&recs, &nth, |_| false).is_empty());

            // Порядок целей любой; первый пункт не менялся и не сбрасывается.
            let (up, down) = (items[1..].to_vec(), items[1..].iter().rev().copied().collect());
            let mixed = (1..n).map(|k| items[1 + (k * 5) % (n - 1)]).collect();
            for order in [up, down, mixed] {
                let mut seen = HashSet::new();
                let mut hit: Vec<u32> = order.iter().flat_map(|&t| unseen_siblings(&recs, t, &mut seen)).collect();
                hit.sort_unstable();
                assert_eq!(hit, items[1..]);
            }
        }
    }

    /// Снятый с поддеревом элемент в фокусе (WPT css/selectors/focus-within-009.html, «Detach
    /// 'container1'»): `:focus-within` сбрасывается по цепочке его оставшегося предка.
    #[test]
    fn focus_within_rest_after_restructure() {
        use super::UserSnapshot;
        use untra_style::UserState;
        // 0 html, 1 body, 2 div#test, 3 div#container2.
        let recs = [rec(None), rec(Some(0)), rec(Some(1)), rec(Some(2))];
        let old = UserSnapshot { focus_within_rest: Some(2), ..UserSnapshot::default() };
        let mut hit = Vec::new();
        old.changed(&UserSnapshot::default(), &recs, |i, s| hit.push((i, s)));
        assert_eq!(hit, [(2, UserState::FocusWithin), (1, UserState::FocusWithin), (0, UserState::FocusWithin)]);
        // Фокус перешёл в соседнее поддерево: общая часть цепочки не трогается.
        let new = UserSnapshot { focus: Some(3), ..UserSnapshot::default() };
        hit.clear();
        let old = UserSnapshot { focus_within_rest: Some(1), ..UserSnapshot::default() };
        old.changed(&new, &recs, |i, s| hit.push((i, s)));
        assert_eq!(hit, [(3, UserState::FocusWithin), (2, UserState::FocusWithin), (3, UserState::Focus)]);
    }

    fn linux() -> untra_profile::Profile {
        untra_profile::load(include_str!("../../profile/examples/linux-x64-cft157-ref.json")).expect("пример профиля")
    }

    /// Blink `ScrollbarThemeFluent::ScrollbarThickness`.
    #[test]
    fn scrollbar_thickness_by_theme() {
        let px = |w: untra_layout::ScrollbarWidths| (w.auto.to_f32(), w.thin.to_f32());
        let mut p = linux();
        p.screen.scrollbar_thickness = 15;
        p.screen.device_pixel_ratio = 1.0;
        assert_eq!(px(scrollbar_widths(&p)), (15.0, 10.0));
        // DPR 1,25: `ClampRound(18,75)` = 19, `ClampRound(12,5)` = 13 физических px.
        p.screen.device_pixel_ratio = 1.25;
        let (auto, thin) = px(scrollbar_widths(&p));
        assert_eq!((LayoutUnit::from_f32(19.0 / 1.25).to_f32(), LayoutUnit::from_f32(13.0 / 1.25).to_f32()), (auto, thin));
        p.screen.device_pixel_ratio = 2.0;
        assert_eq!(px(scrollbar_widths(&p)), (15.0, 10.0));
        p.screen.scrollbar_thickness = 0;
        assert_eq!(scrollbar_widths(&p), untra_layout::ScrollbarWidths::default());
    }

    /// Шрифты профиля создаются один раз на поток; текст получает ширину и высоту строки.
    #[test]
    fn text_measure_from_profile_once() {
        testfonts::setup();
        let p = Arc::new(linux());
        let a = text_measure(&p);
        assert!(Rc::ptr_eq(&a, &text_measure(&p)));
        assert!(Rc::ptr_eq(&a, &text_measure(&Arc::new(linux()))));
        let m = (*a).as_ref().expect("shaper Skia");
        let s = ComputedStyle::initial();
        let fm = m.metrics(&s);
        assert!(fm.ascent > LayoutUnit::ZERO && fm.line_spacing > LayoutUnit::ZERO);
        assert!(m.width("Hello, world", &s) > LayoutUnit::ZERO);
    }

    /// Языки профиля входят в ключ кеша замера: другой `locale` — другой экземпляр (запасной шрифт Han
    /// зависит от него). Сам выбор семейства без каталога шрифтов Windows проверить нельзя: запасное
    /// семейство берётся лишь с глифом, а Yu Gothic и прочих шрифтов Windows в профиле Linux нет
    /// (см. `gfx/tests/it/text.rs::han_fallback_follows_profile_locale`).
    #[test]
    fn text_measure_keyed_by_locale() {
        let p = Arc::new(linux());
        let mut ja = linux();
        ja.locale.languages = vec!["ja".into()];
        ja.locale.ui = "ja".into();
        let ja = Arc::new(ja);
        let a = text_measure(&ja);
        assert!(Rc::ptr_eq(&a, &text_measure(&ja)));
        assert!(!Rc::ptr_eq(&a, &text_measure(&p)));
    }

    /// Новый профиль на месте ушедшего (тот же размер, адрес распределитель отдал бы снова) — со
    /// своими единицами шрифта; запись ушедшего снимается.
    #[test]
    fn initial_font_sizes_follow_profile() {
        use super::{PROFILE_FONTS, initial_font_sizes};
        for size in [16, 24, 16, 32] {
            let mut p = linux();
            p.fonts.default_sizes.standard = size;
            let p = Arc::new(p);
            assert_eq!(initial_font_sizes(&p).em, f64::from(size));
            assert_eq!(initial_font_sizes(&p).em, f64::from(size));
            assert_eq!(PROFILE_FONTS.with(|t| t.borrow().len()), 1);
        }
    }

    /// Тот же профиль узнаётся без сравнения карты семейств, другой — по шрифтам.
    #[test]
    fn fonts_key_follows_fonts() {
        use super::{FONTS_COMPARED, FontsKey};
        let p = Arc::new(linux());
        let key = FontsKey(p.clone());
        assert!(key.same(&p) && key == FontsKey(p));
        assert_eq!(FONTS_COMPARED.get(), 0);
        assert!(key.same(&Arc::new(linux())));
        let mut other = linux();
        other.fonts.families.clear();
        assert!(!key.same(&Arc::new(other)));
        assert_eq!(FONTS_COMPARED.get(), 2);
    }

    /// Режим причуд и окно просмотра — из аргументов каждого вызова, не из записи профиля.
    #[test]
    fn media_env_follows_quirks() {
        let p = Arc::new(linux());
        for (quirks, width) in [(false, 800), (true, 800), (false, 1000)] {
            let env = super::media_env_of(&p, quirks, (width, 600), super::prof::ColorScheme::Light);
            assert_eq!((env.strict_mode, env.viewport.width), (!quirks, f64::from(width)));
        }
    }

    /// Шрифтов мимо профиля нет: без семейств и умолчаний профиля метрики и ширины нулевые.
    #[test]
    fn no_fonts_outside_profile() {
        testfonts::setup();
        let mut p = linux();
        p.fonts.families.clear();
        let a = text_measure(&Arc::new(p));
        assert!(!Rc::ptr_eq(&a, &text_measure(&Arc::new(linux()))));
        let m = (*a).as_ref().expect("shaper Skia");
        let s = ComputedStyle::initial();
        assert_eq!(m.metrics(&s), Default::default());
        assert_eq!(m.width("Hello, world", &s), LayoutUnit::ZERO);
    }

    /// `colspan` 1..1000, `rowspan` 0..65534 (Blink `ParseHTMLClampedNonNegativeInteger`).
    #[test]
    fn span_attributes_parse_like_blink() {
        let col = |v| parse_clamped(v, 1, 1000);
        assert_eq!(col("3"), Some(3));
        assert_eq!(col("  +2xyz"), Some(2));
        assert_eq!(col("0"), Some(1));
        assert_eq!(col("-0"), Some(1));
        assert_eq!(col("-1"), None);
        assert_eq!(col(""), None);
        assert_eq!(col("abc"), None);
        assert_eq!(col("5000"), Some(1000));
        assert_eq!(col("99999999999999"), Some(1000));
        assert_eq!(parse_clamped("0", 0, 65534), Some(0));
        assert_eq!(parse_clamped("70000", 0, 65534), Some(65534));
    }

    /// Размеры корня SVG: абсолютные единицы, проценты и ошибки — без размера, `viewBox` — отношение.
    #[test]
    fn svg_sizes() {
        assert_eq!(svg_length(Some("100")), Some(100.0));
        assert_eq!(svg_length(Some(" 1in ")), Some(96.0));
        assert_eq!(svg_length(Some("12pt")), Some(16.0));
        assert_eq!(svg_length(Some("1e2px")), Some(100.0));
        assert_eq!(svg_length(Some("50%")), None);
        assert_eq!(svg_length(Some("2em")), None);
        assert_eq!(svg_length(Some("x")), None);
        assert_eq!(svg_length(None), None);
        assert_eq!(view_box_ratio(Some("0 0 200,100")), Some(2.0));
        assert_eq!(view_box_ratio(Some("0 0 0 100")), None);
        assert_eq!(view_box_ratio(Some("0 0 2")), None);
    }
}
