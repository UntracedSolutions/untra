//! Презентационные подсказки HTML-элементов (Blink `Element::CreatePresentationAttributeStyle`,
//! `*::CollectStyleForPresentationAttribute`, `AdditionalPresentationAttributeStyle` таблиц):
//! блок объявлений из атрибутов `hidden`, `dir`, `lang`, `align`, `bgcolor`, `width`/`height`,
//! `border` и др. Каскад ставит его уровнем «author presentational hints» (`style::StyleTree::
//! presentational_hints`): после таблицы агента, до авторских правил.
//!
//! Атрибуты обходятся в порядке элемента; из повторов свойства побеждает последнее, затем —
//! общий стиль таблицы для ячеек и групп (Blink добавляет его после атрибутов). Строковые
//! значения разбираются как `ParseForPresentationStyle` в `kHTMLStandardMode`: одно значение
//! свойства без подстановок `var()`/`env()`.
//!
//! Не перенесено: направление `dir=auto` по тексту (`HasDirectionAuto` — объявление
//! `direction` по вычисленной направленности), счётчики списков `li[value]`/`ol[start]`
//! (признак `CSSListCounterAccounting` экспериментальный), `fencedframe`, подсказки MathML и SVG, кроме
//! `width`/`height` внешнего `svg`.

use crate::node::Attr;
use html5ever::ns;
use untra_css::{Context, DeclarationBlock, PropertyId, Value, parse_value};

/// Состояние таблицы для общих стилей ячеек и групп (Blink `HTMLTableElement::ParseAttribute`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Table {
    /// `border_attr_` (`ParseBorderWidthAttribute`).
    border: u32,
    /// `border_color_attr_`: `bordercolor` не пуст.
    border_color: bool,
    /// `frame_attr_`: `frame` — допустимое значение.
    frame: bool,
    rules: Rules,
    /// `padding_` (`cellpadding`; по умолчанию 1).
    padding: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rules {
    Unset,
    None,
    Groups,
    Rows,
    Cols,
    All,
}

/// Значение атрибута без пространства имён.
fn get<'a>(attrs: &'a [Attr], local: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name.ns == ns!() && &*a.name.local == local)
        .map(|a| a.value.as_str())
}

impl Table {
    /// Состояние по атрибутам элемента `table`.
    pub(crate) fn of(attrs: &[Attr]) -> Table {
        let rules = get(attrs, "rules").map_or(Rules::Unset, rules_of);
        let padding = match get(attrs, "cellpadding") {
            Some(v) if !v.is_empty() => int_loose(v).unwrap_or(0).clamp(0, i32::from(u16::MAX)) as u16,
            _ => 1,
        };
        Table {
            border: get(attrs, "border").map_or(0, |v| border_width(v, true)),
            border_color: get(attrs, "bordercolor").is_some_and(|v| !v.is_empty()),
            frame: get(attrs, "frame").is_some_and(|v| frame_borders(v).is_some()),
            rules,
            padding,
        }
    }

    /// `HTMLTableElement::GetCellBorders`.
    fn cell_borders(self) -> CellBorders {
        match self.rules {
            Rules::None | Rules::Groups => CellBorders::None,
            Rules::All => CellBorders::Solid,
            Rules::Cols => CellBorders::SolidColsOnly,
            Rules::Rows => CellBorders::SolidRowsOnly,
            Rules::Unset if self.border == 0 => CellBorders::None,
            Rules::Unset if self.border_color => CellBorders::Solid,
            Rules::Unset => CellBorders::Inset,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellBorders {
    None,
    SolidColsOnly,
    SolidRowsOnly,
    Solid,
    Inset,
}

/// Элемент, для которого собираются подсказки.
pub(crate) struct Subject<'a> {
    /// Локальное имя HTML-элемента (пространство имён HTML проверяет вызывающий).
    pub local: &'a str,
    pub attrs: &'a [Attr],
    /// Тип поля `input` (`FormControlType`), у прочих — пусто.
    pub input_type: &'a str,
    /// Ближайшая таблица-предок (`FindParentTable`) — для ячеек, секций и `colgroup`.
    pub table: Option<Table>,
    /// Атрибут `background` после `Document::CompleteURL` (без пробелов HTML по краям);
    /// `None` — адрес недопустим (KURL хранит исходную строку).
    pub background_url: Option<&'a str>,
    /// Внешний `svg` пространства имён SVG (`SVGElement::IsOutermostSVGSVGElement`): подсказки —
    /// только `width`/`height` (`SVGSVGElement::CollectStyleForPresentationAttribute`).
    pub svg_root: bool,
}

/// Классы элементов Blink с собственными подсказками.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Body,
    Br,
    Canvas,
    Caption,
    /// `td`, `th`.
    Cell,
    /// `col`, `colgroup`.
    Col,
    Div,
    Embed,
    Font,
    FrameSet,
    Hr,
    IFrame,
    Img,
    Input,
    Li,
    Marquee,
    Object,
    OList,
    Paragraph,
    /// `pre`, `listing`, `xmp`.
    Pre,
    Table,
    /// `tbody`, `thead`, `tfoot`.
    Section,
    /// `tr`.
    Row,
    TextArea,
    UList,
    Video,
    Other,
}

fn kind(local: &str) -> Kind {
    match local {
        "body" => Kind::Body,
        "br" => Kind::Br,
        "canvas" => Kind::Canvas,
        "caption" => Kind::Caption,
        "td" | "th" => Kind::Cell,
        "col" | "colgroup" => Kind::Col,
        "div" => Kind::Div,
        "embed" => Kind::Embed,
        "font" => Kind::Font,
        "frameset" => Kind::FrameSet,
        "hr" => Kind::Hr,
        "iframe" => Kind::IFrame,
        "img" => Kind::Img,
        "input" => Kind::Input,
        "li" => Kind::Li,
        "marquee" => Kind::Marquee,
        "object" => Kind::Object,
        "ol" => Kind::OList,
        "p" => Kind::Paragraph,
        "pre" | "listing" | "xmp" => Kind::Pre,
        "table" => Kind::Table,
        "tbody" | "thead" | "tfoot" => Kind::Section,
        "tr" => Kind::Row,
        "textarea" => Kind::TextArea,
        "ul" => Kind::UList,
        "video" => Kind::Video,
        _ => Kind::Other,
    }
}

/// Блок подсказок элемента; `None` — подсказок нет.
pub(crate) fn collect(s: &Subject<'_>, ctx: &Context<'_>) -> Option<DeclarationBlock> {
    let k = kind(s.local);
    let mut out = Out { block: DeclarationBlock::new(), ctx, background_url: s.background_url, empty: true };
    if s.svg_root {
        for a in s.attrs.iter().filter(|a| a.name.ns == ns!()) {
            if let n @ ("width" | "height") = &*a.name.local {
                out.svg_length(n, &a.value);
            }
        }
        return (!out.empty).then_some(out.block);
    }
    // Стиль атрибутов строится, только когда у элемента есть презентационный атрибут
    // (`SetPresentationAttributeStyleIsDirty`); тогда `CollectStyleForPresentationAttribute`
    // видит все атрибуты — `align` у `textarea` не презентационный, но отображается.
    if s.attrs.iter().any(|a| is_presentation(k, s, a)) {
        for a in s.attrs {
            attribute(k, s, a, &mut out);
        }
    }
    if let Some(t) = s.table {
        additional(k, s.local, t, &mut out);
    }
    if k == Kind::Table {
        table_border_style(Table::of(s.attrs), &mut out);
    }
    (!out.empty).then_some(out.block)
}

/// Презентационный ли атрибут `name` у HTML-элемента `local`: его смена пересчитывает стиль
/// (Blink `Element::AttributeChanged` → `SetNeedsStyleRecalc`). `input_type` — как у [`Subject`].
pub(crate) fn presentational(local: &str, name: &html5ever::QualName, input_type: &str) -> bool {
    let subject = Subject { local, attrs: &[], input_type, table: None, background_url: None, svg_root: false };
    is_presentation(kind(local), &subject, &Attr { name: name.clone(), value: String::new() })
}

/// `*::IsPresentationAttribute`.
fn is_presentation(k: Kind, s: &Subject<'_>, a: &Attr) -> bool {
    if a.name.ns == ns!(xml) {
        return &*a.name.local == "lang";
    }
    if a.name.ns != ns!() {
        return false;
    }
    let n = &*a.name.local;
    let own = match k {
        Kind::Body => matches!(
            n,
            "background" | "marginwidth" | "leftmargin" | "marginheight" | "topmargin" | "bgcolor" | "text"
        ),
        Kind::Br => n == "clear",
        Kind::Canvas | Kind::Video => matches!(n, "width" | "height"),
        Kind::Cell => matches!(n, "nowrap" | "width" | "height") || table_part(n),
        Kind::Col => n == "width" || table_part(n),
        Kind::Section | Kind::Row => table_part(n),
        Kind::Embed => n == "hidden" || plugin(n),
        Kind::Object => n == "border" || plugin(n),
        Kind::Font => matches!(n, "size" | "color" | "face"),
        Kind::FrameSet => n == "bordercolor",
        Kind::Hr => matches!(n, "align" | "width" | "color" | "noshade" | "size"),
        Kind::IFrame => matches!(n, "width" | "height" | "align" | "frameborder"),
        Kind::Img => matches!(n, "width" | "height" | "border" | "vspace" | "hspace" | "align" | "valign"),
        Kind::Input => {
            matches!(n, "vspace" | "hspace" | "align" | "width" | "height")
                || (n == "border" && s.input_type == "image")
        }
        Kind::Li | Kind::UList => n == "type",
        Kind::OList => matches!(n, "type" | "reversed" | "start"),
        Kind::Marquee => matches!(n, "bgcolor" | "height" | "hspace" | "vspace" | "width"),
        Kind::Pre => n == "wrap",
        Kind::Table => matches!(
            n,
            "width"
                | "height"
                | "bgcolor"
                | "background"
                | "valign"
                | "vspace"
                | "hspace"
                | "align"
                | "cellspacing"
                | "border"
                | "bordercolor"
                | "frame"
                | "rules"
        ),
        Kind::TextArea => {
            if n == "align" {
                return false;
            }
            n == "wrap"
        }
        Kind::Caption | Kind::Div | Kind::Paragraph | Kind::Other => false,
    };
    own || matches!(n, "align" | "contenteditable" | "hidden" | "lang" | "draggable" | "dir" | "inert")
}

/// `HTMLTablePartElement::IsPresentationAttribute`.
fn table_part(n: &str) -> bool {
    matches!(n, "bgcolor" | "background" | "valign" | "align" | "height")
}

/// `HTMLPlugInElement::IsPresentationAttribute`.
fn plugin(n: &str) -> bool {
    matches!(n, "width" | "height" | "vspace" | "hspace" | "align")
}

/// `CollectStyleForPresentationAttribute` класса элемента для одного атрибута.
fn attribute(k: Kind, s: &Subject<'_>, a: &Attr, out: &mut Out<'_>) {
    let v = a.value.as_str();
    if a.name.ns == ns!(xml) {
        if &*a.name.local == "lang" {
            out.locale(v);
        }
        return;
    }
    if a.name.ns != ns!() {
        return;
    }
    let n = &*a.name.local;
    let handled = match k {
        Kind::Body => body(n, v, out),
        Kind::Br => br(n, v, out),
        Kind::Canvas => canvas(n, s, out),
        Kind::Caption => n == "align" && {
            if !v.is_empty() {
                out.string("caption-side", v);
            }
            true
        },
        Kind::Cell => cell(n, v, out) || table_part_attr(n, v, out),
        Kind::Col => (n == "width" && {
            out.length("width", v, true, true);
            true
        }) || table_part_attr(n, v, out),
        Kind::Section | Kind::Row => table_part_attr(n, v, out),
        Kind::Div | Kind::Paragraph => n == "align" && {
            webkit_align(v, out);
            true
        },
        Kind::Embed => {
            if n == "hidden" {
                out.px("width", 0.0);
                out.px("height", 0.0);
                true
            } else {
                plugin_attr(n, v, out)
            }
        }
        Kind::Object => {
            if n == "border" {
                out.border(v);
                true
            } else {
                plugin_attr(n, v, out)
            }
        }
        Kind::Font => font(n, v, out),
        Kind::FrameSet => n == "bordercolor" && {
            out.border_colors(v);
            true
        },
        Kind::Hr => hr(n, v, s, out),
        Kind::IFrame => iframe(n, v, out),
        Kind::Img => img(n, v, s, out),
        Kind::Input => input(n, v, s, out),
        Kind::Li => n == "type" && {
            li_type(v, out);
            true
        },
        Kind::OList => n == "type" && {
            if let Some(t) = match v {
                "a" => Some("lower-alpha"),
                "A" => Some("upper-alpha"),
                "i" => Some("lower-roman"),
                "I" => Some("upper-roman"),
                "1" => Some("decimal"),
                _ => None,
            } {
                out.kw("list-style-type", t);
            }
            true
        },
        Kind::UList => n == "type" && {
            for t in ["disc", "circle", "square", "none"] {
                if v.eq_ignore_ascii_case(t) {
                    out.kw("list-style-type", t);
                }
            }
            true
        },
        Kind::Marquee => marquee(n, v, out),
        Kind::Pre => n == "wrap" && {
            out.kw("white-space-collapse", "preserve");
            out.kw("text-wrap-mode", "wrap");
            true
        },
        Kind::Table => table(n, v, out),
        Kind::TextArea => n == "wrap" && {
            out.kw("white-space-collapse", "preserve");
            if v.eq_ignore_ascii_case("off") {
                out.kw("text-wrap-mode", "nowrap");
                out.kw("overflow-wrap", "normal");
            } else {
                out.kw("text-wrap-mode", "wrap");
                out.kw("overflow-wrap", "break-word");
            }
            true
        },
        Kind::Video => video(n, v, s, out),
        Kind::Other => false,
    };
    if !handled {
        html_element(n, v, s, out);
    }
}

/// `HTMLElement::CollectStyleForPresentationAttribute`.
fn html_element(n: &str, v: &str, s: &Subject<'_>, out: &mut Out<'_>) {
    match n {
        "align" => {
            if v.eq_ignore_ascii_case("middle") {
                out.kw("text-align", "center");
            } else {
                out.string("text-align", v);
            }
        }
        "contenteditable" => {
            let modify = if v.is_empty() || v.eq_ignore_ascii_case("true") {
                "read-write"
            } else if v.eq_ignore_ascii_case("plaintext-only") {
                "read-write-plaintext-only"
            } else if v.eq_ignore_ascii_case("false") {
                out.kw("-webkit-user-modify", "read-only");
                return;
            } else {
                return;
            };
            out.kw("-webkit-user-modify", modify);
            out.kw("overflow-wrap", "break-word");
            out.kw("-webkit-line-break", "after-white-space");
        }
        "hidden" => {
            if v.eq_ignore_ascii_case("until-found") {
                out.kw("content-visibility", "hidden");
            } else {
                out.kw("display", "none");
            }
        }
        "draggable" => {
            if v.eq_ignore_ascii_case("true") {
                out.kw("-webkit-user-drag", "element");
                out.kw("user-select", "none");
            } else if v.eq_ignore_ascii_case("false") {
                out.kw("-webkit-user-drag", "none");
            }
        }
        "dir" => {
            if v.eq_ignore_ascii_case("auto") {
                // `bdo`, `textarea`, `pre` — правила таблицы агента.
                if !matches!(s.local, "bdo" | "textarea" | "pre") {
                    let plaintext =
                        s.local == "input" && matches!(s.input_type, "search" | "tel" | "url" | "email");
                    out.kw("unicode-bidi", if plaintext { "plaintext" } else { "isolate" });
                }
            } else if v.eq_ignore_ascii_case("ltr") || v.eq_ignore_ascii_case("rtl") {
                out.string("direction", v);
            } else if s.local == "body" {
                out.kw("direction", "ltr");
            }
        }
        // `xml:lang` важнее `lang`.
        "lang" if !s.attrs.iter().any(|a| a.name.ns == ns!(xml) && &*a.name.local == "lang") => out.locale(v),
        _ => {}
    }
}

fn body(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "background" => out.background(v),
        // `HTMLBodyMarginPixelLength` (stable): `AddHTMLPixelLengthToStyle`.
        "marginwidth" | "leftmargin" => {
            out.pixel_length("margin-right", v);
            out.pixel_length("margin-left", v);
        }
        "marginheight" | "topmargin" => {
            out.pixel_length("margin-bottom", v);
            out.pixel_length("margin-top", v);
        }
        "bgcolor" => out.color("background-color", v),
        "text" => out.color("color", v),
        _ => return false,
    }
    true
}

fn br(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    if n != "clear" {
        return false;
    }
    if v.eq_ignore_ascii_case("all") {
        out.kw("clear", "both");
    } else if !v.is_empty() {
        out.string("clear", v);
    }
    true
}

fn canvas(n: &str, s: &Subject<'_>, out: &mut Out<'_>) -> bool {
    if !matches!(n, "width" | "height") {
        return false;
    }
    let int = |name| get(s.attrs, name).and_then(crate::forms::non_negative_int);
    if let (Some(w), Some(h)) = (int("width"), int("height")) {
        out.aspect_ratio(f64::from(w), f64::from(h));
    }
    true
}

fn cell(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "nowrap" => {
            out.kw("white-space-collapse", "collapse");
            out.kw("text-wrap-mode", "nowrap");
        }
        "width" | "height" => {
            if !v.is_empty() {
                out.length(n, v, true, false);
            }
        }
        _ => return false,
    }
    true
}

/// `HTMLTablePartElement::CollectStyleForPresentationAttribute`.
fn table_part_attr(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "bgcolor" => out.color("background-color", v),
        "background" => out.background(v),
        "valign" => {
            match ["top", "middle", "bottom", "baseline"].iter().find(|t| v.eq_ignore_ascii_case(t)) {
                Some(t) => out.kw("vertical-align", t),
                None => out.string("vertical-align", v),
            }
        }
        "align" => {
            if v.eq_ignore_ascii_case("absmiddle") {
                out.kw("text-align", "center");
            } else {
                webkit_align(v, out);
            }
        }
        "height" => {
            if !v.is_empty() {
                out.length("height", v, true, true);
            }
        }
        _ => return false,
    }
    true
}

/// `align` у `div`, `p` и частей таблицы: `-webkit-center`/`-webkit-left`/`-webkit-right`.
fn webkit_align(v: &str, out: &mut Out<'_>) {
    if v.eq_ignore_ascii_case("middle") || v.eq_ignore_ascii_case("center") {
        out.kw("text-align", "-webkit-center");
    } else if v.eq_ignore_ascii_case("left") {
        out.kw("text-align", "-webkit-left");
    } else if v.eq_ignore_ascii_case("right") {
        out.kw("text-align", "-webkit-right");
    } else {
        out.string("text-align", v);
    }
}

/// `HTMLPlugInElement::CollectStyleForPresentationAttribute`.
fn plugin_attr(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "width" | "height" => out.length(n, v, true, true),
        "vspace" => out.vspace(v),
        "hspace" => out.hspace(v),
        "align" => out.alignment(v),
        _ => return false,
    }
    true
}

fn font(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "size" => {
            if let Some(k) = font_size_keyword(v) {
                out.kw("font-size", k);
            }
        }
        "color" => out.color("color", v),
        "face" if !v.is_empty() => out.string("font-family", v),
        _ => return false,
    }
    true
}

fn hr(n: &str, v: &str, s: &Subject<'_>, out: &mut Out<'_>) -> bool {
    match n {
        "align" => {
            if v.eq_ignore_ascii_case("left") {
                out.px("margin-left", 0.0);
                out.kw("margin-right", "auto");
            } else if v.eq_ignore_ascii_case("right") {
                out.kw("margin-left", "auto");
                out.px("margin-right", 0.0);
            } else {
                out.kw("margin-left", "auto");
                out.kw("margin-right", "auto");
            }
        }
        "width" => out.length("width", v, true, true),
        "color" => {
            out.border_styles("solid");
            out.border_colors(v);
            out.color("background-color", v);
        }
        "noshade" => {
            if get(s.attrs, "color").is_none() {
                out.border_styles("solid");
                // `Color::kDarkGray`.
                for p in BORDER_COLORS.iter().chain(&["background-color"]) {
                    out.kw(p, "rgb(169, 169, 169)");
                }
            }
        }
        "size" => {
            let size = int_loose(v).unwrap_or(0);
            if size <= 1 {
                out.px("border-bottom-width", 0.0);
            } else {
                out.px("height", f64::from(size - 2));
            }
        }
        _ => return false,
    }
    true
}

fn iframe(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "width" | "height" => out.length(n, v, true, true),
        "align" => out.alignment(v),
        "frameborder" => {
            if int_loose(v).unwrap_or(0) == 0 {
                for p in BORDER_WIDTHS {
                    out.px(p, 0.0);
                }
            }
        }
        _ => return false,
    }
    true
}

fn img(n: &str, v: &str, s: &Subject<'_>, out: &mut Out<'_>) -> bool {
    match n {
        "width" | "height" => {
            out.length(n, v, true, true);
            if let (Some(w), Some(h)) = (get(s.attrs, "width"), get(s.attrs, "height")) {
                out.dimension_aspect_ratio(w, h);
            }
        }
        "border" => out.border(v),
        "vspace" => out.vspace(v),
        "hspace" => out.hspace(v),
        "align" => out.alignment(v),
        "valign" => out.string("vertical-align", v),
        _ => return false,
    }
    true
}

fn input(n: &str, v: &str, s: &Subject<'_>, out: &mut Out<'_>) -> bool {
    let image = s.input_type == "image";
    match n {
        "vspace" => out.vspace(v),
        "hspace" => out.hspace(v),
        // `ShouldRespectAlignAttribute` — только `image`.
        "align" => {
            if image {
                out.alignment(v);
            }
        }
        // `ShouldRespectHeightAndWidthAttributes` — `image` и `hidden`.
        "width" | "height" => {
            if image || s.input_type == "hidden" {
                out.length(n, v, true, true);
                if let (Some(w), Some(h)) = (get(s.attrs, "width"), get(s.attrs, "height")) {
                    out.dimension_aspect_ratio(w, h);
                }
            }
        }
        "border" if image => out.border(v),
        _ => return false,
    }
    true
}

/// `ListTypeAttributeToStyleName` и `none` у `li`.
fn li_type(v: &str, out: &mut Out<'_>) {
    if v.eq_ignore_ascii_case("none") {
        out.kw("list-style-type", "none");
        return;
    }
    let t = match v {
        "a" => "lower-alpha",
        "A" => "upper-alpha",
        "i" => "lower-roman",
        "I" => "upper-roman",
        "1" => "decimal",
        _ if v.chars().count() == 1 => return,
        _ => match ["disc", "circle", "square"].iter().find(|t| v.eq_ignore_ascii_case(t)) {
            Some(t) => t,
            None => return,
        },
    };
    out.kw("list-style-type", t);
}

fn marquee(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "bgcolor" => out.color("background-color", v),
        "width" | "height" => out.length(n, v, true, true),
        "hspace" => out.hspace(v),
        "vspace" => out.vspace(v),
        _ => return false,
    }
    true
}

fn table(n: &str, v: &str, out: &mut Out<'_>) -> bool {
    match n {
        "width" => out.length("width", v, true, false),
        "height" => out.length("height", v, true, true),
        "border" => {
            let w = border_width(v, true);
            for p in BORDER_WIDTHS {
                out.px(p, f64::from(w));
            }
        }
        "bordercolor" => {
            if !v.is_empty() {
                out.border_colors(v);
            }
        }
        "bgcolor" => out.color("background-color", v),
        "background" => out.background(v),
        "valign" => {
            if !v.is_empty() {
                out.string("vertical-align", v);
            }
        }
        "cellspacing" => {
            if !v.is_empty() {
                out.length("-webkit-border-horizontal-spacing", v, false, true);
                out.length("-webkit-border-vertical-spacing", v, false, true);
            }
        }
        "align" => {
            if v.eq_ignore_ascii_case("center") {
                out.kw("margin-inline-start", "auto");
                out.kw("margin-inline-end", "auto");
            } else if !v.is_empty() {
                out.string("float", v);
            }
        }
        "rules" => {
            if rules_of(v) != Rules::Unset {
                out.kw("border-collapse", "collapse");
            }
        }
        "frame" => {
            if let Some([top, right, bottom, left]) = frame_borders(v) {
                for p in BORDER_WIDTHS {
                    out.kw(p, "thin");
                }
                let style = |on: bool| if on { "solid" } else { "hidden" };
                out.kw("border-top-style", style(top));
                out.kw("border-bottom-style", style(bottom));
                out.kw("border-left-style", style(left));
                out.kw("border-right-style", style(right));
            }
        }
        _ => return false,
    }
    true
}

/// Значение `rules` (`rules_attr_`).
fn rules_of(v: &str) -> Rules {
    [("none", Rules::None), ("groups", Rules::Groups), ("rows", Rules::Rows), ("cols", Rules::Cols), ("all", Rules::All)]
        .into_iter()
        .find(|(k, _)| v.eq_ignore_ascii_case(k))
        .map_or(Rules::Unset, |(_, r)| r)
}

fn video(n: &str, v: &str, s: &Subject<'_>, out: &mut Out<'_>) -> bool {
    if !matches!(n, "width" | "height") {
        return false;
    }
    out.length(n, v, true, true);
    if let (Some(w), Some(h)) = (get(s.attrs, "width"), get(s.attrs, "height")) {
        out.dimension_aspect_ratio(w, h);
    }
    true
}

/// Общий стиль таблицы (`HTMLTableElement::AdditionalPresentationAttributeStyle`).
fn table_border_style(t: Table, out: &mut Out<'_>) {
    if t.frame {
        return;
    }
    let style = if t.border == 0 && !t.border_color {
        if t.rules == Rules::Unset {
            return;
        }
        "hidden"
    } else if t.border_color {
        "solid"
    } else {
        "outset"
    };
    out.border_styles(style);
}

/// Общие стили ячеек (`AdditionalCellStyle`) и групп (`AdditionalGroupStyle`).
fn additional(k: Kind, local: &str, t: Table, out: &mut Out<'_>) {
    match k {
        Kind::Cell => {
            // `TableCellBorderColorInherit` (stable): цвет рамки ячеек — `inherit`.
            let (widths, styles): (&[&str], &[&str]) = match t.cell_borders() {
                CellBorders::SolidColsOnly => {
                    (&["border-left-width", "border-right-width"], &["border-left-style", "border-right-style"])
                }
                CellBorders::SolidRowsOnly => {
                    (&["border-top-width", "border-bottom-width"], &["border-top-style", "border-bottom-style"])
                }
                CellBorders::Solid | CellBorders::Inset | CellBorders::None => (&[], &[]),
            };
            for p in widths {
                out.kw(p, "thin");
            }
            for p in styles {
                out.kw(p, "solid");
            }
            match t.cell_borders() {
                CellBorders::Solid | CellBorders::Inset => {
                    let style = if t.cell_borders() == CellBorders::Solid { "solid" } else { "inset" };
                    out.kw("border-width", "1px");
                    out.kw("border-style", style);
                    out.kw("border-color", "inherit");
                }
                CellBorders::SolidColsOnly | CellBorders::SolidRowsOnly => out.kw("border-color", "inherit"),
                CellBorders::None => {}
            }
            if t.padding != 0 {
                out.px("padding", f64::from(t.padding));
            }
        }
        Kind::Section | Kind::Col if t.rules == Rules::Groups => {
            if k == Kind::Col && local != "colgroup" {
                return;
            }
            let (widths, styles) = if k == Kind::Section {
                (["border-top-width", "border-bottom-width"], ["border-top-style", "border-bottom-style"])
            } else {
                (["border-left-width", "border-right-width"], ["border-left-style", "border-right-style"])
            };
            for p in widths {
                out.kw(p, "thin");
            }
            for p in styles {
                out.kw(p, "solid");
            }
        }
        _ => {}
    }
}

const BORDER_WIDTHS: [&str; 4] = ["border-top-width", "border-bottom-width", "border-left-width", "border-right-width"];
const BORDER_STYLES: [&str; 4] = ["border-top-style", "border-bottom-style", "border-left-style", "border-right-style"];
const BORDER_COLORS: [&str; 4] = ["border-left-color", "border-right-color", "border-bottom-color", "border-top-color"];

/// Накопитель блока подсказок.
struct Out<'c> {
    block: DeclarationBlock,
    ctx: &'c Context<'c>,
    background_url: Option<&'c str>,
    empty: bool,
}

impl Out<'_> {
    /// Значение, заданное кодом (слово, число с единицей): разбирается всегда.
    fn kw(&mut self, prop: &str, text: &str) {
        let id = PropertyId::from_name(prop).expect("свойство подсказки");
        let ok = self.block.set(id, text, false, self.ctx);
        // Значение, которое `untra-css` не разобрал, отбрасывается, как в авторских таблицах.
        self.empty &= !ok;
    }

    fn px(&mut self, prop: &str, v: f64) {
        self.kw(prop, &format!("{v}px"));
    }

    /// Значение атрибута как значение свойства (`ParseForPresentationStyle`): без подстановок.
    fn string(&mut self, prop: &str, text: &str) {
        let id = PropertyId::from_name(prop).expect("свойство подсказки");
        let ok = parse_value(id, text, self.ctx).is_some_and(|p| {
            p.iter().all(|(_, v)| !matches!(v, Value::Unparsed(_) | Value::PendingSubstitution(..)))
        });
        if ok && self.block.set(id, text, false, self.ctx) {
            self.empty = false;
        }
    }

    /// `AddHTMLLengthToStyle`.
    fn length(&mut self, prop: &str, v: &str, allow_percent: bool, allow_zero: bool) {
        let Some((value, unit)) = dimension(v) else { return };
        let unit = match unit {
            Dim::Relative => return,
            Dim::Percentage if !allow_percent => return,
            Dim::Percentage => "%",
            Dim::Absolute => "px",
        };
        if value == 0.0 && !allow_zero {
            return;
        }
        self.kw(prop, &format!("{value}{unit}"));
    }

    /// `SVGAnimatedLength::CssValue` для `width`/`height` внешнего `svg`: значение — `SVGLength`
    /// (число без единиц — px, любая длина CSS, `%`, математическая функция); неразбираемое
    /// значение сбрасывается в начальное `100%` (`UpdateBaseValueFromAttribute`,
    /// `SetInitial(kPercent100)`); отрицательный числовой литерал свойства не задаёт.
    fn svg_length(&mut self, prop: &str, v: &str) {
        if let Some(text) = svg_length_css(v, self.ctx) {
            self.kw(prop, &text);
        }
    }

    /// `AddHTMLPixelLengthToStyle`.
    fn pixel_length(&mut self, prop: &str, v: &str) {
        if let Some(n) = crate::forms::non_negative_int(v) {
            self.px(prop, f64::from(n));
        }
    }

    /// `AddHTMLColorToStyle`.
    fn color(&mut self, prop: &str, v: &str) {
        if let Some((r, g, b)) = legacy_color(v) {
            self.kw(prop, &format!("rgb({r}, {g}, {b})"));
        }
    }

    fn border_colors(&mut self, v: &str) {
        for p in BORDER_COLORS {
            self.color(p, v);
        }
    }

    fn border_styles(&mut self, style: &str) {
        for p in BORDER_STYLES {
            self.kw(p, style);
        }
    }

    /// `ApplyBorderAttributeToStyle`.
    fn border(&mut self, v: &str) {
        let w = border_width(v, false);
        for p in BORDER_WIDTHS {
            self.px(p, f64::from(w));
        }
        self.border_styles("solid");
    }

    fn vspace(&mut self, v: &str) {
        self.length("margin-top", v, true, true);
        self.length("margin-bottom", v, true, true);
    }

    fn hspace(&mut self, v: &str) {
        self.length("margin-left", v, true, true);
        self.length("margin-right", v, true, true);
    }

    /// `ApplyAlignmentAttributeToStyle` (`EmbeddedContentCenterAlignBaseline` — stable).
    fn alignment(&mut self, v: &str) {
        let is = |s: &str| v.eq_ignore_ascii_case(s);
        let (float, vertical) = if is("absmiddle") || is("abscenter") {
            (None, Some("middle"))
        } else if is("absbottom") {
            (None, Some("bottom"))
        } else if is("left") {
            (Some("left"), Some("top"))
        } else if is("right") {
            (Some("right"), Some("top"))
        } else if is("top") {
            (None, Some("top"))
        } else if is("middle") || is("center") {
            let baseline = (self.ctx.enabled)("EmbeddedContentCenterAlignBaseline") || is("middle");
            (None, Some(if baseline { "-webkit-baseline-middle" } else { "middle" }))
        } else if is("bottom") {
            (None, Some("baseline"))
        } else if is("texttop") {
            (None, Some("text-top"))
        } else {
            (None, None)
        };
        if let Some(f) = float {
            self.kw("float", f);
        }
        if let Some(va) = vertical {
            self.kw("vertical-align", va);
        }
    }

    /// `ApplyAspectRatioToStyle(width, height)` по размерам HTML.
    fn dimension_aspect_ratio(&mut self, w: &str, h: &str) {
        if let (Some((w, Dim::Absolute)), Some((h, Dim::Absolute))) = (dimension(w), dimension(h)) {
            self.aspect_ratio(w, h);
        }
    }

    fn aspect_ratio(&mut self, w: f64, h: f64) {
        self.kw("aspect-ratio", &format!("auto {w} / {h}"));
    }

    /// `AddHTMLBackgroundImageToStyle`: адрес — относительно документа.
    fn background(&mut self, v: &str) {
        let url = v.trim_matches(is_html_space);
        if url.is_empty() {
            return;
        }
        // Недопустимый адрес KURL хранит исходной строкой.
        let abs = self.background_url.unwrap_or(url);
        let mut text = String::from("url(");
        let _ = cssparser::serialize_string(abs, &mut text);
        text.push(')');
        self.kw("background-image", &text);
    }

    /// `MapLanguageAttributeToLocale`.
    fn locale(&mut self, v: &str) {
        // Пустое значение — язык явно неизвестен.
        if v.is_empty() {
            self.kw("-webkit-locale", "auto");
            return;
        }
        let mut text = String::new();
        let _ = cssparser::serialize_string(v, &mut text);
        self.kw("-webkit-locale", &text);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dim {
    Absolute,
    Percentage,
    Relative,
}

/// Текст значения свойства `width`/`height` по атрибуту SVG; `None` — свойство не задаётся.
fn svg_length_css(v: &str, ctx: &Context<'_>) -> Option<String> {
    const INITIAL: &str = "100%";
    // Пробельные символы CSS (токенизатор `ParseSingleValue`).
    let t = v.trim_matches(is_html_space);
    let b = t.as_bytes();
    let valid = |text: &str| {
        parse_value(PropertyId::from_name("width").expect("width"), text, ctx)
            .is_some_and(|p| p.iter().all(|(_, v)| !matches!(v, Value::Unparsed(_) | Value::PendingSubstitution(..))))
    };
    if b.first().is_some_and(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.')) {
        // Число и необязательная единица (`<number>` CSS: знак, цифры, дробь, порядок).
        let mut i = usize::from(matches!(b[0], b'+' | b'-'));
        let digits = |mut i: usize| {
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        let int_end = digits(i);
        i = int_end;
        let mut frac = 0;
        if b.get(i) == Some(&b'.') {
            let e = digits(i + 1);
            frac = e - i - 1;
            if frac > 0 {
                i = e;
            }
        }
        if int_end == usize::from(matches!(b[0], b'+' | b'-')) && frac == 0 {
            return Some(INITIAL.to_owned());
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let j = i + 1 + usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
            if b.get(j).is_some_and(u8::is_ascii_digit) {
                i = digits(j);
            }
        }
        let (num, unit) = t.split_at(i);
        let n: f64 = num.parse().ok().filter(|n: &f64| n.is_finite())?;
        let text = if unit.is_empty() { format!("{}px", n.abs()) } else { format!("{}{unit}", n.abs()) };
        if !valid(&text) {
            return Some(INITIAL.to_owned());
        }
        // Отрицательный литерал: `CssValue` — `nullptr` (CSS не допускает отрицательные размеры).
        return (n >= 0.0).then(|| if unit.is_empty() { format!("{n}px") } else { format!("{n}{unit}") });
    }
    // Математические функции категорий «длина», «число», «процент» (`IsSupportedCalculationCategory`).
    let lower = t.to_ascii_lowercase();
    let function = lower.split_once('(').map(|(f, _)| f);
    let math = matches!(
        function,
        Some(
            "calc" | "min" | "max" | "clamp" | "round" | "mod" | "rem" | "abs" | "sign" | "hypot" | "sqrt" | "pow"
                | "log" | "exp" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "atan2"
        )
    );
    if math && valid(t) {
        return Some(t.to_owned());
    }
    Some(INITIAL.to_owned())
}

pub(crate) fn is_html_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// HTML «rules for parsing dimension values» с отступлениями Blink (`ParseDimensionValue`):
/// без `+`, `.` без цифр допустима, `*` — относительное значение.
fn dimension(v: &str) -> Option<(f64, Dim)> {
    let t = v.trim_start_matches(is_html_space);
    let int = t.bytes().take_while(u8::is_ascii_digit).count();
    if int == 0 {
        return None;
    }
    let mut end = int;
    if t.as_bytes().get(end) == Some(&b'.') {
        end += 1;
        end += t[end..].bytes().take_while(u8::is_ascii_digit).count();
    }
    let value: f64 = t[..end].parse().ok()?;
    let kind = match t.as_bytes().get(end) {
        Some(b'%') => Dim::Percentage,
        Some(b'*') => Dim::Relative,
        _ => Dim::Absolute,
    };
    Some((value.min(f64::MAX), kind))
}

/// `ParseBorderWidthAttribute`: у `table` пустое или неразборное значение — 1.
fn border_width(v: &str, is_table: bool) -> u32 {
    match crate::forms::non_negative_int(v) {
        Some(n) if !v.is_empty() => n,
        _ => u32::from(is_table),
    }
}

/// `GetBordersFromFrameAttributeValue`: `[top, right, bottom, left]`; `None` — недопустимо.
fn frame_borders(v: &str) -> Option<[bool; 4]> {
    let is = |s: &str| v.eq_ignore_ascii_case(s);
    Some(if is("above") {
        [true, false, false, false]
    } else if is("below") {
        [false, false, true, false]
    } else if is("hsides") {
        [true, false, true, false]
    } else if is("vsides") {
        [false, true, false, true]
    } else if is("lhs") {
        [false, false, false, true]
    } else if is("rhs") {
        [false, true, false, false]
    } else if is("box") || is("border") {
        [true; 4]
    } else if is("void") {
        [false; 4]
    } else {
        return None;
    })
}

/// WTF `IsSpaceOrNewline`: пробелы ASCII и символы класса направленности `WS`.
pub(crate) fn is_space_or_newline(c: char) -> bool {
    if c.is_ascii() {
        matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r' | ' ')
    } else {
        matches!(c, '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{205f}' | '\u{3000}')
    }
}

/// WTF `StringToIntLoose`: пробелы в начале, знак, цифры, мусор после; переполнение — `None`.
pub(crate) fn int_loose(v: &str) -> Option<i32> {
    let t = v.trim_start_matches(is_space_or_newline);
    let (neg, t) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let end = t.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    let mut n: i64 = 0;
    for b in t[..end].bytes() {
        n = n * 10 + i64::from(b - b'0');
        if n > i64::from(i32::MAX) + 1 {
            return None;
        }
    }
    i32::try_from(if neg { -n } else { n }).ok()
}

/// `HTMLFontElement::CssValueFromFontSizeNumber` (HTML «rules for parsing a legacy font size»).
fn font_size_keyword(v: &str) -> Option<&'static str> {
    let t = v.trim_start_matches(is_html_space);
    let (mode, t) = match t.as_bytes().first()? {
        b'+' => (1, &t[1..]),
        b'-' => (-1, &t[1..]),
        _ => (0, t),
    };
    let end = t.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    // `CharactersToInt(...).value_or(0)`: переполнение — 0.
    let mut value: i32 = t[..end].parse().unwrap_or(0);
    value = match mode {
        1 => value.checked_add(3).unwrap_or(value),
        -1 => 3i32.checked_sub(value).unwrap_or(value),
        _ => value,
    };
    Some(match value.clamp(1, 7) {
        1 => "x-small",
        2 => "small",
        3 => "medium",
        4 => "large",
        5 => "x-large",
        6 => "xx-large",
        _ => "xxx-large",
    })
}

/// HTML «rules for parsing a legacy colour value» (`ParseColorWithLegacyRules`).
pub(crate) fn legacy_color(v: &str) -> Option<(u8, u8, u8)> {
    if v.is_empty() {
        return None;
    }
    let s = v.trim_matches(is_space_or_newline);
    if s.eq_ignore_ascii_case("transparent") {
        return None;
    }
    let hex = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    if (s.len() == 4 || s.len() == 7) && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        let d: Vec<u8> = s[1..].bytes().filter_map(hex).collect();
        return Some(if d.len() == 3 {
            (d[0] * 17, d[1] * 17, d[2] * 17)
        } else {
            (d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5])
        });
    }
    if let Ok(rgb) = cssparser::color::parse_named_color(&s.to_ascii_lowercase()) {
        return Some(rgb);
    }
    Some(crazy_legacy_color(s))
}

/// `ParseColorStringWithCrazyLegacyRules`: строка по единицам UTF-16, не шестнадцатеричные — `0`.
fn crazy_legacy_color(s: &str) -> (u8, u8, u8) {
    const MAX: usize = 128;
    let units: Vec<u16> = s.encode_utf16().collect();
    let start = usize::from(units.first() == Some(&u16::from(b'#')));
    let mut digits: Vec<u8> = units[start..]
        .iter()
        .take(MAX)
        .map(|&u| match u8::try_from(u) {
            Ok(b) if b.is_ascii_hexdigit() => b,
            _ => b'0',
        })
        .collect();
    if digits.is_empty() {
        return (0, 0, 0);
    }
    digits.push(b'0');
    digits.push(b'0');
    let hex = |b: u8| char::from(b).to_digit(16).unwrap_or(0) as u8;
    if digits.len() < 6 {
        return (hex(digits[0]), hex(digits[1]), hex(digits[2]));
    }
    let len = digits.len() / 3;
    let window = len.min(8);
    let (mut r, mut g, mut b) = (len - window, len * 2 - window, len * 3 - window);
    while digits[r] == b'0' && digits[g] == b'0' && digits[b] == b'0' && len - r > 2 {
        r += 1;
        g += 1;
        b += 1;
    }
    let pair = |i: usize| hex(digits[i]) * 16 + hex(digits[i + 1]);
    (pair(r), pair(g), pair(b))
}

#[cfg(test)]
mod tests {
    use super::{Subject, Table, collect, crazy_legacy_color, dimension, font_size_keyword, legacy_color, Dim};
    use crate::node::Attr;
    use html5ever::{QualName, ns};
    use untra_css::Context;

    fn attrs(list: &[(&str, &str)]) -> Vec<Attr> {
        list.iter()
            .map(|(n, v)| Attr { name: QualName::new(None, ns!(), (*n).into()), value: (*v).to_string() })
            .collect()
    }

    /// Подсказки элемента: значение каждого свойства по `DeclarationBlock::value`.
    fn hints(local: &str, list: &[(&str, &str)], table: Option<Table>) -> Vec<(String, String)> {
        let enabled = |name: &str| untra_bindings::runtime_enabled(name, untra_bindings::Platform::Mac);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let a = attrs(list);
        let input_type = if local == "input" { list.iter().find(|(n, _)| *n == "type").map_or("text", |t| t.1) } else { "" };
        let s = Subject { local, attrs: &a, input_type, table, background_url: Some("https://a.test/bg.png"), svg_root: false };
        let Some(b) = collect(&s, &ctx) else { return Vec::new() };
        b.declarations().map(|d| (d.property.name().to_string(), b.value(d.property, &enabled))).collect()
    }

    /// Подсказки внешнего `svg` (`svg_root`) или внутреннего/прочего SVG-элемента (без них).
    fn svg_hints(root: bool, list: &[(&str, &str)]) -> Vec<(String, String)> {
        let enabled = |name: &str| untra_bindings::runtime_enabled(name, untra_bindings::Platform::Mac);
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        let a = attrs(list);
        let s = Subject { local: "svg", attrs: &a, input_type: "", table: None, background_url: None, svg_root: root };
        let Some(b) = collect(&s, &ctx) else { return Vec::new() };
        b.declarations().map(|d| (d.property.name().to_string(), b.value(d.property, &enabled))).collect()
    }

    fn get(h: &[(String, String)], prop: &str) -> Option<String> {
        h.iter().find(|(p, _)| p == prop).map(|(_, v)| v.clone())
    }

    /// `SVGSVGElement::IsPresentationAttribute` и `SVGAnimatedLength::CssValue`
    /// (svg_svg_element.cc:184, svg_animated_length.cc:77): `width`/`height` внешнего `svg` — CSS.
    #[test]
    fn svg_root_width_height() {
        let h = svg_hints(true, &[("width", "1.33em"), ("height", " 50% ")]);
        assert_eq!(get(&h, "width").as_deref(), Some("1.33em"));
        assert_eq!(get(&h, "height").as_deref(), Some("50%"));
        // Число без единиц — px, любая единица CSS, математическая функция.
        let h = svg_hints(true, &[("width", "24"), ("height", "2rem")]);
        assert_eq!(get(&h, "width").as_deref(), Some("24px"));
        assert_eq!(get(&h, "height").as_deref(), Some("2rem"));
        let h = svg_hints(true, &[("width", "calc(10px + 1em)"), ("height", "10vw")]);
        // Слагаемые упорядочены по единице, как в Chrome 157 (WPT css-values/calc-serialization.html).
        assert_eq!(get(&h, "width").as_deref(), Some("calc(1em + 10px)"));
        assert_eq!(get(&h, "height").as_deref(), Some("10vw"));
        // Отрицательный числовой литерал свойства не задаёт, `-0` — 0.
        let h = svg_hints(true, &[("width", "-5"), ("height", "-2em")]);
        assert!(h.is_empty());
        // Неразбираемое значение (в том числе ключевые слова ширины) — начальное `100%`.
        for bad in ["", "auto", "abc", "5deg", "10 20", "fit-content(10px)", "1.5.5em"] {
            let h = svg_hints(true, &[("width", bad)]);
            assert_eq!(get(&h, "width").as_deref(), Some("100%"), "{bad:?}");
        }
        // Внутренний `svg` подсказок `width`/`height` не имеет; прочие атрибуты не отображаются.
        assert!(svg_hints(false, &[("width", "1em"), ("height", "1em")]).is_empty());
        assert!(svg_hints(true, &[("fill", "red"), ("x", "5")]).is_empty());
    }

    #[test]
    fn hidden_and_until_found() {
        assert_eq!(get(&hints("div", &[("hidden", "")], None), "display").as_deref(), Some("none"));
        assert_eq!(get(&hints("span", &[("hidden", "HIDDEN")], None), "display").as_deref(), Some("none"));
        let h = hints("div", &[("hidden", "Until-Found")], None);
        assert_eq!(get(&h, "content-visibility").as_deref(), Some("hidden"));
        assert_eq!(get(&h, "display"), None);
        // `embed[hidden]` — нулевой размер вместо `display: none`.
        let h = hints("embed", &[("hidden", "")], None);
        assert_eq!((get(&h, "width"), get(&h, "height"), get(&h, "display")), (Some("0px".into()), Some("0px".into()), None));
        assert!(hints("div", &[("id", "x"), ("class", "y")], None).is_empty());
    }

    #[test]
    fn image_size_border_align() {
        let h = hints("img", &[("width", "100"), ("height", " 50.5%"), ("border", "2"), ("align", "LEFT"), ("hspace", "3")], None);
        assert_eq!(get(&h, "width").as_deref(), Some("100px"));
        assert_eq!(get(&h, "height").as_deref(), Some("50.5%"));
        // Отношение — только для абсолютных размеров.
        assert_eq!(get(&h, "aspect-ratio"), None);
        assert_eq!(get(&h, "border-top-width").as_deref(), Some("2px"));
        assert_eq!(get(&h, "border-left-style").as_deref(), Some("solid"));
        assert_eq!(get(&h, "float").as_deref(), Some("left"));
        assert_eq!(get(&h, "margin-left").as_deref(), Some("3px"));
        let h = hints("img", &[("width", "300"), ("height", "150"), ("align", "middle")], None);
        assert_eq!((get(&h, "width").as_deref(), get(&h, "height").as_deref()), (Some("300px"), Some("150px")));
        assert!(hints("img", &[("width", "abc"), ("height", "5*")], None).is_empty());
    }

    #[test]
    fn table_and_cells() {
        let list = [("bgcolor", "#f00"), ("border", ""), ("width", "0"), ("cellspacing", "4"), ("align", "center")];
        let h = hints("table", &list, None);
        assert_eq!(get(&h, "background-color").as_deref(), Some("rgb(255, 0, 0)"));
        assert_eq!(get(&h, "border-top-width").as_deref(), Some("1px"));
        assert_eq!(get(&h, "border-top-style").as_deref(), Some("outset"));
        assert_eq!(get(&h, "width"), None);
        assert_eq!(get(&h, "margin-inline-start").as_deref(), Some("auto"));
        let t = Table::of(&attrs(&list));
        let td = hints("td", &[("bgcolor", "chucknorris"), ("nowrap", ""), ("valign", "TOP")], Some(t));
        assert_eq!(get(&td, "background-color").as_deref(), Some("rgb(192, 0, 0)"));
        assert_eq!(get(&td, "text-wrap-mode").as_deref(), Some("nowrap"));
        assert_eq!(get(&td, "border-top-style").as_deref(), Some("inset"));
        assert_eq!(get(&td, "border-top-width").as_deref(), Some("1px"));
        assert_eq!(get(&td, "border-top-color").as_deref(), Some("inherit"));
        assert_eq!(get(&td, "padding-top").as_deref(), Some("1px"));
        // Таблица без `border` и `cellpadding`: ячейке — только отступ 1px.
        let td = hints("td", &[], Some(Table::of(&[])));
        assert_eq!(td, vec![
            ("padding-top".into(), "1px".into()),
            ("padding-right".into(), "1px".into()),
            ("padding-bottom".into(), "1px".into()),
            ("padding-left".into(), "1px".into()),
        ]);
        let t = Table::of(&attrs(&[("rules", "groups"), ("cellpadding", "0")]));
        assert_eq!(get(&hints("tbody", &[], Some(t)), "border-top-style").as_deref(), Some("solid"));
        assert_eq!(get(&hints("colgroup", &[], Some(t)), "border-left-width").as_deref(), Some("thin"));
        assert!(hints("col", &[], Some(t)).is_empty());
        assert!(hints("td", &[], Some(t)).is_empty());
        assert_eq!(get(&hints("table", &[("rules", "groups")], None), "border-top-style").as_deref(), Some("hidden"));
        // `bordercolor` без `border`: рамка таблицы `solid`, ширины нет, ячейкам рамки нет.
        let list = [("bordercolor", "red")];
        let h = hints("table", &list, None);
        assert_eq!(get(&h, "border-top-style").as_deref(), Some("solid"));
        assert_eq!(get(&h, "border-top-width"), None);
        assert_eq!(get(&hints("td", &[], Some(Table::of(&attrs(&list)))), "border-top-style"), None);
        assert_eq!(get(&hints("table", &[("rules", "ROWS"), ("bordercolor", "red")], None), "border-top-style").as_deref(), Some("solid"));
        let t = Table::of(&attrs(&[("rules", "Cols")]));
        assert_eq!(get(&hints("td", &[], Some(t)), "border-left-style").as_deref(), Some("solid"));
    }

    #[test]
    fn font_and_align() {
        let h = hints("font", &[("color", "Red"), ("size", "+2"), ("face", "Arial, serif")], None);
        assert_eq!(get(&h, "color").as_deref(), Some("rgb(255, 0, 0)"));
        assert_eq!(get(&h, "font-size").as_deref(), Some("x-large"));
        assert_eq!(get(&h, "font-family").as_deref(), Some("Arial, serif"));
        assert_eq!(get(&hints("div", &[("align", "center")], None), "text-align").as_deref(), Some("-webkit-center"));
        assert_eq!(get(&hints("h1", &[("align", "middle")], None), "text-align").as_deref(), Some("center"));
        assert_eq!(get(&hints("h1", &[("align", "justify")], None), "text-align").as_deref(), Some("justify"));
        assert!(hints("h1", &[("align", "var(--x)")], None).is_empty());
        assert!(hints("h1", &[("align", "bogus")], None).is_empty());
        // `align` у `textarea` отображается, только если стиль атрибутов строится.
        assert!(hints("textarea", &[("align", "right")], None).is_empty());
        let h = hints("textarea", &[("align", "right"), ("wrap", "off")], None);
        assert_eq!(get(&h, "text-align").as_deref(), Some("right"));
        assert_eq!(get(&h, "text-wrap-mode").as_deref(), Some("nowrap"));
    }

    #[test]
    fn global_attributes() {
        let h = hints("div", &[("dir", "RTL"), ("lang", "en-US"), ("contenteditable", ""), ("draggable", "true")], None);
        assert_eq!(get(&h, "direction").as_deref(), Some("rtl"));
        assert_eq!(get(&h, "user-select").as_deref(), Some("none"));
        // У редактируемых значений здесь сверяется только `overflow-wrap`.
        assert_eq!(get(&hints("div", &[("contenteditable", "TRUE")], None), "overflow-wrap").as_deref(), Some("break-word"));
        let h = hints("div", &[("contenteditable", "PlainText-Only")], None);
        assert_eq!(get(&h, "overflow-wrap").as_deref(), Some("break-word"));
        assert_eq!(get(&hints("div", &[("contenteditable", "FALSE")], None), "overflow-wrap"), None);
        assert!(hints("div", &[("contenteditable", "bogus")], None).is_empty());
        assert_eq!(get(&hints("span", &[("dir", "auto")], None), "unicode-bidi").as_deref(), Some("isolate"));
        assert_eq!(get(&hints("input", &[("type", "email"), ("dir", "auto")], None), "unicode-bidi").as_deref(), Some("plaintext"));
        assert!(hints("pre", &[("dir", "auto")], None).is_empty());
        assert_eq!(get(&hints("body", &[("dir", "x"), ("text", "blue")], None), "direction").as_deref(), Some("ltr"));
        let h = hints("body", &[("background", " bg.png "), ("marginwidth", "8")], None);
        assert_eq!(get(&h, "margin-left").as_deref(), Some("8px"));
        let h = hints("hr", &[("noshade", ""), ("size", "5"), ("align", "left")], None);
        assert_eq!(get(&h, "border-top-color").as_deref(), Some("rgb(169, 169, 169)"));
        assert_eq!(get(&h, "height").as_deref(), Some("3px"));
        assert_eq!(get(&h, "margin-left").as_deref(), Some("0px"));
        assert_eq!(get(&hints("br", &[("clear", "all")], None), "clear").as_deref(), Some("both"));
    }

    /// HTML «rules for parsing a legacy colour value»: примеры из спецификации и WPT.
    #[test]
    fn legacy_colors() {
        assert_eq!(legacy_color(""), None);
        assert_eq!(legacy_color(" transparent "), None);
        assert_eq!(legacy_color("#abc"), Some((0xaa, 0xbb, 0xcc)));
        assert_eq!(legacy_color("LightGoldenRodYellow"), Some((250, 250, 210)));
        assert_eq!(legacy_color("chucknorris"), Some((0xc0, 0, 0)));
        assert_eq!(legacy_color("#abcd"), Some((0xab, 0xcd, 0)));
        assert_eq!(legacy_color(" "), Some((0, 0, 0)));
        assert_eq!(crazy_legacy_color("#"), (0, 0, 0));
        assert_eq!(legacy_color("ninjaturtle"), Some((0, 0xa0, 0)));
        assert_eq!(legacy_color("crap"), Some((0xc0, 0xa0, 0)));
        assert_eq!(legacy_color("😀"), Some((0, 0, 0)));
    }

    #[test]
    fn dimensions_and_font_sizes() {
        assert_eq!(dimension("  12.5px"), Some((12.5, Dim::Absolute)));
        assert_eq!(dimension("40%"), Some((40.0, Dim::Percentage)));
        assert_eq!(dimension("3*"), Some((3.0, Dim::Relative)));
        assert_eq!(dimension("7."), Some((7.0, Dim::Absolute)));
        assert_eq!(dimension("+5"), None);
        assert_eq!(dimension(""), None);
        assert_eq!(font_size_keyword("1"), Some("x-small"));
        assert_eq!(font_size_keyword("-1"), Some("small"));
        assert_eq!(font_size_keyword("9"), Some("xxx-large"));
        assert_eq!(font_size_keyword("0"), Some("x-small"));
        assert_eq!(font_size_keyword("x"), None);
    }
}
