//! Поля форм (Blink `core/layout/forms`, `layout_box.cc` `*IntrinsicInlineSize`/`…BlockSize`).
//! Содержимое поля в Chrome — боксы теневого дерева агента; здесь поле — лист со своими
//! собственными размерами и базовой линией (`Form`), а надписи кнопок, пунктов списка и текст
//! `textarea` — сгенерированный текст (`boxes::TextSrc`).

use taffy::{
    AvailableSpace, Display, LayoutInput, LayoutOutput, MaybeResolve, NodeId, RequestedAxis,
    ResolveOrZero, RunMode, Size, SizingMode, Style, compute_leaf_layout,
};
use untra_css::{PropertyId, Unit, Value, ValueId};
use std::sync::Arc;

use untra_style::ComputedStyle;

use crate::boxes::BoxTree;
use crate::calc::resolve;
use crate::convert::{self, LineHeight};
use crate::text::{families, text_indent};
use crate::{Child, LayoutTree, LayoutUnit};

/// Размеры частей темы Blink, общие для настольных ОС.
mod theme {
    /// `kDefaultTrackLength` (`layout_box.cc`, `SliderIntrinsicInlineSize`).
    pub const TRACK: f32 = 129.0;
    /// `NativeThemeBase::GetPartSize`, `kSliderThumb` (высота ползунка).
    pub const THUMB: f32 = 16.0;
    /// `NativeThemeBase::GetPartSize`, `kCheckbox`/`kRadio`.
    pub const CHECK: f32 = 13.0;
    /// `NativeThemeBase::GetPartSize`, `kInnerSpinButton` — толщина полосы прокрутки темы.
    pub const SPIN: f32 = 15.0;
    /// `LayoutThemeDefault::PopupInternalPaddingStart`/`Top`/`Bottom`.
    pub const MENU_START: f32 = 4.0;
    pub const MENU_BLOCK: f32 = 1.0;
    /// `PopupInternalPaddingEnd`: отступ и стрелка шириной в полосу прокрутки.
    pub const MENU_END: f32 = 1.0 + 15.0;
    /// `kAfterButtonSpacing`, `kDefaultWidthNumChars` (`FileUploadControlIntrinsicInlineSize`).
    pub const FILE_GAP: f32 = 4.0;
    pub const FILE_CHARS: f32 = 34.0;
    /// Кнопка `::file-selector-button` (`html.css`): отступ `1px 6px`, рамка 2px.
    pub const FILE_BUTTON: (f32, f32) = (16.0, 6.0);
    /// `::-webkit-color-swatch-wrapper` (`html.css`): отступ 4px, рамка образца 1px.
    pub const SWATCH: (f32, f32) = (4.0, 2.0);
    /// `::-webkit-calendar-picker-indicator` (`html.css`): сторона в em, отступы обеих сторон и
    /// поле; у `time` — свои.
    pub const PICKER: (f32, f32, f32) = (1.0, 4.0, 0.0);
    pub const PICKER_TIME: (f32, f32, f32) = (1.05, 6.0, 8.0);
    /// Каретка (`LocalFrameView::BarCaretWidth`) — минимум поля с `field-sizing: content`.
    pub const CARET: f32 = 1.0;
}

/// Вид поля формы ([`LayoutTree::control`]).
#[derive(Clone, PartialEq, Debug)]
pub enum Control {
    /// Текстовое поле `input`: `chars` — ширина в знаках (атрибут `size`; у `number` — по `min`,
    /// `max`, `step`), `spin` — у неё есть место кнопок шага; `text` — значение или подсказка
    /// (`placeholder`; `field-sizing: content`); `secure` — `type=password` (знаки скрыты).
    Text {
        chars: Option<u32>,
        spin: bool,
        text: String,
        placeholder: bool,
        secure: bool,
    },
    /// `textarea`: значение или подсказка (`placeholder`) в `text`.
    TextArea {
        cols: u32,
        rows: u32,
        text: String,
        placeholder: bool,
    },
    /// `input` `button`/`submit`/`reset` с надписью.
    Button(String),
    /// Элемент `button`: содержимое — его дети.
    NativeButton,
    /// `input type=file`: надписи кнопки и пустого выбора.
    File {
        button: String,
        label: String,
    },
    Range,
    /// `checkbox`, `radio`.
    Check,
    Color,
    /// Поле даты и времени: части по порядку (у поля — варианты текста, у разделителя — один)
    /// и значок выбора; `time` — `type=time`.
    DateTime {
        parts: Vec<DatePart>,
        time: bool,
    },
    /// `select` со всплывающим списком: тексты пунктов, номер выбранного и надпись поля
    /// (`MenuListSelectType::UpdateTextStyleInternal`).
    Menu {
        items: Vec<String>,
        selected: Option<usize>,
        label: String,
    },
    /// `select`-список: число видимых пунктов.
    List {
        size: u32,
    },
    /// Пункт списка.
    Option(String),
    /// Группа пунктов списка: подпись.
    OptGroup(String),
    /// `progress`, `meter`.
    Bar,
}

/// Часть поля даты и времени.
#[derive(Clone, PartialEq, Debug)]
pub enum DatePart {
    Text(String),
    /// Самый длинный из текстов задаёт ширину.
    Field(Vec<String>),
}

/// Неотрицательное целое HTML (`ParseHTMLNonNegativeInteger`).
fn integer(s: &str) -> Option<u32> {
    let s = s.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let s = s.strip_prefix('+').unwrap_or(s);
    let end = s
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(s.len());
    s[..end].parse().ok()
}

fn strip_collapse(s: &str) -> String {
    s.split([' ', '\t', '\n', '\x0c', '\r'])
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Число до и после запятой (Blink `CalculateRenderSize`); `None` — не число HTML.
fn render_size(s: &str) -> Option<(u32, u32)> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())?;
    if s.starts_with('+') || s.ends_with('.') || s.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let (negative, s) = match s.strip_prefix('-') {
        Some(r) => (1, r),
        None => (0, s),
    };
    let (mantissa, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (s, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let exp = exp - frac.len() as i32;
    let coefficient = format!("{int}{frac}");
    let digits = coefficient.trim_start_matches('0').len().max(1) as i32;
    if exp >= 0 {
        return Some((negative + digits as u32, 0));
    }
    let before = exp + digits;
    Some(if before > 0 {
        (negative + before as u32, (digits - before) as u32)
    } else {
        (negative + 1, (digits - before) as u32)
    })
}

/// `NumberInputType::GetSizeWithDecoration`.
fn number_chars(step: Option<&str>, min: Option<&str>, max: Option<&str>) -> Option<u32> {
    if step.is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return None;
    }
    let (min, max) = (render_size(min?)?, render_size(max?)?);
    let step = step.and_then(render_size).unwrap_or((1, 0));
    let before = min.0.max(max.0).max(step.0);
    let after = min.1.max(max.1).max(step.1);
    Some(before + after + u32::from(after > 0))
}

/// Надписи и шаблоны полей форм одного языка. Строки — `blink_strings.grd` (en-US) и
/// `translations/blink_strings_ru.xtb` (ru) Chromium 157: `IDS_FORM_SUBMIT_LABEL`,
/// `IDS_FORM_RESET_LABEL`, `IDS_FORM_FILE_BUTTON_LABEL`, `IDS_FORM_MULTIPLE_FILES_BUTTON_LABEL`,
/// `IDS_FORM_FILE_NO_FILE_LABEL`, `IDS_FORM_PLACEHOLDER_FOR_*_FIELD`, `IDS_FORM_INPUT_WEEK_TEMPLATE`.
/// Шаблоны даты и времени — короткие шаблоны ICU/CLDR (`LocaleICU::DateFormat`,
/// `TimeFormat`, `DateTimeFormatWithoutSeconds`): en-US «M/d/y», «h:mm a», «M/d/y, h:mm a»;
/// ru «dd.MM.y», «HH:mm», «dd.MM.y, HH:mm».
struct FormStrings {
    submit: &'static str,
    reset: &'static str,
    file: &'static str,
    files: &'static str,
    no_file: &'static str,
    /// Заполнители полей месяца, дня и года.
    month: &'static str,
    day: &'static str,
    year: &'static str,
    /// Порядок и разделитель даты: день первым, разделитель.
    day_first: bool,
    date_sep: &'static str,
    /// Часы 12-часовые с AM/PM.
    hour12: bool,
    /// Подпись недели (до номера).
    week: &'static str,
    /// Названия месяцев в поле `month`.
    months: &'static [&'static str],
}

const EN_US: FormStrings = FormStrings {
    submit: "Submit",
    reset: "Reset",
    file: "Choose File",
    files: "Choose Files",
    no_file: "No file chosen",
    month: "mm",
    day: "dd",
    year: "yyyy",
    day_first: false,
    date_sep: "/",
    hour12: true,
    week: "Week ",
    months: &[
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ],
};

const RU: FormStrings = FormStrings {
    submit: "Отправить",
    reset: "Сбросить",
    file: "Выберите файл",
    files: "Выбрать файлы",
    no_file: "Файл не выбран",
    month: "мм",
    day: "дд",
    year: "гггг",
    day_first: true,
    date_sep: ".",
    hour12: false,
    week: "Неделя ",
    // Шаблон месяца ru выводится из ICU неоднозначно («LLLL y г.»): остаётся en-US.
    months: EN_US.months,
};

/// Строки языка профиля по основному подтегу; незнакомый язык — en-US.
fn strings(language: &str) -> &'static FormStrings {
    match language.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase().as_str() {
        "ru" => &RU,
        _ => &EN_US,
    }
}

/// Части поля даты и времени; тексты и наибольшие значения —
/// `DateTimeEditElement::LayoutParameters`, `DateTimeFieldElement::MaximumWidth`.
fn date_parts(kind: &str, seconds: bool, l: &FormStrings) -> Vec<DatePart> {
    let text = |s: &str| DatePart::Text(s.into());
    let field = |s: &[&str]| DatePart::Field(s.iter().map(|s| s.to_string()).collect());
    let year = || field(&[l.year, "275760"]);
    let date = || {
        let (m, d) = (field(&[l.month, "12"]), field(&[l.day, "31"]));
        let (first, second) = if l.day_first { (d, m) } else { (m, d) };
        vec![first, text(l.date_sep), second, text(l.date_sep), year()]
    };
    let time = || {
        let hour = if l.hour12 { "12" } else { "23" };
        let mut v = vec![field(&["--", hour]), text(":"), field(&["--", "59"])];
        if seconds {
            v.extend([text(":"), field(&["--", "59"])]);
        }
        if l.hour12 {
            v.extend([text(" "), field(&["--", "AM", "PM"])]);
        }
        v
    };
    match kind {
        "date" => date(),
        "time" => time(),
        "datetime-local" => {
            let mut v = date();
            v.push(text(", "));
            v.extend(time());
            v
        }
        "month" => {
            let mut names = vec!["---------"];
            names.extend(l.months.iter().copied());
            vec![field(&names), text(" "), field(&["----", "275760"])]
        }
        _ => vec![text(l.week), field(&["--", "53"]), text(", "), field(&["----", "275760"])],
    }
}

/// Текст потомков элемента подряд.
fn text_content<T: LayoutTree + ?Sized>(t: &T, idx: u32, out: &mut String) {
    for c in t.children(idx) {
        match c {
            Child::Text(id) => out.push_str(t.text(id)),
            Child::Element(e) => text_content(t, e, out),
        }
    }
}

/// `HTMLOptionElement::DisplayLabel`: атрибут `label`, иначе текст без лишних пробелов.
fn option_label<T: LayoutTree + ?Sized>(t: &T, idx: u32) -> String {
    match t.attribute(idx, "label") {
        Some(l) if !l.is_empty() => l.into(),
        _ => {
            let mut s = String::new();
            text_content(t, idx, &mut s);
            strip_collapse(&s)
        }
    }
}

/// `select` показывает список, а не всплывающее меню (`HTMLSelectElement::UsesMenuList`):
/// `Err(size)` — меню.
fn list_size<T: LayoutTree + ?Sized>(t: &T, idx: u32) -> Option<u32> {
    let multiple = t.attribute(idx, "multiple").is_some();
    let attr = t.attribute(idx, "size");
    let size = attr.and_then(integer).unwrap_or(0);
    let menu = if multiple {
        attr.is_some() && size == 1
    } else {
        size <= 1
    };
    (!menu).then_some(if size == 0 { 4 } else { size })
}

/// Состояние поля, которое ведёт документ, а не атрибуты (HTML «dirty value flag»,
/// «selectedness»).
#[derive(Clone, Copy, Debug, Default)]
pub enum FieldState<'a> {
    /// Только атрибуты и текст (значение по умолчанию, `selected`).
    #[default]
    Attributes,
    /// Значение `input` или `textarea` (API `value`: набранное пользователем, заданное сценарием).
    Value(&'a str),
    /// Выбранные пункты `select` (элементы `option`) и выбор сброшен (`selectedIndex` = −1 у
    /// одиночного) — пусто.
    Selected(&'a [u32]),
}

/// Поле формы по элементу и атрибутам (`LayoutTree::control` по умолчанию): значения — из
/// атрибутов и текста, надписи — на языке профиля (`LayoutTree::language`).
pub fn control_by_element<T: LayoutTree + ?Sized>(t: &T, idx: u32) -> Option<Control> {
    control_with(t, idx, FieldState::Attributes)
}

/// Подсказка `input` без переводов строк (`TextControlElement::StrippedPlaceholder`).
fn stripped_placeholder(s: &str) -> String {
    s.chars().filter(|&c| c != '\n' && c != '\r').collect()
}

/// Поле формы по элементу, атрибутам и состоянию `state` (у [`control_by_element`] — атрибуты).
pub fn control_with<T: LayoutTree + ?Sized>(t: &T, idx: u32, state: FieldState<'_>) -> Option<Control> {
    if !t.is_html_element(idx) {
        return None;
    }
    let attr = |n: &str| t.attribute(idx, n);
    let own = |n: &str| attr(n).unwrap_or_default().to_string();
    let l = strings(t.language());
    Some(match t.local_name(idx) {
        "input" => {
            let kind = own("type").to_ascii_lowercase();
            match kind.as_str() {
                "hidden" | "image" => return None,
                "checkbox" | "radio" => Control::Check,
                "range" => Control::Range,
                "color" => Control::Color,
                "file" => Control::File {
                    button: if attr("multiple").is_some() {
                        l.files.into()
                    } else {
                        l.file.into()
                    },
                    label: l.no_file.into(),
                },
                "submit" | "reset" | "button" => Control::Button(match attr("value") {
                    Some(v) => v.into(),
                    None if kind == "submit" => l.submit.into(),
                    None if kind == "reset" => l.reset.into(),
                    None => String::new(),
                }),
                "date" | "time" | "datetime-local" | "month" | "week" => {
                    let step = attr("step").and_then(|s| s.parse::<f64>().ok());
                    let seconds = step.is_some_and(|s| s > 0.0 && s % 60.0 != 0.0);
                    Control::DateTime {
                        parts: date_parts(&kind, seconds, l),
                        time: kind == "time",
                    }
                }
                _ => {
                    let number = (kind == "number")
                        .then(|| number_chars(attr("step"), attr("min"), attr("max")))
                        .flatten();
                    let value = match state {
                        FieldState::Value(v) => v.to_string(),
                        _ => own("value"),
                    };
                    // `PlaceholderShouldBeVisible`: значение пусто, подсказка — нет.
                    let hint = stripped_placeholder(attr("placeholder").unwrap_or_default());
                    let placeholder = value.is_empty() && !hint.is_empty();
                    Control::Text {
                        // У `number` атрибут `size` не действует.
                        chars: match kind.as_str() {
                            "number" => number,
                            _ => attr("size").and_then(integer),
                        },
                        spin: number.is_some(),
                        text: if placeholder { hint } else { value },
                        placeholder,
                        secure: kind == "password",
                    }
                }
            }
        }
        "textarea" => {
            let mut text = String::new();
            match state {
                FieldState::Value(v) => text.push_str(v),
                _ => text_content(t, idx, &mut text),
            }
            let size = |n, d| attr(n).and_then(integer).filter(|&v| v > 0).unwrap_or(d);
            let placeholder = text.is_empty() && attr("placeholder").is_some_and(|p| !p.is_empty());
            Control::TextArea {
                cols: size("cols", 20),
                rows: size("rows", 2),
                text: if placeholder { own("placeholder") } else { text },
                placeholder,
            }
        }
        "button" => Control::NativeButton,
        "progress" | "meter" => Control::Bar,
        "select" => match list_size(t, idx) {
            Some(size) => Control::List { size },
            None => menu(t, idx, state),
        },
        "option" if in_select(t, idx) => Control::Option(option_label(t, idx)),
        "optgroup" if in_select(t, idx) => Control::OptGroup(own("label")),
        _ => return None,
    })
}

fn in_select<T: LayoutTree + ?Sized>(t: &T, mut idx: u32) -> bool {
    while let Some(p) = t.parent(idx) {
        match t.local_name(p) {
            "select" => return true,
            "optgroup" => idx = p,
            _ => return false,
        }
    }
    false
}

/// `MenuListIntrinsicInlineSize`: тексты пунктов с отступом группы
/// (`TextIndentedToRespectGroupLabel`); выбранный — из состояния `state`, по атрибутам —
/// последний с `selected`, иначе первый без `disabled`. Надпись поля
/// (`UpdateTextStyleInternal`): у `multiple` с одним выбранным — он, иначе «N selected»;
/// у одиночного — выбранный; без пробелов по краям.
fn menu<T: LayoutTree + ?Sized>(t: &T, idx: u32, state: FieldState<'_>) -> Control {
    fn walk<T: LayoutTree + ?Sized>(t: &T, idx: u32, indent: &str, out: &mut Vec<(String, u32)>) {
        for c in t.children(idx) {
            let Child::Element(e) = c else { continue };
            match t.local_name(e) {
                "option" => out.push((format!("{indent}{}", option_label(t, e)), e)),
                "optgroup" => walk(t, e, "    ", out),
                _ => walk(t, e, indent, out),
            }
        }
    }
    let mut v = Vec::new();
    walk(t, idx, "", &mut v);
    let multiple = t.attribute(idx, "multiple").is_some();
    let picked: Vec<usize> = match state {
        FieldState::Selected(els) => (0..v.len()).filter(|&i| els.contains(&v[i].1)).collect(),
        _ => (0..v.len())
            .filter(|&i| t.attribute(v[i].1, "selected").is_some())
            .collect(),
    };
    let selected = match state {
        FieldState::Selected(_) => picked.last().copied(),
        _ => picked.last().copied().or_else(|| {
            v.iter()
                .position(|(_, e)| t.attribute(*e, "disabled").is_none())
        }),
    };
    let label = if multiple && picked.len() != 1 {
        // `MultipleOptionsSelectedText`.
        format!("{} selected", picked.len())
    } else {
        let shown = if multiple { picked.first().copied() } else { selected };
        // `StripWhiteSpace` (`IsSpaceOrNewline`): ASCII-пробелы, выше — класс направления
        // Unicode `WS`.
        let space = |c: char| {
            matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\u{1680}' | '\u{2000}'..='\u{200a}'
                | '\u{2028}' | '\u{205f}' | '\u{3000}')
        };
        shown.map_or("", |i| v[i].0.trim_matches(space)).to_string()
    };
    let mut items: Vec<String> = v.iter().map(|(s, _)| s.clone()).collect();
    if multiple {
        // `MultipleOptionsSelectedText`.
        items.push(format!("{} selected", v.len()));
    }
    Control::Menu { items, selected, label }
}

/// Текст поля для отрисовки ([`BoxTree::field_text`]): начало и базовая линия — от рамки бокса.
pub(crate) struct FieldText {
    pub text: String,
    pub style: Arc<ComputedStyle>,
    pub x: f32,
    pub baseline: f32,
    pub width: LayoutUnit,
}

impl FieldText {
    /// Текст поля бокса с рамкой в `origin` (координаты документа) одним отрезком; сдвигает и
    /// отсекает его `scrollers` содержимого поля.
    pub(crate) fn geom(
        self,
        origin: crate::PhysicalOffset,
        scrollers: crate::Scrollers,
        chain: &crate::text_decoration::Chain,
    ) -> crate::TextGeom {
        let run = crate::paint::Run::whole(
            &self.text,
            origin.left + LayoutUnit::from_f32(self.x),
            origin.top + LayoutUnit::from_f32(self.baseline),
            self.width,
        );
        crate::TextGeom {
            frags: Vec::new(),
            scrollers,
            lines: chain.whole(self.width, &self.style),
            style: self.style,
            text: self.text.into(),
            runs: vec![run],
        }
    }
}

/// Нижний край для базовой линии строки у бокса без неё (`InlineBlockBaselineEdge`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Margin,
    Border,
    Content,
}

/// Поле формы бокса.
pub(crate) struct Form {
    pub control: Control,
    /// `HasEffectiveAppearance`.
    auto: bool,
    /// `field-sizing: fixed` (`ApplyControlFixedSize`).
    fixed: bool,
    pub edge: Edge,
    /// Стиль `::placeholder`, если поле показывает подсказку.
    pub placeholder: Option<Arc<ComputedStyle>>,
}

/// Собственный размер содержимого и базовая линия внутренней строки.
struct Natural {
    width: f32,
    height: f32,
    line: Baseline,
}

enum Baseline {
    None,
    /// Подъём строки от верха содержимого.
    Top(f32),
    /// Высота строки по центру содержимого и её подъём.
    Center(f32, f32),
    /// `input type=color`: низ образца.
    Swatch,
}

impl Form {
    pub fn new(control: Control, cs: &ComputedStyle) -> Self {
        let auto = !matches!(
            cs.get(PropertyId::Appearance),
            Some(Value::Ident(ValueId::None))
        );
        let fixed = !matches!(
            cs.get(PropertyId::FieldSizing),
            Some(Value::Ident(ValueId::Content))
        );
        let edge = match control {
            Control::Range => Edge::Border,
            Control::Check if auto => Edge::Border,
            Control::Button(_) | Control::NativeButton => Edge::Content,
            _ => Edge::Margin,
        };
        Form {
            control,
            auto,
            fixed,
            edge,
            placeholder: None,
        }
    }

    /// Стиль подсказки (`style` — `::placeholder` хозяина) у поля, которое её показывает.
    pub fn with_placeholder(mut self, style: impl FnOnce() -> Arc<ComputedStyle>) -> Self {
        if matches!(
            self.control,
            Control::Text { placeholder: true, .. } | Control::TextArea { placeholder: true, .. }
        ) {
            self.placeholder = Some(style());
        }
        self
    }

    /// Строчный `display` остаётся строчным боксом (Blink `base_checkable_input_type.cc`):
    /// `checkbox`, `radio` при `appearance: none`; с видом темы `display` уже стал
    /// `inline-block`. У `meter` и `progress` тень блочная (block-in-inline) — они атомарные.
    pub fn inline_when_none(&self) -> bool {
        !self.auto && matches!(self.control, Control::Check)
    }

    /// Бокс без детей дерева: размер задаёт поле.
    pub fn is_leaf(&self) -> bool {
        match &self.control {
            Control::Button(s) => s.is_empty(),
            Control::TextArea { .. }
            | Control::NativeButton
            | Control::List { .. }
            | Control::Option(_)
            | Control::OptGroup(_) => false,
            _ => true,
        }
    }

    /// Дети дерева в раскладке не участвуют (содержимое — тень агента).
    pub fn hides_children(&self) -> bool {
        !matches!(
            self.control,
            Control::NativeButton | Control::List { .. } | Control::OptGroup(_)
        )
    }

    /// Сгенерированный текст бокса.
    pub fn text(&self) -> Option<&str> {
        match &self.control {
            Control::Button(s) | Control::Option(s) => Some(s),
            Control::TextArea { text, .. } => Some(text),
            _ => None,
        }
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    }

    /// `ShouldIgnoreOverflowPropertyForInlineBlockBaseline`.
    pub fn ignores_overflow(&self) -> bool {
        matches!(self.control, Control::Button(_) | Control::NativeButton)
    }

    /// `width: auto` блочного уровня — по содержимому (`LayoutBox::AutoWidthShouldFitContent`).
    pub fn fits_content(&self) -> bool {
        !matches!(
            self.control,
            Control::Bar | Control::Option(_) | Control::OptGroup(_)
        )
    }

    /// `display: contents` ведёт себя как `none` (CSS Display 3, приложение B).
    pub fn no_contents(&self) -> bool {
        !matches!(
            self.control,
            Control::NativeButton | Control::Option(_) | Control::OptGroup(_)
        )
    }

    /// Процентная ширина сжимается до минимума (`ContentMinimumInlineSize`: `IsTextControl`,
    /// `select`, `type=file` при `ApplyControlFixedSize` и ползунок). Поля даты и времени —
    /// `MultipleFieldsTemporalInputTypeView`, обычный блок, не `IsTextControl`.
    fn compressible(&self) -> bool {
        match self.control {
            Control::Range => true,
            Control::Text { .. }
            | Control::TextArea { .. }
            | Control::File { .. }
            | Control::Menu { .. }
            | Control::List { .. } => self.fixed,
            _ => false,
        }
    }
}

/// Шрифты, у которых `avgCharWidth` неверен (`kFontFamiliesWithInvalidCharWidth`,
/// `layout_text_control.cc`).
const INVALID_AVG: [&str; 34] = [
    "American Typewriter",
    "Arial Hebrew",
    "Chalkboard",
    "Cochin",
    "Corsiva Hebrew",
    "Courier",
    "Euphemia UCAS",
    "Geneva",
    "Gill Sans",
    "Hei",
    "Helvetica",
    "Hoefler Text",
    "InaiMathi",
    "Kai",
    "Lucida Grande",
    "Marker Felt",
    "Monaco",
    "Mshtakan",
    "New Peninim MT",
    "Osaka",
    "Raanana",
    "STHeiti",
    "Symbol",
    "Times",
    "Apple Braille",
    "Apple LiGothic",
    "Apple LiSung",
    "Apple Symbols",
    "AppleGothic",
    "AppleMyungjo",
    "#GungSeo",
    "#HeadLineA",
    "#PCMyungjo",
    "#PilGi",
];

impl<T: LayoutTree> BoxTree<'_, T> {
    fn text_w(&self, s: &str, cs: &ComputedStyle) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        self.measure.width(s, cs).to_f32()
    }

    /// Ширина строки поля с размером по содержимому: текст и его `text-indent` (процент — от нуля);
    /// `first` — первая строка, остальные — после принудительного разрыва.
    fn line_w(&self, s: &str, cs: &ComputedStyle, first: bool) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let indent = text_indent(cs, first, !first, LayoutUnit::ZERO);
        self.text_w(s, cs) + indent.to_f32()
    }

    /// Средняя и наибольшая ширина знака (`GetAvgCharWidth`, `HasValidAvgCharWidth`); средняя
    /// неверна — ширина «0», наибольшей нет.
    fn char_widths(&self, cs: &ComputedStyle) -> (f32, f32) {
        let zero = self.text_w("0", cs);
        match self.measure.char_widths(cs) {
            Some((avg, max))
                if !(zero > 0.0 && avg > self.measure.plain_width("0", cs) * 1.7)
                    && families(cs)
                        .first()
                        .is_some_and(|f| !INVALID_AVG.contains(&f.as_str())) =>
            {
                (avg.max(avg.round()), max)
            }
            _ => (zero, 0.0),
        }
    }

    /// Высота строки и подъём базовой линии в ней.
    fn line_box(&self, cs: &ComputedStyle, height: LayoutUnit) -> (f32, f32) {
        let f = self.measure.metrics(cs);
        let half = crate::inline::half_leading(height, f, self.measure.layout_zoom());
        (height.to_f32(), (f.ascent + half).to_f32())
    }

    /// Строка внутреннего редактора `input` (`TextControlInnerEditorElement::CreateInnerEditorStyle`):
    /// `line-height` не меньше шрифта и сбрасывается у поля выше строки.
    fn editor_line(&self, cs: &ComputedStyle, s: &Style) -> (f32, f32) {
        let f = self.measure.metrics(cs);
        let lh = self.line_height(cs, f);
        let computed = lh.to_f32().trunc();
        let taller = match cs.get(PropertyId::Height) {
            Some(Value::Numeric(v, Unit::Length("px"))) => *v as f32 > computed,
            _ => crate::replaced::has_percent(s.size.height),
        };
        let normal = matches!(convert::line_height(cs), LineHeight::Normal)
            || convert::font_size(cs) >= computed
            || taller;
        self.line_box(cs, if normal { f.line_spacing } else { lh })
    }

    fn natural(&self, n: usize, f: &Form) -> Natural {
        let (cs, s) = (self.cs(n), &self.nodes[n].style);
        let font = self.measure.metrics(cs);
        let font_h = (font.ascent + font.descent).to_f32();
        let none = |width, height| Natural {
            width,
            height,
            line: Baseline::None,
        };
        match &f.control {
            Control::Text { chars, spin, text, .. } => {
                let (h, ascent) = self.editor_line(cs, s);
                let width = if f.fixed {
                    let (avg, max) = self.char_widths(cs);
                    let count = chars.filter(|&c| c > 0).unwrap_or(20) as f32;
                    (avg * count + (max - avg).max(0.0)).ceil()
                        + if *spin && f.auto { theme::SPIN } else { 0.0 }
                } else {
                    self.line_w(text, cs, true).max(theme::CARET)
                };
                Natural {
                    width,
                    height: h,
                    line: Baseline::Center(h, ascent),
                }
            }
            Control::TextArea { cols, rows, text, .. } => {
                let lh = self.line_height(cs, font);
                let (h, ascent) = self.line_box(cs, lh);
                if f.fixed {
                    let modes = convert::scrollbar_modes(cs);
                    let bar = convert::scrollbar_thickness(cs, self.tree.scrollbars()).to_f32();
                    let on = |yes: bool| if yes { bar } else { 0.0 };
                    use crate::scrollbar::Mode;
                    Natural {
                        width: (self.char_widths(cs).0 * *cols as f32).ceil()
                            + on(matches!(modes.y, Mode::AlwaysOn | Mode::Auto)),
                        height: h * *rows as f32 + on(modes.x == Mode::AlwaysOn),
                        line: Baseline::Top(ascent),
                    }
                } else {
                    let w = text.split('\n').enumerate().map(|(i, l)| self.line_w(l, cs, i == 0));
                    Natural {
                        width: w.fold(theme::CARET, f32::max),
                        height: h * text.split('\n').count() as f32,
                        line: Baseline::Top(ascent),
                    }
                }
            }
            // `HasLineIfEmpty` у надписи.
            Control::Button(_) => {
                let (h, ascent) = self.line_box(cs, self.line_height(cs, font));
                Natural {
                    width: 0.0,
                    height: h,
                    line: Baseline::Center(h, ascent),
                }
            }
            Control::File { button, label } => {
                let (bw, bh) = theme::FILE_BUTTON;
                let wide = self.text_w(label, cs) + self.text_w(button, cs) + bw + theme::FILE_GAP;
                let width = wide.max(theme::FILE_CHARS * self.text_w("0", cs)).ceil();
                // Строка надписи и кнопка на общей базовой линии.
                let (h, ascent) = self.line_box(cs, self.line_height(cs, font));
                let (b, below) = (
                    font.ascent.to_f32() + bh / 2.0,
                    font.descent.to_f32() + bh / 2.0,
                );
                let top = ascent.max(b);
                Natural {
                    width,
                    height: top + (h - ascent).max(below),
                    line: Baseline::Top(top),
                }
            }
            Control::Range => none(theme::TRACK, theme::THUMB),
            Control::Check if f.auto => none(theme::CHECK, theme::CHECK),
            Control::Color => Natural {
                width: 0.0,
                height: 0.0,
                line: Baseline::Swatch,
            },
            Control::DateTime { parts, time } => {
                let mut w = 0.0;
                for p in parts {
                    // `ComputeTextWidth` — без округления; округляется сумма.
                    let tw = |s: &str| self.measure.text_width(s, cs);
                    w += match p {
                        DatePart::Text(s) => tw(s),
                        // Отступ полей по 1px (`input_multiple_fields.css`).
                        DatePart::Field(v) => v.iter().map(|s| tw(s)).fold(0.0, f32::max) + 2.0,
                    };
                }
                let em = convert::font_size(cs);
                let (lh, ascent) = self.line_box(cs, self.line_height(cs, font));
                // Отступ `::-webkit-datetime-edit-fields-wrapper` — `1px 0`.
                let inner = lh + 2.0;
                let (side, pad, margin) = if *time {
                    theme::PICKER_TIME
                } else {
                    theme::PICKER
                };
                let picker = side * em + pad;
                Natural {
                    width: w.ceil() + picker + margin,
                    height: inner.max(picker),
                    line: Baseline::Center(inner, ascent + 1.0),
                }
            }
            Control::Menu { items, selected, .. } => {
                let width = if f.fixed {
                    let w = items.iter().map(|s| self.text_w(s, cs));
                    w.fold(0.0, f32::max).ceil()
                } else {
                    let s = selected.and_then(|i| items.get(i));
                    s.map_or(0.0, |s| self.line_w(s.trim_start(), cs, true))
                };
                if f.auto {
                    let h = font_h + 2.0 * theme::MENU_BLOCK;
                    Natural {
                        width: width + theme::MENU_START + theme::MENU_END,
                        height: h,
                        line: Baseline::Center(h, theme::MENU_BLOCK + font.ascent.to_f32()),
                    }
                } else {
                    let (h, ascent) = self.line_box(cs, self.line_height(cs, font));
                    Natural {
                        width,
                        height: h,
                        line: Baseline::Center(h, ascent),
                    }
                }
            }
            _ => none(0.0, 0.0),
        }
    }

    /// Раскладка листа размером `natural` (содержимое).
    fn sized(
        &self,
        style: &Style,
        i: LayoutInput,
        natural: Size<f32>,
        shrink: bool,
    ) -> LayoutOutput {
        let mut out = compute_leaf_layout(i, style, resolve, |known, _| Size {
            width: known.width.unwrap_or(natural.width),
            height: known.height.unwrap_or(natural.height),
        });
        // `ContentMinimumInlineSize` (block_node.cc): процент в `width` без основы — по основе 0,
        // max-content — собственная ширина; `ComputeMinAndMaxContentContributionInternal`: процент
        // в `max-width` не ограничивает, в `min-width` — от нуля. Определённое место без основы —
        // `fit-content` от обоих вкладов, как в `replaced::compute`.
        if shrink
            && i.sizing_mode == SizingMode::InherentSize
            && i.known_dimensions.width.is_none()
            && i.parent_size.width.is_none()
            && crate::replaced::has_percent(style.size.width)
        {
            let bp = (style.padding.resolve_or_zero(None, resolve)
                + style.border.resolve_or_zero(None, resolve))
            .sum_axes()
            .width;
            let add = if style.box_sizing == taffy::BoxSizing::ContentBox {
                bp
            } else {
                0.0
            };
            let len = |d: taffy::Dimension, basis: Option<f32>| {
                let v: Option<f32> = d.maybe_resolve(basis, resolve);
                v.map(|v| (v + add).max(bp))
            };
            let floor = len(style.min_size.width.into(), Some(0.0)).unwrap_or(bp);
            let cap = len(style.max_size.width.into(), None).unwrap_or(f32::INFINITY);
            let min = len(style.size.width, Some(0.0))
                .unwrap_or(bp)
                .min(cap)
                .max(floor);
            let max = out.size.width.max(floor);
            out.size.width = match i.available_space.width {
                AvailableSpace::MinContent => min,
                AvailableSpace::Definite(a) => max.min(a).max(min),
                AvailableSpace::MaxContent => max,
            };
        }
        out
    }

    /// Раскладка листа-поля `n`.
    pub(crate) fn form_leaf(&mut self, n: usize, i: LayoutInput) -> LayoutOutput {
        let node = &self.nodes[n];
        let form = node.form.as_deref().expect("поле формы");
        let natural = self.natural(n, form);
        let size = Size {
            width: natural.width,
            height: natural.height,
        };
        let mut out = self.sized(&node.style, i, size, form.compressible());
        let b = self.first_baseline(n, i, out.size.height, &natural.line);
        out.baselines.first = b;
        out.baselines.last = b;
        out
    }

    fn first_baseline(
        &self,
        n: usize,
        i: LayoutInput,
        height: f32,
        line: &Baseline,
    ) -> Option<f32> {
        let s = &self.nodes[n].style;
        let bp = s.padding.resolve_or_zero(i.parent_size.width, resolve)
            + s.border.resolve_or_zero(i.parent_size.width, resolve);
        let content = (height - bp.top - bp.bottom).max(0.0);
        match *line {
            Baseline::None => None,
            Baseline::Top(a) => Some(bp.top + a),
            // Центрирование по поперечной оси — в `LayoutUnit`, деление отбрасывает дробь.
            Baseline::Center(h, a) => {
                Some(bp.top + (LayoutUnit::from_f32_round(content - h) / 2).to_f32() + a)
            }
            Baseline::Swatch => {
                let (pad, border) = theme::SWATCH;
                Some(bp.top + pad + (content - 2.0 * pad).max(border))
            }
        }
    }

    /// Текст поля-листа `n` для отрисовки: внутренний редактор `input` (значение или подсказка
    /// на общей базовой линии, Blink `HandleTextControlPlaceholder`; у `type=password` —
    /// `-webkit-text-security: disc`, `LayoutText::TransformAndSecureOriginalText`) и надпись
    /// `select` (`MenuListInnerElement`). Текст начинается у поля содержимого (у списка — после
    /// внутреннего отступа темы) и выравнивается по `text-align` в оставшемся месте.
    pub(crate) fn field_text(&self, n: usize) -> Option<FieldText> {
        let node = &self.nodes[n];
        let form = node.form.as_deref()?;
        let crate::boxes::Kind::Element { cs, .. } = &node.kind else {
            return None;
        };
        let (text, start, end) = match &form.control {
            Control::Text {
                text,
                spin,
                placeholder,
                secure,
                ..
            } => {
                let spin = if *spin && form.auto { theme::SPIN } else { 0.0 };
                let text = if *secure && !*placeholder {
                    // `uchar::kBullet`.
                    "\u{2022}".repeat(text.chars().count())
                } else {
                    text.clone()
                };
                (text, 0.0, spin)
            }
            Control::Menu { label, .. } if form.auto => {
                (label.clone(), theme::MENU_START, theme::MENU_END)
            }
            Control::Menu { label, .. } => (label.clone(), 0.0, 0.0),
            _ => return None,
        };
        if text.is_empty() {
            return None;
        }
        let style = form.placeholder.clone().unwrap_or_else(|| cs.clone());
        let width = self.measure.width(&text, &style);
        let l = &node.layout;
        let content_w = l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right;
        let content_h = l.size.height - l.padding.top - l.padding.bottom - l.border.top - l.border.bottom;
        let rtl = convert::direction(&style) == taffy::Direction::Rtl;
        let (lead, trail) = if rtl { (end, start) } else { (start, end) };
        let area = LayoutUnit::from_f32((content_w - lead - trail).max(0.0));
        // Строка внутреннего блока поля — первая и единственная; отступ сдвигает только LTR.
        let indent = text_indent(&style, true, false, area);
        let shift = crate::inline::align_offset(convert::text_align(&style), rtl, area - width - indent)
            + if rtl { LayoutUnit::ZERO } else { indent };
        let top = l.border.top + l.padding.top;
        let baseline = match self.natural(n, form).line {
            Baseline::Top(a) => top + a,
            Baseline::Center(h, a) => {
                top + (LayoutUnit::from_f32_round(content_h - h) / 2).to_f32() + a
            }
            Baseline::None | Baseline::Swatch => return None,
        };
        Some(FieldText {
            text,
            style,
            x: l.border.left + l.padding.left + lead + shift.to_f32(),
            baseline,
            width,
        })
    }

    /// Раскладка `textarea` и списка: внешний размер — как у листа (полосы прокрутки уже в
    /// собственном размере), затем содержимое при нём.
    pub(crate) fn form_box(&mut self, n: usize, i: LayoutInput) -> LayoutOutput {
        let form = self.nodes[n].form.take().expect("поле формы");
        let mut style = self.nodes[n].style.clone();
        style.overflow = taffy::Point {
            x: taffy::Overflow::Visible,
            y: taffy::Overflow::Visible,
        };
        let (size, line) = match form.control {
            Control::List { size } => (self.list_size(n, i, size), Baseline::None),
            _ => {
                let m = self.natural(n, &form);
                let size = Size {
                    width: m.width,
                    height: m.height,
                };
                (size, m.line)
            }
        };
        let mut out = self.sized(&style, i, size, form.compressible());
        if i.run_mode == RunMode::PerformLayout {
            let inner = LayoutInput {
                known_dimensions: out.size.map(Some),
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                ..i
            };
            let id = NodeId::from(n);
            if self.nodes[n].ifc {
                out = self.ifc(n, inner, None);
            } else if !self.nodes[n].children.is_empty() {
                out = taffy::compute_block_layout(self, id, inner, None);
            } else {
                out = compute_leaf_layout(inner, &self.nodes[n].style, resolve, |_, _| Size::ZERO);
            }
        }
        if out.baselines.first.is_none() {
            out.baselines.first = self.first_baseline(n, i, out.size.height, &line);
        }
        self.nodes[n].form = Some(form);
        out
    }

    /// `ListBoxItemBlockSize` × число пунктов; ширина — содержимого и полосы.
    fn list_size(&mut self, n: usize, i: LayoutInput, count: u32) -> Size<f32> {
        let font = self.measure.metrics(self.cs(n));
        let empty = (font.ascent + font.descent).to_f32() + 1.0;
        let (mut item, mut width) = (0.0f32, 0.0f32);
        let mut any = false;
        // Подпись группы — анонимный блок; у самой группы размер не берётся.
        let mut stack: Vec<usize> = self.nodes[n].children.clone();
        while let Some(c) = stack.pop() {
            if self.is_out_of_flow(c) || self.nodes[c].style.display == Display::None {
                continue;
            }
            let group = self.nodes[c]
                .form
                .as_deref()
                .is_some_and(|f| matches!(f.control, Control::OptGroup(_)));
            let out = self.compute_node(
                NodeId::from(c),
                LayoutInput {
                    known_dimensions: Size::NONE,
                    available_space: Size {
                        width: AvailableSpace::MaxContent,
                        height: AvailableSpace::MaxContent,
                    },
                    parent_size: Size::NONE,
                    run_mode: RunMode::ComputeSize,
                    sizing_mode: SizingMode::InherentSize,
                    axis: RequestedAxis::Both,
                    ..i
                },
                None,
            );
            let m = self.nodes[c].style.margin.resolve_or_zero(None, resolve);
            width = width.max(out.size.width + m.left + m.right);
            if group {
                stack.extend(self.nodes[c].children.clone());
            } else {
                item = item.max(out.size.height);
                any = true;
            }
        }
        let s = &self.nodes[n].style;
        let bar = |o: taffy::Overflow| {
            if o == taffy::Overflow::Scroll {
                s.scrollbar_width
            } else {
                0.0
            }
        };
        Size {
            width: width + bar(s.overflow.y),
            height: if any { item } else { empty } * count as f32,
        }
    }

    /// Сдвиг содержимого кнопки `n` с раскладкой `out` по центру (`ButtonLayoutAlgorithm`: безопасное
    /// `align-content: center` у блочного контейнера).
    pub(crate) fn button_shift(
        &mut self,
        n: usize,
        i: LayoutInput,
        out: &LayoutOutput,
    ) -> Option<f32> {
        let node = &self.nodes[n];
        let button = node
            .form
            .as_deref()
            .is_some_and(|f| matches!(f.control, Control::Button(_) | Control::NativeButton));
        if !button
            || node.children.is_empty()
            || !matches!(node.style.display, Display::Block | Display::FlowRoot)
            || (i.known_dimensions.height.is_none()
                && (i.sizing_mode == SizingMode::ContentSize
                    || node.style.size.height.is_auto() && node.style.min_size.height.is_auto()))
        {
            return None;
        }
        let natural = self.compute_node(
            NodeId::from(n),
            LayoutInput {
                known_dimensions: Size {
                    width: Some(out.size.width),
                    height: None,
                },
                available_space: Size {
                    width: AvailableSpace::Definite(out.size.width),
                    height: AvailableSpace::MaxContent,
                },
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::ContentSize,
                axis: RequestedAxis::Both,
                ..i
            },
            None,
        );
        Some(((out.size.height - natural.size.height) / 2.0).max(0.0))
    }
}
