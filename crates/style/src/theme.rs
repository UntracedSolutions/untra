//! Поправка стиля темой (`LayoutTheme::AdjustStyle`, core/layout/layout_theme.cc:291; вызов —
//! `StyleAdjuster::RunUncacheableStyleAdjustment`, style_adjuster.cc:1471, после остальных
//! поправок): действующий вид элемента по его типу и авторским фону, рамке и тени, `display`
//! виджета, сброс полей и рамки у флажка и переключателя, `line-height` кнопки и списка.

use css::{PropertyId, Unit, Value, ValueId};

use crate::cascade::{HTML, StyleTree};
use crate::computed::{ComputedStyle, initial_value};

/// `AppearanceValue` (platform/theme_types.h): разбираемые ключевые слова `appearance` и
/// внутренние значения, которые даёт только тип элемента (`push-button`, `square-button`,
/// `slider-horizontal`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Look {
    None,
    Auto,
    Checkbox,
    Radio,
    Button,
    PushButton,
    SquareButton,
    Listbox,
    Menulist,
    MenulistButton,
    Meter,
    ProgressBar,
    SliderHorizontal,
    SliderVertical,
    Searchfield,
    Textfield,
    Textarea,
    Base,
    BaseSelect,
    /// `-internal-media-control` (только в таблице UA): без ограничений по типу элемента.
    MediaControl,
}

/// Тип элемента для темы.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Widget {
    /// `AutoAppearanceFor` (layout_theme.cc:85): вид по умолчанию, совпадает с таблицей UA.
    auto: Look,
    /// `Element::SupportsBaseAppearance(kBase)`.
    base: bool,
    /// `Element::SupportsBaseAppearance(kBaseSelect)`.
    base_select: bool,
}

impl Widget {
    /// Не элемент управления.
    pub(crate) const NONE: Widget = Widget {
        auto: Look::None,
        base: false,
        base_select: false,
    };
}

/// `ParseHTMLNonNegativeInteger`: пробелы HTML в начале, знак, цифры; `-0` допустим.
fn non_negative_integer(s: &str) -> Option<u32> {
    let s = s.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let (negative, s) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let end = s
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(s.len());
    let n: u32 = s[..end].parse().ok()?;
    (!negative || n == 0).then_some(n)
}

/// Тип HTML-элемента для темы: `AutoAppearanceFor` и `SupportsBaseAppearanceInternal`
/// (`HTMLButtonElement`, `HTMLMeterElement`, `HTMLProgressElement`, `HTMLTextAreaElement`,
/// `HTMLDataListElement`, `HTMLSelectElement`, `InputType` по `type`). Элементы теневых деревьев
/// UA (бегунок, кнопки поля) в дереве стилей не участвуют.
pub(crate) fn widget<T: StyleTree>(tree: &T, idx: u32, enabled: &dyn Fn(&str) -> bool) -> Widget {
    let plain = |auto, base| Widget {
        auto,
        base,
        base_select: false,
    };
    if !selectors::Element::has_namespace(&tree.element(idx), &css::Atom::from(HTML)) {
        return plain(Look::None, false);
    }
    let base = enabled("AppearanceBase");
    match tree.local_name(idx) {
        "button" => plain(Look::Button, base),
        "meter" => plain(Look::Meter, base),
        "progress" => plain(Look::ProgressBar, base),
        "textarea" => plain(Look::Textarea, base),
        "datalist" => plain(Look::None, enabled("CustomizableCombobox")),
        // `HTMLSelectElement::ChangeRendering`/`ParseAttribute`: `size` — неотрицательное целое
        // (ошибка — 0); `multiple` — список, кроме `size=1`.
        "select" => {
            let multiple = tree.attribute(idx, "multiple").is_some();
            let size = tree.attribute(idx, "size");
            let n = size.and_then(non_negative_integer).unwrap_or(0);
            let menu = if multiple {
                size.is_some() && n == 1
            } else {
                n <= 1
            };
            let select = enabled("CustomizableSelectMultiplePopup") || !(menu && multiple);
            Widget {
                auto: if menu { Look::Menulist } else { Look::Listbox },
                base: base && select,
                base_select: select,
            }
        }
        // `InputType::NormalizeTypeName` (пусто и неизвестное — `text`) и `AutoAppearance` типов.
        "input" => {
            let ty = tree
                .attribute(idx, "type")
                .unwrap_or("")
                .to_ascii_lowercase();
            let auto = match ty.as_str() {
                "button" | "submit" | "reset" => Look::PushButton,
                "image" | "file" | "hidden" => Look::None,
                "color" => Look::SquareButton,
                "checkbox" => Look::Checkbox,
                "radio" => Look::Radio,
                "range" => Look::SliderHorizontal,
                "date" | "datetime-local" | "month" | "time" | "week" => {
                    if enabled("InputMultipleFieldsUI") {
                        Look::Textfield
                    } else {
                        Look::Menulist
                    }
                }
                "search" => Look::Searchfield,
                _ => Look::Textfield,
            };
            plain(auto, base && !matches!(ty.as_str(), "hidden" | "range"))
        }
        _ => plain(Look::None, false),
    }
}

/// Вычисленное `appearance` (`-webkit-appearance` — его алиас).
fn specified(style: &ComputedStyle) -> Option<Look> {
    let Some(Value::Ident(id)) = style.get(PropertyId::Appearance) else {
        return None;
    };
    Some(match id {
        ValueId::None => Look::None,
        ValueId::Auto => Look::Auto,
        ValueId::Checkbox => Look::Checkbox,
        ValueId::Radio => Look::Radio,
        ValueId::Button => Look::Button,
        ValueId::Listbox => Look::Listbox,
        ValueId::Menulist => Look::Menulist,
        ValueId::MenulistButton => Look::MenulistButton,
        ValueId::Meter => Look::Meter,
        ValueId::ProgressBar => Look::ProgressBar,
        ValueId::Searchfield => Look::Searchfield,
        ValueId::Textfield => Look::Textfield,
        ValueId::Textarea => Look::Textarea,
        ValueId::SliderVertical => Look::SliderVertical,
        ValueId::Base => Look::Base,
        ValueId::BaseSelect => Look::BaseSelect,
        _ => Look::MediaControl,
    })
}

/// `AdjustAppearanceWithElementType` (layout_theme.cc:215).
fn with_element_type(a: Look, w: Widget) -> Look {
    if a == w.auto {
        return a;
    }
    let keep_if = |ok: bool| if ok { a } else { w.auto };
    match a {
        Look::None | Look::MediaControl => a,
        Look::BaseSelect => keep_if(w.base_select),
        Look::Base => keep_if(w.base),
        Look::Button => keep_if(matches!(w.auto, Look::PushButton | Look::SquareButton)),
        Look::MenulistButton => keep_if(w.auto == Look::Menulist),
        Look::SliderVertical => keep_if(w.auto == Look::SliderHorizontal),
        // `textfield` у `input type=search` — единственного с видом `searchfield`.
        Look::Textfield => keep_if(w.auto == Look::Searchfield),
        // Синонимы `auto` (css-ui-4 `<compat-auto>`).
        _ => w.auto,
    }
}

/// `AdjustAppearanceWithAuthorStyle`/`IsControlStyled` (layout_theme.cc:204, :488): авторские
/// фон или рамка (флаги `HasAuthorBackground`/`HasAuthorBorder` каскада), у полей и списка ещё
/// тень, снимают вид; `menulist` становится `menulist-button`.
fn with_author_style(a: Look, style: &ComputedStyle) -> Look {
    let decorated = style.flag("HasAuthorBackground") || style.flag("HasAuthorBorder");
    let styled = match a {
        Look::PushButton | Look::SquareButton | Look::Button | Look::ProgressBar | Look::Meter => {
            decorated
        }
        Look::Menulist | Look::Searchfield | Look::Textarea | Look::Textfield => {
            decorated
                || !matches!(
                    style.get(PropertyId::BoxShadow),
                    None | Some(Value::Ident(ValueId::None))
                )
        }
        _ => false,
    };
    match a {
        _ if !styled => a,
        Look::Menulist => Look::MenulistButton,
        _ => Look::None,
    }
}

fn reset(style: &mut ComputedStyle, props: &[PropertyId]) {
    for &p in props {
        style.put(p, initial_value(p));
    }
}

/// `ResetPadding` и `ResetBorder` (layout_theme.cc:132–157): поля, рамка с `border-image` и
/// скругления — начальные значения.
fn reset_padding_and_border(style: &mut ComputedStyle) {
    use PropertyId as P;
    reset(
        style,
        &[
            P::PaddingTop,
            P::PaddingRight,
            P::PaddingBottom,
            P::PaddingLeft,
            P::BorderImageSource,
            P::BorderImageSlice,
            P::BorderImageWidth,
            P::BorderImageOutset,
            P::BorderImageRepeat,
            P::BorderTopStyle,
            P::BorderTopWidth,
            P::BorderTopColor,
            P::BorderRightStyle,
            P::BorderRightWidth,
            P::BorderRightColor,
            P::BorderBottomStyle,
            P::BorderBottomWidth,
            P::BorderBottomColor,
            P::BorderLeftStyle,
            P::BorderLeftWidth,
            P::BorderLeftColor,
            P::BorderTopLeftRadius,
            P::BorderTopRightRadius,
            P::BorderBottomLeftRadius,
            P::BorderBottomRightRadius,
        ],
    );
}

const RADII: [PropertyId; 4] = [
    PropertyId::BorderTopLeftRadius,
    PropertyId::BorderTopRightRadius,
    PropertyId::BorderBottomLeftRadius,
    PropertyId::BorderBottomRightRadius,
];

/// Базовая линия флажка и переключателя в строке — край рамки, `overflow` не влияет
/// (`AdjustCheckboxStyle`/`AdjustRadioStyle`, layout_theme.cc:533–534, 560–561).
fn inline_block_baseline(style: &mut ComputedStyle) {
    style.set_flag("ShouldIgnoreOverflowPropertyForInlineBlockBaseline");
    style.set_extra("InlineBlockBaselineEdge", ValueId::BorderBox);
}

/// `LayoutTheme::AdjustStyle` для элемента с `appearance` не `none`.
pub(crate) fn adjust(style: &mut ComputedStyle, w: Widget, enabled: &dyn Fn(&str) -> bool) {
    let Some(a) = specified(style).filter(|a| *a != Look::None) else {
        return;
    };
    let a = with_author_style(with_element_type(a, w), style);
    // `IsLaidOutAsWidget`: при `AppearanceDisplayAdjustmentForWidgetsOnly` — только виджет
    // (действующий вид или вид по типу не `none`).
    if !enabled("AppearanceDisplayAdjustmentForWidgetsOnly")
        || a != Look::None
        || w.auto != Look::None
    {
        use ValueId as V;
        let display = match style.get(PropertyId::Display) {
            Some(Value::Ident(
                V::Inline
                | V::InlineTable
                | V::TableRowGroup
                | V::TableHeaderGroup
                | V::TableFooterGroup
                | V::TableRow
                | V::TableColumnGroup
                | V::TableColumn
                | V::TableCell
                | V::TableCaption,
            )) => Some(V::InlineBlock),
            Some(Value::Ident(V::ListItem | V::Table)) => Some(V::Block),
            _ => None,
        };
        if let Some(d) = display {
            style.put(PropertyId::Display, Some(Value::Ident(d)));
        }
    }
    match a {
        Look::Checkbox => {
            reset_padding_and_border(style);
            inline_block_baseline(style);
        }
        Look::Radio => {
            reset_padding_and_border(style);
            inline_block_baseline(style);
            // Круг темы: тень и контур повторяют скругление рамки.
            if enabled("RadioButtonCircularBorderRadius") {
                for p in RADII {
                    style.put(p, Some(Value::Numeric(50.0, Unit::Percent)));
                }
            }
        }
        // `AdjustPushButtonStyle`, `AdjustMenuListStyle`: начальная высота строки.
        Look::PushButton | Look::Menulist | Look::MenulistButton => {
            reset(style, &[PropertyId::LineHeight]);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computed::computed_text;

    /// Вид ставится в стиль напрямую, без разбора `appearance` в `css`.
    fn styled(appearance: ValueId, flags: &[&str]) -> ComputedStyle {
        let mut s = (*ComputedStyle::initial()).clone();
        s.put(PropertyId::Appearance, Some(Value::Ident(appearance)));
        s.put(PropertyId::Display, Some(Value::Ident(ValueId::Inline)));
        s.put(
            PropertyId::LineHeight,
            Some(Value::Numeric(30.0, Unit::Length("px"))),
        );
        for p in [PropertyId::PaddingTop, PropertyId::BorderTopWidth] {
            s.put(p, Some(Value::Numeric(16.0, Unit::Length("px"))));
        }
        s.put(
            PropertyId::BorderTopStyle,
            Some(Value::Ident(ValueId::Solid)),
        );
        for f in flags {
            s.set_flag(f);
        }
        s
    }

    fn widget(auto: Look) -> Widget {
        Widget {
            auto,
            base: false,
            base_select: true,
        }
    }

    fn all(f: &str) -> bool {
        f == "AppearanceDisplayAdjustmentForWidgetsOnly" || f == "RadioButtonCircularBorderRadius"
    }

    fn text(s: &ComputedStyle, p: PropertyId) -> String {
        computed_text(s, p, None).unwrap_or_default()
    }

    #[test]
    fn checkbox_and_radio_drop_padding_and_border() {
        let mut s = styled(ValueId::Auto, &["HasAuthorBorder"]);
        adjust(&mut s, widget(Look::Checkbox), &all);
        assert_eq!(text(&s, PropertyId::PaddingTop), "0px");
        assert_eq!(text(&s, PropertyId::BorderTopStyle), "none");
        assert_eq!(text(&s, PropertyId::BorderTopWidth), "0px");
        assert_eq!(text(&s, PropertyId::Display), "inline-block");
        assert_eq!(text(&s, PropertyId::LineHeight), "30px");
        let mut s = styled(ValueId::Auto, &[]);
        adjust(&mut s, widget(Look::Radio), &all);
        assert_eq!(text(&s, PropertyId::BorderTopLeftRadius), "50%");
        // `appearance: none` — без поправок.
        let mut s = styled(ValueId::None, &[]);
        adjust(&mut s, widget(Look::Checkbox), &all);
        assert_eq!(text(&s, PropertyId::PaddingTop), "16px");
        assert_eq!(text(&s, PropertyId::Display), "inline");
    }

    #[test]
    fn author_background_and_element_type() {
        // Кнопка `input`: `line-height` начальная, авторский фон снимает вид.
        let mut s = styled(ValueId::Auto, &[]);
        adjust(&mut s, widget(Look::PushButton), &all);
        assert_eq!(text(&s, PropertyId::LineHeight), "normal");
        let mut s = styled(ValueId::Auto, &["HasAuthorBackground"]);
        adjust(&mut s, widget(Look::PushButton), &all);
        assert_eq!(text(&s, PropertyId::LineHeight), "30px");
        // Список с авторской рамкой — `menulist-button`, `line-height` тоже начальная.
        let mut s = styled(ValueId::Auto, &["HasAuthorBorder"]);
        adjust(&mut s, widget(Look::Menulist), &all);
        assert_eq!(text(&s, PropertyId::LineHeight), "normal");
        // `checkbox` у текстового поля — синоним `auto`; `textfield` у поиска остаётся.
        assert_eq!(
            with_element_type(Look::Checkbox, widget(Look::Textfield)),
            Look::Textfield
        );
        assert_eq!(
            with_element_type(Look::Textfield, widget(Look::Searchfield)),
            Look::Textfield
        );
        assert_eq!(
            with_element_type(Look::Button, widget(Look::SquareButton)),
            Look::Button
        );
        assert_eq!(
            with_element_type(Look::Button, widget(Look::None)),
            Look::None
        );
        // Не виджет: `display` не меняется (`IsLaidOutAsWidget`), без признака — меняется.
        let mut s = styled(ValueId::Auto, &[]);
        adjust(&mut s, widget(Look::None), &all);
        assert_eq!(text(&s, PropertyId::Display), "inline");
        adjust(&mut s, widget(Look::None), &|_| false);
        assert_eq!(text(&s, PropertyId::Display), "inline-block");
    }

    #[test]
    fn html_non_negative_integer() {
        assert_eq!(non_negative_integer(" \t+4x"), Some(4));
        assert_eq!(non_negative_integer("-0"), Some(0));
        assert_eq!(non_negative_integer("-1"), None);
        assert_eq!(non_negative_integer(""), None);
        assert_eq!(non_negative_integer("99999999999"), None);
    }
}
