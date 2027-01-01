//! CDP `Accessibility`: дерево доступности документа, как его строит Blink
//! (`third_party/blink/renderer/modules/accessibility`: `AXNodeObject`, `AXObject`,
//! `AXObjectCacheImpl`; выдача — `inspector_type_builder_helper.cc`).
//!
//! Две фазы. [`collect`] читает плоское дерево, стили и состояние полей в снимок обычных данных;
//! [`Ax`] считает по снимку роли, причины пропуска, включение в дерево, имена и описания, к
//! движку не обращаясь. Код страницы не исполняется, дерево страницы не меняется; пока домен не
//! вызван, ничего не считается.
//!
//! Роли — из AAM-правил Blink, а не из `mcp/src/aria.rs`: там правила Playwright.

mod names;

use self::names::{Limits, Ready, Walk, joined};
use crate::Page;
use crate::snapshot::NodeRefs;
use std::collections::{HashMap, HashSet};
use untra_bindings::{
    DocumentMethods, DocumentReadyState, ElementMethods, HTMLAnchorElementMethods,
    HTMLAreaElementMethods, HTMLImageElementMethods, HTMLInputElementMethods,
    HTMLLabelElementMethods, NodeMethods, ShadowRootMethods,
};
use untra_dom::{
    ContentOf, Dom, FieldState, Node, NodeKind, css_content_text, flat_tree, inspector,
};
use untra_js::{Gc, Root, Scope};
use untra_js_core::glue;

/// «Нет узла» в индексах снимка.
const NONE: usize = usize::MAX;
/// Blink `TextFromDescendants`: предел посещённых узлов.
const MAX_VISITED: usize = 100;
/// Предел вложенности имён: узел глубже не даёт имени ничего. У Blink предела нет, его держит стек.
const MAX_DEPTH: usize = 512;

macro_rules! roles {
    ($($name:ident = $num:literal $aria:literal,)*) => {
        /// Роль Blink (`ax::mojom::Role`).
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum AxRole {
            $($name,)*
        }

        impl AxRole {
            const ALL: &'static [AxRole] = &[$(AxRole::$name,)*];

            /// Номер роли (`chromeRole`).
            pub fn number(self) -> u32 {
                match self {
                    $(AxRole::$name => $num,)*
                }
            }

            fn names(self) -> (&'static str, &'static str) {
                match self {
                    $(AxRole::$name => (stringify!($name), $aria),)*
                }
            }
        }
    };
}

// Внутреннее имя, номер (`ax_enums.mojom`), роль ARIA (`InternalRoleToAriaRole`). У роли ARIA с
// несколькими внутренними первая по порядку — та, в которую её переводит `role=`.
roles! {
    None = 0 "none",
    Abbr = 1 "",
    Alert = 2 "alert",
    AlertDialog = 3 "alertdialog",
    Application = 4 "application",
    Article = 5 "article",
    Audio = 6 "",
    Banner = 7 "banner",
    Blockquote = 8 "blockquote",
    Button = 9 "button",
    Canvas = 10 "",
    Caption = 11 "caption",
    Cell = 13 "cell",
    CheckBox = 14 "checkbox",
    Code = 16 "code",
    ColorWell = 17 "",
    Column = 18 "",
    ColumnHeader = 19 "columnheader",
    ComboBoxGrouping = 20 "combobox",
    ComboBoxMenuButton = 21 "combobox",
    ComboBoxSelect = 209 "combobox",
    Complementary = 22 "complementary",
    Comment = 23 "comment",
    ContentDeletion = 24 "deletion",
    ContentInsertion = 25 "insertion",
    ContentInfo = 26 "contentinfo",
    Date = 27 "",
    DateTime = 28 "",
    Definition = 29 "definition",
    DescriptionList = 30 "",
    Group = 93 "group",
    Details = 34 "group",
    Dialog = 35 "dialog",
    DisclosureTriangle = 37 "",
    DisclosureTriangleGrouped = 210 "",
    DocAbstract = 38 "doc-abstract",
    DocAcknowledgments = 39 "doc-acknowledgments",
    DocAfterword = 40 "doc-afterword",
    DocAppendix = 41 "doc-appendix",
    DocBackLink = 42 "doc-backlink",
    DocBiblioEntry = 43 "doc-biblioentry",
    DocBibliography = 44 "doc-bibliography",
    DocBiblioRef = 45 "doc-biblioref",
    DocChapter = 46 "doc-chapter",
    DocColophon = 47 "doc-colophon",
    DocConclusion = 48 "doc-conclusion",
    DocCover = 49 "doc-cover",
    DocCredit = 50 "doc-credit",
    DocCredits = 51 "doc-credits",
    DocDedication = 52 "doc-dedication",
    DocEndnote = 53 "doc-endnote",
    DocEndnotes = 54 "doc-endnotes",
    DocEpigraph = 55 "doc-epigraph",
    DocEpilogue = 56 "doc-epilogue",
    DocErrata = 57 "doc-errata",
    DocExample = 58 "doc-example",
    DocFootnote = 59 "doc-footnote",
    DocForeword = 60 "doc-foreword",
    DocGlossary = 61 "doc-glossary",
    DocGlossRef = 62 "doc-glossref",
    DocIndex = 63 "doc-index",
    DocIntroduction = 64 "doc-introduction",
    DocNoteRef = 65 "doc-noteref",
    DocNotice = 66 "doc-notice",
    DocPageBreak = 67 "doc-pagebreak",
    DocPageFooter = 68 "doc-pagefooter",
    DocPageHeader = 69 "doc-pageheader",
    DocPageList = 70 "doc-pagelist",
    DocPart = 71 "doc-part",
    DocPreface = 72 "doc-preface",
    DocPrologue = 73 "doc-prologue",
    DocPullquote = 74 "doc-pullquote",
    DocQna = 75 "doc-qna",
    DocSubtitle = 76 "doc-subtitle",
    DocTip = 77 "doc-tip",
    DocToc = 78 "doc-toc",
    Document = 79 "document",
    EmbeddedObject = 80 "",
    Emphasis = 81 "emphasis",
    Feed = 82 "feed",
    Figcaption = 83 "",
    Figure = 84 "figure",
    Footer = 85 "contentinfo",
    SectionFooter = 86 "sectionfooter",
    Form = 87 "form",
    GenericContainer = 88 "generic",
    GraphicsDocument = 89 "graphics-document",
    GraphicsObject = 90 "graphics-object",
    GraphicsSymbol = 91 "graphics-symbol",
    Grid = 92 "grid",
    GridCell = 212 "gridcell",
    Header = 94 "banner",
    SectionHeader = 95 "sectionheader",
    Heading = 96 "heading",
    Iframe = 97 "",
    IframePresentational = 98 "",
    Image = 99 "image",
    InlineTextBox = 101 "",
    InputTime = 102 "",
    LabelText = 104 "",
    LayoutTable = 105 "",
    LayoutTableCell = 106 "",
    LayoutTableRow = 107 "",
    Legend = 108 "",
    LineBreak = 109 "",
    Link = 110 "link",
    List = 111 "list",
    ListBox = 112 "listbox",
    ListBoxOption = 113 "option",
    ListItem = 115 "listitem",
    ListMarker = 116 "",
    Log = 117 "log",
    Main = 118 "main",
    Mark = 119 "mark",
    Marquee = 120 "marquee",
    Math = 121 "math",
    Menu = 122 "menu",
    MenuBar = 123 "menubar",
    MenuItem = 124 "menuitem",
    MenuItemCheckBox = 125 "menuitemcheckbox",
    MenuItemRadio = 126 "menuitemradio",
    MenuListOption = 127 "option",
    MenuListPopup = 128 "",
    Meter = 129 "meter",
    Navigation = 130 "navigation",
    Note = 131 "note",
    Paragraph = 133 "paragraph",
    PluginObject = 136 "",
    PopUpButton = 137 "button",
    ProgressIndicator = 140 "progressbar",
    RadioButton = 141 "radio",
    RadioGroup = 142 "radiogroup",
    Region = 143 "region",
    RootWebArea = 144 "",
    Row = 145 "row",
    RowGroup = 146 "rowgroup",
    RowHeader = 147 "rowheader",
    Ruby = 148 "",
    RubyAnnotation = 149 "",
    ScrollBar = 150 "scrollbar",
    Search = 152 "search",
    SearchBox = 153 "searchbox",
    Section = 154 "",
    SectionWithoutName = 211 "generic",
    Slider = 155 "slider",
    SpinButton = 156 "spinbutton",
    Splitter = 157 "separator",
    StaticText = 158 "",
    Status = 159 "status",
    Strong = 160 "strong",
    Subscript = 185 "subscript",
    Suggestion = 161 "suggestion",
    Superscript = 186 "superscript",
    SvgRoot = 162 "",
    Switch = 163 "switch",
    Tab = 164 "tab",
    TabList = 165 "tablist",
    TabPanel = 166 "tabpanel",
    Table = 167 "table",
    Term = 169 "term",
    TextField = 170 "textbox",
    TextFieldWithComboBox = 171 "combobox",
    Time = 172 "time",
    Timer = 173 "timer",
    ToggleButton = 175 "button",
    Toolbar = 176 "toolbar",
    Tooltip = 177 "tooltip",
    Tree = 178 "tree",
    TreeGrid = 179 "treegrid",
    TreeItem = 180 "treeitem",
    Unknown = 181 "",
    Video = 182 "",
    MathMLMath = 187 "",
    MathMLFraction = 188 "",
    MathMLIdentifier = 189 "",
    MathMLMultiscripts = 190 "",
    MathMLNoneScript = 191 "",
    MathMLNumber = 192 "",
    MathMLOperator = 193 "",
    MathMLOver = 194 "",
    MathMLPrescriptDelimiter = 195 "",
    MathMLRoot = 196 "",
    MathMLRow = 197 "",
    MathMLSquareRoot = 198 "",
    MathMLStringLiteral = 199 "",
    MathMLSub = 200 "",
    MathMLSubSup = 201 "",
    MathMLSup = 202 "",
    MathMLTable = 203 "",
    MathMLTableCell = 204 "",
    MathMLTableRow = 205 "",
    MathMLText = 206 "",
    MathMLUnder = 207 "",
    MathMLUnderOver = 208 "",
}

use AxRole as R;

impl AxRole {
    /// Имя роли и признак внутренней (`AXObject::RoleName`): роль ARIA, иначе внутреннее имя.
    pub fn name(self) -> (&'static str, bool) {
        let (internal, aria) = self.names();
        if aria.is_empty() {
            (internal, true)
        } else {
            (aria, false)
        }
    }

    /// `role=` → роль; абстрактных ролей в таблице нет.
    fn from_aria(token: &str) -> Option<AxRole> {
        match token {
            "" => None,
            "directory" => Some(R::List),
            "img" => Some(R::Image),
            "presentation" => Some(R::None),
            t => R::ALL.iter().copied().find(|r| r.names().1 == t),
        }
    }

    fn is_control(self) -> bool {
        matches!(
            self,
            R::Button
                | R::CheckBox
                | R::ColorWell
                | R::ComboBoxMenuButton
                | R::ComboBoxSelect
                | R::Date
                | R::DateTime
                | R::DisclosureTriangle
                | R::DisclosureTriangleGrouped
                | R::InputTime
                | R::ListBox
                | R::MenuItem
                | R::MenuItemCheckBox
                | R::MenuItemRadio
                | R::MenuListOption
                | R::PopUpButton
                | R::RadioButton
                | R::ScrollBar
                | R::SearchBox
                | R::Slider
                | R::SpinButton
                | R::Switch
                | R::Tab
                | R::TextField
                | R::TextFieldWithComboBox
                | R::ToggleButton
                | R::Tree
                | R::TreeGrid
                | R::TreeItem
        )
    }

    fn is_link(self) -> bool {
        matches!(
            self,
            R::Link | R::DocBackLink | R::DocBiblioRef | R::DocGlossRef | R::DocNoteRef
        )
    }

    fn is_clickable(self) -> bool {
        self.is_link()
            || self == R::ListBoxOption
            || (self.is_control()
                && !matches!(
                    self,
                    R::ScrollBar | R::Slider | R::Tree | R::TreeGrid | R::TreeItem
                ))
    }

    fn is_image(self) -> bool {
        matches!(
            self,
            R::Canvas | R::DocCover | R::GraphicsSymbol | R::Image | R::SvgRoot
        )
    }

    /// `ui::IsTableLike` на Windows.
    fn is_table(self) -> bool {
        matches!(self, R::Grid | R::Table | R::TreeGrid | R::LayoutTable)
    }

    fn is_table_part(self) -> bool {
        self.is_table()
            || matches!(
                self,
                R::Row
                    | R::LayoutTableRow
                    | R::Cell
                    | R::GridCell
                    | R::ColumnHeader
                    | R::RowHeader
                    | R::MathMLTableCell
                    | R::LayoutTableCell
            )
    }

    fn is_range(self) -> bool {
        matches!(
            self,
            R::Meter
                | R::ProgressIndicator
                | R::ScrollBar
                | R::Slider
                | R::SpinButton
                | R::Splitter
        )
    }

    fn is_math(self) -> bool {
        self.names().0.starts_with("MathML")
    }

    /// Роли, чей узел в дереве всегда (`AXNodeObject::ShouldIncludeBasedOnSemantics`).
    fn always_included(self) -> bool {
        self.is_math()
            || matches!(
                self,
                R::Abbr
                    | R::Application
                    | R::Article
                    | R::Audio
                    | R::Banner
                    | R::Blockquote
                    | R::Code
                    | R::Complementary
                    | R::ContentDeletion
                    | R::ContentInfo
                    | R::ContentInsertion
                    | R::Definition
                    | R::DescriptionList
                    | R::Details
                    | R::Dialog
                    | R::DocAcknowledgments
                    | R::DocAfterword
                    | R::DocAppendix
                    | R::DocBibliography
                    | R::DocChapter
                    | R::DocConclusion
                    | R::DocCredits
                    | R::DocEndnotes
                    | R::DocEpilogue
                    | R::DocErrata
                    | R::DocForeword
                    | R::DocGlossary
                    | R::DocIntroduction
                    | R::DocPart
                    | R::DocPreface
                    | R::DocPrologue
                    | R::DocToc
                    | R::Emphasis
                    | R::Figcaption
                    | R::Figure
                    | R::Footer
                    | R::Form
                    | R::Header
                    | R::List
                    | R::ListItem
                    | R::Main
                    | R::Mark
                    | R::Math
                    | R::Meter
                    | R::MenuBar
                    | R::MenuItem
                    | R::MenuItemCheckBox
                    | R::MenuItemRadio
                    | R::MenuListOption
                    | R::MenuListPopup
                    | R::Navigation
                    | R::PluginObject
                    | R::ProgressIndicator
                    | R::Region
                    | R::Ruby
                    | R::Search
                    | R::Section
                    | R::Splitter
                    | R::Subscript
                    | R::Superscript
                    | R::Strong
                    | R::Term
                    | R::Time
                    | R::Video
            )
    }

    /// Имя таким ролям автором не даётся (`AXObject::IsNameProhibited`).
    fn name_prohibited(self) -> bool {
        matches!(
            self,
            R::Caption
                | R::Code
                | R::ContentDeletion
                | R::ContentInsertion
                | R::Definition
                | R::Emphasis
                | R::GenericContainer
                | R::SectionWithoutName
                | R::Mark
                | R::None
                | R::Paragraph
                | R::Strong
                | R::Subscript
                | R::Suggestion
                | R::Superscript
                | R::Term
                | R::Time
        )
    }

    /// Роли с именем из содержимого по ARIA (`RoleSupportsNameFromContents`).
    fn name_from_contents(self) -> bool {
        matches!(
            self,
            R::Button
                | R::ToggleButton
                | R::PopUpButton
                | R::Cell
                | R::CheckBox
                | R::ColumnHeader
                | R::GridCell
                | R::Heading
                | R::Link
                | R::MenuItem
                | R::MenuItemCheckBox
                | R::MenuItemRadio
                | R::ListBoxOption
                | R::MenuListOption
                | R::RadioButton
                | R::RowHeader
                | R::Switch
                | R::Tab
                | R::Tooltip
                | R::TreeItem
                | R::DocBackLink
                | R::DocBiblioRef
                | R::DocGlossRef
                | R::DocNoteRef
                | R::DocSubtitle
                | R::GraphicsObject
        )
    }
}

/// Часть узла: сам узел DOM или то, что Blink строит из тени браузера, псевдоэлементов и строк.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AxPart {
    Own,
    Before,
    BeforeText,
    After,
    AfterText,
    Marker,
    MarkerText,
    /// Внутренний редактор текстового поля и его текст.
    Editor,
    EditorText,
    Placeholder,
    PlaceholderText,
    /// Список вариантов `select` с выпадающим меню.
    Popup,
    /// Строка текста (`InlineTextBox`) узла, псевдоэлемента, редактора и подсказки.
    Line,
    BeforeLine,
    AfterLine,
    EditorLine,
    PlaceholderLine,
}

/// Узел дерева: номер в снимке и часть.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Id {
    n: usize,
    part: AxPart,
}

const fn own(n: usize) -> Id {
    Id {
        n,
        part: AxPart::Own,
    }
}

/// Причина пропуска узла (`ignoredReasons`): имя и связанный узел.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxReason {
    pub name: &'static str,
    pub related: Option<AxRelated>,
}

/// CDP `AXRelatedNode`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AxRelated {
    pub backend: u32,
    pub idref: Option<String>,
    pub text: Option<String>,
}

/// Откуда взято имя (`ax::mojom::NameFrom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameFrom {
    Nothing,
    Attribute,
    AttributeEmpty,
    Caption,
    Contents,
    Placeholder,
    Related,
    Title,
    Value,
}

impl NameFrom {
    fn source_type(self) -> &'static str {
        match self {
            Self::Attribute | Self::AttributeEmpty | Self::Title | Self::Value => "attribute",
            Self::Contents => "contents",
            Self::Placeholder => "placeholder",
            Self::Caption | Self::Related => "relatedElement",
            Self::Nothing => "implicit",
        }
    }
}

/// CDP `AXValueSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxSource {
    pub kind: &'static str,
    pub attribute: Option<&'static str>,
    pub attribute_value: Option<String>,
    pub value: Option<String>,
    pub superseded: bool,
    pub invalid: bool,
    pub native: Option<&'static str>,
    pub related: Vec<AxRelated>,
}

/// Узел дерева доступности. Выдача — плоский список в глубину, первый — корень.
#[derive(Debug, Clone, PartialEq)]
pub struct AxNode {
    /// `backendDOMNodeId` узла DOM, которому принадлежит часть.
    pub backend: u32,
    pub part: AxPart,
    /// Номер родителя в списке; у корня `None`.
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// Причины пропуска; `None` — узел не пропущен.
    pub ignored: Option<Vec<AxReason>>,
    /// Роль выдачи; у пропущенного — та, что была бы (её сравнивает `queryAXTree`).
    pub role: AxRole,
    pub name: String,
    pub sources: Vec<AxSource>,
    pub description: String,
    pub value: Option<AxValue>,
    /// Свойства (`properties`) по порядку выдачи; у пропущенного пусто.
    pub properties: Vec<(&'static str, AxProp)>,
}

/// Значение свойства (CDP `AXValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum AxProp {
    Token(String),
    TokenList(String),
    Text(String),
    Tristate(&'static str),
    Integer(u32),
    Number(f32),
    Bool(bool),
    /// `booleanOrUndefined`.
    Flag(bool),
    /// Связанные узлы: тип (`idref`, `idrefList`, `nodeList`), значение атрибута, узлы.
    Refs(&'static str, Option<String>, Vec<AxRelated>),
}

/// Значение узла.
#[derive(Debug, Clone, PartialEq)]
pub enum AxValue {
    Number(f32),
    Text(String),
}

// ---------------------------------------------------------------------------------------------
// Фаза 1: снимок.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Kind {
    Document,
    Element,
    Text,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Ns {
    Html,
    Svg,
    Math,
    #[default]
    Other,
}

/// Вычисленный стиль — только нужное правилам.
#[derive(Debug, Clone, Default)]
struct Style {
    display: String,
    visible: bool,
    positioned: bool,
    /// `position: absolute|fixed` или `float`: вне строк.
    out_of_flow: bool,
    scrolls: bool,
    collapse: String,
    transform: String,
    marker: String,
    /// Только у частей таблиц: рамки сверху, справа, снизу, слева; фон; зазор; `empty-cells`.
    borders: [bool; 4],
    background: String,
    spacing: bool,
    hide_empty: bool,
}

impl Style {
    fn inline(&self) -> bool {
        (self.display.starts_with("inline") || self.display.starts_with("ruby"))
            && !self.out_of_flow
    }

    fn atomic(&self) -> bool {
        self.inline() && self.display.starts_with("inline-")
    }
}

/// Узел снимка.
#[derive(Debug, Clone, Default)]
struct Src {
    kind: Kind,
    ns: Ns,
    local: String,
    attrs: Vec<(String, String)>,
    text: String,
    parent: usize,
    kids: Vec<usize>,
    /// Родитель DOM (у ребёнка теневого корня — хозяин).
    dom_parent: usize,
    shadow_child: bool,
    /// Область `id`: 0 — документ, иначе хозяин тени + 1.
    scope: usize,
    style: Option<Style>,
    /// У узла есть бокс.
    rendered: bool,
    /// Узел может давать боксы детям.
    gives: bool,
    in_canvas: bool,
    /// Внутри `select` с выпадающим меню.
    in_menu: bool,
    menu: bool,
    focused: bool,
    mouse: bool,
    field: Option<FieldState>,
    /// Поле, которому принадлежит `label`.
    control: usize,
    before: Option<String>,
    after: Option<String>,
    /// Адрес документа, ссылки, картинки.
    url: Option<String>,
    /// `indeterminate` флажка.
    mixed: bool,
    /// Поле с `datalist`.
    listed: bool,
    /// Показанный `popover` или модальный `dialog`.
    open: bool,
    /// У `object`/`embed` есть кадр.
    framed: bool,
    /// Документ ещё разбирается.
    loading: bool,
}

impl Src {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// У узла есть бокс пункта списка (`LayoutObject::IsListItem`).
    fn list_item(&self) -> bool {
        let style = self.style.as_ref().filter(|_| self.rendered);
        style.is_some_and(|s| s.display.split(' ').any(|p| p == "list-item"))
    }

    fn html(&self, name: &str) -> bool {
        self.ns == Ns::Html && self.local == name
    }

    fn html_any(&self, names: &[&str]) -> bool {
        self.ns == Ns::Html && names.contains(&self.local.as_str())
    }

    fn svg(&self, name: &str) -> bool {
        self.ns == Ns::Svg && self.local == name
    }

    /// Тип `input` (неизвестный — `text`).
    fn input_type(&self) -> Option<&str> {
        const KNOWN: [&str; 22] = [
            "button",
            "checkbox",
            "color",
            "date",
            "datetime-local",
            "email",
            "file",
            "hidden",
            "image",
            "month",
            "number",
            "password",
            "radio",
            "range",
            "reset",
            "search",
            "submit",
            "tel",
            "text",
            "time",
            "url",
            "week",
        ];
        if !self.html("input") {
            return None;
        }
        let t = self.attr("type").unwrap_or("text");
        Some(
            KNOWN
                .iter()
                .copied()
                .find(|k| k.eq_ignore_ascii_case(t))
                .unwrap_or("text"),
        )
    }

    /// Blink `IsAtomicTextField`: `textarea` и текстовые типы `input`.
    fn atomic_text_field(&self) -> bool {
        self.html("textarea")
            || matches!(
                self.input_type(),
                Some("text" | "search" | "email" | "url" | "tel" | "password" | "number")
            )
    }

    fn button_input(&self) -> bool {
        matches!(self.input_type(), Some("button" | "submit" | "reset"))
    }

    fn labelable(&self) -> bool {
        self.html_any(&[
            "button", "meter", "output", "progress", "select", "textarea",
        ]) || self.input_type().is_some_and(|t| t != "hidden")
    }

    fn editable_host(&self) -> bool {
        self.ns == Ns::Html
            && self.attr("contenteditable").is_some_and(|v| {
                v.is_empty()
                    || v.eq_ignore_ascii_case("true")
                    || v.eq_ignore_ascii_case("plaintext-only")
            })
    }
}

/// Узлы, под которые Blink не заходит (`AXObjectCacheImpl::IsRelevantNode` и соседние правила).
fn pruned(s: &Src) -> bool {
    s.kind == Kind::Element
        && (s.html_any(&[
            "head", "style", "script", "noframes", "title", "colgroup", "col", "iframe", "frame",
            "textarea", "map",
        ]) || s.svg("style"))
}

fn style_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, table: bool) -> Option<Style> {
    let v = untra_dom::computed_style(cx, n)?;
    let get = |name: &str| v.value(name).unwrap_or_default();
    let position = get("position");
    let float = get("float");
    let scrolls = [get("overflow-x"), get("overflow-y")]
        .iter()
        .any(|o| o == "auto" || o == "scroll");
    let mut s = Style {
        display: get("display"),
        visible: get("visibility") == "visible",
        positioned: !matches!(position.as_str(), "" | "static"),
        out_of_flow: matches!(position.as_str(), "absolute" | "fixed")
            || !matches!(float.as_str(), "" | "none"),
        scrolls,
        collapse: get("white-space-collapse"),
        transform: get("text-transform"),
        marker: get("list-style-type"),
        ..Style::default()
    };
    if table {
        for (slot, side) in s.borders.iter_mut().zip(["top", "right", "bottom", "left"]) {
            let width = get(&format!("border-{side}-width"));
            *slot = !matches!(width.as_str(), "" | "0px");
        }
        s.background = get("background-color");
        s.spacing = get("border-spacing").split_whitespace().any(|p| p != "0px")
            && get("border-collapse") != "collapse";
        s.hide_empty = get("empty-cells") == "hide";
    }
    Some(s)
}

/// Хозяин теневого корня; у прочих узлов — `None` (привязка `host` отдаёт им сам узел).
fn shadow_host<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let host = <Node as ShadowRootMethods<Dom>>::host(n, cx);
    (!Gc::ptr_eq(host, n)).then_some(host)
}

/// Дети узла в плоском дереве. Закрытый `details` (`closed`): содержимое заперто (`DisplayLock`), виден первый `summary`.
fn shown_kids(cx: &mut Scope<'_, '_>, n: &Root<Node>, closed: bool) -> Vec<Root<Node>> {
    untra_js::nested(cx, |cx| {
        let mut kids = Vec::new();
        let mut c = flat_tree::first_child(cx, n.get(cx));
        while let Some(k) = c {
            if !closed {
                kids.push(Root::new(k));
            } else if k.is_html_element("summary") {
                kids.push(Root::new(k));
                break;
            }
            c = flat_tree::next_sibling(cx, k);
        }
        kids
    })
}

/// Снимок плоского дерева документа: родители раньше детей, соседи по порядку. На узел — один корень: из стека
/// обхода он переходит в ответ.
fn collect<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> (Vec<Src>, Vec<Root<Node>>) {
    let mut src: Vec<Src> = Vec::new();
    let mut nodes: Vec<Root<Node>> = Vec::new();
    // Кого найти в снимке: элемент подписи (с её номером) и сфокусированный (`NONE`).
    let mut wanted: Vec<(Root<Node>, usize)> = Vec::new();
    let mut stack = vec![(Root::new(doc), NONE)];
    while let Some((root, parent)) = stack.pop() {
        let i = src.len();
        let mut s = Src {
            parent,
            dom_parent: NONE,
            control: NONE,
            ..Src::default()
        };
        let (mut gives, mut in_canvas, mut in_menu) = (true, false, false);
        if parent != NONE {
            src[parent].kids.push(i);
            let p = &src[parent];
            gives = p.gives;
            in_canvas = p.in_canvas || p.html("canvas");
            in_menu = p.in_menu || p.menu;
        }
        // Ссылки одного узла не копятся в области обхода: ни имя с родителем, ни чтение стиля и полей (до корня документа).
        untra_js::nested(cx, |cx| {
            let n = root.get(cx);
            s.kind = match n.kind() {
                NodeKind::Document { .. } => Kind::Document,
                NodeKind::Element { .. } => Kind::Element,
                NodeKind::Text | NodeKind::CData => Kind::Text,
                _ => Kind::Other,
            };
            if let Some(q) = n.qual_name() {
                s.local = q.local.to_string();
                s.ns = match &*q.ns {
                    "http://www.w3.org/1999/xhtml" => Ns::Html,
                    "http://www.w3.org/2000/svg" => Ns::Svg,
                    "http://www.w3.org/1998/Math/MathML" => Ns::Math,
                    _ => Ns::Other,
                };
            }
            if parent == NONE {
                return;
            }
            let Some(d) = n.parent(cx) else { return };
            if shadow_host(cx, d).is_some() {
                s.shadow_child = true;
                s.dom_parent = parent;
                s.scope = parent + 1;
            } else {
                let mut up = parent;
                while up != NONE && !Gc::ptr_eq(nodes[up].get(cx), d) {
                    up = src[up].parent;
                }
                s.dom_parent = up;
                s.scope = if up == NONE { 0 } else { src[up].scope };
            }
        });
        s.in_canvas = in_canvas;
        s.in_menu = in_menu;
        let mut control = None;
        let locked = untra_js::nested(cx, |cx| {
            let n = root.get(cx);
            match s.kind {
                Kind::Document => {
                    s.rendered = true;
                    s.url = Some(<Node as DocumentMethods<Dom>>::url(n, cx));
                    s.loading = <Node as DocumentMethods<Dom>>::ready_state(n, cx)
                        == DocumentReadyState::Loading;
                }
                Kind::Text => {
                    s.text = n.data(cx);
                    s.rendered = gives;
                }
                Kind::Element => {
                    let raw = inspector::facts(cx, n).attributes.unwrap_or_default();
                    let mut raw = raw.into_iter();
                    while let (Some(k), Some(v)) = (raw.next(), raw.next()) {
                        s.attrs.push((k, v));
                    }
                    if gives || in_canvas {
                        let table = s.html_any(&["table", "tr", "td", "th"]);
                        s.style = style_of(cx, n, table);
                    }
                    let display = s.style.as_ref().map_or("none", |t| t.display.as_str());
                    s.rendered = gives && !matches!(display, "none" | "contents");
                    gives = gives && display != "none";
                    s.menu = s.html("select") && untra_dom::select_uses_menu_list(cx, n);
                    let replaced = s.html_any(&[
                        "img", "video", "audio", "canvas", "iframe", "frame", "object", "embed",
                        "input", "textarea", "progress", "meter",
                    ]);
                    let pseudo = gives && !replaced && !s.html_any(&["select", "option", "br"]);
                    gives = gives && !replaced && !s.menu;
                    s.field = untra_dom::field_state(cx, n);
                    s.mouse = s.attr("onclick").is_some()
                        || ["click", "mousedown", "mouseup", "dblclick", "DOMActivate"]
                            .iter()
                            .any(|t| untra_dom::node_has_listener(cx, n, t, false));
                    if pseudo {
                        s.before = css_content_text(cx, n, ContentOf::Before);
                        s.after = css_content_text(cx, n, ContentOf::After);
                    }
                    facts(cx, n, &mut s);
                    if s.html("label")
                        && let Some(c) = <Node as HTMLLabelElementMethods<Dom>>::control(n, cx)
                    {
                        control = Some(Root::new(c));
                    }
                }
                Kind::Other => {}
            }
            s.gives = gives;
            s.kind == Kind::Element && s.rendered && content_hidden(cx, n)
        });
        wanted.extend(control.map(|c| (c, i)));
        let skip = s.kind == Kind::Other || s.kind == Kind::Text || pruned(&s);
        let closed = s.html("details") && s.attr("open").is_none();
        src.push(s);
        if !skip && !locked {
            let kids = shown_kids(cx, &root, closed);
            stack.extend(kids.into_iter().rev().map(|k| (k, i)));
        }
        nodes.push(root);
    }
    // Без сфокусированного элемента `activeElement` — `body`. Документ в фокусе, пока в фокусе его
    // кадр (`FrameIsFocusedAndActive`): фокус во вложенном кадре — уже не его.
    let active = <Node as DocumentMethods<Dom>>::active_element(doc, cx);
    wanted.extend(active.map(|a| (Root::new(a), NONE)));
    untra_js::nested(cx, |cx| wanted.sort_by(|(a, _), (b, _)| Gc::ptr_cmp(a.get(cx), b.get(cx))));
    let mut active = None;
    for (i, node) in nodes.iter().enumerate() {
        untra_js::nested(cx, |cx| {
            let n = node.get(cx);
            let first = wanted.partition_point(|(w, _)| Gc::ptr_cmp(w.get(cx), n).is_lt());
            for (_, label) in wanted[first..].iter().take_while(|(w, _)| Gc::ptr_eq(w.get(cx), n)) {
                match *label {
                    NONE => active = Some(i),
                    label => src[label].control = i,
                }
            }
        });
    }
    let focus = active.filter(|a| !src[*a].html("body") || src[*a].attr("tabindex").is_some());
    src[0].focused = <Node as DocumentMethods<Dom>>::has_focus(doc, cx)
        && !focus.is_some_and(|f| src[f].html_any(&["iframe", "frame"]));
    if let Some(f) = focus {
        src[f].focused = true;
    }
    (src, nodes)
}

/// Состояние элемента, нужное свойствам: адрес, флажок, список, верхний слой, кадр.
fn facts<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, s: &mut Src) {
    let full = |cx: &mut Scope<'s, '_>, v: &str| {
        let base = <Node as NodeMethods<Dom>>::base_uri(n, cx);
        let url = url::Url::parse(&base).and_then(|b| b.join(v)).ok();
        url.map(String::from)
    };
    let given = |s: &Src, name: &str| {
        s.attr(name)
            .filter(|v| !v.trim().is_empty())
            .map(str::to_string)
    };
    if s.html("a") && s.attr("href").is_some() {
        s.url = Some(<Node as HTMLAnchorElementMethods<Dom>>::href(n, cx));
    } else if s.html("area") && s.attr("href").is_some() {
        s.url = Some(<Node as HTMLAreaElementMethods<Dom>>::href(n, cx));
    } else if s.svg("a") {
        let href = s.attr("href").or(s.attr("xlink:href")).map(str::to_string);
        s.url = href.and_then(|v| full(cx, &v));
    } else if s.html("img") {
        let shown = <Node as HTMLImageElementMethods<Dom>>::current_src(n, cx);
        s.url = if shown.is_empty() {
            given(s, "src").and_then(|v| full(cx, &v))
        } else {
            Some(shown)
        };
    } else if s.input_type() == Some("image") {
        s.url = given(s, "src").and_then(|v| full(cx, &v));
    }
    if s.html("input") {
        s.mixed = s.input_type() == Some("checkbox")
            && <Node as HTMLInputElementMethods<Dom>>::indeterminate(n, cx);
        s.listed = <Node as HTMLInputElementMethods<Dom>>::list(n, cx).is_some();
    }
    let popover = s.ns == Ns::Html && s.attr("popover").is_some();
    if popover || s.html("dialog") {
        s.open = [":popover-open", ":modal"].iter().any(|q| {
            <Node as ElementMethods<Dom>>::matches(n, cx, (*q).to_string()).unwrap_or(false)
        });
    }
    s.framed = s.html_any(&["object", "embed"]) && inspector::content_document(cx, n).is_some();
}

fn content_hidden<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    untra_dom::computed_style(cx, n)
        .and_then(|v| v.value("content-visibility"))
        .as_deref()
        == Some("hidden")
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Blink `SimplifyWhiteSpace`.
fn simplify(s: &str) -> String {
    s.split(is_space)
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Видимый текст узлов после схлопывания пробелов по блокам. `None` — у текста нет бокса.
fn visible_text(s: &[Src]) -> Vec<Option<String>> {
    #[derive(Clone, Copy)]
    struct Line {
        last_space: bool,
        /// Текст, кончающийся схлопываемым пробелом.
        tail: usize,
    }
    const START: Line = Line {
        last_space: true,
        tail: NONE,
    };
    enum Step {
        Enter(usize),
        Exit(usize),
    }
    fn end(line: &mut Line, out: &mut [Option<String>]) {
        if line.tail != NONE
            && let Some(t) = &mut out[line.tail]
        {
            t.pop();
        }
        *line = START;
    }
    let mut out: Vec<Option<String>> = vec![None; s.len()];
    if s.is_empty() {
        return out;
    }
    let mut line = START;
    let mut saved: Vec<Line> = Vec::new();
    let mut stack = vec![Step::Enter(0)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(i) => {
                let n = &s[i];
                if n.kind == Kind::Text {
                    if n.rendered {
                        let style = s[n.parent].style.as_ref();
                        let mode = style.map_or("collapse", |t| t.collapse.as_str());
                        let mut t = String::new();
                        for c in n.text.chars() {
                            match mode {
                                "preserve" | "break-spaces" => {
                                    t.push(c);
                                    line = Line {
                                        last_space: false,
                                        tail: NONE,
                                    };
                                }
                                "preserve-breaks" if c == '\n' => {
                                    if line.tail == i {
                                        t.pop();
                                    }
                                    t.push('\n');
                                    line = START;
                                }
                                _ if is_space(c) => {
                                    if !line.last_space {
                                        t.push(' ');
                                        line = Line {
                                            last_space: true,
                                            tail: i,
                                        };
                                    }
                                }
                                _ => {
                                    t.push(c);
                                    line = Line {
                                        last_space: false,
                                        tail: NONE,
                                    };
                                }
                            }
                        }
                        out[i] = Some(match style.map_or("", |t| t.transform.as_str()) {
                            "uppercase" => t.to_uppercase(),
                            "lowercase" => t.to_lowercase(),
                            "capitalize" => capitalize(&t),
                            _ => t,
                        });
                    }
                    continue;
                }
                if n.kind == Kind::Element && n.rendered {
                    let style = n.style.as_ref();
                    if n.html("br") {
                        end(&mut line, &mut out);
                        continue;
                    }
                    let inline = style.is_some_and(Style::inline);
                    let apart = style.is_some_and(|t| t.atomic() || t.out_of_flow);
                    if apart {
                        saved.push(line);
                        line = START;
                    } else if !inline {
                        end(&mut line, &mut out);
                    } else if !n.gives {
                        line = Line {
                            last_space: false,
                            tail: NONE,
                        };
                    }
                    stack.push(Step::Exit(i));
                }
                stack.extend(n.kids.iter().rev().map(|k| Step::Enter(*k)));
            }
            Step::Exit(i) => {
                let style = s[i].style.as_ref();
                let inline = style.is_some_and(Style::inline);
                if style.is_some_and(|t| t.atomic() || t.out_of_flow) {
                    end(&mut line, &mut out);
                    line = saved.pop().unwrap_or(START);
                    if inline {
                        line = Line {
                            last_space: false,
                            tail: NONE,
                        };
                    }
                } else if !inline {
                    end(&mut line, &mut out);
                }
            }
        }
    }
    end(&mut line, &mut out);
    out
}

fn capitalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if start && c.is_alphanumeric() {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        start = !c.is_alphanumeric() && c != '\'';
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Фаза 2: правила Blink над снимком.

/// Причина пропуска: имя и связанный узел снимка.
type Why = (&'static str, usize);

/// Правила над снимком. Все проходы идут по возрастанию номеров: родители раньше детей.
struct Ax<'a> {
    s: &'a [Src],
    title: &'a str,
    ids: HashMap<(usize, &'a str), usize>,
    /// Место узла среди детей родителя.
    pos: Vec<usize>,
    /// `label` полей.
    labels: Vec<Vec<usize>>,
    /// Цель `aria-labelledby`/`aria-describedby` или подпись поля.
    target: Vec<bool>,
    /// Хозяин по `aria-owns` и принятые им дети.
    owner: Vec<usize>,
    owns: HashMap<usize, Vec<usize>>,
    text: Vec<Option<String>>,
    /// Номера пунктов списков.
    ordinal: Vec<i32>,
    /// Правимость от ближайшего `contenteditable` ([`Ax::editable`]).
    editing: Vec<Option<bool>>,
    aria: Vec<R>,
    native: Vec<R>,
    role: Vec<R>,
    hidden: Vec<usize>,
    inert: Vec<usize>,
    ignored: Vec<Option<Vec<Why>>>,
    /// Узел нужен чьему-то имени: пропущенный остаётся в дереве.
    named: Vec<bool>,
    included: Vec<bool>,
    /// Цель `aria-labelledby` или `aria-describedby`.
    cited: Vec<bool>,
    /// Место узла в порядке ссылок ([`Ax::learn_names`]).
    place: Vec<usize>,
    limits: Limits,
    /// Готовые имена целей: по ссылке `aria-*` (`true`) и по разметке.
    ready: HashMap<(usize, bool), Vec<Ready>>,
    /// Сколько раз считалось имя.
    #[cfg(test)]
    steps: std::cell::Cell<usize>,
}

/// Как считается имя вглубь: по ссылке (`aria-labelledby`, подпись) и скрыт ли сам её корень.
#[derive(Clone, Copy, Default)]
struct Mode {
    by_ref: bool,
    root_hidden: bool,
}

/// Источник имени до замены номеров снимка на `backendDOMNodeId`.
#[derive(Debug, Clone)]
struct Source {
    from: NameFrom,
    attribute: Option<&'static str>,
    attribute_value: Option<String>,
    text: Option<String>,
    superseded: bool,
    invalid: bool,
    native: Option<&'static str>,
    related: Vec<(usize, String)>,
}

impl Source {
    fn new(from: NameFrom) -> Source {
        Source {
            from,
            attribute: None,
            attribute_value: None,
            text: None,
            superseded: false,
            invalid: false,
            native: None,
            related: Vec::new(),
        }
    }

    fn attr(from: NameFrom, name: &'static str) -> Source {
        Source {
            attribute: Some(name),
            ..Source::new(from)
        }
    }
}

/// Сбор источников: имя даёт первый непустой, прочие помечаются `superseded`. Без списка сбор
/// кончается на первом найденном.
struct Search<'o> {
    list: Option<&'o mut Vec<Source>>,
    superseded: bool,
    hit: Option<(String, NameFrom)>,
}

impl Search<'_> {
    /// `true` — дальше искать незачем.
    fn add(&mut self, mut s: Source) -> bool {
        s.superseded |= self.superseded;
        if let Some(t) = s.text.as_ref().filter(|t| !t.is_empty() && !s.invalid) {
            if !s.superseded {
                self.hit = Some((t.clone(), s.from));
            }
            self.superseded = true;
        }
        if let Some(l) = &mut self.list {
            l.push(s);
        }
        self.done()
    }

    fn done(&self) -> bool {
        self.list.is_none() && self.hit.is_some()
    }

    fn result(self) -> (String, NameFrom) {
        self.hit.unwrap_or((String::new(), NameFrom::Nothing))
    }
}

impl<'a> Ax<'a> {
    fn new(s: &'a [Src], title: &'a str, limits: Limits) -> Ax<'a> {
        let n = s.len();
        let mut ax = Ax {
            s,
            title,
            ids: HashMap::new(),
            pos: vec![0; n],
            labels: vec![Vec::new(); n],
            target: vec![false; n],
            owner: vec![NONE; n],
            owns: HashMap::new(),
            text: visible_text(s),
            ordinal: ordinals(s),
            editing: vec![None; n],
            aria: vec![R::Unknown; n],
            native: vec![R::Unknown; n],
            role: vec![R::Unknown; n],
            hidden: vec![NONE; n],
            inert: vec![NONE; n],
            ignored: vec![None; n],
            named: vec![false; n],
            included: vec![false; n],
            cited: vec![false; n],
            place: vec![0; n],
            limits,
            ready: HashMap::new(),
            #[cfg(test)]
            steps: std::cell::Cell::new(0),
        };
        for (i, x) in s.iter().enumerate() {
            for (k, kid) in x.kids.iter().enumerate() {
                ax.pos[*kid] = k;
            }
            let own = x.attr("contenteditable").filter(|_| x.ns == Ns::Html);
            ax.editing[i] = match own {
                Some(v) if v.eq_ignore_ascii_case("false") => None,
                Some(v) if x.editable_host() => Some(!v.eq_ignore_ascii_case("plaintext-only")),
                _ if x.parent == NONE => None,
                _ => ax.editing[x.parent],
            };
            if let Some(id) = x.attr("id").filter(|v| !v.is_empty()) {
                ax.ids.entry((x.scope, id)).or_insert(i);
            }
            if x.control != NONE {
                ax.labels[x.control].push(i);
                ax.target[i] = true;
            }
        }
        for i in 0..n {
            for name in [ax.labelledby(i), "aria-describedby"] {
                for t in ax.refs(i, name) {
                    ax.target[t] = true;
                    ax.cited[t] = true;
                }
            }
            for t in ax.refs(i, "aria-owns") {
                if ax.owner[t] == NONE && t != i && !ax.is_ancestor(t, i) {
                    ax.owner[t] = i;
                    ax.owns.entry(i).or_default().push(t);
                }
            }
        }
        for (i, e) in s.iter().enumerate() {
            if e.kind == Kind::Other {
                continue;
            }
            let up = e.parent;
            ax.aria[i] = ax.aria_role(i);
            ax.native[i] = ax.native_role(i);
            ax.role[i] = if ax.aria[i] == R::Unknown {
                ax.native[i]
            } else {
                ax.aria[i]
            };
            ax.hidden[i] = if ax.hides_by_aria(i) {
                i
            } else if up == NONE {
                NONE
            } else {
                ax.hidden[up]
            };
            ax.inert[i] = if e.kind == Kind::Element && e.attr("inert").is_some() {
                i
            } else if up == NONE {
                NONE
            } else {
                ax.inert[up]
            };
            ax.ignored[i] = ax.why_ignored(i);
            ax.named[i] = ax.needed_for_name(i);
            ax.included[i] = ax.is_in_tree(i);
        }
        ax.learn_names();
        ax
    }

    fn attr(&self, i: usize, name: &str) -> Option<&'a str> {
        let s: &'a [Src] = self.s;
        s[i].attr(name)
    }

    /// Непустой атрибут-лексема (`AriaTokenAttribute`): `undefined` — как без атрибута.
    fn token(&self, i: usize, name: &str) -> Option<&'a str> {
        self.attr(i, name)
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("undefined"))
    }

    fn is_true(&self, i: usize, name: &str) -> bool {
        self.token(i, name)
            .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
    }

    /// Имя атрибута `aria-labelledby`; вариант `aria-labeledby` — только без основного.
    fn labelledby(&self, i: usize) -> &'static str {
        if self.attr(i, "aria-labelledby").is_none() && self.attr(i, "aria-labeledby").is_some() {
            "aria-labeledby"
        } else {
            "aria-labelledby"
        }
    }

    /// Узлы по списку `id` в области самого элемента, без повторов.
    fn refs(&self, i: usize, name: &str) -> Vec<usize> {
        let mut out = Vec::new();
        for id in self.attr(i, name).unwrap_or("").split_ascii_whitespace() {
            if let Some(t) = self.ids.get(&(self.s[i].scope, id))
                && !out.contains(t)
            {
                out.push(*t);
            }
        }
        out
    }

    /// Родитель с учётом `aria-owns`.
    fn up(&self, i: usize) -> usize {
        if self.owner[i] == NONE {
            self.s[i].parent
        } else {
            self.owner[i]
        }
    }

    fn is_ancestor(&self, a: usize, of: usize) -> bool {
        let mut u = self.up(of);
        while u != NONE {
            if u == a {
                return true;
            }
            u = self.up(u);
        }
        false
    }

    /// Предки, не пропущенные в дереве.
    fn unignored_ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let mut u = self.up(i);
        std::iter::from_fn(move || {
            while u != NONE {
                let at = u;
                u = self.up(u);
                if self.ignored[at].is_none() {
                    return Some(at);
                }
            }
            None
        })
    }

    fn style(&self, i: usize) -> Option<&'a Style> {
        let s: &'a [Src] = self.s;
        s[i].style.as_ref()
    }

    fn named_by_author(&self, i: usize) -> bool {
        ["aria-label", "aria-labelledby", "aria-labeledby", "title"]
            .iter()
            .any(|a| self.attr(i, a).is_some_and(|v| !v.trim().is_empty()))
    }

    // Роли.

    /// Роль из `role=` (`DetermineRawAriaRoleWithContext`); `Unknown` — роль даёт разметка.
    fn aria_role(&self, i: usize) -> R {
        let Some(list) = self.attr(i, "role") else {
            return R::Unknown;
        };
        let found = list
            .split_ascii_whitespace()
            .filter_map(|t| R::from_aria(&t.to_ascii_lowercase()))
            .find(|r| match r {
                R::Form | R::Region => {
                    self.named_by_author(i) || self.token(i, "aria-roledescription").is_some()
                }
                R::ListItem => self.in_context(i, &["ul", "ol", "menu"], &["list", "group"], ""),
                R::ListBoxOption => self.in_context(i, &["select"], &["listbox", "group"], ""),
                R::TreeItem => self.in_context(i, &[], &["tree", "group"], "treeitem"),
                _ => true,
            });
        match found {
            Some(R::None) if self.s[i].html_any(&["iframe", "frame"]) => R::IframePresentational,
            Some(R::None) if self.focusable(i) || self.has_global_aria(i) => R::Unknown,
            Some(R::Button) => self.button_role(i),
            Some(R::ComboBoxGrouping) => {
                if self.s[i].atomic_text_field() {
                    R::TextFieldWithComboBox
                } else if self.s[i].menu {
                    R::Unknown
                } else {
                    R::ComboBoxMenuButton
                }
            }
            Some(r) => r,
            None => R::Unknown,
        }
    }

    fn in_context(&self, i: usize, tags: &[&str], roles: &[&str], skip: &str) -> bool {
        let mut p = self.s[i].parent;
        while p != NONE {
            let e = &self.s[p];
            match e
                .attr("role")
                .and_then(|r| r.split_ascii_whitespace().next())
            {
                Some(r) if roles.contains(&r) => return true,
                Some(r) if matches!(r, "none" | "presentation" | "generic") || r == skip => {}
                Some(_) => return false,
                None if e.html_any(tags) => return true,
                None if e.html_any(&["div", "span", "slot"])
                    || e.ns == Ns::Html && e.local.contains('-') => {}
                None => return false,
            }
            p = e.parent;
        }
        false
    }

    /// Атрибут, отменяющий `role=none` (`DoesUndoRolePresentation`).
    fn has_global_aria(&self, i: usize) -> bool {
        const GLOBAL: [&str; 18] = [
            "aria-atomic",
            "aria-braillelabel",
            "aria-brailleroledescription",
            "aria-busy",
            "aria-controls",
            "aria-current",
            "aria-describedby",
            "aria-description",
            "aria-details",
            "aria-flowto",
            "aria-keyshortcuts",
            "aria-label",
            "aria-labeledby",
            "aria-labelledby",
            "aria-live",
            "aria-owns",
            "aria-relevant",
            "aria-roledescription",
        ];
        self.s[i]
            .attrs
            .iter()
            .any(|(k, _)| GLOBAL.contains(&k.as_str()))
    }

    /// `aria-haspopup`, иначе по роли (`AXNodeObject::HasPopup`).
    fn has_popup(&self, i: usize, role: R) -> Option<&'static str> {
        if let Some(v) = self.token(i, "aria-haspopup") {
            return ["true", "menu", "listbox", "tree", "grid", "dialog"]
                .into_iter()
                .find(|k| k.eq_ignore_ascii_case(v));
        }
        match role {
            R::ComboBoxSelect => Some("menu"),
            R::ComboBoxGrouping | R::ComboBoxMenuButton | R::TextFieldWithComboBox => {
                Some("listbox")
            }
            _ => None,
        }
    }

    fn button_role(&self, i: usize) -> R {
        if self.token(i, "aria-pressed").is_some() {
            return R::ToggleButton;
        }
        match self.has_popup(i, R::Button) {
            None | Some("dialog") => R::Button,
            Some(_) => R::PopUpButton,
        }
    }

    /// Роль по разметке (`AXNodeObject::NativeRoleIgnoringAria`).
    fn native_role(&self, i: usize) -> R {
        let e = &self.s[i];
        match e.kind {
            Kind::Document => return R::RootWebArea,
            Kind::Text => return R::StaticText,
            Kind::Other => return R::Unknown,
            Kind::Element => {}
        }
        let parent = e.parent;
        let inside = |tag: &str| parent != NONE && self.s[parent].html(tag);
        if e.html("a") || e.svg("a") {
            let href = e.attr("href").is_some() || e.svg("a") && e.attr("xlink:href").is_some();
            return if href || e.mouse {
                R::Link
            } else if e.svg("a") && !self.within(i, |p| p.svg("text")) {
                R::Group
            } else {
                R::GenericContainer
            };
        }
        match e.ns {
            Ns::Svg => return self.svg_role(i),
            Ns::Math => return math_role(&e.local),
            Ns::Other => return self.layout_role(i),
            Ns::Html => {}
        }
        match e.local.as_str() {
            "img" => R::Image,
            "button" => self.button_role(i),
            "details" => R::Details,
            "summary" => {
                if !inside("details") {
                    R::GenericContainer
                } else if self.attr(parent, "name").is_some_and(|n| !n.is_empty()) {
                    R::DisclosureTriangleGrouped
                } else {
                    R::DisclosureTriangle
                }
            }
            "table" => {
                if self.is_data_table(i) {
                    R::Table
                } else {
                    R::LayoutTable
                }
            }
            "tbody" | "thead" | "tfoot" => match self.table_role(i) {
                Some(r) if r != R::LayoutTable => R::RowGroup,
                _ => R::GenericContainer,
            },
            "tr" => match self.table_role(i) {
                Some(R::LayoutTable) => R::LayoutTableRow,
                Some(_) => R::Row,
                None => R::GenericContainer,
            },
            "td" | "th" => match self.table_role(i) {
                Some(R::LayoutTable) => R::LayoutTableCell,
                Some(_) if e.local == "th" => {
                    match e.attr("scope").map(str::to_ascii_lowercase).as_deref() {
                        Some("row" | "rowgroup") => R::RowHeader,
                        Some("col" | "colgroup") => R::ColumnHeader,
                        _ => self.header_from_siblings(i),
                    }
                }
                Some(_) => R::Cell,
                None => R::GenericContainer,
            },
            "input" => self.input_role(i),
            "select" => {
                if e.menu {
                    R::ComboBoxSelect
                } else {
                    R::ListBox
                }
            }
            "option" => {
                if e.in_menu {
                    R::MenuListOption
                } else {
                    R::ListBoxOption
                }
            }
            "optgroup" | "address" | "hgroup" | "fieldset" => R::Group,
            "textarea" => R::TextField,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => R::Heading,
            "menu" | "ul" | "ol" | "dir" => R::List,
            "li" => {
                let list = parent != NONE && self.s[parent].html_any(&["menu", "ul", "ol", "dir"]);
                if list && !matches!(self.aria[parent], R::Unknown | R::List) {
                    R::None
                } else {
                    R::ListItem
                }
            }
            "meter" => R::Meter,
            "progress" => R::ProgressIndicator,
            "output" => R::Status,
            "p" => R::Paragraph,
            "label" => R::LabelText,
            "legend" => R::Legend,
            "ruby" => R::Ruby,
            "rp" | "rt" => R::RubyAnnotation,
            "dl" => R::DescriptionList,
            "dd" => R::Definition,
            "dfn" | "dt" => R::Term,
            "audio" => R::Audio,
            "video" => R::Video,
            "form" => R::Form,
            "abbr" => R::Abbr,
            "article" => R::Article,
            "code" => R::Code,
            "em" => R::Emphasis,
            "strong" => R::Strong,
            "search" => R::Search,
            "del" | "s" => R::ContentDeletion,
            "ins" => R::ContentInsertion,
            "sub" => R::Subscript,
            "sup" => R::Superscript,
            "main" => R::Main,
            "mark" => R::Mark,
            "nav" => R::Navigation,
            "aside" => R::Complementary,
            "section" => R::Section,
            "dialog" => R::Dialog,
            "html" => R::GenericContainer,
            "iframe" | "frame" => R::Iframe,
            "header" => R::Header,
            "footer" => R::Footer,
            "blockquote" => R::Blockquote,
            "caption" => R::Caption,
            "figcaption" => R::Figcaption,
            "figure" => R::Figure,
            "time" => R::Time,
            "embed" => R::EmbeddedObject,
            "object" => R::PluginObject,
            "hr" => R::Splitter,
            _ => self.layout_role(i),
        }
    }

    fn within(&self, i: usize, f: impl Fn(&Src) -> bool) -> bool {
        let mut p = self.s[i].parent;
        while p != NONE {
            if f(&self.s[p]) {
                return true;
            }
            p = self.s[p].parent;
        }
        false
    }

    fn svg_role(&self, i: usize) -> R {
        let e = &self.s[i];
        match e.local.as_str() {
            "svg" => {
                if self.within(i, |p| p.svg("svg")) {
                    R::Group
                } else {
                    R::SvgRoot
                }
            }
            "g" | "foreignObject" => R::Group,
            "image" => R::Image,
            "use" => R::GraphicsObject,
            "circle" | "ellipse" | "line" | "path" | "polygon" | "polyline" | "rect" => {
                R::GraphicsSymbol
            }
            _ => R::GenericContainer,
        }
    }

    fn input_role(&self, i: usize) -> R {
        let e = &self.s[i];
        let kind = e.input_type().unwrap_or("text");
        let list = e
            .attr("list")
            .and_then(|l| self.ids.get(&(e.scope, l)))
            .is_some_and(|l| self.s[*l].html("datalist"));
        let takes_list = !matches!(
            kind,
            "color"
                | "button"
                | "submit"
                | "reset"
                | "image"
                | "checkbox"
                | "radio"
                | "file"
                | "hidden"
                | "password"
        );
        if list && takes_list {
            return R::TextFieldWithComboBox;
        }
        match kind {
            "button" | "reset" | "submit" => self.button_role(i),
            "checkbox" if e.attr("switch").is_some() => R::Switch,
            "checkbox" => R::CheckBox,
            "date" => R::Date,
            "datetime-local" | "month" | "week" => R::DateTime,
            "file" | "image" => R::Button,
            "radio" => R::RadioButton,
            "number" => R::SpinButton,
            "range" => R::Slider,
            "search" => R::SearchBox,
            "color" => R::ColorWell,
            "time" => R::InputTime,
            _ => R::TextField,
        }
    }

    /// Роль по боксу, когда разметка роли не даёт.
    fn layout_role(&self, i: usize) -> R {
        let e = &self.s[i];
        if e.html("br") {
            return R::LineBreak;
        }
        if e.html("canvas") {
            return R::Canvas;
        }
        if e.rendered {
            match self.style(i).map_or("", |s| s.display.as_str()) {
                "list-item" => return R::ListItem,
                "table" | "inline-table" => return R::LayoutTable,
                "table-row" => return R::LayoutTableRow,
                "table-cell" => return R::LayoutTableCell,
                _ => {}
            }
        }
        let grouped = e.ns == Ns::Html
            && ["popover", "autofocus", "draggable"]
                .iter()
                .any(|a| e.attr(a).is_some());
        if grouped {
            R::Group
        } else {
            R::GenericContainer
        }
    }

    fn table_role(&self, i: usize) -> Option<R> {
        let mut p = self.s[i].parent;
        while p != NONE {
            if self.s[p].html("table") {
                return Some(self.role[p]).filter(|r| r.is_table());
            }
            p = self.s[p].parent;
        }
        None
    }

    /// `th` без `scope` (`DecideRoleFromSiblings`).
    fn header_from_siblings(&self, i: usize) -> R {
        let row = self.s[i].parent;
        if row == NONE {
            return R::ColumnHeader;
        }
        let cells: Vec<usize> = self.s[row]
            .kids
            .iter()
            .copied()
            .filter(|k| self.s[*k].kind == Kind::Element)
            .collect();
        let at = cells.iter().position(|k| *k == i).unwrap_or(0);
        let near = |k: Option<usize>| k.and_then(|k| cells.get(k)).copied();
        let prev = near(at.checked_sub(1));
        let next = near(Some(at + 1));
        if prev.is_none() && next.is_none() {
            return R::ColumnHeader;
        }
        let th = |k: Option<usize>| k.is_some_and(|k| self.s[k].html("th"));
        if th(prev) && th(next) {
            return R::ColumnHeader;
        }
        let data = |k: Option<usize>| k.is_some_and(|k| self.s[k].html("td") && self.has_text(k));
        if data(prev) || data(next) {
            return R::RowHeader;
        }
        if !self.s[row].html("tr") {
            return R::ColumnHeader;
        }
        let last = cells.len() - 1;
        let edge = [Some(0), Some(last), Some(1), last.checked_sub(1)];
        if edge.into_iter().any(|k| data(near(k))) {
            R::RowHeader
        } else {
            R::ColumnHeader
        }
    }

    /// Ячейка не пуста: есть непробельный текст или элемент.
    fn has_text(&self, i: usize) -> bool {
        self.s[i].kids.iter().any(|k| match self.s[*k].kind {
            Kind::Element => true,
            Kind::Text => !self.s[*k].text.chars().all(is_space),
            _ => false,
        })
    }

    /// Таблица данных или раскладки (`AXNodeObject::IsDataTable`).
    fn is_data_table(&self, i: usize) -> bool {
        const MANY_ROWS: usize = 20;
        let e = &self.s[i];
        if !e.rendered || e.attr("role").is_some() || self.editable(i).is_some() {
            return true;
        }
        let kid = |names: &[&str]| e.kids.iter().any(|k| self.s[*k].html_any(names));
        if ["summary", "rules"]
            .iter()
            .any(|a| e.attr(a).is_some_and(|v| !v.is_empty()))
            || kid(&["thead", "tfoot", "caption", "col", "colgroup"])
        {
            return true;
        }
        let mut rows: Vec<usize> = Vec::new();
        for k in &e.kids {
            if self.s[*k].html("tr") {
                rows.push(*k);
            } else if self.s[*k].html("tbody") {
                rows.extend(
                    self.s[*k]
                        .kids
                        .iter()
                        .copied()
                        .filter(|r| self.s[*r].html("tr")),
                );
            }
        }
        if rows.len() >= MANY_ROWS {
            return true;
        }
        let cells_of = |r: usize| {
            self.s[r]
                .kids
                .iter()
                .copied()
                .filter(|c| self.s[*c].html_any(&["td", "th"]))
        };
        let columns = rows.iter().map(|r| cells_of(*r).count()).max().unwrap_or(0);
        if rows.is_empty() || columns == 0 || (rows.len() == 1 && columns == 1) {
            return false;
        }
        let empty = Style::default();
        let table = e.style.as_ref().unwrap_or(&empty);
        let background = |s: &Style| {
            if s.background == "rgba(0, 0, 0, 0)" {
                String::new()
            } else {
                s.background.clone()
            }
        };
        let (mut valid, mut bordered, mut filled) = (0usize, 0usize, 0usize);
        let mut sides = [0usize; 4];
        for r in &rows {
            for c in cells_of(*r) {
                let cell = &self.s[c];
                if cell.html("th")
                    || ["headers", "abbr", "axis", "scope"]
                        .iter()
                        .any(|a| cell.attr(a).is_some_and(|v| !v.is_empty()))
                {
                    return true;
                }
                let Some(style) = cell.style.as_ref().filter(|_| cell.rendered) else {
                    continue;
                };
                valid += 1;
                if style.hide_empty {
                    return true;
                }
                if style.borders.iter().any(|b| *b) {
                    bordered += 1;
                }
                for (n, b) in sides.iter_mut().zip(style.borders) {
                    *n += usize::from(b);
                }
                let own = background(style);
                if !own.is_empty() && own != background(table) {
                    filled += 1;
                }
                if bordered >= 10 || (table.spacing && filled >= 10) {
                    return true;
                }
            }
        }
        if valid <= 1 {
            return false;
        }
        let half = valid / 2;
        if bordered >= half && bordered > 0
            || filled >= half && filled > 0 && table.spacing
            || sides.iter().any(|n| *n >= half && *n > 0)
        {
            return true;
        }
        let colors: Vec<String> = rows
            .iter()
            .take(5)
            .map(|r| self.style(*r).map(background).unwrap_or_default())
            .collect();
        colors.len() > 2
            && colors.windows(2).all(|w| w[0] != w[1])
            && colors.windows(3).all(|w| w[0] == w[2])
    }

    // Состояния.

    fn disabled_field(&self, i: usize) -> bool {
        let e = &self.s[i];
        e.field.as_ref().and_then(|f| f.disabled) == Some(true)
            || e.html_any(&["button", "fieldset"])
                && (e.attr("disabled").is_some()
                    || e.html("button")
                        && self.within(i, |p| p.html("fieldset") && p.attr("disabled").is_some()))
    }

    /// Правимый узел: `Some(true)` — с оформлением (`contenteditable`), `Some(false)` — без.
    fn editable(&self, i: usize) -> Option<bool> {
        if self.s[i].atomic_text_field() {
            return Some(false);
        }
        self.editing[i]
    }

    /// Корень правки `contenteditable`.
    fn editable_root(&self, i: usize) -> bool {
        let p = self.s[i].parent;
        self.s[i].editable_host() && (p == NONE || self.editable(p).is_none())
    }

    fn focusable(&self, i: usize) -> bool {
        let e = &self.s[i];
        if e.kind == Kind::Document {
            return true;
        }
        if e.kind != Kind::Element
            || self.inert[i] != NONE
            || (e.parent != NONE && self.inert[e.parent] != NONE)
        {
            return false;
        }
        if e.html("option") {
            return !self.disabled_field(i);
        }
        if !e.rendered && !e.in_canvas
            || !self.style(i).is_some_and(|s| s.visible)
            || self.disabled_field(i)
        {
            return false;
        }
        e.attr("tabindex")
            .is_some_and(|t| t.trim().parse::<i32>().is_ok())
            || e.html_any(&["a", "area"]) && e.attr("href").is_some()
            || e.svg("a") && (e.attr("href").is_some() || e.attr("xlink:href").is_some())
            || e.html_any(&["button", "select", "textarea", "iframe", "frame", "object"])
            || e.input_type().is_some_and(|t| t != "hidden")
            || e.html_any(&["audio", "video"]) && e.attr("controls").is_some()
            || e.html("summary")
                && self.native[i] != R::GenericContainer
                && e.parent != NONE
                && self.s[e.parent].html("details")
            || e.editable_host()
    }

    fn hides_by_aria(&self, i: usize) -> bool {
        let e = &self.s[i];
        e.kind == Kind::Element
            && !e.html_any(&["html", "body"])
            && !(e.html("option") && e.in_menu)
            && self
                .token(i, "aria-hidden")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }

    /// Узел скрыт стилем (`IsHiddenViaStyle`).
    fn hidden_by_style(&self, i: usize) -> Option<&'static str> {
        let e = &self.s[i];
        match e.kind {
            Kind::Document => None,
            Kind::Text if e.parent == NONE => None,
            Kind::Text => self.hidden_by_style(e.parent),
            _ if e.in_menu => None,
            _ => {
                let style = self.style(i);
                if e.rendered || e.in_canvas {
                    return (!style.is_some_and(|s| s.visible)).then_some("notVisible");
                }
                let bare = e.html_any(&["area", "option"])
                    || style.is_some_and(|s| s.display == "contents");
                (!bare).then_some("notRendered")
            }
        }
    }

    // Пропуск и включение.

    /// Причины пропуска узла (`AXNodeObject::ComputeIsIgnored`); `None` — не пропущен.
    fn why_ignored(&self, i: usize) -> Option<Vec<Why>> {
        const DULL: Why = ("uninteresting", NONE);
        const PRESENTATIONAL: Why = ("presentationalRole", NONE);
        let e = &self.s[i];
        if e.kind == Kind::Document {
            return None;
        }
        if self.hidden[i] != NONE {
            let root = self.hidden[i];
            return Some(vec![if root == i {
                ("ariaHiddenElement", NONE)
            } else {
                ("ariaHiddenSubtree", root)
            }]);
        }
        if self.inert[i] != NONE {
            let root = self.inert[i];
            return Some(vec![if root == i {
                ("inertElement", NONE)
            } else {
                ("inertSubtree", root)
            }]);
        }
        if let Some(why) = self.hidden_by_style(i) {
            return Some(vec![(why, NONE)]);
        }
        let up = e.parent;
        if e.in_menu {
            let mut select = up;
            while select != NONE && !self.s[select].menu {
                select = self.s[select].parent;
            }
            if select != NONE && self.ignored[select].is_some() {
                return self.ignored[select].clone();
            }
        }
        let role = self.role[i];
        if e.kind == Kind::Text {
            if up != NONE && self.role[up] == R::RubyAnnotation {
                return Some(vec![DULL]);
            }
            if up != NONE && self.role[up] == R::LabelText && self.ignored[up].is_some() {
                return Some(vec![PRESENTATIONAL]);
            }
            return None;
        }
        if role == R::None {
            return Some(vec![PRESENTATIONAL]);
        }
        if role == R::RubyAnnotation {
            return Some(vec![DULL]);
        }
        if e.ns == Ns::Svg {
            if self.within(i, |p| p.svg("symbol")) {
                return Some(vec![DULL]);
            }
            let kid = |f: &dyn Fn(&Src) -> bool| e.kids.iter().any(|k| f(&self.s[*k]));
            if role == R::SvgRoot && kid(&|k| k.kind == Kind::Element)
                || kid(&|k| k.svg("title") || k.svg("desc"))
            {
                return None;
            }
        }
        if role.is_table_part() || e.html_any(&["thead", "tfoot"]) {
            return None;
        }
        if e.html("html") {
            return Some(vec![DULL]);
        }
        let native = self.native[i];
        let clickable =
            !self.disabled_field(i) && (e.mouse || e.editable_host() || native.is_clickable());
        if self.focusable(i) && !e.html("body")
            || role.is_link()
            || clickable
            || matches!(role, R::Heading | R::DocSubtitle | R::Header | R::Footer)
            || role.is_control()
            || e.html_any(&["optgroup", "hgroup"])
            || e.attr("role").is_some_and(|r| !r.trim().is_empty())
            || self.editable_root(i)
            || e.html("legend") && !(up != NONE && self.s[up].html("optgroup"))
            || role.always_included()
            || e.attrs.iter().any(|(k, _)| k.starts_with("aria-"))
            || e.attr("title").is_some_and(|t| !t.is_empty())
        {
            return None;
        }
        if role.is_image() && e.ns != Ns::Svg {
            return (e.attr("alt") == Some("")).then(|| vec![("emptyAlt", NONE)]);
        }
        if e.scope == 0
            && e.ns != Ns::Svg
            && (e.html("a") && e.attr("name").is_some_and(|n| !n.is_empty())
                || e.attr("id").is_some_and(|n| !n.is_empty())
                    && !e.html_any(&["label", "optgroup"]))
        {
            return None;
        }
        let siblings = |p: usize| {
            self.s[p]
                .kids
                .iter()
                .filter(|k| self.s[**k].kind == Kind::Element)
                .count()
        };
        if !matches!(native, R::SvgRoot | R::Canvas | R::EmbeddedObject)
            && e.rendered
            && self.style(i).is_some_and(Style::atomic)
            && up != NONE
            && siblings(up) > 1
        {
            return None;
        }
        if e.html("span") {
            return Some(vec![DULL]);
        }
        if e.html("label") {
            return self
                .redundant_label(i)
                .then(|| vec![("labelFor", e.control)]);
        }
        if e.svg("foreignObject") {
            return Some(vec![PRESENTATIONAL]);
        }
        if e.in_canvas {
            return None;
        }
        if !e.rendered {
            return Some(vec![DULL]);
        }
        if e.html_any(&["iframe", "frame", "embed", "object", "br", "canvas"]) {
            return None;
        }
        if self.style(i).is_some_and(|s| s.scrolls || s.positioned) || self.holds_lines(i) {
            return None;
        }
        Some(vec![DULL])
    }

    /// Блок, чьи дети — строки (`LayoutBlockFlow::ChildrenInline` с первым ребёнком).
    fn holds_lines(&self, i: usize) -> bool {
        if self.style(i).is_none_or(Style::inline) {
            return false;
        }
        let mut lines = self.has_pseudo(i, false) || self.has_pseudo(i, true);
        let mut stack: Vec<usize> = self.s[i].kids.iter().rev().copied().collect();
        while let Some(k) = stack.pop() {
            let e = &self.s[k];
            match e.kind {
                Kind::Text => lines |= self.text[k].as_ref().is_some_and(|t| !t.is_empty()),
                Kind::Element if e.rendered => {
                    let style = self.style(k);
                    if style.is_some_and(Style::inline) {
                        lines = true;
                    } else if !style.is_some_and(|s| s.out_of_flow) {
                        return false;
                    }
                }
                Kind::Element if style_contents(self.style(k)) => stack.extend(e.kids.iter().rev()),
                _ => {}
            }
        }
        lines
    }

    /// `label` флажка или переключателя, чьё имя он и так даёт (`IsRedundantLabel`).
    fn redundant_label(&self, i: usize) -> bool {
        let c = self.s[i].control;
        if c == NONE {
            return false;
        }
        let field = &self.s[c];
        if !matches!(field.input_type(), Some("checkbox" | "radio"))
            || !field.rendered
            || !self.style(c).is_some_and(|s| s.visible)
        {
            return false;
        }
        if ["aria-label", "aria-labelledby", "aria-labeledby"]
            .iter()
            .any(|a| self.attr(c, a).is_some_and(|v| !v.trim().is_empty()))
        {
            return false;
        }
        let mut kids = self.s[i]
            .kids
            .iter()
            .filter(|k| self.s[**k].kind == Kind::Element);
        match (kids.next(), kids.next()) {
            (None, _) => true,
            (Some(k), None) => *k == c,
            _ => false,
        }
    }

    /// Узел — цель имени или описания, даёт имя содержимым или лежит в таком узле.
    fn needed_for_name(&self, i: usize) -> bool {
        let e = &self.s[i];
        if self.target[i] {
            return true;
        }
        if e.kind == Kind::Element
            && (self.ignored[i].is_none() || self.focusable(i))
            && self.takes_contents(i, false)
        {
            return true;
        }
        e.parent != NONE && self.role[i] != R::Group && self.named[e.parent]
    }

    /// Узел сам стоит в дереве (`ComputeIsIgnoredButIncludedInTree` и правила пробелов); иначе на
    /// его месте его дети.
    fn is_in_tree(&self, i: usize) -> bool {
        let e = &self.s[i];
        if e.html_any(&[
            "head", "style", "script", "noframes", "title", "colgroup", "col",
        ]) || e.svg("style")
        {
            return false;
        }
        let blank = e.kind == Kind::Text && e.text.chars().all(is_space);
        if e.kind == Kind::Text {
            match &self.text[i] {
                Some(t) if t.is_empty() => return false,
                None if blank => return false,
                Some(t)
                    if t.chars().all(is_space) && t.as_str() == " " && !self.space_matters(i) =>
                {
                    return false;
                }
                _ => {}
            }
        }
        if self.ignored[i].is_none() {
            return true;
        }
        if self.owner[i] != NONE || self.owns.contains_key(&i) || e.html("label") || e.shadow_child
        {
            return true;
        }
        if e.parent != NONE && e.dom_parent != e.parent {
            return true;
        }
        let up = e.parent;
        if up != NONE
            && (self.s[up].html("label") && !e.html("span") || self.s[up].html_any(&["map", "rt"]))
        {
            return true;
        }
        if e.kind == Kind::Element
            && (self.has_pseudo(i, false) || self.has_pseudo(i, true) || self.marker(i).is_some())
        {
            return true;
        }
        let hidden = self.hidden_by_style(i).is_some();
        if self.named[i]
            && (hidden
                || !e.rendered && !e.html_any(&["datalist", "option"])
                || self.hidden[i] != NONE && !e.html_any(&["iframe", "frame", "embed", "object"]))
        {
            return true;
        }
        if e.kind != Kind::Element {
            return false;
        }
        if e.html_any(&[
            "html", "body", "video", "audio", "menu", "rt", "table", "tbody", "tr", "td", "th",
        ]) || e.attr("aria-lang").is_some()
        {
            return true;
        }
        let breaks = e.rendered
            && (e.html("br") || !self.style(i).is_some_and(Style::inline))
            && self.role[i] != R::None;
        breaks && !hidden && self.hidden[i] == NONE && self.inert[i] == NONE
    }

    /// Пробельный текст нужен дереву, только если разделяет строчное содержимое.
    fn space_matters(&self, i: usize) -> bool {
        let next = self.neighbor(i, true);
        let prev = self.neighbor(i, false);
        match (prev, next) {
            (Some(p), Some(n)) => {
                !self.ignores_space(p, false, 0) && !self.ignores_space(n, true, 0)
            }
            _ => false,
        }
    }

    /// Следующий (предыдущий) сосед узла или ближайшего предка, у которого он есть.
    fn neighbor(&self, i: usize, forward: bool) -> Option<usize> {
        let mut at = i;
        loop {
            let p = self.s[at].parent;
            if p == NONE {
                return None;
            }
            let kids = &self.s[p].kids;
            let k = if forward {
                Some(self.pos[at] + 1)
            } else {
                self.pos[at].checked_sub(1)
            };
            if let Some(n) = k.and_then(|k| kids.get(k)) {
                return Some(*n);
            }
            at = p;
        }
    }

    /// `CanIgnoreSpaceNextTo`: `after` — узел стоит после пробела.
    fn ignores_space(&self, i: usize, after: bool, depth: u32) -> bool {
        let e = &self.s[i];
        if e.kind == Kind::Other || !e.rendered {
            return true;
        }
        if depth > 3 {
            return false;
        }
        if e.html("br") {
            return !after || e.attr("role").is_none();
        }
        if e.kind == Kind::Text {
            let t = self.text[i].as_deref().unwrap_or("");
            if t.is_empty() {
                return false;
            }
            let edge = if after {
                t.chars().next()
            } else {
                t.chars().next_back()
            };
            return edge.is_some_and(is_space);
        }
        if e.html("img") || e.input_type() == Some("image") || self.role[i].is_image() {
            return false;
        }
        if !self.style(i).is_some_and(Style::inline)
            || matches!(
                self.aria[i],
                R::Cell | R::GridCell | R::ColumnHeader | R::RowHeader
            )
        {
            return true;
        }
        let kid = if after { e.kids.first() } else { e.kids.last() };
        match kid {
            Some(k) => self.ignores_space(*k, after, depth + 1),
            None if !e.gives => false,
            None => self
                .neighbor(i, after)
                .is_some_and(|n| self.ignores_space(n, after, depth + 1)),
        }
    }

    // Дети.

    fn has_pseudo(&self, i: usize, after: bool) -> bool {
        let text = if after {
            &self.s[i].after
        } else {
            &self.s[i].before
        };
        // Не строчный псевдоэлемент без текста (`clearfix`) в дерево не идёт.
        text.as_ref().is_some_and(|t| {
            !(t.starts_with(' ') && t.chars().all(is_space))
                || self.style(i).is_some_and(Style::inline)
        })
    }

    /// Текст маркера пункта (`ListMarker::MarkerText`).
    fn marker(&self, i: usize) -> Option<String> {
        let e = &self.s[i];
        let style = self.style(i).filter(|_| e.list_item())?;
        let kind = style.marker.as_str();
        if let Some(text) = kind.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            return Some(text.to_string());
        }
        Some(match kind {
            "" | "none" => return None,
            "disc" => "\u{2022} ".into(),
            "circle" => "\u{25e6} ".into(),
            "square" => "\u{25aa} ".into(),
            "disclosure-open" => "\u{25be} ".into(),
            "disclosure-closed" => "\u{25b8} ".into(),
            _ => format!("{}. ", counter(self.ordinal[i].into(), kind)),
        })
    }

    fn can_have_children(&self, i: usize) -> bool {
        let e = &self.s[i];
        !(e.html_any(&[
            "map", "img", "iframe", "frame", "br", "hr", "progress", "option", "meter",
        ]) || matches!(e.input_type(), Some("checkbox" | "radio" | "range")))
    }

    /// Все дети части по порядку, включая не вошедшие в дерево.
    fn raw(&self, id: Id) -> Vec<Id> {
        let n = id.n;
        let part = |part| Id { n, part };
        let e = &self.s[n];
        let mut out = Vec::new();
        match id.part {
            AxPart::Own if e.kind == Kind::Text => {}
            AxPart::Own => {
                if self.can_have_children(n) {
                    if e.atomic_text_field() {
                        if e.rendered {
                            if e.attr("placeholder").is_some_and(|p| !p.is_empty()) {
                                out.push(part(AxPart::Placeholder));
                            }
                            out.push(part(AxPart::Editor));
                        }
                    } else if e.button_input() {
                        if e.rendered && !self.field_text(n).is_empty() {
                            out.push(part(AxPart::EditorText));
                        }
                    } else if e.menu {
                        out.push(part(AxPart::Popup));
                    } else {
                        if self.marker(n).is_some() {
                            out.push(part(AxPart::Marker));
                        }
                        if self.has_pseudo(n, false) {
                            out.push(part(AxPart::Before));
                        }
                        out.extend(self.natural(n));
                        if self.has_pseudo(n, true) {
                            out.push(part(AxPart::After));
                        }
                    }
                }
                out.extend(self.owns.get(&n).into_iter().flatten().copied().map(own));
            }
            AxPart::Popup => out.extend(self.natural(n)),
            AxPart::Marker => out.push(part(AxPart::MarkerText)),
            AxPart::Before if !self.pseudo_text(id).is_empty() => {
                out.push(part(AxPart::BeforeText))
            }
            AxPart::After if !self.pseudo_text(id).is_empty() => out.push(part(AxPart::AfterText)),
            AxPart::Editor if !self.field_text(n).is_empty() => out.push(part(AxPart::EditorText)),
            AxPart::Placeholder if self.field_text(n).is_empty() => {
                out.push(part(AxPart::PlaceholderText));
            }
            _ => {}
        }
        out
    }

    fn natural(&self, n: usize) -> impl Iterator<Item = Id> + '_ {
        self.s[n]
            .kids
            .iter()
            .copied()
            .filter(|k| self.owner[*k] == NONE && self.s[*k].kind != Kind::Other)
            .map(own)
    }

    fn pseudo_text(&self, id: Id) -> &str {
        let e = &self.s[id.n];
        let t = match id.part {
            AxPart::Before | AxPart::BeforeText | AxPart::BeforeLine => e.before.as_deref(),
            AxPart::After | AxPart::AfterText | AxPart::AfterLine => e.after.as_deref(),
            _ => None,
        };
        let t = t.unwrap_or("");
        // Крайние пробелы — знак не строчного псевдоэлемента (`css_content_text`).
        t.strip_prefix(' ')
            .and_then(|t| t.strip_suffix(' '))
            .unwrap_or(t)
    }

    /// Дети в дереве: на месте не вошедших — их дети.
    fn children(&self, id: Id) -> Vec<Id> {
        let mut out = Vec::new();
        out.extend(self.line(id));
        let mut stack = self.raw(id);
        stack.reverse();
        while let Some(c) = stack.pop() {
            if c.part != AxPart::Own || self.included[c.n] {
                out.push(c);
            } else {
                let at = stack.len();
                stack.extend(self.raw(c));
                stack[at..].reverse();
            }
        }
        out
    }

    /// Строка под текстом: только у показанного и не пропущенного. Разбивки по строкам нет — бокс
    /// один на текст.
    fn line(&self, id: Id) -> Option<Id> {
        let part = match id.part {
            AxPart::Own if self.s[id.n].kind == Kind::Text => AxPart::Line,
            AxPart::BeforeText => AxPart::BeforeLine,
            AxPart::AfterText => AxPart::AfterLine,
            AxPart::EditorText => AxPart::EditorLine,
            AxPart::PlaceholderText => AxPart::PlaceholderLine,
            _ => return None,
        };
        let shown = if part == AxPart::Line {
            self.text[id.n].as_ref().is_some_and(|t| !t.is_empty())
        } else {
            self.text_part(id).is_some_and(|t| !t.is_empty())
        };
        (shown && self.part_ignored(id).is_none()).then_some(Id { n: id.n, part })
    }

    fn part_role(&self, id: Id) -> R {
        match id.part {
            AxPart::Line
            | AxPart::BeforeLine
            | AxPart::AfterLine
            | AxPart::EditorLine
            | AxPart::PlaceholderLine => R::InlineTextBox,
            AxPart::Own => self.role[id.n],
            AxPart::Before | AxPart::After | AxPart::Editor | AxPart::Placeholder => {
                R::GenericContainer
            }
            AxPart::BeforeText
            | AxPart::AfterText
            | AxPart::EditorText
            | AxPart::PlaceholderText
            | AxPart::MarkerText => R::StaticText,
            AxPart::Marker => R::ListMarker,
            AxPart::Popup => R::MenuListPopup,
        }
    }

    fn part_ignored(&self, id: Id) -> Option<Vec<Why>> {
        if id.part == AxPart::Own {
            return self.ignored[id.n].clone();
        }
        if let Some(why) = &self.ignored[id.n]
            && let Some((name, root)) = why.first()
        {
            // Скрытое целиком скрывает и части; прочие причины — дело самого узла.
            let root = if *root == NONE { id.n } else { *root };
            match *name {
                "ariaHiddenElement" | "ariaHiddenSubtree" => {
                    return Some(vec![("ariaHiddenSubtree", root)]);
                }
                "inertElement" | "inertSubtree" => return Some(vec![("inertSubtree", root)]),
                "notVisible" | "notRendered" => return Some(why.clone()),
                _ => {}
            }
        }
        match id.part {
            AxPart::Placeholder if !self.field_text(id.n).is_empty() => {
                Some(vec![("notRendered", NONE)])
            }
            AxPart::Placeholder => Some(vec![("uninteresting", NONE)]),
            AxPart::MarkerText => Some(vec![("presentationalRole", NONE)]),
            AxPart::Marker if self.s[id.n].html("summary") => {
                Some(vec![("presentationalRole", NONE)])
            }
            AxPart::Before | AxPart::After => {
                let text = if id.part == AxPart::Before {
                    &self.s[id.n].before
                } else {
                    &self.s[id.n].after
                };
                let block = text
                    .as_ref()
                    .is_some_and(|t| t.len() > 2 && t.starts_with(' ') && t.ends_with(' '));
                (!block).then(|| vec![("uninteresting", NONE)])
            }
            _ => None,
        }
    }

    /// Роль в выдаче (`ComputeFinalRoleForSerialization`).
    fn final_role(&self, id: Id) -> R {
        let i = id.n;
        let role = self.part_role(id);
        if id.part != AxPart::Own {
            return role;
        }
        let among = |roles: &[R]| {
            self.unignored_ancestors(i)
                .any(|a| roles.contains(&self.role[a]))
        };
        match role {
            R::SvgRoot
                if self
                    .children(id)
                    .iter()
                    .all(|c| self.part_ignored(*c).is_some()) =>
            {
                R::Image
            }
            R::ListItem => {
                let mut up = self
                    .unignored_ancestors(i)
                    .skip_while(|a| self.role[*a] != R::List)
                    .skip(1)
                    .take_while(|a| self.role[*a] != R::List);
                match up.find_map(|a| match self.role[a] {
                    R::DocBibliography => Some(R::DocBiblioEntry),
                    R::DocEndnotes => Some(R::DocEndnote),
                    _ => None,
                }) {
                    Some(r) => r,
                    None => role,
                }
            }
            R::Header
                if among(&[
                    R::Article,
                    R::Complementary,
                    R::Main,
                    R::Navigation,
                    R::Section,
                ]) =>
            {
                R::SectionHeader
            }
            R::Footer
                if among(&[
                    R::Article,
                    R::Complementary,
                    R::Main,
                    R::Navigation,
                    R::Section,
                ]) =>
            {
                R::SectionFooter
            }
            R::Complementary
                if self.aria[i] != R::Complementary
                    && !self.named_by_author(i)
                    && among(&[R::Article, R::Complementary, R::Navigation, R::Section]) =>
            {
                R::GenericContainer
            }
            R::Section if self.named_by_author(i) => R::Region,
            R::Section => R::SectionWithoutName,
            R::Cell => match self
                .unignored_ancestors(i)
                .find(|a| self.role[*a].is_table())
            {
                Some(t) if matches!(self.role[t], R::Grid | R::TreeGrid) => R::GridCell,
                _ => role,
            },
            _ => role,
        }
    }

    // Имя (AccName по `AXNodeObject::TextAlternative`).

    /// Роль даёт имя содержимым (`SupportsNameFromContents`).
    fn takes_contents(&self, i: usize, recursive: bool) -> bool {
        let e = &self.s[i];
        let role = self.role[i];
        match role {
            R::Row => {
                for a in self.unignored_ancestors(i) {
                    match self.role[a] {
                        R::Grid | R::TreeGrid => return true,
                        R::GenericContainer | R::None | R::Group | R::RowGroup => {}
                        _ => return false,
                    }
                }
                false
            }
            R::MenuListOption => self.option_label(i).is_none(),
            R::Term
            | R::Math
            | R::DisclosureTriangle
            | R::DisclosureTriangleGrouped
            | R::LayoutTableCell
            | R::LineBreak
            | R::StaticText => true,
            r if r.name_from_contents() => true,
            R::RubyAnnotation => !recursive,
            R::Group if !e.html("address") && e.ns != Ns::Svg => false,
            R::GenericContainer if e.html_any(&["html", "body"]) => false,
            R::Group
            | R::GenericContainer
            | R::Abbr
            | R::Canvas
            | R::Caption
            | R::Code
            | R::ContentDeletion
            | R::ContentInsertion
            | R::Definition
            | R::DescriptionList
            | R::Details
            | R::Emphasis
            | R::Figcaption
            | R::Footer
            | R::LabelText
            | R::LayoutTable
            | R::LayoutTableRow
            | R::Legend
            | R::List
            | R::ListItem
            | R::Mark
            | R::None
            | R::Paragraph
            | R::Region
            | R::Ruby
            | R::Section
            | R::SectionWithoutName
            | R::Strong
            | R::Subscript
            | R::Superscript
            | R::SvgRoot
            | R::Time => {
                recursive
                    || (e.focused
                        && self.editable(i).is_none()
                        && self.attr(i, "aria-activedescendant").is_none())
            }
            _ => false,
        }
    }

    /// Подпись `option` с одним текстовым ребёнком (или `label`).
    fn option_label(&self, i: usize) -> Option<String> {
        let e = &self.s[i];
        if !e.html("option") {
            return None;
        }
        match e.kids.as_slice() {
            [k] if self.s[*k].kind == Kind::Text => Some(simplify(
                e.attr("label")
                    .filter(|l| !l.is_empty())
                    .unwrap_or(&self.s[*k].text),
            )),
            _ => None,
        }
    }

    /// Текст узла без вычисленного имени: видимый, а без бокса — данные без лишних пробелов.
    fn own_text(&self, i: usize) -> String {
        match &self.text[i] {
            Some(t) => t.clone(),
            None => {
                let t = &self.s[i].text;
                let mut out = simplify(t);
                if !out.is_empty() {
                    if t.starts_with(is_space) {
                        out.insert(0, ' ');
                    }
                    if t.ends_with(is_space) {
                        out.push(' ');
                    }
                }
                out
            }
        }
    }

    /// Текст, который поле показывает само: значение, подпись кнопки, имя файла.
    fn field_text(&self, i: usize) -> String {
        let e = &self.s[i];
        if e.button_input() {
            let default = match e.input_type() {
                Some("submit") => "Submit",
                Some("reset") => "Reset",
                _ => "",
            };
            return e.attr("value").unwrap_or(default).to_string();
        }
        let value = e
            .field
            .as_ref()
            .and_then(|f| f.value.clone())
            .unwrap_or_default();
        match e.input_type() {
            Some("password") => "\u{2022}".repeat(value.chars().count()),
            Some("file") if value.is_empty() => "No file chosen".into(),
            Some("file") => value.rsplit('\\').next().unwrap_or("").to_string(),
            _ => value,
        }
    }

    /// Текст частей, у которых он и есть имя.
    fn text_part(&self, id: Id) -> Option<String> {
        match id.part {
            AxPart::Own if self.s[id.n].kind == Kind::Text => Some(self.own_text(id.n)),
            AxPart::Own if self.s[id.n].html("br") && self.role[id.n] == R::LineBreak => {
                Some("\n".into())
            }
            AxPart::Marker | AxPart::MarkerText => self.marker(id.n),
            AxPart::Line => Some(self.own_text(id.n)),
            AxPart::BeforeText | AxPart::AfterText | AxPart::BeforeLine | AxPart::AfterLine => {
                Some(self.pseudo_text(id).to_string())
            }
            AxPart::EditorText | AxPart::EditorLine => Some(self.field_text(id.n)),
            AxPart::PlaceholderText | AxPart::PlaceholderLine => {
                self.s[id.n].attr("placeholder").map(str::to_string)
            }
            _ => None,
        }
    }

    /// Имя узла: `recursive` — часть чужого имени.
    fn alternative(
        &self,
        id: Id,
        recursive: bool,
        mode: Mode,
        visited: &mut Walk<'_>,
        list: Option<&mut Vec<Source>>,
    ) -> (String, NameFrom) {
        #[cfg(test)]
        self.steps.set(self.steps.get() + 1);
        let i = id.n;
        let mut search = Search {
            list,
            superseded: false,
            hit: None,
        };
        if let Some(text) = self.text_part(id) {
            visited.add(id);
            search.add(Source {
                text: Some(text),
                ..Source::new(NameFrom::Contents)
            });
            return search.result();
        }
        let again = visited.has(id);
        if recursive
            && !again
            && id.part == AxPart::Own
            && let Some(value) = self.value_in_name(i, mode, visited)
        {
            return (value, NameFrom::Value);
        }
        visited.add(id);
        if id.part != AxPart::Own {
            // Части тени браузера: атрибутов ARIA у них нет.
            search.add(Source::attr(NameFrom::Related, "aria-labelledby"));
            search.add(Source::attr(NameFrom::Attribute, "aria-label"));
            if matches!(id.part, AxPart::Popup | AxPart::Placeholder) {
                search.add(Source::attr(NameFrom::Title, "title"));
            }
            if recursive {
                let text = self.descendants_text(id, recursive, mode, visited);
                search.add(Source {
                    text: Some(text),
                    ..Source::new(NameFrom::Contents)
                });
            }
            return search.result();
        }
        let e = &self.s[i];
        if e.html("slot") || self.hidden_for_name(id, mode) {
            return search.result();
        }
        if !mode.by_ref && !again {
            let name = self.labelledby(i);
            let mut s = Source::attr(NameFrom::Related, name);
            if let Some(v) = self.attr(i, name).filter(|v| !v.is_empty()) {
                s.attribute_value = Some(v.to_string());
                let (text, related) = self.text_of_refs(&self.refs(i, name), true, visited);
                s.invalid = text.trim().is_empty();
                s.text = (!s.invalid).then_some(text);
                s.related = related;
            }
            if search.add(s) {
                return search.result();
            }
        }
        let mut s = Source::attr(NameFrom::Attribute, "aria-label");
        if let Some(v) = self.attr(i, "aria-label").filter(|v| !v.trim().is_empty()) {
            s.attribute_value = Some(v.to_string());
            s.text = Some(v.to_string());
        }
        if search.add(s) {
            return search.result();
        }
        self.native_sources(i, visited, &mut search);
        if search.done() {
            return search.result();
        }
        let contents = (mode.by_ref || self.takes_contents(i, recursive))
            && !e.html("select")
            && !(e.atomic_text_field() && !mode.by_ref);
        if contents {
            let text = self.descendants_text(id, false, mode, visited);
            let mut s = Source::new(NameFrom::Contents);
            s.text = Some(text).filter(|t| !t.is_empty());
            if search.add(s) {
                return search.result();
            }
        }
        let blank_alt = e.html_any(&["img", "area"]) && e.attr("alt") == Some("");
        if e.kind == Kind::Element && (mode.by_ref || !self.prohibits_name(i)) && !blank_alt {
            search.add(self.tooltip(i));
        }
        let listed = search.list.is_some();
        let (mut text, from) = search.result();
        if e.input_type() == Some("file") && !listed {
            text = format!("{text}: {}", self.field_text(i));
        }
        if text.is_empty() && blank_alt {
            (text, NameFrom::AttributeEmpty)
        } else {
            (text, from)
        }
    }

    /// `title`, если он не повторяет текст узла (`TextAlternativeFromTooltip`).
    fn tooltip(&self, i: usize) -> Source {
        let mut s = Source::attr(NameFrom::Title, "title");
        if let Some(v) = self.attr(i, "title").filter(|v| !v.trim().is_empty())
            && simplify(v) != simplify(&self.inner_text(i))
        {
            s.attribute_value = Some(v.to_string());
            s.text = Some(v.to_string());
        }
        s
    }

    /// Видимый текст поддерева (`innerText` без переводов строк).
    fn inner_text(&self, i: usize) -> String {
        let mut out = String::new();
        let mut stack = vec![i];
        while let Some(k) = stack.pop() {
            let e = &self.s[k];
            if let Some(t) = &self.text[k]
                && self.hidden_by_style(k).is_none()
            {
                out.push_str(t);
            }
            if e.kind == Kind::Element && e.rendered && !self.style(k).is_some_and(Style::inline) {
                out.push(' ');
            }
            stack.extend(e.kids.iter().rev());
        }
        out
    }

    fn prohibits_name(&self, i: usize) -> bool {
        let e = &self.s[i];
        self.role[i].name_prohibited()
            && self.ignored[i].is_none()
            && !self.focusable(i)
            && !(e.ns == Ns::Html && e.local.contains('-'))
    }

    /// Имя узла как часть чужого (`AXObject::RecursiveTextAlternative`): посещённый узел вне обхода по
    /// `aria-labelledby` ничего не даёт — иначе поле внутри своей подписи читало бы её без конца. Каждый
    /// виток обхода, кроме вложенных пропущенных узлов ([`MAX_VISITED`]), идёт здесь: тут и [`MAX_DEPTH`].
    fn recursive_alternative(
        &self,
        id: Id,
        mode: Mode,
        visited: &mut Walk<'_>,
    ) -> (String, NameFrom) {
        if !visited.goes_deeper(self.limits.depth) || !mode.by_ref && visited.has(id) {
            return (String::new(), NameFrom::Nothing);
        }
        visited.depth += 1;
        let out = self.alternative(id, true, mode, visited, None);
        visited.depth -= 1;
        out
    }

    /// Имена узлов по ссылкам через пробел и сами узлы с текстами (`TextFromElements`): набор посещённых общий.
    fn text_of_refs(
        &self,
        targets: &[usize],
        labelledby: bool,
        visited: &mut Walk<'_>,
    ) -> (String, Vec<(usize, String)>) {
        let mut related = Vec::new();
        for t in targets {
            if let Some(text) = self.ready_text(*t, labelledby, visited) {
                related.push((*t, text));
                continue;
            }
            let mode = self.ref_mode(*t, labelledby);
            let (text, _) = self.recursive_alternative(own(*t), mode, visited);
            visited.add(own(*t));
            related.push((*t, text));
        }
        (joined(&related), related)
    }

    /// Имя по разметке (`NativeTextAlternative`).
    fn native_sources(&self, i: usize, visited: &mut Walk<'_>, search: &mut Search<'_>) {
        let e = &self.s[i];
        if e.kind == Kind::Document {
            // В списке источников Blink заводит `aria-label` корня сразу вытесненным.
            let root = e
                .kids
                .iter()
                .copied()
                .find(|k| self.s[*k].kind == Kind::Element);
            let label = root
                .and_then(|r| self.attr(r, "aria-label"))
                .filter(|l| !l.is_empty());
            let mut s = Source::attr(NameFrom::Attribute, "aria-label");
            s.superseded = search.list.is_some();
            s.attribute_value = label.map(str::to_string);
            s.text = label.map(str::to_string);
            if search.add(s) {
                return;
            }
            let mut s = Source::new(NameFrom::Related);
            s.native = Some("title");
            s.text = Some(self.title.to_string());
            search.add(s);
            return;
        }
        if let Some(label) = self.option_label(i) {
            if !label.is_empty() {
                search.add(Source {
                    text: Some(label),
                    ..Source::new(NameFrom::Contents)
                });
            }
            return;
        }
        if e.html("optgroup") {
            let label = simplify(e.attr("label").unwrap_or(""));
            if !label.is_empty() {
                search.add(Source {
                    text: Some(label),
                    ..Source::new(NameFrom::Attribute)
                });
            }
            return;
        }
        if e.labelable() {
            let labels = &self.labels[i];
            let mut s = Source::new(NameFrom::Related);
            s.native = Some("label");
            if let Some(last) = labels.last() {
                let by_for = self
                    .attr(*last, "for")
                    .is_some_and(|f| e.attr("id") == Some(f));
                s.native = Some(if by_for { "labelfor" } else { "labelwrapped" });
                let (text, related) = self.text_of_refs(labels, false, visited);
                s.text = Some(text.trim().to_string());
                s.related = related;
            }
            // Подпись есть — без списка источников разметку дальше не читают, даже если она пуста.
            let last = !labels.is_empty() && search.list.is_none();
            if search.add(s) || last {
                return;
            }
        }
        if e.button_input() {
            let mut s = Source::attr(NameFrom::Value, "value");
            s.text = e.attr("value").map(str::to_string);
            if search.add(s) {
                return;
            }
            if !e.rendered && e.attr("value").is_none() {
                search.add(Source {
                    text: Some(self.field_text(i)),
                    ..Source::new(NameFrom::Contents)
                });
            }
            return;
        }
        if e.input_type() == Some("image") {
            let mut s = Source::attr(NameFrom::Attribute, "alt");
            s.attribute_value = e.attr("alt").map(str::to_string);
            s.text = s.attribute_value.clone().filter(|t| !t.is_empty());
            if search.add(s) {
                return;
            }
            let mut s = Source::attr(NameFrom::Attribute, "value");
            s.text = e.attr("value").map(str::to_string);
            if search.add(s) || search.add(self.tooltip(i)) {
                return;
            }
            let mut s = Source::attr(NameFrom::Value, "type");
            s.attribute_value = e.attr("type").map(str::to_string);
            s.text = Some("Submit".into());
            search.add(s);
            return;
        }
        if e.input_type() == Some("file") {
            let label = if e.attr("multiple").is_some() {
                "Choose Files"
            } else {
                "Choose File"
            };
            search.add(Source {
                text: Some(label.into()),
                ..Source::attr(NameFrom::Contents, "value")
            });
            return;
        }
        let plain = e.atomic_text_field();
        if plain || self.editable_root(i) {
            if plain && search.add(self.tooltip(i)) {
                return;
            }
            let names: &[&'static str] = if plain {
                &["placeholder", "aria-placeholder"]
            } else {
                &["aria-placeholder"]
            };
            for name in names.iter().copied() {
                let mut s = Source::attr(NameFrom::Placeholder, name);
                if let Some(v) = e.attr(name).filter(|v| !v.is_empty()) {
                    s.attribute_value = Some(v.to_string());
                    s.text = Some(v.to_string());
                }
                if search.add(s) {
                    return;
                }
            }
            return;
        }
        if e.html_any(&["img", "area"]) || e.svg("image") && e.attr("alt").is_some() {
            let mut s = Source::attr(NameFrom::Attribute, "alt");
            if let Some(alt) = e.attr("alt") {
                s.from = if alt.is_empty() {
                    NameFrom::AttributeEmpty
                } else {
                    NameFrom::Attribute
                };
                s.attribute_value = Some(alt.to_string());
                s.text = Some(alt.to_string());
            }
            search.add(s);
            return;
        }
        let kid = |f: &dyn Fn(&Src) -> bool| e.kids.iter().copied().find(|k| f(&self.s[*k]));
        if e.html("table") {
            let mut s = Source::new(NameFrom::Caption);
            s.native = Some("tablecaption");
            if let Some(c) = kid(&|k| k.html("caption") && k.rendered) {
                let (text, related) = self.text_of_refs(&[c], false, visited);
                s.text = Some(text);
                s.related = related;
            }
            if search.add(s) {
                return;
            }
            let mut s = Source::attr(NameFrom::Attribute, "summary");
            if let Some(v) = e.attr("summary") {
                s.attribute_value = Some(v.to_string());
                s.text = Some(v.to_string());
            }
            search.add(s);
            return;
        }
        if e.html("fieldset") {
            let mut s = Source::new(NameFrom::Related);
            s.native = Some("legend");
            if let Some(l) = kid(&|k| k.html("legend"))
                && !visited.has(own(l))
            {
                let (text, related) = self.text_of_refs(&[l], false, visited);
                s.text = Some(text);
                s.related = related;
            }
            search.add(s);
            return;
        }
        if e.ns == Ns::Svg {
            let mut s = Source::new(NameFrom::Related);
            s.native = Some("title");
            if let Some(t) = kid(&|k| k.svg("title")) {
                let text = self.raw_text(t);
                s.related = vec![(t, text.clone())];
                s.text = Some(text);
            }
            if search.add(s) {
                return;
            }
            if e.svg("a") {
                let mut s = Source::attr(NameFrom::Attribute, "title");
                s.attribute_value = e.attr("xlink:title").map(str::to_string);
                s.text = s.attribute_value.clone();
                search.add(s);
            }
        }
    }

    /// `textContent` детей-текстов.
    fn raw_text(&self, i: usize) -> String {
        let kids = self.s[i]
            .kids
            .iter()
            .filter(|k| self.s[**k].kind == Kind::Text);
        simplify(&kids.map(|k| self.s[*k].text.as_str()).collect::<String>())
    }

    /// Значение поля как часть чужого имени (`GetValueContributionToName`).
    fn value_in_name(&self, i: usize, mode: Mode, visited: &mut Walk<'_>) -> Option<String> {
        let e = &self.s[i];
        let role = self.role[i];
        if e.atomic_text_field() {
            return Some(self.field_text(i));
        }
        if role.is_range() {
            return self
                .token(i, "aria-valuetext")
                .map(str::to_string)
                .or_else(|| self.range_value(i).map(number_text));
        }
        if !matches!(
            role,
            R::ComboBoxGrouping | R::ComboBoxMenuButton | R::ComboBoxSelect | R::ListBox
        ) {
            return None;
        }
        let picked: Vec<String> = self
            .selected_options(i)
            .into_iter()
            .map(|c| self.recursive_alternative(own(c), mode, visited).0)
            .collect();
        // Значение ARIA-combobox без выбранного пункта — его содержимое (`GetValueForControl`).
        if picked.is_empty() && role == R::ComboBoxMenuButton && !e.html("select") {
            return Some(self.descendants_text(own(i), false, Mode::default(), visited));
        }
        let text = picked
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if text.is_empty() {
            self.select_value(i)
        } else {
            Some(text)
        }
    }

    /// Выбранные пункты (`AXNodeObject::SelectedOptions`): среди детей, у комбобокса — его первого списка.
    fn selected_options(&self, i: usize) -> Vec<usize> {
        if self.s[i].html("select") {
            let mut out = self.picked(i);
            out.retain(|k| self.included[*k]);
            return out;
        }
        let kids = |i| {
            let kids = self.children(own(i)).into_iter();
            kids.filter(|c| c.part == AxPart::Own).map(|c| c.n)
        };
        if matches!(self.role[i], R::ComboBoxGrouping | R::ComboBoxMenuButton)
            && let Some(list) = kids(i).find(|k| self.role[*k] == R::ListBox)
        {
            return self.selected_options(list);
        }
        kids(i)
            .filter(|k| self.selected(*k) == Some(true))
            .collect()
    }

    /// Узел не даёт текста чужому имени (`IsHiddenForTextAlternativeCalculation`).
    fn hidden_for_name(&self, id: Id, mode: Mode) -> bool {
        let e = &self.s[id.n];
        match id.part {
            AxPart::Marker | AxPart::MarkerText => true,
            AxPart::Own if e.html("noscript") => true,
            AxPart::Own if e.kind != Kind::Element || e.svg("title") || e.svg("desc") => false,
            AxPart::Own if mode.root_hidden => false,
            AxPart::Own => self.hidden[id.n] != NONE || self.hidden_by_style(id.n).is_some(),
            AxPart::Placeholder => true,
            _ => false,
        }
    }

    /// Имя из содержимого (`TextFromDescendants`).
    fn descendants_text(
        &self,
        id: Id,
        recursive: bool,
        mode: Mode,
        visited: &mut Walk<'_>,
    ) -> String {
        if id.part == AxPart::Own && !self.can_have_children(id.n) {
            return if recursive {
                String::new()
            } else {
                simplify(&self.inner_text(id.n))
            };
        }
        let mut out = String::new();
        let mut prev: Option<(Id, NameFrom)> = None;
        for c in self.children(id) {
            if visited.full(self.limits.visited) {
                break;
            }
            if self.hidden_for_name(c, mode) {
                continue;
            }
            let (text, from) = if self.part_role(c) == R::None {
                visited.add(c);
                (
                    self.descendants_text(c, true, mode, visited),
                    NameFrom::Nothing,
                )
            } else {
                self.recursive_alternative(c, mode, visited)
            };
            if let Some((p, last)) = prev
                && !text.is_empty()
                && !out.is_empty()
                && !out.ends_with(is_space)
                && !text.starts_with(is_space)
                && self.spaced(p, c, last, from)
            {
                out.push(' ');
            }
            let last = if text.is_empty() {
                prev.map_or(NameFrom::Nothing, |p| p.1)
            } else {
                from
            };
            out.push_str(&text);
            prev = Some((c, last));
        }
        out
    }

    /// Между именами соседей нужен пробел (`ShouldInsertSpaceBetweenObjectsIfNeeded`).
    fn spaced(&self, a: Id, b: Id, from_a: NameFrom, from_b: NameFrom) -> bool {
        let apart = |f| {
            !matches!(
                f,
                NameFrom::Nothing | NameFrom::Contents | NameFrom::AttributeEmpty
            )
        };
        if apart(from_a)
            || apart(from_b)
            || self.part_role(a).is_control()
            || self.part_role(b).is_control()
        {
            return true;
        }
        let atomic = |id: Id| {
            id.part == AxPart::Own
                && self
                    .style(id.n)
                    .is_some_and(|s| s.atomic() || !s.inline() && self.s[id.n].rendered)
        };
        atomic(a) || atomic(b) || self.block_of(a) != self.block_of(b)
    }

    /// Ближайший блок узла.
    fn block_of(&self, id: Id) -> usize {
        let mut p = if id.part == AxPart::Own {
            self.s[id.n].parent
        } else {
            id.n
        };
        while p != NONE
            && self.s[p].kind == Kind::Element
            && (!self.s[p].rendered || self.style(p).is_some_and(|s| s.inline() && !s.atomic()))
        {
            p = self.s[p].parent;
        }
        p
    }

    /// Имя узла в выдаче с источниками (`GetName`).
    fn name(&self, id: Id) -> (String, NameFrom, Vec<Source>) {
        let ((text, from), sources) = self.walk(|w| {
            let mut sources = Vec::new();
            let out = self.alternative(id, false, Mode::default(), w, Some(&mut sources));
            (out, sources)
        });
        let role = self.part_role(id);
        if role == R::InlineTextBox {
            return (text, from, Vec::new());
        }
        if matches!(role, R::StaticText | R::LineBreak | R::ListMarker) {
            return (text, from, sources);
        }
        if id.part == AxPart::Own && self.prohibits_name(id.n) {
            return (String::new(), from, sources);
        }
        (squeeze(&text), from, sources)
    }

    /// Описание (`AXNodeObject::Description`).
    fn description(&self, i: usize, from: NameFrom) -> String {
        let e = &self.s[i];
        if e.kind != Kind::Element {
            return String::new();
        }
        let refs = self.refs(i, "aria-describedby");
        if !refs.is_empty() {
            return simplify(&self.walk(|w| self.text_of_refs(&refs, true, w).0));
        }
        if let Some(v) = self.attr(i, "aria-description") {
            return simplify(v);
        }
        let kid = |f: &dyn Fn(&Src) -> bool| e.kids.iter().copied().find(|k| f(&self.s[*k]));
        let text_of = |k: usize| simplify(&self.walk(|w| self.text_of_refs(&[k], false, w).0));
        let mut found = String::new();
        if e.ns == Ns::Svg
            && let Some(d) = kid(&|k| k.svg("desc"))
        {
            found = self.raw_text(d);
        }
        if found.is_empty() && e.button_input() && from != NameFrom::Value {
            found = simplify(e.attr("value").unwrap_or(""));
        }
        if found.is_empty()
            && self.role[i] == R::Ruby
            && let Some(t) = kid(&|k| k.html("rt"))
        {
            found = text_of(t);
        }
        if found.is_empty()
            && e.html("table")
            && from != NameFrom::Caption
            && let Some(c) = kid(&|k| k.html("caption"))
        {
            found = text_of(c);
        }
        if found.is_empty() && e.html("summary") && from != NameFrom::Contents {
            found =
                simplify(&self.walk(|w| self.descendants_text(own(i), false, Mode::default(), w)));
        }
        if found.is_empty() && from != NameFrom::Title {
            found = simplify(self.tooltip(i).text.as_deref().unwrap_or(""));
        }
        if found.is_empty() && self.prohibits_name(i) {
            found = simplify(
                &self
                    .walk(|w| self.alternative(own(i), false, Mode::default(), w, None))
                    .0,
            );
        }
        found
    }

    // Значение.

    fn number(&self, i: usize, name: &str) -> Option<f32> {
        self.attr(i, name)
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
    }

    /// Пределы значения (`MinValueForRange`, `MaxValueForRange`).
    fn range_limits(&self, i: usize) -> (Option<f32>, Option<f32>) {
        let e = &self.s[i];
        let role = self.role[i];
        let native = matches!(e.input_type(), Some("range"));
        // Умолчания ARIA: у `spinbutton` пределов нет.
        let bare = role != R::SpinButton;
        let min = self.number(i, "aria-valuemin").or_else(|| {
            if native || e.html_any(&["meter"]) {
                Some(self.number(i, "min").unwrap_or(0.0))
            } else if e.input_type() == Some("number") {
                self.number(i, "min")
            } else {
                bare.then_some(0.0)
            }
        });
        let max = self.number(i, "aria-valuemax").or_else(|| {
            if native {
                Some(self.number(i, "max").unwrap_or(100.0))
            } else if e.html("meter") || e.html("progress") {
                Some(self.number(i, "max").unwrap_or(1.0))
            } else if e.input_type() == Some("number") {
                self.number(i, "max")
            } else {
                bare.then_some(100.0)
            }
        });
        (min, max)
    }

    fn range_value(&self, i: usize) -> Option<f32> {
        let e = &self.s[i];
        let (min, max) = self.range_limits(i);
        if let Some(now) = self.number(i, "aria-valuenow") {
            if let Some(m) = min.filter(|m| now < *m) {
                return Some(m);
            }
            return Some(max.filter(|m| now > *m).unwrap_or(now));
        }
        if matches!(e.input_type(), Some("range" | "number")) {
            return e
                .field
                .as_ref()
                .and_then(|f| f.value.as_ref())
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite());
        }
        if e.html_any(&["meter", "progress"]) {
            let value = self.number(i, "value");
            let top = max.unwrap_or(1.0);
            // Полоса без `value` — неопределённая, значения нет.
            return value
                .or(e.html("meter").then_some(0.0))
                .map(|v| v.max(min.unwrap_or(0.0)).min(top));
        }
        match self.aria[i] {
            R::ScrollBar | R::Slider => Some(min.zip(max).map_or(50.0, |(a, b)| (a + b) / 2.0)),
            R::Splitter => Some(50.0),
            R::Meter => Some(min.unwrap_or(0.0)),
            R::SpinButton => Some(0.0),
            _ => None,
        }
    }

    /// Подпись выбранного пункта `select` с выпадающим меню.
    fn select_value(&self, i: usize) -> Option<String> {
        if !self.s[i].menu {
            return None;
        }
        let mut stack: Vec<usize> = self.s[i].kids.iter().rev().copied().collect();
        while let Some(k) = stack.pop() {
            let e = &self.s[k];
            if e.html("option") && e.field.as_ref().and_then(|f| f.selected) == Some(true) {
                let label = self
                    .attr(k, "aria-label")
                    .filter(|l| !l.is_empty())
                    .map(str::to_string);
                return label
                    .or_else(|| self.option_label(k))
                    .or_else(|| Some(self.deep_text(k)));
            }
            stack.extend(e.kids.iter().rev());
        }
        None
    }

    /// Текст поддерева без учёта боксов.
    fn deep_text(&self, i: usize) -> String {
        let mut out = String::new();
        let mut stack = vec![i];
        while let Some(k) = stack.pop() {
            out.push_str(&self.s[k].text);
            stack.extend(self.s[k].kids.iter().rev());
        }
        simplify(&out)
    }

    fn value(&self, id: Id) -> Option<AxValue> {
        if id.part != AxPart::Own {
            return None;
        }
        let i = id.n;
        if self.role[i].is_range() {
            return self.range_value(i).map(AxValue::Number);
        }
        let text = if self.s[i].menu {
            self.select_value(i)?
        } else if self.s[i].atomic_text_field()
            || matches!(
                self.s[i].input_type(),
                Some("date" | "datetime-local" | "month" | "week" | "time" | "color" | "file")
            )
        {
            self.field_text(i)
        } else if self.editable_root(i) {
            self.inner_text(i).trim().to_string()
        } else {
            return None;
        };
        (!text.is_empty()).then_some(AxValue::Text(text))
    }

    /// Выбранность пункта (`AXNodeObject::IsSelected`); `None` — не выбирается.
    fn selected(&self, i: usize) -> Option<bool> {
        let role = self.role[i];
        let grid = || {
            self.unignored_ancestors(i)
                .find(|a| self.role[*a].is_table())
                .is_some_and(|t| matches!(self.role[t], R::Grid | R::TreeGrid))
        };
        let widget = match role {
            R::Cell | R::ColumnHeader | R::RowHeader | R::Row => grid(),
            R::GridCell | R::ListBoxOption | R::MenuListOption | R::Tab | R::TreeItem => true,
            _ => false,
        };
        if !widget {
            return None;
        }
        if let Some(v) = self.token(i, "aria-selected") {
            return Some(!v.eq_ignore_ascii_case("false"));
        }
        if self.s[i].html("option") {
            return self.s[i].field.as_ref().and_then(|f| f.selected);
        }
        // Неявный выбор есть у `option` и `tab`.
        matches!(role, R::ListBoxOption | R::Tab).then_some(self.s[i].focused)
    }
}

/// Номера пунктов (`ListItemOrdinal::CalcValue`) одним проходом в порядке документа. Список — ближайший
/// предок `ol`, `ul` или `menu` с боксом, без него — родитель пункта. Счётчик `list-item` из CSS и
/// `contain: style` не учтены.
fn ordinals(s: &[Src]) -> Vec<i32> {
    let mut out = vec![0; s.len()];
    // Список, которому принадлежат дети узла: узлы идут в порядке документа, родитель раньше детей.
    let mut lists = vec![NONE; s.len()];
    let mut items = vec![0i32; s.len()];
    for (i, e) in s.iter().enumerate() {
        lists[i] = if e.rendered && e.html_any(&["ol", "ul", "menu"]) {
            i
        } else if e.parent == NONE {
            NONE
        } else {
            lists[e.parent]
        };
    }
    let list_of = |i: usize| match s[i].parent {
        NONE => NONE,
        p if lists[p] == NONE => p,
        p => lists[p],
    };
    for (i, _) in s.iter().enumerate().filter(|(_, e)| e.list_item()) {
        if let Some(n) = items.get_mut(list_of(i)) {
            *n = n.saturating_add(1);
        }
    }
    let mut last: Vec<Option<i32>> = vec![None; s.len()];
    for (i, e) in s.iter().enumerate().filter(|(_, e)| e.list_item()) {
        let list = list_of(i);
        let ol = s.get(list).filter(|l| l.html("ol"));
        let reversed = ol.is_some_and(|l| l.attr("reversed").is_some());
        let explicit = e.attr("value").filter(|_| e.html("li")).and_then(html_int);
        out[i] = explicit.unwrap_or_else(|| {
            let step = if reversed { -1 } else { 1 };
            match last.get(list).copied().flatten() {
                Some(n) => n.saturating_add(step),
                None => ol
                    .and_then(|l| l.attr("start").and_then(html_int))
                    .unwrap_or(if reversed { items[list] } else { 1 }),
            }
        });
        if let Some(n) = last.get_mut(list) {
            *n = Some(out[i]);
        }
    }
    out
}

/// Целое из атрибута (`ParseHTMLInteger`): пробелы впереди и хвост допустимы, вне `int` — ошибка.
fn html_int(v: &str) -> Option<i32> {
    let v = v.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    v[..v.len() - digits.len() + len].parse().ok()
}

fn style_contents(s: Option<&Style>) -> bool {
    s.is_some_and(|s| s.display == "contents")
}

fn math_role(local: &str) -> R {
    match local {
        "math" => R::MathMLMath,
        "mfrac" => R::MathMLFraction,
        "mi" => R::MathMLIdentifier,
        "mmultiscripts" => R::MathMLMultiscripts,
        "none" => R::MathMLNoneScript,
        "mn" => R::MathMLNumber,
        "mo" => R::MathMLOperator,
        "mover" => R::MathMLOver,
        "mprescripts" => R::MathMLPrescriptDelimiter,
        "mroot" => R::MathMLRoot,
        "mrow" => R::MathMLRow,
        "msqrt" => R::MathMLSquareRoot,
        "ms" => R::MathMLStringLiteral,
        "msub" => R::MathMLSub,
        "msubsup" => R::MathMLSubSup,
        "msup" => R::MathMLSup,
        "mtable" => R::MathMLTable,
        "mtd" => R::MathMLTableCell,
        "mtr" => R::MathMLTableRow,
        "mtext" => R::MathMLText,
        "munder" => R::MathMLUnder,
        "munderover" => R::MathMLUnderOver,
        _ => R::GenericContainer,
    }
}

/// Пробелы сжаты, крайние сохранены одним (`SimplifyName`).
fn squeeze(s: &str) -> String {
    let body = simplify(s);
    if body.is_empty() {
        return body;
    }
    let lead = if s.starts_with(is_space) { " " } else { "" };
    let trail = if s.ends_with(is_space) { " " } else { "" };
    format!("{lead}{body}{trail}")
}

/// Число как строка JavaScript (`String::Number`).
fn number_text(v: f32) -> String {
    v.to_string()
}

/// Счётчик пункта в стиле `list-style-type`; незнакомый стиль — десятичный.
fn counter(n: i64, kind: &str) -> String {
    let alphabet = |first: u8| {
        let mut n = n;
        let mut out = Vec::new();
        while n > 0 {
            let digit = u8::try_from((n - 1) % 26).unwrap_or(0);
            out.push(char::from(first + digit));
            n = (n - 1) / 26;
        }
        out.iter().rev().collect::<String>()
    };
    let roman = || {
        const DIGITS: [(i64, &str); 13] = [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ];
        let mut n = n;
        let mut out = String::new();
        for (value, digit) in DIGITS {
            while n >= value {
                out.push_str(digit);
                n -= value;
            }
        }
        out
    };
    match kind {
        "lower-alpha" | "lower-latin" if n > 0 => alphabet(b'a'),
        "upper-alpha" | "upper-latin" if n > 0 => alphabet(b'A'),
        "lower-roman" if (1..4000).contains(&n) => roman(),
        "upper-roman" if (1..4000).contains(&n) => roman().to_uppercase(),
        "decimal-leading-zero" if (0..10).contains(&n) => format!("0{n}"),
        _ => n.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Свойства (`inspector_type_builder_helper.cc`: `Fill*Properties`, `Fill*States`).

/// Ограничение узла (`AXRestriction`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Limit {
    None,
    Disabled,
    ReadOnly,
}

impl R {
    /// `ui::IsReadOnlySupported`.
    fn takes_readonly(self) -> bool {
        matches!(
            self,
            R::CheckBox
                | R::ColorWell
                | R::ComboBoxGrouping
                | R::ComboBoxMenuButton
                | R::ComboBoxSelect
                | R::Date
                | R::DateTime
                | R::Grid
                | R::GridCell
                | R::InputTime
                | R::ListBox
                | R::MenuItemCheckBox
                | R::MenuItemRadio
                | R::MenuListPopup
                | R::RadioButton
                | R::RadioGroup
                | R::SearchBox
                | R::Slider
                | R::SpinButton
                | R::Switch
                | R::TextField
                | R::TextFieldWithComboBox
                | R::TreeGrid
        )
    }

    /// Роли с `aria-required` (`aria_properties.json5`; `RadioButton` — `IsRequired`).
    fn takes_required(self) -> bool {
        self.is_combobox()
            || matches!(
                self,
                R::CheckBox
                    | R::ColumnHeader
                    | R::GridCell
                    | R::ListBox
                    | R::RadioButton
                    | R::RadioGroup
                    | R::RowHeader
                    | R::SearchBox
                    | R::SpinButton
                    | R::Switch
                    | R::TextField
                    | R::Tree
                    | R::TreeGrid
            )
    }

    /// `AXObject::SupportsARIAExpanded`.
    fn takes_expanded(self) -> bool {
        self.is_combobox()
            || matches!(
                self,
                R::Application
                    | R::Button
                    | R::CheckBox
                    | R::ColumnHeader
                    | R::DisclosureTriangle
                    | R::DisclosureTriangleGrouped
                    | R::GridCell
                    | R::Link
                    | R::ListItem
                    | R::MenuItem
                    | R::MenuItemCheckBox
                    | R::MenuItemRadio
                    | R::PopUpButton
                    | R::Row
                    | R::RowHeader
                    | R::Switch
                    | R::Tab
                    | R::ToggleButton
                    | R::TreeItem
            )
    }

    fn is_combobox(self) -> bool {
        matches!(
            self,
            R::ComboBoxGrouping
                | R::ComboBoxMenuButton
                | R::ComboBoxSelect
                | R::TextFieldWithComboBox
        )
    }

    fn is_cell(self) -> bool {
        matches!(
            self,
            R::Cell | R::GridCell | R::ColumnHeader | R::RowHeader | R::LayoutTableCell
        )
    }

    /// Роли, которым `aria-actions` запрещён (`aria_properties.json5`).
    fn refuses_actions(self) -> bool {
        matches!(
            self,
            R::Caption
                | R::Code
                | R::Definition
                | R::ContentDeletion
                | R::Emphasis
                | R::GenericContainer
                | R::ContentInsertion
                | R::Mark
                | R::Paragraph
                | R::Strong
                | R::Subscript
                | R::Suggestion
                | R::Superscript
                | R::Term
                | R::Time
        )
    }
}

impl Ax<'_> {
    /// Логический атрибут ARIA (`AriaBooleanAttribute`); `None` — не задан.
    fn aria_bool(&self, i: usize, name: &str) -> Option<bool> {
        self.token(i, name)
            .map(|v| !v.eq_ignore_ascii_case("false"))
    }

    fn embeds(&self, i: usize) -> bool {
        self.s[i].html_any(&["iframe", "frame", "object", "embed"])
    }

    /// `AXObject::CanSetFocusAttribute`.
    fn takes_focus(&self, i: usize) -> bool {
        !self.embeds(i)
            && self.focusable(i)
            && !(self.s[i].html("option") && self.within(i, |p| p.html("datalist")))
    }

    /// Выключен сам, без оглядки на предков.
    fn disabled_itself(&self, i: usize) -> bool {
        let e = &self.s[i];
        if self.embeds(i) {
            return self.hidden[i] != NONE || e.html_any(&["object", "embed"]) && !e.framed;
        }
        self.disabled_field(i) || self.is_true(i, "aria-disabled")
    }

    /// `ComputeIsDescendantOfDisabledNode`.
    fn under_disabled(&self, i: usize) -> bool {
        let mut at = i;
        loop {
            if self.s[at].kind == Kind::Document {
                return false;
            }
            if let Some(v) = self.aria_bool(at, "aria-disabled") {
                return v;
            }
            at = self.up(at);
            if at == NONE {
                return false;
            }
            if self.disabled_itself(at) {
                return true;
            }
        }
    }

    /// `AXNodeObject::Restriction`.
    fn limit(&self, i: usize) -> Limit {
        let e = &self.s[i];
        if e.kind != Kind::Element || e.html("optgroup") {
            return Limit::None;
        }
        if self.disabled_itself(i) || self.takes_focus(i) && self.under_disabled(i) {
            return Limit::Disabled;
        }
        if e.atomic_text_field() && e.field.as_ref().and_then(|f| f.readonly) == Some(true) {
            return Limit::ReadOnly;
        }
        let role = self.role[i];
        let in_grid = || {
            self.unignored_ancestors(i)
                .find(|a| self.role[*a].is_table())
                .is_some_and(|t| matches!(self.role[t], R::Grid | R::TreeGrid))
        };
        if !e.editable_host()
            && (role.takes_readonly() || role.is_cell() && in_grid())
            && let Some(v) = self.aria_bool(i, "aria-readonly")
        {
            return if v { Limit::ReadOnly } else { Limit::None };
        }
        if role.is_cell() {
            let mut up = self.unignored_ancestors(i);
            let row = up.next().map(|r| self.role[r]);
            if matches!(row, Some(R::Row | R::LayoutTableRow))
                && let Some(t) = up.next()
                && matches!(self.role[t], R::Grid | R::TreeGrid)
                && self.limit(t) == Limit::ReadOnly
            {
                return Limit::ReadOnly;
            }
        }
        Limit::None
    }

    /// `AXNodeObject::GetInvalidState`; `Some(true)` — неверно.
    fn invalid(&self, i: usize) -> Option<bool> {
        let e = &self.s[i];
        if let Some(v) = self.token(i, "aria-invalid") {
            if v.eq_ignore_ascii_case("false") {
                return Some(false);
            }
            let typo = v.eq_ignore_ascii_case("spelling") || v.eq_ignore_ascii_case("grammar");
            return (!typo || self.role[i] == R::TextField).then_some(true);
        }
        let listed = e.html_any(&[
            "button", "fieldset", "input", "object", "output", "select", "textarea",
        ]);
        listed.then(|| {
            // Незаполненное обязательное поле ещё не ошибка.
            let blank = e.atomic_text_field()
                && e.field.as_ref().is_some_and(|f| {
                    f.required == Some(true) && f.value.as_deref().unwrap_or("").is_empty()
                });
            !blank && e.field.as_ref().and_then(|f| f.valid) == Some(false)
        })
    }

    /// Уровень (`HierarchicalLevel`, `HeadingLevel`).
    fn level(&self, i: usize) -> u32 {
        let role = self.role[i];
        let e = &self.s[i];
        let given = self
            .token(i, "aria-level")
            .map(|v| leading_int(v.strip_prefix('+').unwrap_or(v)).max(1))
            .filter(|v| role != R::Heading || *v <= 9);
        let above = |target: R| {
            let mut n = 0;
            let mut up = self.up(i);
            while up != NONE {
                n += u32::from(self.role[up] == target);
                up = self.up(up);
            }
            n
        };
        match role {
            R::Heading | R::DocSubtitle => {
                let native = ["h1", "h2", "h3", "h4", "h5", "h6"]
                    .iter()
                    .zip(1..)
                    .find(|(h, _)| e.html(h))
                    .map(|(_, n)| n);
                given.filter(|_| role == R::Heading).or(native).unwrap_or(
                    if role == R::Heading && e.ns == Ns::Html {
                        2
                    } else {
                        0
                    },
                )
            }
            R::Row => given.unwrap_or(0),
            R::Comment => given.unwrap_or_else(|| 1 + above(R::Comment)),
            R::ListItem => given.unwrap_or_else(|| above(R::List).max(1)),
            R::TreeItem => given.unwrap_or_else(|| {
                let mut n = 1;
                let mut up = self.up(i);
                while up != NONE && self.role[up] != R::Tree {
                    n += u32::from(self.role[up] == R::Group);
                    up = self.up(up);
                }
                n
            }),
            _ => 0,
        }
    }

    /// `AXNodeObject::Orientation`.
    fn orientation(&self, i: usize) -> Option<&'static str> {
        let role = self.role[i];
        let implicit = match role {
            R::ListBox | R::Menu | R::ScrollBar | R::Tree => Some("vertical"),
            R::MenuBar | R::Splitter | R::Slider | R::TabList | R::Toolbar => Some("horizontal"),
            R::RadioGroup | R::TreeGrid => None,
            r if r.is_combobox() => None,
            _ => return None,
        };
        let v = self.token(i, "aria-orientation").unwrap_or("");
        ["horizontal", "vertical"]
            .into_iter()
            .find(|k| k.eq_ignore_ascii_case(v))
            .or(implicit)
    }

    /// `AXObject::CheckedState`.
    fn checked(&self, i: usize) -> Option<&'static str> {
        let e = &self.s[i];
        let role = self.role[i];
        let name = if role == R::ToggleButton {
            "aria-pressed"
        } else {
            "aria-checked"
        };
        let given = self.token(i, name);
        match role {
            R::CheckBox
            | R::MenuItemCheckBox
            | R::MenuItemRadio
            | R::RadioButton
            | R::Switch
            | R::ToggleButton => {}
            R::TreeItem | R::ListBoxOption | R::MenuListOption
                if self.token(i, "aria-checked").is_some() => {}
            _ => return None,
        }
        let word = |v: bool| if v { "true" } else { "false" };
        if matches!(e.input_type(), Some("checkbox" | "radio")) {
            if e.mixed {
                return Some("mixed");
            }
            let on = e.field.as_ref().and_then(|f| f.checked) == Some(true);
            return Some(word(on));
        }
        Some(match given {
            Some(v) if v.eq_ignore_ascii_case("mixed") => {
                let three = matches!(
                    role,
                    R::CheckBox
                        | R::MenuItemCheckBox
                        | R::ListBoxOption
                        | R::ToggleButton
                        | R::TreeItem
                );
                if three { "mixed" } else { "false" }
            }
            Some(v) => word(!v.eq_ignore_ascii_case("false")),
            None => "false",
        })
    }

    /// `popover`, который открывает кнопка: `commandfor`, иначе `popovertarget`.
    fn popover_of(&self, i: usize) -> Option<usize> {
        let e = &self.s[i];
        let find = |name: &str| {
            let id = self.attr(i, name).filter(|v| !v.is_empty())?;
            let t = *self.ids.get(&(e.scope, id))?;
            (self.s[t].ns == Ns::Html
                && self.s[t].attr("popover").is_some()
                && !self.is_ancestor(t, i))
            .then_some(t)
        };
        let command = self.attr(i, "command").is_some_and(|c| {
            ["toggle-popover", "show-popover", "hide-popover"]
                .iter()
                .any(|k| k.eq_ignore_ascii_case(c))
        });
        if e.html("button")
            && command
            && let Some(t) = find("commandfor")
        {
            return Some(t);
        }
        let submits = if e.html("button") {
            !self.attr(i, "type").is_some_and(|t| {
                t.eq_ignore_ascii_case("button") || t.eq_ignore_ascii_case("reset")
            })
        } else {
            match e.input_type() {
                Some("submit" | "image") => true,
                Some("button" | "reset") => false,
                _ => return None,
            }
        };
        let in_form = self.attr(i, "form").is_some() || self.within(i, |p| p.html("form"));
        if self.disabled_field(i) || submits && in_form {
            return None;
        }
        find("popovertarget")
    }

    /// `AXNodeObject::IsExpanded`.
    fn expanded(&self, i: usize) -> Option<bool> {
        let role = self.role[i];
        if !role.takes_expanded() {
            return None;
        }
        // Меню `select` здесь не бывает открытым.
        if role == R::ComboBoxSelect {
            return Some(false);
        }
        if let Some(t) = self.popover_of(i) {
            return Some(self.s[t].open);
        }
        let up = self.s[i].dom_parent;
        if self.s[i].html("summary") && up != NONE && self.s[up].html("details") {
            return Some(self.s[up].attr("open").is_some());
        }
        self.aria_bool(i, "aria-expanded")
    }

    /// `AXNodeObject::ActiveDescendant`.
    fn active_descendant(&self, i: usize) -> Option<usize> {
        if self.s[i].html("select") && !self.s[i].menu {
            return self.picked(i).last().copied();
        }
        self.refs(i, "aria-activedescendant")
            .first()
            .copied()
            .filter(|t| self.hidden[*t] == NONE && self.hidden_by_style(*t).is_none())
    }

    /// Выбранные пункты `select`.
    fn picked(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self.s[i].kids.iter().rev().copied().collect();
        while let Some(k) = stack.pop() {
            let e = &self.s[k];
            if e.html("option") {
                if e.field.as_ref().and_then(|f| f.selected) == Some(true) {
                    out.push(k);
                }
            } else {
                stack.extend(e.kids.iter().rev());
            }
        }
        out
    }

    /// `IsValidAriaActionsTarget`.
    fn acts(&self, t: usize) -> bool {
        let e = &self.s[t];
        !self.disabled_itself(t)
            && (e.mouse || e.editable_host() || self.native[t].is_clickable())
            && self.takes_focus(t)
            && !self.name(own(t)).0.trim().is_empty()
    }

    /// Свойства по порядку выдачи; `labelledby` добавляет [`Ax::build`].
    fn properties(
        &self,
        id: Id,
        related: &mut dyn FnMut(usize) -> AxRelated,
    ) -> Vec<(&'static str, AxProp)> {
        let mut out = Vec::new();
        let i = id.n;
        let e = &self.s[i];
        if id.part != AxPart::Own {
            let shut = |f: &FieldState| f.readonly == Some(true) || f.disabled == Some(true);
            match id.part {
                // Внутренний редактор закрытого для правки поля сам не правится.
                AxPart::Editor | AxPart::EditorText | AxPart::EditorLine
                    if e.atomic_text_field() && !e.field.as_ref().is_some_and(shut) =>
                {
                    out.push(("editable", AxProp::Token("plaintext".into())));
                }
                AxPart::Line => out.extend(self.editable_prop(i)),
                AxPart::Popup if e.focused => {
                    if let Some(t) = self.picked(i).first() {
                        let refs = AxProp::Refs("idref", None, vec![related(*t)]);
                        out.push(("activedescendant", refs));
                    }
                }
                _ => {}
            }
            return out;
        }
        let role = self.role[i];
        let limit = self.limit(i);
        let element = e.kind == Kind::Element;

        // Живая область — только её корень.
        let live = self.token(i, "aria-live").or(match role {
            R::Alert => Some("assertive"),
            R::Log | R::Status => Some("polite"),
            _ => None,
        });
        if let Some(live) = live.filter(|v| element && *v != "off") {
            out.push(("live", AxProp::Token(live.into())));
            let atomic = self
                .aria_bool(i, "aria-atomic")
                .unwrap_or(matches!(role, R::Alert | R::Status));
            out.push(("atomic", AxProp::Bool(atomic)));
            let relevant = self.token(i, "aria-relevant").unwrap_or("additions text");
            out.push(("relevant", AxProp::TokenList(relevant.into())));
        }

        if limit == Limit::Disabled {
            out.push(("disabled", AxProp::Bool(true)));
        }
        if let Some(bad) = self.invalid(i) {
            let word = if bad { "true" } else { "false" };
            out.push(("invalid", AxProp::Token(word.into())));
        }
        let focusable = self.takes_focus(i);
        if focusable {
            out.push(("focusable", AxProp::Flag(true)));
        }
        if e.focused {
            out.push(("focused", AxProp::Flag(true)));
        }
        out.extend(self.editable_prop(i));
        let settable = matches!(
            role,
            R::ColorWell
                | R::Date
                | R::DateTime
                | R::InputTime
                | R::ScrollBar
                | R::SearchBox
                | R::Slider
                | R::SpinButton
                | R::Splitter
                | R::TextField
                | R::TextFieldWithComboBox
        );
        if settable && limit == Limit::None {
            out.push(("settable", AxProp::Flag(true)));
        }
        if e.kind == Kind::Text {
            return out;
        }

        self.widget(i, limit, focusable, &mut out);

        // Связи.
        let shown = |attr: &str| {
            let mut v = self.refs(i, attr);
            v.retain(|t| self.ignored[*t].is_none());
            v
        };
        let describedby = self.refs(i, "aria-describedby");
        out.extend(self.links(i, "describedby", describedby, related));
        out.extend(self.links(i, "owns", shown("aria-owns"), related));

        if e.loading || self.is_true(i, "aria-busy") {
            out.push(("busy", AxProp::Bool(true)));
        }
        let addressed = e.kind == Kind::Document
            || role.is_link()
            || e.html("img") && role.is_image()
            || e.input_type() == Some("image");
        if let Some(url) = e.url.as_ref().filter(|u| addressed && !u.is_empty()) {
            out.push(("url", AxProp::Text(url.clone())));
        }
        if let Some(v) = self.attr(i, "aria-keyshortcuts").filter(|v| !v.is_empty()) {
            out.push(("keyshortcuts", AxProp::Text(v.into())));
        }
        if let Some(v) = self
            .attr(i, "aria-roledescription")
            .filter(|v| !v.is_empty() && role != R::GenericContainer)
        {
            out.push(("roledescription", AxProp::Text(v.into())));
        }
        let active = self.active_descendant(i);
        if !role.refuses_actions() {
            let mut targets = shown("aria-actions");
            targets.retain(|t| self.acts(*t));
            out.extend(self.links(i, "actions", targets, related));
        }
        if let Some(t) = active {
            let node = related(t);
            out.push(("activedescendant", AxProp::Refs("idref", None, vec![node])));
        }
        for name in ["errormessage", "controls", "details", "flowto"] {
            if name != "errormessage" || self.invalid(i) != Some(false) {
                let nodes = shown(&format!("aria-{name}"));
                out.extend(self.links(i, name, nodes, related));
            }
        }
        out
    }

    /// Свойство-список связанных узлов атрибута `aria-{name}`; без узлов его нет.
    fn links(
        &self,
        i: usize,
        name: &'static str,
        nodes: Vec<usize>,
        related: &mut dyn FnMut(usize) -> AxRelated,
    ) -> Option<(&'static str, AxProp)> {
        if nodes.is_empty() {
            return None;
        }
        let value = self.attr(i, &format!("aria-{name}")).map(str::to_string);
        let nodes = nodes.into_iter().map(related).collect();
        Some((name, AxProp::Refs("idrefList", value, nodes)))
    }

    fn editable_prop(&self, i: usize) -> Option<(&'static str, AxProp)> {
        let rich = self.editable(i)?;
        let word = if rich { "richtext" } else { "plaintext" };
        Some(("editable", AxProp::Token(word.into())))
    }

    /// `FillWidgetProperties` и `FillWidgetStates`.
    fn widget(
        &self,
        i: usize,
        limit: Limit,
        focusable: bool,
        out: &mut Vec<(&'static str, AxProp)>,
    ) {
        let e = &self.s[i];
        let role = self.role[i];
        let texts = matches!(role, R::TextField | R::SearchBox | R::TextFieldWithComboBox);
        let complete = match self.token(i, "aria-autocomplete") {
            Some("none") if texts || e.atomic_text_field() => None,
            Some(v) if texts || e.atomic_text_field() => Some(v.to_ascii_lowercase()),
            _ => e.listed.then(|| "list".to_string()),
        };
        if let Some(v) = complete {
            out.push(("autocomplete", AxProp::Token(v)));
        }
        let popup = self.has_popup(i, role).or(match role {
            R::PopUpButton | R::ComboBoxSelect => Some("menu"),
            r if r.is_combobox() => Some("listbox"),
            _ => None,
        });
        if let Some(v) = popup {
            out.push(("hasPopup", AxProp::Token(v.into())));
        }
        let level = self.level(i);
        if level > 0 {
            out.push(("level", AxProp::Integer(level)));
        }
        if matches!(
            role,
            R::Grid | R::ListBox | R::TabList | R::TreeGrid | R::Tree
        ) {
            let many = self
                .aria_bool(i, "aria-multiselectable")
                .unwrap_or(e.html("select") && e.attr("multiple").is_some());
            out.push(("multiselectable", AxProp::Bool(many)));
        }
        if let Some(v) = self.orientation(i) {
            out.push(("orientation", AxProp::Token(v.into())));
        }
        if role == R::TextField {
            let many = !e.html("input")
                && self
                    .aria_bool(i, "aria-multiline")
                    .unwrap_or(e.html("textarea") || e.editable_host());
            out.push(("multiline", AxProp::Bool(many)));
        }
        if matches!(
            role,
            R::Grid | R::GridCell | R::TextField | R::ColumnHeader | R::RowHeader | R::TreeGrid
        ) {
            out.push(("readonly", AxProp::Bool(limit == Limit::ReadOnly)));
        }
        if role.takes_required()
            && !matches!(
                role,
                R::CheckBox | R::ComboBoxSelect | R::RadioButton | R::SearchBox | R::Switch
            )
        {
            let must = e.field.as_ref().and_then(|f| f.required) == Some(true)
                || self.is_true(i, "aria-required");
            out.push(("required", AxProp::Bool(must)));
        }
        let range = matches!(
            role,
            R::Meter | R::ProgressIndicator | R::ScrollBar | R::Slider | R::SpinButton
        ) || role == R::Splitter && focusable && self.editable(i).is_none();
        if range {
            let (min, max) = self.range_limits(i);
            out.push(("valuemin", AxProp::Number(min.unwrap_or(0.0))));
            out.push(("valuemax", AxProp::Number(max.unwrap_or(0.0))));
            let own = matches!(
                e.input_type(),
                Some("button" | "checkbox" | "image" | "radio" | "reset" | "submit") | None
            );
            let text = if own && !e.atomic_text_field() {
                String::new()
            } else {
                self.field_text(i)
            };
            out.push(("valuetext", AxProp::Text(text)));
        }

        if let Some(v) = self.checked(i) {
            let name = if role == R::ToggleButton {
                "pressed"
            } else {
                "checked"
            };
            out.push((name, AxProp::Tristate(v)));
        }
        if let Some(v) = self.expanded(i) {
            out.push(("expanded", AxProp::Flag(v)));
        }
        if let Some(v) = self.selected(i) {
            out.push(("selected", AxProp::Flag(v)));
        }
        if matches!(role, R::Dialog | R::AlertDialog) {
            let modal = self
                .aria_bool(i, "aria-modal")
                .unwrap_or(e.html("dialog") && e.open);
            out.push(("modal", AxProp::Bool(modal)));
        }
    }
}

/// `StringToIntLoose`: целое в начале строки, иначе 0.
fn leading_int(v: &str) -> u32 {
    let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    v[..end].parse().unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Выдача.

impl Ax<'_> {
    fn build<F: FnMut(usize) -> u32>(&self, mut backend: F) -> Vec<AxNode> {
        let mut out: Vec<AxNode> = Vec::new();
        if self.s.is_empty() {
            return out;
        }
        let mut stack = vec![(own(0), None::<u32>)];
        while let Some((id, parent)) = stack.pop() {
            let at = u32::try_from(out.len()).unwrap_or(u32::MAX);
            if let Some(p) = parent
                && let Some(p) = out.get_mut(p as usize)
            {
                p.children.push(at);
            }
            let ignored = self.part_ignored(id);
            let (name, from, sources) = self.name(id);
            let whole = id.part == AxPart::Own && ignored.is_none();
            let description = if whole {
                self.description(id.n, from)
            } else {
                String::new()
            };
            let mut related = |n: usize, text: Option<String>| AxRelated {
                backend: backend(n),
                idref: self.s[n]
                    .attr("id")
                    .filter(|v| !v.is_empty())
                    .map(str::to_string),
                text,
            };
            let sources = sources.into_iter().map(|s| AxSource {
                kind: s.from.source_type(),
                attribute: s.attribute,
                attribute_value: s.attribute_value,
                value: s.text,
                superseded: s.superseded,
                invalid: s.invalid,
                native: s.native,
                related: s
                    .related
                    .into_iter()
                    .map(|(n, t)| related(n, Some(t)))
                    .collect(),
            });
            let sources: Vec<AxSource> = sources.collect();
            let mut properties = Vec::new();
            if ignored.is_none() {
                properties = self.properties(id, &mut |n| related(n, None));
                // Источники имени с текстом и связанными узлами (`labelledby`).
                for s in &sources {
                    if s.value.is_some() && !s.superseded && !s.related.is_empty() {
                        let refs = AxProp::Refs("nodeList", None, s.related.clone());
                        properties.push(("labelledby", refs));
                    }
                }
            }
            let reasons = ignored.map(|list| {
                let list = list.into_iter().map(|(name, n)| AxReason {
                    name,
                    related: (n != NONE).then(|| related(n, None)),
                });
                list.collect::<Vec<_>>()
            });
            out.push(AxNode {
                parent,
                children: Vec::new(),
                role: if reasons.is_some() {
                    self.part_role(id)
                } else {
                    self.final_role(id)
                },
                name,
                sources,
                description,
                properties,
                value: if reasons.is_some() {
                    None
                } else {
                    self.value(id)
                },
                ignored: reasons,
                part: id.part,
                backend: backend(id.n),
            });
            stack.extend(self.children(id).into_iter().rev().map(|c| (c, Some(at))));
        }
        out
    }
}

/// Чьё дерево строить.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxRoot {
    Main,
    /// Документ кадра: `backendNodeId` элемента-владельца.
    Frame(u32),
    /// Документ узла.
    Node(u32),
}

impl Page {
    /// Дерево доступности документа в глубину, первый — корень. Пропущенные узлы, стоящие в дереве,
    /// входят с причинами.
    pub fn ax_tree(&mut self, root: AxRoot) -> Result<Vec<AxNode>, String> {
        const DETACHED: &str = "Frame is detached.";
        let mut refs: NodeRefs = std::mem::take(&mut self.refs);
        let r = self.with_scope(|scope, window| -> Result<Vec<AxNode>, String> {
            let cx = glue::cx(scope);
            let doc = match root {
                AxRoot::Main => window.get(cx).document(cx),
                AxRoot::Frame(owner) => {
                    let el = refs.get(cx, owner).ok_or(DETACHED)?;
                    inspector::content_document(cx, el).ok_or(DETACHED)?
                }
                AxRoot::Node(id) => {
                    let n = refs
                        .get(cx, id)
                        .ok_or("No node found for given backend id")?;
                    <Node as NodeMethods<Dom>>::owner_document(n, cx).unwrap_or(n)
                }
            };
            let (src, nodes) = collect(cx, doc);
            let title = untra_dom::document_title(cx, doc);
            let ax = Ax::new(&src, &title, Limits::DEFAULT);
            let mut shown = HashSet::new();
            let tree = ax.build(|n| {
                let id = untra_js::nested(cx, |cx| {
                    let n = nodes[n].get(cx);
                    refs.id_listed(cx, n)
                });
                shown.insert(id);
                id
            });
            let page = window.get(cx).document(cx);
            refs.drop_unlisted(cx, page, &shown);
            Ok(tree)
        });
        self.refs = refs;
        r
    }

    /// Узел и его родители плоского дерева (`FlatTreeTraversal::Parent`, у теневого корня —
    /// хозяин): по ним ищется узел дерева доступности.
    pub fn ax_path(&mut self, backend: u32) -> Result<AxPath, String> {
        let mut refs: NodeRefs = std::mem::take(&mut self.refs);
        let frames = self.frames.clone();
        let r = self.with_scope(|scope, _| -> Result<AxPath, String> {
            let cx = glue::cx(scope);
            let n = refs
                .get(cx, backend)
                .ok_or("No node found for given backend id")?;
            let window = untra_dom::node_windows(cx, n).0;
            let mut path = AxPath {
                shadow_root: shadow_host(cx, n).is_some(),
                frame: window.map(|w| frames.frame_of(cx, w).get()),
                nodes: Vec::new(),
            };
            let mut at = Some(n);
            while let Some(n) = at {
                path.nodes.push(refs.id_listed(cx, n));
                at = match shadow_host(cx, n) {
                    Some(host) => Some(host),
                    None => flat_tree::parent(cx, n),
                };
            }
            Ok(path)
        });
        self.refs = refs;
        r
    }
}

/// Путь от узла к корню ([`Page::ax_path`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxPath {
    pub shadow_root: bool,
    /// Номер кадра, в котором показан документ узла.
    pub frame: Option<u64>,
    /// `backendNodeId` от узла к корню.
    pub nodes: Vec<u32>,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{AxNode, AxPart, AxRole, AxRoot};
    use crate::{LoadOptions, Page, RunLimits, RunOutcome};

    fn load(html: &str) -> Page {
        let text = include_str!("../../profile/examples/windows-x64-cft157-ref.json");
        let profile = Some(Arc::new(untra_profile::load(text).expect("пример профиля")));
        let opts = LoadOptions { virtual_time: true, profile, ..LoadOptions::DEFAULT };
        let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
        let limits = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
        assert_eq!(p.run_until_idle(limits), RunOutcome::Idle);
        p
    }

    /// Номер узла дерева `root` по роли и имени.
    fn find(p: &mut Page, root: AxRoot, role: AxRole, name: &str) -> Option<u32> {
        let tree = p.ax_tree(root).expect("дерево");
        let hit = |n: &&AxNode| n.part == AxPart::Own && n.role == role && n.name == name;
        tree.iter().find(hit).map(|n| n.backend)
    }

    fn button(p: &mut Page, name: &str) -> Option<u32> {
        find(p, AxRoot::Main, AxRole::Button, name)
    }

    /// Узлы, которые страница убрала, таблица ссылок не держит; номера оставшихся узлов, в том числе в кадре, прежние.
    #[test]
    fn tree_does_not_keep_removed_nodes() {
        let mut p = load("<button>Keep</button><iframe title=F srcdoc='<button>In</button>'></iframe><div id=box></div>");
        let keep = button(&mut p, "Keep").expect("кнопка");
        let frame = AxRoot::Frame(find(&mut p, AxRoot::Main, AxRole::Iframe, "F").expect("кадр"));
        let inner = find(&mut p, frame, AxRole::Button, "In").expect("кнопка кадра");
        let start = p.refs.len();
        let mut sizes = Vec::new();
        for i in 0..20 {
            let fill = format!("box.innerHTML = '<p><button>New{i}</button>'.repeat(50); 0");
            p.evaluate(&fill).expect("правка");
            assert_eq!(button(&mut p, "Keep"), Some(keep));
            sizes.push(p.refs.len());
        }
        assert_eq!(find(&mut p, frame, AxRole::Button, "In"), Some(inner));
        assert!(sizes[0] >= start + 100, "{start} {sizes:?}");
        assert!(sizes.iter().all(|n| *n == sizes[0]), "{sizes:?}");
        p.evaluate("box.remove(); 0").expect("правка");
        button(&mut p, "Keep");
        assert!(p.refs.len() <= start, "{start} {}", p.refs.len());
    }

    /// Узел, номер которого запросили отдельно, вне документа остаётся доступен (`DOMNodeIds` держит номер, пока узел жив).
    #[test]
    fn requested_node_outlives_its_place() {
        let mut p = load("<button id=b>One</button><button id=c>Two</button>");
        let (one, two) = (button(&mut p, "One").expect("One"), button(&mut p, "Two").expect("Two"));
        assert!(p.ax_path(one).is_ok());
        p.evaluate("var held = [b, c]; b.remove(); c.remove(); 0").expect("правка");
        p.ax_tree(AxRoot::Main).expect("дерево");
        assert!(p.ax_path(one).is_ok());
        assert!(p.ax_path(two).is_err());
        p.evaluate("document.body.append(held[0]); 0").expect("правка");
        assert_eq!(button(&mut p, "One"), Some(one));
    }
}
