// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/, файлы под BSD):
//   core/css/parser/css_selector_parser.cc (SupportsComplexSelector,
//     ContainsUnknownWebkitPseudoElements, FeatureForWebKitCustomPseudoElement, :state()),
//     core/css/parser/css_supports_parser.cc (ConsumeSupportsSelectorFn)

//! Селекторы (Selectors Level 4) поверх крейта `selectors`: `SelectorImpl`, разборщик со
//! словарём псевдоклассов и псевдоэлементов Chrome, специфичность в упаковке Blink. Один
//! разборщик для `querySelector` и таблиц стилей (ADR 040); сопоставление — у владельца дерева
//! (`selectors::Element<Impl = SelectorImpl>`).

use cssparser::{CssStringWriter, ParseError, Parser as CssParser, ToCss, serialize_identifier};
use selectors::parser::{
    Component, NonTSPseudoClass, ParseRelative, Selector, SelectorList, SelectorParseError,
    SelectorParseErrorKind,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, PoisonError, RwLock, Weak};

/// Имя, пространство имён, идентификатор и значение атрибута: одна строка.
#[derive(Clone)]
pub struct Atom(Text);

/// Текст [`Atom`]: свой или URI из `@namespace`, который числится в [`known_namespaces`], пока
/// на него есть ссылка.
#[derive(Clone)]
enum Text {
    Own(String),
    Uri(Arc<LiveUri>),
}

impl Atom {
    pub fn as_str(&self) -> &str {
        match &self.0 {
            Text::Own(s) => s,
            Text::Uri(u) => &u.0,
        }
    }
}

impl Default for Atom {
    fn default() -> Self {
        Atom(Text::Own(String::new()))
    }
}

impl fmt::Debug for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Atom").field(&self.as_str()).finish()
    }
}

impl PartialEq for Atom {
    fn eq(&self, o: &Self) -> bool {
        self.as_str() == o.as_str()
    }
}

impl Eq for Atom {}

impl Hash for Atom {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl AsRef<str> for Atom {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl ToCss for Atom {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        serialize_identifier(self.as_str(), dest)
    }
}

impl From<&str> for Atom {
    fn from(s: &str) -> Self {
        Atom::from(s.to_string())
    }
}

impl From<String> for Atom {
    fn from(s: String) -> Self {
        Atom(Text::Own(s))
    }
}

impl precomputed_hash::PrecomputedHash for Atom {
    /// FNV-1a: одинаковые строки — одинаковый хеш (детерминированно).
    fn precomputed_hash(&self) -> u32 {
        let mut h: u32 = 0x811c_9dc5;
        for b in self.as_str().bytes() {
            h ^= u32::from(b);
            h = h.wrapping_mul(0x0100_0193);
        }
        h
    }
}

/// Карта `@namespace` листа (`StyleSheetContents::default_namespace_`, `namespaces_`): пространство
/// имён по умолчанию и URI по префиксу. Без карты (`querySelector`) префиксы не разрешаются.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Namespaces {
    default: Option<Atom>,
    prefixes: HashMap<String, Atom>,
}

impl Namespaces {
    /// `StyleSheetContents::ParserAddNamespace`: последнее объявление перекрывает прежнее.
    pub fn add(&mut self, prefix: Option<&str>, uri: &str) {
        let uri = live_uri(uri);
        match prefix {
            None => self.default = Some(uri),
            Some(p) => {
                self.prefixes.insert(p.to_string(), uri);
            }
        }
    }

    /// `StyleSheetContents::DefaultNamespace`.
    pub fn default_namespace(&self) -> Option<&str> {
        self.default.as_ref().map(Atom::as_str)
    }
}

/// URI из `@namespace`: последняя ссылка снимает его с учёта.
struct LiveUri(String);

impl Drop for LiveUri {
    fn drop(&mut self) {
        let mut known = KNOWN.write().unwrap_or_else(PoisonError::into_inner);
        // Тот же URI мог быть объявлен заново, пока эта запись освобождалась.
        if known.live.get(&self.0).is_some_and(|u| u.strong_count() == 0) {
            known.live.remove(&self.0);
            known.list = None;
        }
    }
}

/// Живые URI процесса и их список; `None` — список собирается при следующем обращении.
struct Known {
    live: BTreeMap<String, Weak<LiveUri>>,
    list: Option<Arc<Vec<Atom>>>,
}

static KNOWN: RwLock<Known> = RwLock::new(Known { live: BTreeMap::new(), list: None });

/// URI, поставленный на учёт: копии имени держат одну запись.
fn live_uri(uri: &str) -> Atom {
    let mut known = KNOWN.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(u) = known.live.get(uri).and_then(Weak::upgrade) {
        return Atom(Text::Uri(u));
    }
    let u = Arc::new(LiveUri(uri.to_string()));
    known.live.insert(uri.to_string(), Arc::downgrade(&u));
    known.list = None;
    Atom(Text::Uri(u))
}

/// URI, объявленные `@namespace`, на которые ссылаются живые карты листов и селекторы, без
/// повторов. Селекторы с типом в пространстве имён кладут хеш его URI в предковые хеши
/// (`selectors::AncestorHashes`), поэтому фильтр предков обязан вносить URI пространства имён
/// каждого предка: URI селектора числится здесь, пока жив сам селектор. Список копирует тексты
/// и записей не держит.
pub fn known_namespaces() -> Arc<Vec<Atom>> {
    if let Some(list) = &KNOWN.read().unwrap_or_else(PoisonError::into_inner).list {
        return list.clone();
    }
    let mut known = KNOWN.write().unwrap_or_else(PoisonError::into_inner);
    let Known { live, list } = &mut *known;
    list.get_or_insert_with(|| Arc::new(live.keys().map(|u| Atom::from(u.as_str())).collect())).clone()
}

thread_local! {
    /// Карта листа, по которой сейчас разбираются селекторы (`CSSParserContext::StyleSheetContents`).
    static NAMESPACES: RefCell<Namespaces> = RefCell::new(Namespaces::default());
}

/// Выполняет `f` с картой `ns` для селекторов; прежняя карта возвращается после.
pub fn with_namespaces<T>(ns: &Namespaces, f: impl FnOnce() -> T) -> T {
    let saved = NAMESPACES.with(|n| std::mem::replace(&mut *n.borrow_mut(), ns.clone()));
    let out = f();
    NAMESPACES.with(|n| *n.borrow_mut() = saved);
    out
}

/// `ParserAddNamespace` для листа, который разбирается сейчас (см. [`with_namespaces`]).
pub(crate) fn add_namespace(prefix: Option<&str>, uri: &str) {
    NAMESPACES.with(|n| n.borrow_mut().add(prefix, uri));
}

/// Значение в селекторе атрибута; сериализуется строкой в кавычках.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AttrValue(String);

impl ToCss for AttrValue {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        use std::fmt::Write;
        dest.write_char('"')?;
        write!(CssStringWriter::new(dest), "{}", self.0)?;
        dest.write_char('"')
    }
}

impl From<&str> for AttrValue {
    fn from(s: &str) -> Self {
        AttrValue(s.to_string())
    }
}

impl AsRef<str> for AttrValue {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Псевдоклассы, которые принимает Chrome 157 (`CSSSelector::NameToPseudoType` с признаками в
/// статусе `stable`). Состояния ввода (`:hover`, `:focus`…) и состояния без источника
/// (`:visited`…) — `Never`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PseudoClass {
    Checked,
    /// `:-internal-list-box` (`kPseudoListBox`): `select`, показывающий список
    /// (`!HTMLSelectElement::UsesMenuList()`); только в таблице агента.
    ListBox,
    /// `:-internal-dialog-in-top-layer` (`kPseudoDialogInTopLayer`): элемент `dialog` в верхнем
    /// слое; только в таблице агента.
    DialogInTopLayer,
    /// `:-internal-popover-in-top-layer` (`kPseudoPopoverInTopLayer`): popover в верхнем слое;
    /// только в таблице агента.
    PopoverInTopLayer,
    /// `:modal` (`kPseudoModal`): элемент в верхнем слое в модальном состоянии.
    Modal,
    /// `:popover-open` (`kPseudoPopoverOpen`): показанный popover.
    PopoverOpen,
    /// `:open` (`kPseudoOpen`): открытые `details`, `dialog`, `select`, `input`.
    Open,
    /// `:fullscreen` (`kPseudoFullScreen`): элемент в полноэкранном режиме.
    Fullscreen,
    Disabled,
    Enabled,
    Link,
    AnyLink,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    Default,
    Indeterminate,
    PlaceholderShown,
    Defined,
    /// `:target`: элемент, на который указывает фрагмент URL документа (`Document::CssTarget`).
    Target,
    /// Имя состояния в нижнем регистре. `hover`, `active`, `focus`, `focus-visible` и
    /// `focus-within` определяет `dom` по вводу, остальные у страницы не наступают.
    Never(String),
    Lang(Vec<String>),
    Dir(String),
    /// `:state(<ident>)` (`kPseudoState`, без признака — stable): пользовательское состояние
    /// `ElementInternals.states`; регистр имени сохраняется.
    State(Atom),
    /// `:host-context(<compound-selector>)`.
    HostContext(Box<Selector<SelectorImpl>>),
    /// `:-webkit-any(<compound-selector>#)`.
    WebkitAny(Box<[Selector<SelectorImpl>]>),
    /// `:active-view-transition-type(<custom-ident>#)`: активного перехода у страницы нет.
    ActiveViewTransitionType(Vec<Atom>),
}

/// Имена псевдоклассов, которые разбираются в `PseudoClass::Never`.
/// Медиа-состояния (`:playing`, `:paused`…) в 157 за признаком `CSSMediaElementPseudos`
/// (`experimental`) — их нет. Признаки в статусе `stable`: `:target-current` —
/// `CSSPseudoScrollMarkers`, `:target-before`/`:target-after` —
/// `CSSScrollMarkerTargetBeforeAfter`, `:unbounded` — `UnboundedElement`, `:navigation-source` —
/// `NavigationSourcePseudoClass`; `:active-view-transition`, `:interest-*`, `:granted` и
/// состояния полосы прокрутки (`:horizontal`…`:corner-present`, `:window-inactive`) без признака.
const STATELESS: &[&str] = &[
    "hover", "active", "focus", "focus-within", "focus-visible", "visited",
    "target-current", "target-before", "target-after",
    "picture-in-picture", "autofill", "-webkit-autofill", "valid", "invalid", "in-range",
    "out-of-range", "user-valid", "user-invalid", "current", "past", "future",
    "xr-overlay", "-webkit-full-screen", "-webkit-full-screen-ancestor",
    "-webkit-full-page-media", "-webkit-drag", "active-view-transition", "interest-source",
    "interest-target", "unbounded", "navigation-source", "granted", "window-inactive",
    "horizontal", "vertical", "decrement", "increment", "start", "end", "double-button",
    "single-button", "no-button", "corner-present",
];

impl NonTSPseudoClass for PseudoClass {
    fn is_active_or_hover(&self) -> bool {
        matches!(self, PseudoClass::Never(n) if n == "hover" || n == "active")
    }

    /// `selectors` спрашивает это только о псевдоклассе после псевдоэлемента, принимающего
    /// состояния (`accepts_state_pseudo_classes`), — у нас после частей полосы прокрутки: список —
    /// Blink `IsScrollbarPseudoClass` (css_selector_parser.cc:1151).
    fn is_user_action_state(&self) -> bool {
        match self {
            PseudoClass::Enabled | PseudoClass::Disabled => true,
            PseudoClass::Never(n) => matches!(
                n.as_str(),
                "hover" | "active" | "horizontal" | "vertical" | "decrement" | "increment" | "start" | "end"
                    | "double-button" | "single-button" | "no-button" | "corner-present" | "window-inactive"
            ),
            _ => false,
        }
    }
}

impl ToCss for PseudoClass {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        match self {
            PseudoClass::Checked => dest.write_str(":checked"),
            PseudoClass::ListBox => dest.write_str(":-internal-list-box"),
            PseudoClass::DialogInTopLayer => dest.write_str(":-internal-dialog-in-top-layer"),
            PseudoClass::PopoverInTopLayer => dest.write_str(":-internal-popover-in-top-layer"),
            PseudoClass::Modal => dest.write_str(":modal"),
            PseudoClass::PopoverOpen => dest.write_str(":popover-open"),
            PseudoClass::Open => dest.write_str(":open"),
            PseudoClass::Fullscreen => dest.write_str(":fullscreen"),
            PseudoClass::Disabled => dest.write_str(":disabled"),
            PseudoClass::Enabled => dest.write_str(":enabled"),
            PseudoClass::Link => dest.write_str(":link"),
            PseudoClass::AnyLink => dest.write_str(":any-link"),
            PseudoClass::Required => dest.write_str(":required"),
            PseudoClass::Optional => dest.write_str(":optional"),
            PseudoClass::ReadOnly => dest.write_str(":read-only"),
            PseudoClass::ReadWrite => dest.write_str(":read-write"),
            PseudoClass::Default => dest.write_str(":default"),
            PseudoClass::Indeterminate => dest.write_str(":indeterminate"),
            PseudoClass::PlaceholderShown => dest.write_str(":placeholder-shown"),
            PseudoClass::Defined => dest.write_str(":defined"),
            PseudoClass::Target => dest.write_str(":target"),
            PseudoClass::Never(n) => write!(dest, ":{n}"),
            PseudoClass::Lang(l) => write!(dest, ":lang({})", l.join(", ")),
            PseudoClass::Dir(d) => write!(dest, ":dir({d})"),
            PseudoClass::State(n) => {
                dest.write_str(":state(")?;
                n.to_css(dest)?;
                dest.write_char(')')
            }
            PseudoClass::HostContext(s) => {
                dest.write_str(":host-context(")?;
                s.to_css(dest)?;
                dest.write_char(')')
            }
            PseudoClass::WebkitAny(list) => {
                dest.write_str(":-webkit-any(")?;
                for (i, s) in list.iter().enumerate() {
                    if i > 0 {
                        dest.write_str(", ")?;
                    }
                    s.to_css(dest)?;
                }
                dest.write_char(')')
            }
            PseudoClass::ActiveViewTransitionType(types) => {
                dest.write_str(":active-view-transition-type(")?;
                for (i, t) in types.iter().enumerate() {
                    if i > 0 {
                        dest.write_str(", ")?;
                    }
                    t.to_css(dest)?;
                }
                dest.write_char(')')
            }
        }
    }
}

/// Псевдоэлемент, известный Chrome (имя в нижнем регистре) и аргумент функциональной формы
/// (исходный текст без крайних пробелов).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PseudoElement {
    name: String,
    arg: Option<String>,
}

impl PseudoElement {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn argument(&self) -> Option<&str> {
        self.arg.as_deref()
    }
}

impl selectors::parser::PseudoElement for PseudoElement {
    /// После частей полосы прокрутки допустимы её состояния (`IsPseudoClassValidAfterPseudoElement`,
    /// css_selector_parser.cc:1204).
    fn accepts_state_pseudo_classes(&self) -> bool {
        self.arg.is_none() && WEBKIT_PSEUDO_ELEMENTS.contains(&self.name.as_str())
    }
}

impl ToCss for PseudoElement {
    fn to_css<W: fmt::Write>(&self, dest: &mut W) -> fmt::Result {
        write!(dest, "::{}", self.name)?;
        match &self.arg {
            Some(a) => write!(dest, "({a})"),
            None => Ok(()),
        }
    }
}

/// `selectors::SelectorImpl` Untra: общий для `dom` и `style`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectorImpl;

impl selectors::parser::SelectorImpl for SelectorImpl {
    type ExtraMatchingData<'a> = std::marker::PhantomData<&'a ()>;
    type AttrValue = AttrValue;
    type Identifier = Atom;
    type LocalName = Atom;
    type NamespaceUrl = Atom;
    type NamespacePrefix = Atom;
    type BorrowedLocalName = Atom;
    type BorrowedNamespaceUrl = Atom;
    type NonTSPseudoClass = PseudoClass;
    type PseudoElement = PseudoElement;
}

/// Псевдоэлементы без аргументов, известные Chrome 157 (`kPseudoTypeWithoutArgumentsMap`, тип —
/// псевдоэлемент, признак в статусе `stable`), кроме `-webkit-*`: любое такое имя Blink
/// принимает как `kPseudoWebKitCustomElement` (`ParsePseudoType`).
const PSEUDO_ELEMENTS: &[&str] = &[
    "after", "backdrop", "before", "checkmark", "column", "cue", "details-content",
    "file-selector-button", "first-letter", "first-line", "grammar-error", "interest-button",
    "marker", "permission-icon", "picker-icon", "placeholder", "scroll-marker",
    "scroll-marker-group", "search-text", "select-listbox", "selection", "spelling-error",
    "target-text", "view-transition",
];

/// Имена `-webkit-*` из словаря Blink (`kPseudoTypeWithoutArgumentsMap`) с типом псевдоэлемента
/// (`kPseudoResizer`, `kPseudoScrollbar*`): не `kPseudoWebKitCustomElement`, `selector()` их знает.
const WEBKIT_PSEUDO_ELEMENTS: &[&str] = &[
    "-webkit-resizer", "-webkit-scrollbar", "-webkit-scrollbar-button", "-webkit-scrollbar-corner",
    "-webkit-scrollbar-thumb", "-webkit-scrollbar-track", "-webkit-scrollbar-track-piece",
];

/// Имена `-webkit-*` из словаря Blink с типом псевдокласса: через `::` — ошибка.
const WEBKIT_PSEUDO_CLASSES: &[&str] = &[
    "-webkit-any-link", "-webkit-autofill", "-webkit-drag", "-webkit-full-page-media",
    "-webkit-full-screen", "-webkit-full-screen-ancestor",
];

/// Направления `::scroll-button()` (`IsScrollButtonDirectionKeyword`).
const SCROLL_BUTTON_DIRECTIONS: &[&str] = &[
    "up", "down", "left", "right", "block-start", "block-end", "inline-start", "inline-end",
];

/// Разборщик (`selectors::Parser`) со словарём Chrome. Флаг `s` у атрибутов он пропускает —
/// его отвергают `parse_selectors`/`parse_selector_list`.
pub struct SelectorParser {
    /// Режим таблицы агента (`IsUASheetBehavior`): виден `:-internal-list-box`.
    ua: bool,
}

impl SelectorParser {
    const AUTHOR: SelectorParser = SelectorParser { ua: false };
}

fn unsupported() -> SelectorParseError {
    ParseError::custom(SelectorParseErrorKind::UnsupportedPseudoClassOrElement)
}

impl<'i> selectors::Parser<'i> for SelectorParser {
    type Impl = SelectorImpl;
    type Error = SelectorParseErrorKind;

    fn parse_slotted(&self) -> bool {
        true
    }
    fn parse_part(&self) -> bool {
        true
    }
    fn parse_nth_child_of(&self) -> bool {
        true
    }
    fn parse_is_and_where(&self) -> bool {
        true
    }
    fn parse_has(&self) -> bool {
        true
    }
    fn parse_parent_selector(&self) -> bool {
        true
    }
    fn parse_host(&self) -> bool {
        true
    }

    fn parse_non_ts_pseudo_class(
        &self,
        name: &str,
    ) -> Result<PseudoClass, SelectorParseError> {
        let n = name.to_ascii_lowercase();
        Ok(match n.as_str() {
            "checked" => PseudoClass::Checked,
            "disabled" => PseudoClass::Disabled,
            "enabled" => PseudoClass::Enabled,
            "link" => PseudoClass::Link,
            "any-link" | "-webkit-any-link" => PseudoClass::AnyLink,
            "required" => PseudoClass::Required,
            "optional" => PseudoClass::Optional,
            "read-only" => PseudoClass::ReadOnly,
            "read-write" => PseudoClass::ReadWrite,
            "default" => PseudoClass::Default,
            "indeterminate" => PseudoClass::Indeterminate,
            "placeholder-shown" => PseudoClass::PlaceholderShown,
            "defined" => PseudoClass::Defined,
            "target" => PseudoClass::Target,
            // `CSSSelector::NameToPseudoType`: `kPseudoListBox` — только `IsUASheetBehavior`.
            "-internal-list-box" if self.ua => PseudoClass::ListBox,
            "-internal-dialog-in-top-layer" if self.ua => PseudoClass::DialogInTopLayer,
            "-internal-popover-in-top-layer" if self.ua => PseudoClass::PopoverInTopLayer,
            "modal" => PseudoClass::Modal,
            "popover-open" => PseudoClass::PopoverOpen,
            "open" => PseudoClass::Open,
            "fullscreen" => PseudoClass::Fullscreen,
            s if STATELESS.contains(&s) => PseudoClass::Never(n),
            _ => return Err(unsupported()),
        })
    }

    fn parse_non_ts_functional_pseudo_class(
        &self,
        name: &str,
        parser: &mut CssParser<'i>,
        _after_part: bool,
    ) -> Result<PseudoClass, SelectorParseError> {
        let n = name.to_ascii_lowercase();
        match n.as_str() {
            "lang" => {
                let langs = parser.parse_comma_separated(|p| {
                    Ok(p.expect_ident()?.as_ref().to_string())
                })?;
                Ok(PseudoClass::Lang(langs))
            }
            "dir" => {
                let d = parser.expect_ident()?.as_ref().to_ascii_lowercase();
                if d == "ltr" || d == "rtl" {
                    Ok(PseudoClass::Dir(d))
                } else {
                    Err(unsupported())
                }
            }
            "state" => {
                Ok(PseudoClass::State(Atom::from(parser.expect_ident()?.as_ref())))
            }
            "host-context" => {
                // Один составной селектор.
                let list = parse_compound_list(self, parser)?;
                let [sel] = list.as_slice() else { return Err(unsupported()) };
                Ok(PseudoClass::HostContext(Box::new(sel.clone())))
            }
            "-webkit-any" => Ok(PseudoClass::WebkitAny(parse_compound_list(self, parser)?.into())),
            "active-view-transition-type" => {
                let types = parser.parse_comma_separated(|p| Ok(Atom::from(p.expect_ident()?.as_ref())))?;
                Ok(PseudoClass::ActiveViewTransitionType(types))
            }
            _ => Err(unsupported()),
        }
    }

    fn default_namespace(&self) -> Option<Atom> {
        NAMESPACES.with(|n| n.borrow().default.clone())
    }

    fn namespace_for_prefix(&self, prefix: &Atom) -> Option<Atom> {
        NAMESPACES.with(|n| n.borrow().prefixes.get(prefix.as_str()).cloned())
    }

    fn parse_pseudo_element(
        &self,
        name: &str,
    ) -> Result<PseudoElement, SelectorParseError> {
        let n = name.to_ascii_lowercase();
        let known = PSEUDO_ELEMENTS.contains(&n.as_str())
            || (n.starts_with("-webkit-") && !WEBKIT_PSEUDO_CLASSES.contains(&n.as_str()));
        if known {
            Ok(PseudoElement { name: n, arg: None })
        } else {
            Err(unsupported())
        }
    }

    fn parse_functional_pseudo_element(
        &self,
        name: &str,
        parser: &mut CssParser<'i>,
    ) -> Result<PseudoElement, SelectorParseError> {
        let n = name.to_ascii_lowercase();
        match n.as_str() {
            // `::picker(select)` — единственный аргумент.
            "picker" => {
                if !parser.expect_ident()?.eq_ignore_ascii_case("select") {
                    return Err(unsupported());
                }
                return Ok(PseudoElement { name: n, arg: Some("select".into()) });
            }
            // `::scroll-button(<направление> | *)`.
            "scroll-button" => {
                let arg = match parser.next()? {
                    cssparser::Token::Ident(d) if SCROLL_BUTTON_DIRECTIONS.iter().any(|k| d.eq_ignore_ascii_case(k)) => {
                        d.to_ascii_lowercase()
                    }
                    cssparser::Token::Delim('*') => "*".into(),
                    _ => return Err(unsupported()),
                };
                return Ok(PseudoElement { name: n, arg: Some(arg) });
            }
            // `::highlight(<ident>)`: `*` — за признаком `CSSCustomHighlightUniversalSelector`.
            "highlight" => {
                let a = parser.expect_ident()?.to_string();
                return Ok(PseudoElement { name: n, arg: Some(a) });
            }
            "view-transition-group" | "view-transition-image-pair" | "view-transition-old"
            | "view-transition-new" | "cue" => {}
            _ => return Err(unsupported()),
        }
        // Аргумент остальных не разбирается: хранится текстом.
        let start = parser.position();
        while parser.next().is_ok() {}
        let arg = parser.slice_from(start).trim().to_string();
        Ok(PseudoElement { name: n, arg: Some(arg) })
    }
}

/// `ConsumeCompoundSelectorList` Blink: составные селекторы через запятую, без комбинаторов и
/// псевдоэлементов.
fn parse_compound_list(this: &SelectorParser, parser: &mut CssParser<'_>) -> Result<Vec<Selector<SelectorImpl>>, SelectorParseError> {
    let list = SelectorList::parse(this, parser, ParseRelative::No)?;
    let compound = |s: &Selector<SelectorImpl>| {
        !s.has_pseudo_element() && !s.iter_raw_match_order().any(|c| matches!(c, Component::Combinator(_)))
    };
    if !list.slice().iter().all(compound) {
        return Err(unsupported());
    }
    Ok(list.slice().to_vec())
}

/// Разборщик `selector()` в `@supports` (`CSSSelectorParser::SupportsComplexSelector`,
/// `in_supports_parsing_`): те же слова, но `:is()`/`:where()`/`:has()` не прощают ошибок.
struct SupportsParser;

impl<'i> selectors::Parser<'i> for SupportsParser {
    type Impl = SelectorImpl;
    type Error = SelectorParseErrorKind;

    fn parse_slotted(&self) -> bool {
        SelectorParser::AUTHOR.parse_slotted()
    }
    fn parse_part(&self) -> bool {
        SelectorParser::AUTHOR.parse_part()
    }
    fn parse_nth_child_of(&self) -> bool {
        SelectorParser::AUTHOR.parse_nth_child_of()
    }
    fn parse_is_and_where(&self) -> bool {
        SelectorParser::AUTHOR.parse_is_and_where()
    }
    fn parse_has(&self) -> bool {
        SelectorParser::AUTHOR.parse_has()
    }
    fn parse_parent_selector(&self) -> bool {
        SelectorParser::AUTHOR.parse_parent_selector()
    }
    fn parse_host(&self) -> bool {
        SelectorParser::AUTHOR.parse_host()
    }
    fn allow_forgiving_selectors(&self) -> bool {
        false
    }
    fn parse_non_ts_pseudo_class(&self, name: &str) -> Result<PseudoClass, SelectorParseError> {
        SelectorParser::AUTHOR.parse_non_ts_pseudo_class(name)
    }
    fn parse_non_ts_functional_pseudo_class(
        &self,
        name: &str,
        parser: &mut CssParser<'i>,
        after_part: bool,
    ) -> Result<PseudoClass, SelectorParseError> {
        SelectorParser::AUTHOR.parse_non_ts_functional_pseudo_class(name, parser, after_part)
    }
    fn parse_pseudo_element(&self, name: &str) -> Result<PseudoElement, SelectorParseError> {
        SelectorParser::AUTHOR.parse_pseudo_element(name)
    }
    fn parse_functional_pseudo_element(
        &self,
        name: &str,
        parser: &mut CssParser<'i>,
    ) -> Result<PseudoElement, SelectorParseError> {
        SelectorParser::AUTHOR.parse_functional_pseudo_element(name, parser)
    }
}

/// `::-webkit-*`, которые Blink 157 считает известными (`FeatureForWebKitCustomPseudoElement`);
/// остальные в `selector()` — неподдержанные (`ContainsUnknownWebkitPseudoElements`).
const KNOWN_WEBKIT_CUSTOM_ELEMENTS: &[&str] = &[
    "-webkit-calendar-picker-indicator", "-webkit-color-swatch", "-webkit-color-swatch-wrapper",
    "-webkit-date-and-time-value", "-webkit-datetime-edit", "-webkit-datetime-edit-ampm-field",
    "-webkit-datetime-edit-day-field", "-webkit-datetime-edit-fields-wrapper",
    "-webkit-datetime-edit-hour-field", "-webkit-datetime-edit-millisecond-field",
    "-webkit-datetime-edit-minute-field", "-webkit-datetime-edit-month-field",
    "-webkit-datetime-edit-second-field", "-webkit-datetime-edit-text",
    "-webkit-datetime-edit-week-field", "-webkit-datetime-edit-year-field",
    "-webkit-file-upload-button", "-webkit-inner-spin-button", "-webkit-input-placeholder",
    "-webkit-media-controls", "-webkit-media-controls-current-time-display",
    "-webkit-media-controls-enclosure", "-webkit-media-controls-fullscreen-button",
    "-webkit-media-controls-mute-button", "-webkit-media-controls-overlay-enclosure",
    "-webkit-media-controls-overlay-play-button", "-webkit-media-controls-panel",
    "-webkit-media-controls-play-button", "-webkit-media-controls-timeline",
    "-webkit-media-controls-timeline-container", "-webkit-media-controls-time-remaining-display",
    "-webkit-media-controls-toggle-closed-captions-button", "-webkit-media-controls-volume-slider",
    "-webkit-media-slider-container", "-webkit-media-slider-thumb",
    "-webkit-media-text-track-container", "-webkit-media-text-track-display",
    "-webkit-media-text-track-region", "-webkit-media-text-track-region-container",
    "-webkit-meter-bar", "-webkit-meter-even-less-good-value", "-webkit-meter-inner-element",
    "-webkit-meter-optimum-value", "-webkit-meter-suboptimum-value", "-webkit-progress-bar",
    "-webkit-progress-inner-element", "-webkit-progress-value", "-webkit-search-cancel-button",
    "-webkit-slider-container", "-webkit-slider-runnable-track", "-webkit-slider-thumb",
    "-webkit-textfield-decoration-container",
];

/// `selector(<complex-selector>)` из `@supports`: `p` — содержимое скобок. Ровно один сложный
/// селектор, без прощения ошибок, без неизвестных `::-webkit-*`.
pub(crate) fn supports_selector(p: &mut CssParser<'_>) -> bool {
    let Ok(list) = SelectorList::parse(&SupportsParser, p, ParseRelative::No) else {
        return false;
    };
    if p.expect_exhausted().is_err() || list.slice().len() != 1 || has_explicit_case_flag(&list.slice()[0]) {
        return false;
    }
    !list.slice()[0].iter_raw_match_order().any(|c| match c {
        Component::PseudoElement(pe) => {
            let n = pe.name.as_str();
            n.starts_with("-webkit-")
                && !PSEUDO_ELEMENTS.contains(&n)
                && !WEBKIT_PSEUDO_ELEMENTS.contains(&n)
                && !KNOWN_WEBKIT_CUSTOM_ELEMENTS.contains(&n)
        }
        _ => false,
    })
}

/// Список селекторов из потока разбора (prelude правила, аргумент `selector()`); `None` — список
/// недопустим. Chrome 157 не принимает флаг `s` (явно чувствительный к регистру) у атрибутов.
pub fn parse_selectors(
    p: &mut CssParser<'_>,
    relative: ParseRelative,
) -> Option<SelectorList<SelectorImpl>> {
    parse_selectors_mode(p, relative, false)
}

/// [`parse_selectors`] в режиме таблицы агента (`ua`): допустимы внутренние псевдоклассы.
pub fn parse_selectors_mode(
    p: &mut CssParser<'_>,
    relative: ParseRelative,
    ua: bool,
) -> Option<SelectorList<SelectorImpl>> {
    // Вложенные `:is(`/`:not(` разбирает `selectors` рекурсией без предела: глубину скобок
    // проверяем заранее по тексту, оставшемуся в потоке.
    let (state, start) = (p.state(), p.position());
    while p.next_including_whitespace_and_comments().is_ok() {}
    let too_deep = crate::nest::bracket_depth(p.slice_from(start)) > crate::nest::MAX_NESTING;
    p.reset(&state);
    if too_deep {
        return None;
    }
    let list = SelectorList::parse(&SelectorParser { ua }, p, relative).ok()?;
    if list.slice().iter().any(has_explicit_case_flag) {
        return None;
    }
    Some(list)
}

/// [`parse_selector_list`] с картой `@namespace` листа (`selectorText`).
pub fn parse_selector_list_in(text: &str, ns: &Namespaces) -> Option<SelectorList<SelectorImpl>> {
    with_namespaces(ns, || parse_selector_list(text))
}

/// Строка селекторов целиком (DOM «parse a selector»); `None` — `SyntaxError`.
pub fn parse_selector_list(text: &str) -> Option<SelectorList<SelectorImpl>> {
    let mut p = CssParser::new(text);
    let list = parse_selectors(&mut p, ParseRelative::No)?;
    p.expect_exhausted().ok()?;
    Some(list)
}

/// Специфичность по Selectors 4 §17: тройка (A, B, C) — идентификаторы; классы, атрибуты и
/// псевдоклассы; типы и псевдоэлементы. Порядок полей задаёт сравнение (сначала A).
/// Наблюдаемое поведение Chrome: каждая часть ограничена 255, старшая от этого не меняется; наружу
/// отдаётся число `A << 16 | B << 8 | C`.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
struct Specificity {
    a: u8,
    b: u8,
    c: u8,
}

impl Specificity {
    const ID: Self = Specificity { a: 1, b: 0, c: 0 };
    const CLASS: Self = Specificity { a: 0, b: 1, c: 0 };
    const TYPE: Self = Specificity { a: 0, b: 0, c: 1 };
    const ZERO: Self = Specificity { a: 0, b: 0, c: 0 };

    fn plus(self, other: Self) -> Self {
        Specificity {
            a: self.a.saturating_add(other.a),
            b: self.b.saturating_add(other.b),
            c: self.c.saturating_add(other.c),
        }
    }

    fn packed(self) -> u32 {
        u32::from(self.a) << 16 | u32::from(self.b) << 8 | u32::from(self.c)
    }

    fn unpacked(v: u32) -> Self {
        let part = |shift: u32| u8::try_from((v >> shift) & 0xff).unwrap_or(u8::MAX);
        Specificity { a: part(16), b: part(8), c: part(0) }
    }
}

/// Специфичность селектора вне вложенного правила: `&` в нём даёт ноль (Chrome 157).
/// Правила подсчёта — у [`nested_specificity`].
pub fn specificity(sel: &Selector<SelectorImpl>) -> u32 {
    nested_specificity(sel, 0)
}

/// Специфичность селектора вложенного правила (`A << 16 | B << 8 | C`). `parent` — вклад `&`
/// (CSS Nesting §3.2: наибольшая специфичность списка селекторов родительского правила); его
/// даёт [`parent_specificity`] родителя, на верхнем уровне — 0.
///
/// Подсчёт по Selectors 4 §17: A — `#id`; B — `.класс`, `[атрибут]`, псевдоклассы; C — тип и
/// псевдоэлементы; `*` и комбинаторы — ноль. `:is()`, `:not()`, `:has()` — наибольший из
/// аргументов, `:where()` — ноль, `:nth-child(… of S)` — псевдокласс плюс наибольший из S.
/// CSS Scoping: `:host(S)`, `:host-context(S)` — псевдокласс плюс S, `::slotted(S)` —
/// псевдоэлемент плюс S. CSS View Transitions: `::view-transition-*(*)` — ноль. Поведение
/// Chrome: `:-webkit-any()` — один псевдокласс независимо от аргументов.
pub fn nested_specificity(sel: &Selector<SelectorImpl>, parent: u32) -> u32 {
    of_selector(sel, Specificity::unpacked(parent)).packed()
}

/// Вклад `&` для правил, вложенных в правило со списком `list`: наибольшая специфичность его
/// селекторов. `outer` — тот же вклад для самого правила (0 на верхнем уровне).
pub fn parent_specificity(list: &SelectorList<SelectorImpl>, outer: u32) -> u32 {
    // Блинк (`CSSSelector::Specificity`, `kParentSelector`) пропускает селекторы с псевдоэлементом.
    greatest(
        list.slice().iter().filter(|s| !s.has_pseudo_element()),
        Specificity::unpacked(outer),
    )
    .packed()
}

fn of_selector(sel: &Selector<SelectorImpl>, amp: Specificity) -> Specificity {
    sel.iter_raw_match_order()
        .fold(Specificity::ZERO, |sum, c| sum.plus(of_component(c, amp)))
}

fn greatest<'a>(
    list: impl Iterator<Item = &'a Selector<SelectorImpl>>,
    amp: Specificity,
) -> Specificity {
    list.map(|s| of_selector(s, amp)).max().unwrap_or_default()
}

/// Вклад одного простого селектора; `amp` — вклад `&`.
fn of_component(c: &Component<SelectorImpl>, amp: Specificity) -> Specificity {
    use Specificity as S;
    match c {
        Component::ID(_) => S::ID,
        Component::Class(_)
        | Component::AttributeInNoNamespace { .. }
        | Component::AttributeInNoNamespaceExists { .. }
        | Component::AttributeOther(_)
        | Component::Root
        | Component::Empty
        | Component::Scope
        | Component::Nth(_) => S::CLASS,
        Component::NonTSPseudoClass(PseudoClass::HostContext(arg)) => {
            S::CLASS.plus(of_selector(arg, amp))
        }
        Component::NonTSPseudoClass(_) => S::CLASS,
        Component::Host(arg) => S::CLASS.plus(arg.as_ref().map_or(S::ZERO, |a| of_selector(a, amp))),
        Component::NthOf(data) => S::CLASS.plus(greatest(data.selectors().iter(), amp)),
        Component::Is(list) | Component::Negation(list) => greatest(list.slice().iter(), amp),
        Component::Has(rel) => greatest(rel.iter().map(|r| &r.selector), amp),
        Component::Where(_) => S::ZERO,
        Component::ParentSelector => amp,
        Component::LocalName(_) | Component::Part(_) => S::TYPE,
        Component::Slotted(arg) => S::TYPE.plus(of_selector(arg, amp)),
        Component::PseudoElement(pe) => {
            let every_group = pe.name.starts_with("view-transition-") && pe.arg.as_deref() == Some("*");
            if every_group { S::ZERO } else { S::TYPE }
        }
        Component::ImplicitScope
        | Component::Combinator(_)
        | Component::ExplicitUniversalType
        | Component::ExplicitAnyNamespace
        | Component::ExplicitNoNamespace
        | Component::DefaultNamespace(_)
        | Component::Namespace(..)
        | Component::RelativeSelectorAnchor
        | Component::Invalid(_) => S::ZERO,
    }
}

/// Есть ли в селекторе (в том числе вложенном) атрибут с флагом `s`.
fn has_explicit_case_flag(sel: &Selector<SelectorImpl>) -> bool {
    use selectors::attr::{ParsedAttrSelectorOperation, ParsedCaseSensitivity};
    sel.iter_raw_match_order().any(|c| match c {
        Component::AttributeInNoNamespace { case_sensitivity, .. } => {
            *case_sensitivity == ParsedCaseSensitivity::ExplicitCaseSensitive
        }
        Component::AttributeOther(a) => matches!(
            &a.operation,
            ParsedAttrSelectorOperation::WithValue { case_sensitivity: ParsedCaseSensitivity::ExplicitCaseSensitive, .. }
        ),
        Component::Negation(l) | Component::Is(l) | Component::Where(l) => l.slice().iter().any(has_explicit_case_flag),
        Component::Has(rs) => rs.iter().any(|r| has_explicit_case_flag(&r.selector)),
        Component::NthOf(d) => d.selectors().iter().any(has_explicit_case_flag),
        Component::Slotted(s) | Component::Host(Some(s)) => has_explicit_case_flag(s),
        Component::NonTSPseudoClass(PseudoClass::HostContext(s)) => has_explicit_case_flag(s),
        Component::NonTSPseudoClass(PseudoClass::WebkitAny(l)) => l.iter().any(has_explicit_case_flag),
        _ => false,
    })
}

#[cfg(test)]
mod top_layer_tests {
    use super::*;
    use cssparser::ToCss;

    fn parse(text: &str, ua: bool) -> Option<String> {
        let mut p = CssParser::new(text);
        let list = parse_selectors_mode(&mut p, ParseRelative::No, ua)?;
        p.expect_exhausted().ok()?;
        Some(list.to_css_string())
    }

    #[test]
    fn top_layer_pseudo_classes_round_trip() {
        for t in [":modal", ":popover-open", ":open", ":fullscreen", "dialog:not(:modal)"] {
            assert_eq!(parse(t, false).as_deref(), Some(t));
        }
        assert_eq!(parse(":modal", false), parse(":modal", true));
    }

    #[test]
    fn internal_top_layer_classes_are_ua_only() {
        for t in [":-internal-dialog-in-top-layer", ":-internal-popover-in-top-layer"] {
            assert_eq!(parse(t, true).as_deref(), Some(t));
            assert_eq!(parse(t, false), None);
        }
    }
}

#[cfg(test)]
mod namespace_tests {
    use super::*;

    /// Известные URI с приставкой `own` (учёт общий на процесс, у теста она своя).
    fn known(own: &str) -> Vec<String> {
        let list = known_namespaces();
        list.iter().map(Atom::as_str).filter(|u| u.starts_with(own)).map(str::to_owned).collect()
    }

    /// URI числится, пока жива карта листа или селектор с ним, и один раз на все листы.
    #[test]
    fn uri_is_known_while_referenced() {
        const OWN: &str = "urn:untra-test:referenced:";
        const N: usize = 100;
        let mut ns = Namespaces::default();
        for i in 0..N {
            ns.add(Some(&format!("p{i}")), &format!("{OWN}{i:03}"));
        }
        let mut again = Namespaces::default();
        again.add(None, &format!("{OWN}007"));
        assert_eq!(known(OWN).len(), N);

        let list = parse_selector_list_in("p5|a b", &ns).expect("селектор");
        let copy = list.clone();
        drop(ns);
        assert_eq!(known(OWN), [format!("{OWN}005"), format!("{OWN}007")]);
        drop(list);
        assert_eq!(known(OWN), [format!("{OWN}005"), format!("{OWN}007")]);
        drop(copy);
        assert_eq!(known(OWN), [format!("{OWN}007")]);
        // Последнее объявление перекрывает прежнее.
        again.add(None, &format!("{OWN}008"));
        assert_eq!(known(OWN), [format!("{OWN}008")]);
        drop(again);
        assert!(known(OWN).is_empty());
    }

    /// Снятый с учёта URI объявляется заново; имя с учётом и без него — одно и то же.
    #[test]
    fn uri_is_declared_again() {
        use precomputed_hash::PrecomputedHash;
        const URI: &str = "urn:untra-test:again";
        for _ in 0..3 {
            let mut ns = Namespaces::default();
            ns.add(None, URI);
            assert_eq!(ns.default_namespace(), Some(URI));
            let (live, own) = (ns.default.clone().expect("URI"), Atom::from(URI));
            assert_eq!(live, own);
            assert_eq!(live.precomputed_hash(), own.precomputed_hash());
            assert_eq!(format!("{live:?}"), format!("{own:?}"));
            assert_eq!(known(URI), [URI]);
            drop(ns);
            assert_eq!(known(URI), [URI]);
            drop(live);
            assert!(known(URI).is_empty());
        }
    }
}
