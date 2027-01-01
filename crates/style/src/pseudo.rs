//! Псевдоэлементы, порождаемые элементом: вид, вычисленный `content`, поправки стиля, нужен ли бокс.
//!
//! Перенесено из Chromium 157 (BSD-3-Clause, Copyright The Chromium Authors;
//! `third_party/blink/renderer/core/`): `style/display_style.h` (`ContentBehavesAsNormal`,
//! `ContentPreventsBoxGeneration`), `dom/pseudo_element.cc` (`PseudoElementLayoutObjectIsNeeded`),
//! `css/resolver/style_adjuster.cc` (`AdjustStyleForFirstLetter`, `AdjustStyleForMarker`),
//! `layout/list/list_marker.cc` (`InlineMarginsForInside`), `css/rule_set.cc`
//! (`DetermineValidPropertyFilter`), `css/properties/longhands/longhands_custom.cc`
//! (`Content::ApplyValue`).

use css::{PropertyId, PseudoClass, PseudoElement, SelectorImpl, Sep, Unit, Value, ValueId};
use selectors::parser::{Component, Selector};

use crate::computed::{ComputedStyle, writing_mode};
use crate::rules::Origin;
use crate::values::{FontSettings, computed_font_size};

/// Псевдоэлемент элемента.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Pseudo {
    Before,
    After,
    Marker,
    FirstLetter,
    FirstLine,
    /// Псевдоэлементы подсветки (`IsHighlightPseudoElement`): наследование и фильтр свойств особые.
    Selection,
    TargetText,
    SpellingError,
    GrammarError,
    /// `::placeholder` (`::-webkit-input-placeholder` — не он: `kPseudoIdNone`, css_selector.cc:773).
    Placeholder,
    Backdrop,
    Checkmark,
    PickerIcon,
    /// `::picker(select)`.
    PickerSelect,
    FileSelectorButton,
    DetailsContent,
    /// Элемент тени агента подсказки поля (`-webkit-input-placeholder`, shadow_element_names):
    /// его правила — `::-webkit-input-placeholder` (`kPseudoWebKitCustomElement`) вместе с
    /// `::placeholder` (одна корзина `ua_shadow_pseudo`, rule_set.cc:407; совпадение —
    /// `MatchesUAShadowElement`, selector_checker.cc:3362). Стиль нарисованной подсказки.
    InputPlaceholder,
    /// `::-webkit-scrollbar*` без псевдоклассов. Правило `::-webkit-scrollbar` включает свою полосу
    /// прокрутки (`HasPseudoElementStyle(kPseudoIdScrollbar)`; с псевдоклассом — нет,
    /// selector_checker.cc:1009).
    Scrollbar(ScrollbarPseudo),
    /// Часть своей полосы в данном состоянии: действуют и правила её [`Pseudo::Scrollbar`].
    ScrollbarPart(ScrollbarState),
    /// `::highlight(<custom-ident>)`: имя точное, с учётом регистра.
    Highlight(HighlightName),
}

/// Псевдоэлементы своей полосы прокрутки.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ScrollbarPseudo {
    Bar,
    Button,
    Track,
    TrackPiece,
    Thumb,
    Corner,
    Resizer,
}

impl ScrollbarPseudo {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "-webkit-scrollbar" => Self::Bar,
            "-webkit-scrollbar-button" => Self::Button,
            "-webkit-scrollbar-track" => Self::Track,
            "-webkit-scrollbar-track-piece" => Self::TrackPiece,
            "-webkit-scrollbar-thumb" => Self::Thumb,
            "-webkit-scrollbar-corner" => Self::Corner,
            "-webkit-resizer" => Self::Resizer,
            _ => return None,
        })
    }
}

/// Части своей полосы (Blink `ScrollbarPart`), уголок и ручка; порядок — отрисовки
/// (`CustomScrollbarTheme::PaintTrackBackgroundAndButtons`, custom_scrollbar_theme.cc).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ScrollbarPart {
    Bar,
    BackStart,
    BackEnd,
    ForwardStart,
    ForwardEnd,
    Track,
    BackTrack,
    ForwardTrack,
    Thumb,
    Corner,
    Resizer,
}

impl ScrollbarPart {
    /// Части самой полосы.
    pub const BAR: [Self; 9] = [
        Self::Bar,
        Self::BackStart,
        Self::BackEnd,
        Self::ForwardStart,
        Self::ForwardEnd,
        Self::Track,
        Self::BackTrack,
        Self::ForwardTrack,
        Self::Thumb,
    ];

    /// `PseudoForScrollbarPart` (custom_scrollbar.cc).
    pub(crate) fn pseudo(self) -> ScrollbarPseudo {
        match self {
            Self::Bar => ScrollbarPseudo::Bar,
            Self::BackStart | Self::BackEnd | Self::ForwardStart | Self::ForwardEnd => ScrollbarPseudo::Button,
            Self::Track => ScrollbarPseudo::Track,
            Self::BackTrack | Self::ForwardTrack => ScrollbarPseudo::TrackPiece,
            Self::Thumb => ScrollbarPseudo::Thumb,
            Self::Corner => ScrollbarPseudo::Corner,
            Self::Resizer => ScrollbarPseudo::Resizer,
        }
    }
}

/// Часть своей полосы прокрутки и состояние полосы: псевдоклассы после `::-webkit-scrollbar*`
/// (`SelectorChecker::CheckScrollbarPseudoClass`, selector_checker.cc:3667).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct ScrollbarState {
    pub part: ScrollbarPart,
    /// `:horizontal`, иначе `:vertical`.
    pub horizontal: bool,
    /// `:enabled` — по оси есть что прокручивать, иначе `:disabled` (`Scrollbar::Enabled`).
    pub enabled: bool,
    /// `:corner-present` (`ScrollableArea::IsScrollCornerVisible`).
    pub corner: bool,
}

impl ScrollbarState {
    /// Уголок или ручка `part`: полосы у них нет (`scrollbar_` — `nullptr`), состояние одно.
    pub fn apart(part: ScrollbarPart) -> Self {
        ScrollbarState { part, horizontal: false, enabled: false, corner: false }
    }

    /// Все состояния частей псевдоэлемента.
    fn all(of: ScrollbarPseudo) -> impl Iterator<Item = ScrollbarState> {
        let bar = ScrollbarPart::BAR.into_iter().flat_map(|part| {
            (0..8).map(move |i| ScrollbarState { part, horizontal: i & 1 != 0, enabled: i & 2 != 0, corner: i & 4 != 0 })
        });
        let apart = [ScrollbarPart::Corner, ScrollbarPart::Resizer].map(Self::apart);
        bar.chain(apart).filter(move |s| s.part.pseudo() == of)
    }
}

/// Имя `::highlight(name)`: номер в таблице имён процесса (ключ `Copy`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct HighlightName(u32);

impl HighlightName {
    /// Имя после снятия экранирования (`n\61me` — `name`).
    pub fn new(name: &str) -> Self {
        static NAMES: std::sync::Mutex<Vec<Box<str>>> = std::sync::Mutex::new(Vec::new());
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        let at = names.iter().position(|n| &**n == name).unwrap_or_else(|| {
            names.push(name.into());
            names.len() - 1
        });
        HighlightName(at as u32)
    }
}

impl Pseudo {
    /// Число видов (размер таблиц по `Pseudo as usize`).
    pub(crate) const COUNT: usize = 17;

    /// `::highlight(name)`.
    pub fn highlight(name: &str) -> Self {
        Pseudo::Highlight(HighlightName::new(name))
    }

    /// Правила вида `entry` действуют на этот вид: у [`Pseudo::InputPlaceholder`] — и правила
    /// `::placeholder`, у части своей полосы — и правила без псевдоклассов.
    pub(crate) fn takes_rules_of(self, entry: Pseudo) -> bool {
        self == entry
            || match self {
                Pseudo::InputPlaceholder => entry == Pseudo::Placeholder,
                Pseudo::ScrollbarPart(s) => entry == Pseudo::Scrollbar(s.part.pseudo()),
                _ => false,
            }
    }

    /// Псевдоклассы после псевдоэлемента учтены видом ([`scrollbar_kinds`]): сопоставляется
    /// только составной хозяина ([`crate::rules::Entry::host`]).
    pub(crate) fn is_scrollbar(self) -> bool {
        matches!(self, Pseudo::Scrollbar(_) | Pseudo::ScrollbarPart(_))
    }

    /// Номер в таблице видов; `None` — правила в карте по виду: `::highlight(name)` и
    /// полосы прокрутки (на большинстве страниц пустые).
    pub(crate) fn index(self) -> Option<usize> {
        Some(match self {
            Pseudo::Before => 0,
            Pseudo::After => 1,
            Pseudo::Marker => 2,
            Pseudo::FirstLetter => 3,
            Pseudo::FirstLine => 4,
            Pseudo::Selection => 5,
            Pseudo::TargetText => 6,
            Pseudo::SpellingError => 7,
            Pseudo::GrammarError => 8,
            Pseudo::Placeholder => 9,
            Pseudo::Backdrop => 10,
            Pseudo::Checkmark => 11,
            Pseudo::PickerIcon => 12,
            Pseudo::PickerSelect => 13,
            Pseudo::FileSelectorButton => 14,
            Pseudo::DetailsContent => 15,
            Pseudo::InputPlaceholder => 16,
            Pseudo::Scrollbar(_) | Pseudo::ScrollbarPart(_) | Pseudo::Highlight(_) => return None,
        })
    }

    /// Псевдоэлемент подсветки (`IsHighlightPseudoElement`, computed_style_constants.h:192).
    pub fn is_highlight(self) -> bool {
        matches!(
            self,
            Pseudo::Selection
                | Pseudo::TargetText
                | Pseudo::SpellingError
                | Pseudo::GrammarError
                | Pseudo::Highlight(_)
        )
    }

    /// `HasPseudoElementStyle` ставит только правило, где объявлен `content`, каким бы ни было
    /// значение (`ElementRuleCollector::DidMatchRule`, element_rule_collector.cc:1384).
    pub(crate) fn needs_content(self) -> bool {
        matches!(self, Pseudo::Before | Pseudo::After | Pseudo::Checkmark | Pseudo::PickerIcon)
    }

    /// Вид псевдоэлемента селектора (`CSSSelector::GetPseudoId`); `None` — вне поддержанных.
    pub(crate) fn of(pe: &PseudoElement) -> Option<Self> {
        if pe.name() == "highlight" {
            return pe.argument().map(Pseudo::highlight);
        }
        if pe.name() == "picker" {
            return (pe.argument() == Some("select")).then_some(Pseudo::PickerSelect);
        }
        if pe.argument().is_some() {
            return None;
        }
        Some(match pe.name() {
            "selection" => Pseudo::Selection,
            "target-text" => Pseudo::TargetText,
            "spelling-error" => Pseudo::SpellingError,
            "grammar-error" => Pseudo::GrammarError,
            "placeholder" => Pseudo::Placeholder,
            "backdrop" => Pseudo::Backdrop,
            "checkmark" => Pseudo::Checkmark,
            "picker-icon" => Pseudo::PickerIcon,
            "file-selector-button" => Pseudo::FileSelectorButton,
            "details-content" => Pseudo::DetailsContent,
            "before" => Pseudo::Before,
            "after" => Pseudo::After,
            "marker" => Pseudo::Marker,
            "first-letter" => Pseudo::FirstLetter,
            "first-line" => Pseudo::FirstLine,
            _ => return None,
        })
    }

    /// Действует ли свойство правила источника `origin` (`ValidPropertyFilter`; таблица UA у
    /// `::marker` не ограничена).
    pub(crate) fn allows(self, p: PropertyId, origin: Origin) -> bool {
        match self {
            Pseudo::Before
            | Pseudo::After
            | Pseudo::Placeholder
            | Pseudo::InputPlaceholder
            | Pseudo::Backdrop
            | Pseudo::Checkmark
            | Pseudo::PickerIcon
            | Pseudo::PickerSelect
            | Pseudo::FileSelectorButton
            | Pseudo::DetailsContent
            | Pseudo::Scrollbar(_)
            | Pseudo::ScrollbarPart(_) => true,
            // `kValidForHighlight` (rule_set.cc:104), для любого источника.
            Pseudo::Selection
            | Pseudo::TargetText
            | Pseudo::SpellingError
            | Pseudo::GrammarError
            | Pseudo::Highlight(_) => p.valid_for_highlight(),
            Pseudo::Marker => origin == Origin::UserAgent || p.valid_for_marker(),
            Pseudo::FirstLetter => p.valid_for_first_letter(),
            Pseudo::FirstLine => p.valid_for_first_line(),
        }
    }
}

/// Виды полосы прокрутки, на которые действует правило с селектором `sel`: `Some` — вид записи,
/// `None` — селектор не `::-webkit-scrollbar*` (вид даёт [`Pseudo::of`]); пусто — не подходит ни
/// одной полосе ни в одном состоянии.
pub(crate) fn scrollbar_kinds(sel: &Selector<SelectorImpl>) -> impl Iterator<Item = Option<Pseudo>> + use<> {
    let bar = sel.pseudo_element().filter(|pe| pe.argument().is_none()).and_then(|pe| ScrollbarPseudo::of(pe.name()));
    // Правый составной — псевдоэлемент и псевдоклассы после него.
    let mut states = sel.iter().filter(|c| !matches!(c, Component::PseudoElement(_))).peekable();
    let kinds = match bar {
        None => Vec::new(),
        Some(p) if states.peek().is_none() => vec![Some(Pseudo::Scrollbar(p))],
        Some(p) => {
            let states: Vec<_> = states.collect();
            let real = ScrollbarState::all(p).filter(|&bar| states.iter().all(|c| scrollbar_state(c, bar)));
            real.map(|bar| Some(Pseudo::ScrollbarPart(bar))).collect()
        }
    };
    bar.is_none().then_some(None).into_iter().chain(kinds)
}

/// Псевдокласс `c` у части полосы в состоянии `bar`; указателя над полосой нет, окно активно
/// (`SelectorChecker::CheckScrollbarPseudoClass`, selector_checker.cc:3667).
fn scrollbar_state(c: &Component<SelectorImpl>, bar: ScrollbarState) -> bool {
    let any = |list: &[Selector<SelectorImpl>]| {
        list.iter().any(|s| s.iter_raw_match_order().all(|c| scrollbar_state(c, bar)))
    };
    use ScrollbarPart as S;
    match c {
        // `:is()` и `:where()` в `CheckScrollbarPseudoClass` не разобраны — ложны.
        Component::Negation(l) => !any(l.slice()),
        _ if matches!(bar.part, S::Corner | S::Resizer) => false,
        Component::NonTSPseudoClass(PseudoClass::Enabled) => bar.enabled,
        Component::NonTSPseudoClass(PseudoClass::Disabled) => !bar.enabled,
        Component::NonTSPseudoClass(PseudoClass::Never(n)) => match n.as_str() {
            "horizontal" => bar.horizontal,
            "vertical" => !bar.horizontal,
            "corner-present" => bar.corner,
            "decrement" => matches!(bar.part, S::BackStart | S::BackEnd | S::BackTrack),
            "increment" => matches!(bar.part, S::ForwardStart | S::ForwardEnd | S::ForwardTrack),
            "start" => matches!(bar.part, S::BackStart | S::ForwardStart | S::BackTrack),
            "end" => matches!(bar.part, S::BackEnd | S::ForwardEnd | S::ForwardTrack),
            // У темы Windows и Linux кнопки есть (`NativeThemeHasButtons`, scrollbar_theme_aura.h:47):
            // `:no-button` ложен.
            "single-button" => matches!(bar.part, S::BackStart | S::ForwardEnd | S::BackTrack | S::ForwardTrack),
            _ => false,
        },
        _ => false,
    }
}

/// Вычисленный `content`: соседние строки склеиваются (замещающий текст — нет).
pub(crate) fn content(v: Value) -> Value {
    let Value::List(Sep::Slash, mut parts) = v else {
        return v;
    };
    if let Some(Value::List(_, items)) = parts.first_mut() {
        let mut out: Vec<Value> = Vec::with_capacity(items.len());
        for v in items.drain(..) {
            match (out.last_mut(), v) {
                (Some(Value::String(a)), Value::String(b)) => a.push_str(&b),
                (_, v) => out.push(v),
            }
        }
        *items = out;
    }
    Value::List(Sep::Slash, parts)
}

fn ident(style: &ComputedStyle, p: PropertyId) -> Option<ValueId> {
    match style.get(p) {
        Some(Value::Ident(id)) => Some(*id),
        _ => None,
    }
}

/// Слово `content` по `ValueForContentData`: у `::before`/`::after` `normal` — `none`, у
/// `::marker` они различны, у прочих `none` — `normal` с признаком `no_content`.
pub(crate) fn adjust_content(style: &mut ComputedStyle, pseudo: Option<Pseudo>) {
    match (pseudo, ident(style, PropertyId::Content)) {
        (Some(Pseudo::Before | Pseudo::After), Some(ValueId::Normal)) => style.put_no_content(),
        (Some(Pseudo::Before | Pseudo::After | Pseudo::Marker), _) => {}
        (_, content) => {
            style.no_content = content == Some(ValueId::None);
            if style.no_content {
                style.put(PropertyId::Content, Some(Value::Ident(ValueId::Normal)));
            }
        }
    }
}

/// Есть ли в `display` элемента `list-item`; второе — внешний `inline`.
fn list_item(style: &ComputedStyle) -> Option<bool> {
    match style.get(PropertyId::Display)? {
        Value::Ident(ValueId::ListItem) => Some(false),
        Value::List(_, l) if l.contains(&Value::Ident(ValueId::ListItem)) => {
            Some(l.contains(&Value::Ident(ValueId::Inline)))
        }
        _ => None,
    }
}

fn has_marker_image(host: &ComputedStyle) -> bool {
    !matches!(
        host.get(PropertyId::ListStyleImage),
        None | Some(Value::Ident(ValueId::None))
    )
}

/// Поправки `StyleAdjuster` по виду псевдоэлемента (до блокификации).
pub(crate) fn adjust(
    style: &mut ComputedStyle,
    host: &ComputedStyle,
    pseudo: Pseudo,
    fonts: &FontSettings,
) {
    if ident(style, PropertyId::Display) == Some(ValueId::None) {
        return;
    }
    let mut set = |p, id| style.put(p, Some(Value::Ident(id)));
    match pseudo {
        // `float` дальше делает `display` блочным.
        Pseudo::FirstLetter => set(PropertyId::Display, ValueId::Inline),
        Pseudo::Marker
            if list_item(host) == Some(true)
                || ident(host, PropertyId::ListStylePosition) == Some(ValueId::Inside) =>
        {
            let (start, end) = inside_margins(style, host, fonts);
            let mode = writing_mode(style);
            for (p, v) in [
                (PropertyId::MarginInlineStart, start),
                (PropertyId::MarginInlineEnd, end),
            ] {
                // `LayoutUnit`: доли 1/64.
                let v = (v * 64.0).trunc() / 64.0;
                style.put(
                    crate::logical::physical(p, mode),
                    Some(Value::Numeric(v, Unit::Length("px"))),
                );
            }
        }
        // `white-space: pre`; поля маркера снаружи зависят от его ширины — при раскладке.
        Pseudo::Marker => {
            set(PropertyId::Display, ValueId::InlineBlock);
            set(PropertyId::WhiteSpaceCollapse, ValueId::Preserve);
            set(PropertyId::TextWrapMode, ValueId::Nowrap);
        }
        _ => {}
    }
}

/// `ListMarker::InlineMarginsForInside`: поля начала и конца строки, px.
fn inside_margins(style: &ComputedStyle, host: &ComputedStyle, fonts: &FontSettings) -> (f64, f64) {
    if ident(style, PropertyId::Content) != Some(ValueId::Normal) {
        return (0.0, 0.0);
    }
    if has_marker_image(host) {
        return (0.0, 7.0);
    }
    let symbol = match host.get(PropertyId::ListStyleType) {
        Some(Value::CustomIdent(s)) => s.as_str(),
        // Начальное значение — словом.
        Some(Value::Ident(id)) => id.name(),
        _ => "",
    };
    match symbol {
        "disclosure-open" | "disclosure-closed" => {
            (0.0, 0.4 * f64::from(style.font_size.specified))
        }
        "disc" | "circle" | "square" => (-1.0, computed_font_size(style.font_size, fonts)),
        _ => (0.0, 0.0),
    }
}

/// `PseudoElementLayoutObjectIsNeeded`: порождает ли псевдоэлемент со стилем `style` бокс.
/// `matched` — есть правила для псевдоэлемента у этого хозяина.
pub(crate) fn generates_box(
    style: &ComputedStyle,
    host: &ComputedStyle,
    pseudo: Pseudo,
    matched: bool,
) -> bool {
    if ident(style, PropertyId::Display) == Some(ValueId::None) {
        return false;
    }
    let content = ident(style, PropertyId::Content);
    match pseudo {
        Pseudo::Before | Pseudo::After => content != Some(ValueId::None),
        Pseudo::Marker => {
            list_item(host).is_some()
                && match content {
                    Some(ValueId::None) => false,
                    Some(ValueId::Normal) => {
                        has_marker_image(host)
                            || ident(host, PropertyId::ListStyleType) != Some(ValueId::None)
                    }
                    _ => true,
                }
        }
        Pseudo::FirstLetter | Pseudo::FirstLine => matched,
        // Боксов у остальных видов раскладка не строит (только стиль для `getComputedStyle`).
        _ => false,
    }
}
