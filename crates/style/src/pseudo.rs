//! Псевдоэлементы, порождаемые элементом: вид, вычисленный `content`, поправки стиля, нужен ли бокс.
//!
//! Перенесено из Chromium 157 (BSD-3-Clause, Copyright The Chromium Authors;
//! `third_party/blink/renderer/core/`): `style/display_style.h` (`ContentBehavesAsNormal`,
//! `ContentPreventsBoxGeneration`), `dom/pseudo_element.cc` (`PseudoElementLayoutObjectIsNeeded`),
//! `css/resolver/style_adjuster.cc` (`AdjustStyleForFirstLetter`, `AdjustStyleForMarker`),
//! `layout/list/list_marker.cc` (`InlineMarginsForInside`), `css/rule_set.cc`
//! (`DetermineValidPropertyFilter`), `css/properties/longhands/longhands_custom.cc`
//! (`Content::ApplyValue`).

use css::{PropertyId, PseudoElement, Sep, Unit, Value, ValueId};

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
    /// `::highlight(<custom-ident>)`: имя точное, с учётом регистра.
    Highlight(HighlightName),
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
    /// `::placeholder`.
    pub(crate) fn takes_rules_of(self, entry: Pseudo) -> bool {
        self == entry || (self == Pseudo::InputPlaceholder && entry == Pseudo::Placeholder)
    }

    /// Номер в таблице видов; `None` — у `::highlight(name)` (правила по именам).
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
            Pseudo::Highlight(_) => return None,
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
            | Pseudo::DetailsContent => true,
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
