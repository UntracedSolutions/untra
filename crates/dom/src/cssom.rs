//! CSSOM `CSSStyleDeclaration` (CSSOM §6.6, Blink `CSSStyleDeclaration`): вычисленный стиль
//! `getComputedStyle` и встроенный стиль `element.style`.
//!
//! Вычисленный — только чтение и живой: каждое чтение заново разрешает стиль элемента
//! (`style::computed_style`); запись — `NoModificationAllowedError`. Встроенный — над атрибутом
//! `style`: чтение разбирает атрибут (`css::parse_declaration_list`), изменение сериализует блок
//! обратно в атрибут (`DeclarationBlock::css_text`), как синхронизация атрибута `style` Blink.
//! Стиль правила (`CSSStyleRule.style`, `CSSFontFaceRule.style`; Blink
//! `StyleRuleCSSStyleDeclaration`) — над объявлениями правила таблицы (`cssom_sheets`):
//! изменение — новое содержимое таблицы; у `@font-face` — дескрипторы.
//! Имена и порядок — таблицы `untra-css`: `computable` (порядок `getComputedStyle`),
//! `named_properties` (перечисление именованных свойств), `parse_name` (видимость по признакам
//! платформы профиля).

use crate::Dom;
use crate::cssom_sheets::RuleDecls;
use crate::element;
use crate::node::{self, Node, Quirks, dom_err, plain_name};
use crate::style::{self, platform_of};
use cssparser::{Parser, Token};
use std::cell::RefCell;
use std::rc::Rc;
use untra_bindings::{CSSStyleDeclarationMethods, Intercept, Platform};
use untra_css::{self as css, Context, DeclarationBlock, NameMatch, PropertyId};
use untra_js::{Error, Fallible, Gc, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_layout::{Control, LayoutTree};
use untra_style::{ComputedStyle, Pseudo as StylePseudo, computed_text};

/// Псевдоэлемент аргумента `getComputedStyle` (Blink `CSSSelectorParser::ParsePseudoElement`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pseudo {
    /// Стиль самого элемента.
    None,
    /// Допустимый псевдоэлемент: вид, который вычисляет `untra-style`; `None` — вида нет: список
    /// свойств — как у элемента, значения пустые. Так у Blink без стиля (`::scroll-marker`,
    /// `::-webkit-scrollbar`, `::view-transition-*`…); `::search-text` у Blink со стилем
    /// (`element.cc:10663`), у нас вида нет — долг SPEC.
    Element(Option<StylePseudo>),
    /// Недопустимая строка: пустой стиль (`length` — 0).
    Invalid,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// `element.style`.
    Inline,
    /// `getComputedStyle(element, pseudo)`.
    Computed(Pseudo),
    /// `style` правила таблицы.
    Rule,
}

#[derive(Trace)]
pub struct CssStyleDeclaration {
    wrapper: WrapperSlot,
    element: Member<Node>,
    /// Правило стиля правила (`Kind::Rule`).
    rule: Member<crate::cssom_sheets::CssRule>,
    #[no_trace]
    kind: Kind,
    /// Платформа статуса признаков (контекст исполнения: окно документа элемента).
    #[no_trace]
    platform: Platform,
    /// Разобранный атрибут `style` (текст атрибута, quirks, блок): чтения без смены атрибута
    /// не разбирают его заново (Blink держит `MutableCSSPropertyValueSet` у элемента).
    #[no_trace]
    inline: std::cell::RefCell<Option<(Option<String>, bool, DeclarationBlock)>>,
    /// `attributeStyleMap` (SameObject) того же блока.
    style_map: Member<crate::typed_om::StylePropertyMap>,
    /// `computedStyleMap()` элемента (`Document::ComputedStyleMap`): один объект на элемент.
    computed_map: Member<crate::typed_om::StylePropertyMap>,
}

impl Wrappable for CssStyleDeclaration {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CSSStyleDeclaration"
    }
}

/// Таблицы имён платформы: порядок `getComputedStyle` (имена CSS) и именованные свойства
/// (JS-имена по кодовым единицам). Строятся один раз на платформу.
struct Names {
    platform: Platform,
    computable: Rc<[String]>,
    named: Rc<[String]>,
}

thread_local! {
    static NAMES: RefCell<Vec<Names>> = const { RefCell::new(Vec::new()) };
}

fn names_of(platform: Platform) -> (Rc<[String]>, Rc<[String]>) {
    NAMES.with(|t| {
        let mut t = t.borrow_mut();
        if let Some(n) = t.iter().find(|n| n.platform == platform) {
            return (n.computable.clone(), n.named.clone());
        }
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let computable: Rc<[String]> = css::computable(&enabled).iter().map(|p| p.name().to_string()).collect();
        let named: Rc<[String]> = css::named_properties(&enabled).into_iter().map(str::to_string).collect();
        t.push(Names { platform, computable: computable.clone(), named: named.clone() });
        (computable, named)
    })
}

/// Платформа контекста исполнения элемента: окно его документа (или окно-создатель документа
/// без окна), иначе текущее окно; без профиля — платформа сборки.
fn platform_for<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Platform {
    let win = node::doc_of(cx, el).and_then(|d| d.window.get(cx)).or_else(|| node::current_window(cx));
    win.and_then(|w| w.profile().map(|p| platform_of(p))).unwrap_or_else(Platform::host)
}

/// Blink `ParseCSSPropertyID` (именованные свойства, `css_style_declaration.cc`, BSD): JS-имя
/// (`backgroundColor`, `webkitTransform`, `WebkitTransform`) или имя через дефис → имя CSS.
/// Прописная первая буква без префикса `webkit`, дефис вместе с прописными — не свойство.
fn css_name_of_js(name: &str) -> Option<String> {
    let first = name.chars().next()?;
    let mut out = String::with_capacity(name.len() + 4);
    if name.starts_with("webkit") || name.starts_with("Webkit") {
        out.push('-');
    } else if first.is_ascii_uppercase() {
        return None;
    }
    let mut seen_dash = false;
    let mut seen_upper = first.is_ascii_uppercase();
    out.push(first.to_ascii_lowercase());
    for c in name.chars().skip(1) {
        if c.is_ascii_uppercase() {
            seen_upper = true;
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            seen_dash |= c == '-';
            out.push(c);
        }
    }
    if seen_dash && seen_upper {
        return None;
    }
    Some(out)
}

/// Конец потока токенов Blink (`kEOFToken`, `AtEnd`): пробел — токен, комментарии токенами
/// не бывают. `Parser::is_exhausted` пропускает пробелы, поэтому не подходит.
fn at_end(p: &mut Parser<'_>) -> bool {
    let start = p.state();
    let end = p.next_including_whitespace().is_err();
    p.reset(&start);
    end
}

/// Разбор аргумента `pseudoElt` (перенос Blink `CSSSelectorParser::ParsePseudoElement`,
/// css_selector_parser.cc:1014): `null`, пустая строка и строка без двоеточий — сам элемент;
/// `before`/`after`/`first-letter`/`first-line` с одним или двумя двоеточиями (без двоеточий —
/// если выключен признак `CSSOMGetComputedStylePseudoElementRequiresColon`); с двумя
/// двоеточиями неизвестные `-webkit-*`/`-internal-*` и `cue` (`kPseudoWebKitCustomElement`) —
/// сам элемент; прочее с двумя двоеточиями — псевдоэлемент, если разбирается как селектор из
/// одного псевдоэлемента (`::slotted`, `::part` им не считаются); иначе недопустимо. Пробел
/// до двоеточий — сам элемент, после имени — недопустимо (токены Blink без пропуска пробелов).
pub(crate) fn parse_pseudo(text: &str, enabled: &dyn Fn(&str) -> bool) -> Pseudo {
    let mut p = Parser::new(text);
    let mut colons = 0;
    let mut first = p.next_including_whitespace().cloned().ok();
    while colons < 2 && first == Some(Token::Colon) {
        colons += 1;
        first = p.next_including_whitespace().cloned().ok();
    }
    if let Some(Token::Ident(name)) = &first {
        if !name.is_ascii() || !at_end(&mut p) {
            return Pseudo::Invalid;
        }
        let lower = name.to_ascii_lowercase();
        let old = match lower.as_str() {
            "before" => Some(StylePseudo::Before),
            "after" => Some(StylePseudo::After),
            "first-letter" => Some(StylePseudo::FirstLetter),
            "first-line" => Some(StylePseudo::FirstLine),
            _ => None,
        };
        if let Some(kind) = old {
            if colons == 0 && enabled("CSSOMGetComputedStylePseudoElementRequiresColon") {
                return Pseudo::None;
            }
            return Pseudo::Element(Some(kind));
        }
        // Имена `-webkit-*`/`-internal-*` без своего типа в `NameToPseudoType` —
        // `kPseudoWebKitCustomElement`/`kPseudoBlinkInternalElement`; свои типы среди
        // псевдоэлементов — только полосы прокрутки, у прочих (псевдоклассы) — разбор ниже.
        let prefixed = lower.starts_with("-webkit-") || lower.starts_with("-internal-");
        let own_type = WEBKIT_PSEUDO_ELEMENTS.contains(&lower.as_str())
            || css::parse_selector_list(&format!(":{lower}")).is_some();
        let custom = lower == "cue" || (prefixed && !own_type);
        if custom && colons == 2 {
            return Pseudo::None;
        }
    }
    match colons {
        0 => return Pseudo::None,
        1 => return Pseudo::Invalid,
        _ => {}
    }
    match first {
        Some(Token::Ident(_)) => {}
        Some(Token::Function(_)) => {
            if p.parse_nested_block(|p| {
                while p.next_including_whitespace_and_comments().is_ok() {}
                Ok::<_, cssparser::ParseError<()>>(())
            })
            .is_err()
                || !at_end(&mut p)
            {
                return Pseudo::Invalid;
            }
        }
        _ => return Pseudo::Invalid,
    }
    match css::parse_selector_list(text) {
        // `::cue(...)` — `kPseudoCue` без `PseudoId`: `kPseudoIdInvalid`.
        Some(l) if l.len() == 1 && l.slice()[0].pseudo_elements().len() == 1 && l.slice()[0].pseudo_elements()[0].name() != "cue" => {
            let pe = &l.slice()[0].pseudo_elements()[0];
            // `::view-transition-*(…)`: аргумент — ровно одно имя, не `*` (css_selector_parser.cc:1130).
            if pe.name().starts_with("view-transition-") && pe.argument().is_some_and(|a| a == "*" || a.contains('.')) {
                return Pseudo::Invalid;
            }
            Pseudo::Element(style_kind(pe.name(), pe.argument()))
        }
        _ => Pseudo::Invalid,
    }
}

/// Вид псевдоэлемента со стилем в `untra-style` (Blink `CSSSelector::GetPseudoId`) по имени в
/// нижнем регистре и аргументу разобранного селектора: у `::highlight()` — имя после снятия
/// экранирования, с учётом регистра (`selector.SetArgument(ident.Value())`, без приведения).
/// `None` — вида нет (`::scroll-marker` и прочие — у Blink `EnsureComputedStyle` null;
/// `::search-text` — у Blink стиль есть, вида в `untra-style` нет, долг SPEC).
fn style_kind(name: &str, arg: Option<&str>) -> Option<StylePseudo> {
    Some(match name {
        "marker" => StylePseudo::Marker,
        "selection" => StylePseudo::Selection,
        "target-text" => StylePseudo::TargetText,
        "spelling-error" => StylePseudo::SpellingError,
        "grammar-error" => StylePseudo::GrammarError,
        "placeholder" => StylePseudo::Placeholder,
        "backdrop" => StylePseudo::Backdrop,
        "checkmark" => StylePseudo::Checkmark,
        "picker-icon" => StylePseudo::PickerIcon,
        "picker" => StylePseudo::PickerSelect,
        "file-selector-button" => StylePseudo::FileSelectorButton,
        "details-content" => StylePseudo::DetailsContent,
        "highlight" => StylePseudo::highlight(arg?),
        _ => return None,
    })
}

/// Псевдоэлементы `-webkit-*` со своим типом в `CSSSelector::NameToPseudoType` Blink 157.
const WEBKIT_PSEUDO_ELEMENTS: [&str; 7] = [
    "-webkit-resizer",
    "-webkit-scrollbar",
    "-webkit-scrollbar-button",
    "-webkit-scrollbar-corner",
    "-webkit-scrollbar-thumb",
    "-webkit-scrollbar-track",
    "-webkit-scrollbar-track-piece",
];

/// Сообщение записи в вычисленный стиль (Blink `CSSComputedStyleDeclaration`).
fn read_only(name: &str) -> Error {
    dom_err(
        "NoModificationAllowedError",
        format!("These styles are computed, and therefore the '{name}' property is read-only."),
    )
}

impl CssStyleDeclaration {
    fn new<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, kind: Kind) -> Gc<'s, CssStyleDeclaration> {
        let platform = platform_for(cx, el);
        let d = Gc::new(cx, CssStyleDeclaration { wrapper: WrapperSlot::new(), element: Member::empty(), rule: Member::empty(), kind, platform, inline: Default::default(), style_map: Member::empty(), computed_map: Member::empty() });
        d.element.set(cx, Some(el));
        d
    }

    /// `style` правила (`StyleRuleCSSStyleDeclaration`); платформа — окно контекста исполнения.
    pub(crate) fn of_rule<'s>(cx: &mut Scope<'s, '_>, rule: Gc<'s, crate::cssom_sheets::CssRule>) -> Gc<'s, CssStyleDeclaration> {
        let platform = node::current_window(cx).and_then(|w| w.profile().map(|p| platform_of(p))).unwrap_or_else(Platform::host);
        let d = Gc::new(cx, CssStyleDeclaration { wrapper: WrapperSlot::new(), element: Member::empty(), rule: Member::empty(), kind: Kind::Rule, platform, inline: Default::default(), style_map: Member::empty(), computed_map: Member::empty() });
        d.rule.set(cx, Some(rule));
        d
    }

    /// Тело `@font-face` у стиля правила `@font-face`.
    fn font_face<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<String> {
        if self.kind != Kind::Rule {
            return None;
        }
        let rule = self.rule.get(cx)?;
        match crate::cssom_sheets::rule_decls(cx, rule)? {
            RuleDecls::FontFace(b) => Some(b),
            RuleDecls::Style(_) => None,
        }
    }

    /// Дескрипторы `@font-face` (`kCSSFontFaceRuleMode`).
    fn descriptors(&self, block: &str) -> Vec<(&'static str, String)> {
        let enabled = self.enabled();
        css::FontFaceRule::block_descriptors(block, &Context { enabled: &enabled, ua_sheet: false, quirks: false })
    }

    /// Blink `MutableCSSPropertyValueSet::ParseAndSetProperty` в режиме `@font-face`: пустое
    /// значение удаляет дескриптор, неверное не меняет набор, новый — в конец.
    fn font_face_set<'s>(&self, cx: &mut Scope<'s, '_>, block: &str, name: &str, value: Option<&str>) {
        let mut descs = self.descriptors(block);
        let name = name.to_ascii_lowercase();
        match value {
            None | Some("") => {
                let Some(canonical) = css::font_face_descriptor(&name) else { return };
                descs.retain(|d| d.0 != canonical);
            }
            Some(v) => {
                let Some(new) = self.descriptors(&format!("{name}: {v}")).pop() else { return };
                match descs.iter_mut().find(|d| d.0 == new.0) {
                    Some(d) => *d = new,
                    None => descs.push(new),
                }
            }
        }
        if let Some(rule) = self.rule.get(cx) {
            crate::cssom_sheets::set_rule_decls(cx, rule, RuleDecls::FontFace(css::descriptors_text(&descs)));
        }
    }

    /// `ElementCSSInlineStyle.style`: `[SameObject]`, объект живёт в редких данных элемента.
    pub(crate) fn inline<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, CssStyleDeclaration> {
        let rare = el.ensure_rare(cx);
        if let Some(d) = rare.inline_style.get(cx) {
            return d;
        }
        let d = Self::new(cx, el, Kind::Inline);
        rare.inline_style.set(cx, Some(d));
        d
    }

    /// `ElementCSSInlineStyle.attributeStyleMap`: `[SameObject]`, запись — путём `element.style`.
    pub(crate) fn style_map<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, crate::typed_om::StylePropertyMap> {
        let style = Self::inline(cx, el);
        if let Some(map) = style.style_map.get(cx) {
            return map;
        }
        let map = crate::typed_om::StylePropertyMap::inline(cx, el, style);
        style.style_map.set(cx, Some(map));
        map
    }

    /// `Element.computedStyleMap()`: карта живёт столько же, сколько `element.style`.
    pub(crate) fn computed_style_map<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, crate::typed_om::StylePropertyMap> {
        let style = Self::inline(cx, el);
        if let Some(map) = style.computed_map.get(cx) {
            return map;
        }
        let map = crate::typed_om::StylePropertyMap::computed(cx, el);
        style.computed_map.set(cx, Some(map));
        map
    }

    /// `Window.getComputedStyle(elt, pseudoElt)`: новый живой объект на каждый вызов.
    pub(crate) fn computed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, pseudo: Option<&str>) -> Gc<'s, CssStyleDeclaration> {
        let platform = platform_for(cx, el);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let pseudo = pseudo.map_or(Pseudo::None, |p| parse_pseudo(p, &enabled));
        Self::new(cx, el, Kind::Computed(pseudo))
    }

    /// Элемент встроенного и вычисленного стиля (у стиля правила не вызывается).
    fn el<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.element.get(cx).expect("у CSSStyleDeclaration есть элемент")
    }

    fn enabled(&self) -> impl Fn(&str) -> bool + use<> {
        let platform = self.platform;
        move |name: &str| untra_bindings::runtime_enabled(name, platform)
    }

    /// Имя свойства (`--*` или свойство, видимое странице); алиас не разрешается.
    fn parse_name(&self, name: &str) -> Option<NameMatch> {
        PropertyId::parse_name(name, &self.enabled(), false)
    }

    // ---------- вычисленный стиль ----------

    /// Список имён `getComputedStyle` (Blink `length`/`item`): пусто для недопустимого
    /// псевдоэлемента и элемента документа без окна (`InActiveDocument`); иначе свойства в
    /// порядке `computable`, затем пользовательские свойства вычисленного стиля.
    fn computed_names<'s>(&self, cx: &mut Scope<'s, '_>, pseudo: Pseudo) -> Vec<String> {
        let el = self.el(cx);
        if pseudo == Pseudo::Invalid || !active_document(cx, el) {
            return Vec::new();
        }
        if let Some(view) = self.computed_view(cx, pseudo) {
            return view.names();
        }
        names_of(self.platform).0.to_vec()
    }

    /// `computed_names(..).len()` без сборки списка.
    fn computed_count<'s>(&self, cx: &mut Scope<'s, '_>, pseudo: Pseudo) -> usize {
        let el = self.el(cx);
        if pseudo == Pseudo::Invalid || !active_document(cx, el) {
            return 0;
        }
        match self.computed_view(cx, pseudo) {
            Some(view) => view.name_count(),
            None => names_of(self.platform).0.len(),
        }
    }

    /// `computed_names(..)[index]` без сборки списка.
    fn computed_name_at<'s>(&self, cx: &mut Scope<'s, '_>, pseudo: Pseudo, index: usize) -> Option<String> {
        let el = self.el(cx);
        if pseudo == Pseudo::Invalid || !active_document(cx, el) {
            return None;
        }
        match self.computed_view(cx, pseudo) {
            Some(view) => view.name_at(index),
            None => names_of(self.platform).0.get(index).cloned(),
        }
    }

    /// Вычисленный стиль элемента или его псевдоэлемента (`EnsureComputedStyle(pseudo_id)`);
    /// `None` — недопустимый, вид без вычисления в `untra-style` (заявка G) или нет документа.
    fn computed_view<'s>(&self, cx: &mut Scope<'s, '_>, pseudo: Pseudo) -> Option<style::ComputedStyleView> {
        let el = self.el(cx);
        match pseudo {
            Pseudo::None => style::computed_style(cx, el),
            Pseudo::Element(Some(kind)) => style::computed_pseudo_style(cx, el, kind),
            _ => None,
        }
    }

    /// `getPropertyValue` вычисленного стиля; не свойство — пустая строка. `--*` —
    /// `ComputedStyleView::value`; longhand и shorthand (по его longhand-ам, `all` — пусто) —
    /// `computed_text_with` с используемыми значениями раскладки самого элемента ([`used_box`];
    /// Blink `CSSValueFromComputedStyleInternal` с `StyledLayoutObject`, у псевдоэлемента без
    /// своего элемента — без него).
    fn computed_value<'s>(&self, cx: &mut Scope<'s, '_>, pseudo: Pseudo, name: &str) -> String {
        let Some(prop) = self.parse_name(name) else {
            return String::new();
        };
        let Some(view) = self.computed_view(cx, pseudo) else {
            return String::new();
        };
        match prop {
            NameMatch::Property(p) => {
                let p = p.resolve();
                let used = if pseudo == Pseudo::None {
                    let el = self.el(cx);
                    used_box(cx, el, view.style(), p)
                } else {
                    None
                };
                let style = view.style();
                untra_style::computed_text_with(style, p, &|q| used.as_ref().and_then(|u| u.value(style, q)))
            }
            NameMatch::Variable => view.value(name),
        }
        .unwrap_or_default()
    }

    // ---------- встроенный стиль ----------

    fn context<'s>(&self, cx: &mut Scope<'s, '_>) -> bool {
        if self.kind == Kind::Rule {
            return false;
        }
        let el = self.el(cx);
        node::doc_of(cx, el).is_some_and(|d| d.quirks(cx) == Quirks::Full)
    }

    /// Блок объявлений атрибута `style` (нет атрибута — пустой); из кэша, пока текст
    /// атрибута и режим quirks те же.
    pub(crate) fn block<'s>(&self, cx: &mut Scope<'s, '_>) -> DeclarationBlock {
        if self.kind == Kind::Rule {
            let rule = self.rule.get(cx);
            return match rule.and_then(|r| crate::cssom_sheets::rule_decls(cx, r)) {
                Some(RuleDecls::Style(b)) => b,
                _ => DeclarationBlock::new(),
            };
        }
        let el = self.el(cx);
        let quirks = self.context(cx);
        let text = el.attribute(cx, "style");
        if let Some((t, q, b)) = &*self.inline.borrow()
            && *t == text
            && *q == quirks
        {
            return b.clone();
        }
        let enabled = self.enabled();
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        let b = match &text {
            Some(text) => css::parse_declaration_list(text, &ctx),
            None => DeclarationBlock::new(),
        };
        *self.inline.borrow_mut() = Some((text, quirks, b.clone()));
        b
    }

    /// Изменение блока: `f` получает блок и контекст разбора; атрибут `style` получает
    /// сериализацию блока (запись мутации — как у смены атрибута), когда `writes_attribute`.
    pub(crate) fn mutate<'s, R>(
        &self,
        cx: &mut Scope<'s, '_>,
        always: bool,
        f: impl FnOnce(&mut DeclarationBlock, &Context) -> R,
    ) -> R {
        if self.kind == Kind::Rule {
            let enabled = self.enabled();
            let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
            let mut block = self.block(cx);
            let r = f(&mut block, &ctx);
            if let Some(rule) = self.rule.get(cx) {
                crate::cssom_sheets::set_rule_decls(cx, rule, RuleDecls::Style(block));
            }
            return r;
        }
        let el = self.el(cx);
        let quirks = self.context(cx);
        let enabled = self.enabled();
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
        let old = el.attribute(cx, "style");
        let mut block = self.block(cx);
        let before = old.is_some().then(|| block.css_text(&enabled));
        let r = f(&mut block, &ctx);
        let after = block.css_text(&enabled);
        if writes_attribute(before.as_deref(), &after, always) {
            element::set_attr_value(cx, el, plain_name("style"), after);
        }
        // Атрибут (если записан — сериализация `block`, иначе прежний) соответствует блоку;
        // обработчики мутаций могли сменить его — тогда кэш не совпадёт по тексту.
        let text = el.attribute(cx, "style");
        *self.inline.borrow_mut() = Some((text, quirks, block));
        r
    }

    /// Blink `SetPropertyInternal` встроенного стиля: пустое значение удаляет свойство,
    /// недопустимое не меняет блок.
    fn inline_set<'s>(&self, cx: &mut Scope<'s, '_>, prop: NameMatch, name: &str, value: &str, important: bool) {
        self.mutate(cx, false, |b, ctx| match prop {
            NameMatch::Variable => {
                b.set_custom(name, value, important, ctx);
            }
            NameMatch::Property(p) => {
                if value.is_empty() {
                    b.remove(p);
                } else {
                    b.set(p, value, important, ctx);
                }
            }
        });
    }

    /// `setProperty` встроенного стиля для каждой пары «имя — значение» одной мутацией: не
    /// больше одной записи атрибута (Blink `StyleAttributeMutationScope` вокруг всех вызовов).
    pub(crate) fn set_values<'s>(&self, cx: &mut Scope<'s, '_>, values: &[(String, String)]) {
        let el = self.el(cx);
        let old = el.attribute(cx, "style");
        let names: Vec<_> = values.iter().map(|(n, _)| self.parse_name(n)).collect();
        self.mutate(cx, false, |b, ctx| {
            for (prop, (name, value)) in names.into_iter().zip(values) {
                match prop {
                    Some(NameMatch::Variable) => {
                        b.set_custom(name, value, false, ctx);
                    }
                    Some(NameMatch::Property(p)) => {
                        b.set(p, value, false, ctx);
                    }
                    None => {}
                }
            }
        });
        // `attributeChangedCallback` Blink ставит и без изменения атрибута (деструктор
        // `StyleAttributeMutationScope`); запись мутации — только при изменении.
        if el.attribute(cx, "style") == old {
            crate::custom_elements::attr_changed(cx, el, &plain_name("style"), old.as_deref());
        }
    }

    /// Имена объявлений встроенного стиля: longhands, затем `--*` (порядок между ними
    /// `DeclarationBlock` наружу не отдаёт — долг SPEC).
    fn inline_names<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let b = self.block(cx);
        b.declarations()
            .map(|d| d.property.name().to_string())
            .chain(b.custom_properties().map(|d| d.name.clone()))
            .collect()
    }

    fn inline_value<'s>(&self, cx: &mut Scope<'s, '_>, name: &str) -> String {
        match self.parse_name(name) {
            Some(NameMatch::Variable) => self.block(cx).custom_value(name),
            Some(NameMatch::Property(p)) => self.block(cx).value(p, &self.enabled()),
            None => String::new(),
        }
    }

    // ---------- общее ----------

    fn names<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<String> {
        if let Some(b) = self.font_face(cx) {
            return self.descriptors(&b).into_iter().map(|d| d.0.to_owned()).collect();
        }
        match self.kind {
            Kind::Inline | Kind::Rule => self.inline_names(cx),
            Kind::Computed(p) => self.computed_names(cx, p),
        }
    }

    fn value<'s>(&self, cx: &mut Scope<'s, '_>, name: &str) -> String {
        if let Some(b) = self.font_face(cx) {
            let Some(name) = css::font_face_descriptor(&name.to_ascii_lowercase()) else { return String::new() };
            return self.descriptors(&b).into_iter().find(|d| d.0 == name).map(|d| d.1).unwrap_or_default();
        }
        match self.kind {
            Kind::Inline | Kind::Rule => self.inline_value(cx, name),
            Kind::Computed(p) => self.computed_value(cx, p, name),
        }
    }

    /// Имя CSS именованного свойства `name` (Blink `CssPropertyInfo`); `None` — не поддержано.
    fn named_property<'s>(&self, cx: &mut Scope<'s, '_>, name: &str) -> Option<String> {
        let css_name = css_name_of_js(name)?;
        match self.parse_name(&css_name) {
            Some(NameMatch::Property(p)) => Some(p.resolve().name().to_owned()),
            // Дескрипторы `@font-face`, которые не свойства (`src`, `unicode-range`…).
            None if css::font_face_descriptor(&css_name).is_some() && self.font_face(cx).is_some() => Some(css_name),
            _ => None,
        }
    }

    /// Запись свойства по разобранному имени (`setProperty`, `cssFloat`, именованный сеттер).
    fn set<'s>(&self, cx: &mut Scope<'s, '_>, prop: NameMatch, name: &str, value: &str, important: bool) -> Fallible<()> {
        match self.kind {
            Kind::Inline | Kind::Rule => {
                // Blink `IsPropertyAllowedInRule`: в блоке кадра свойства без `valid_for_keyframe`
                // отбрасываются молча; пользовательские свойства идут отдельным путём.
                if let NameMatch::Property(p) = prop
                    && !p.resolve().valid_for_keyframe()
                    && self.rule.get(cx).is_some_and(|r| crate::cssom_sheets::is_keyframe(r))
                {
                    return Ok(());
                }
                self.inline_set(cx, prop, name, value, important);
                Ok(())
            }
            Kind::Computed(_) => Err(read_only(match prop {
                NameMatch::Property(p) => p.name(),
                NameMatch::Variable => name,
            })),
        }
    }
}

/// Blink `Element::InActiveDocument`: документ элемента — текущий документ окна.
pub(crate) fn active_document<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    crate::shadow::including_root(cx, el).is_document()
        && node::doc_of(cx, el).is_some_and(|d| node::window_of(cx, d).is_some())
}

impl CSSStyleDeclarationMethods<Dom> for CssStyleDeclaration {
    fn css_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if let Some(b) = this.font_face(cx) {
            return css::descriptors_text(&this.descriptors(&b));
        }
        match this.kind {
            Kind::Inline | Kind::Rule => this.block(cx).css_text(&this.enabled()),
            Kind::Computed(_) => String::new(),
        }
    }

    fn set_css_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        if this.font_face(cx).is_some() {
            let descs = this.descriptors(&value);
            if let Some(rule) = this.rule.get(cx) {
                crate::cssom_sheets::set_rule_decls(cx, rule, RuleDecls::FontFace(css::descriptors_text(&descs)));
            }
            return Ok(());
        }
        match this.kind {
            Kind::Inline | Kind::Rule => {
                // Кадр `@keyframes` — режим `kKeyframe` (без `!important` и свойств вне кадра).
                let keyframe = this.rule.get(cx).is_some_and(|r| crate::cssom_sheets::is_keyframe(r));
                this.mutate(cx, true, |b, ctx| {
                    *b = if keyframe { css::parse_keyframe_declaration_list(&value, ctx) } else { css::parse_declaration_list(&value, ctx) }
                });
                Ok(())
            }
            Kind::Computed(_) => {
                Err(dom_err("NoModificationAllowedError", "These styles are computed, and therefore read-only."))
            }
        }
    }

    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if let Kind::Computed(p) = this.kind
            && this.font_face(cx).is_none()
        {
            return u32::try_from(this.computed_count(cx, p)).unwrap_or(u32::MAX);
        }
        u32::try_from(this.names(cx).len()).unwrap_or(u32::MAX)
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> String {
        if let Kind::Computed(p) = this.kind
            && this.font_face(cx).is_none()
        {
            return this.computed_name_at(cx, p, index as usize).unwrap_or_default();
        }
        this.names(cx).into_iter().nth(index as usize).unwrap_or_default()
    }

    fn get_property_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> String {
        this.value(cx, &property)
    }

    fn get_property_priority<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> String {
        if matches!(this.kind, Kind::Computed(_)) || this.font_face(cx).is_some() {
            return String::new();
        }
        let important = match this.parse_name(&property) {
            Some(NameMatch::Variable) => this.block(cx).custom_important(&property),
            Some(NameMatch::Property(p)) => this.block(cx).important(p),
            None => false,
        };
        if important { "important".into() } else { String::new() }
    }

    fn set_property<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        property: String,
        value: String,
        priority: String,
    ) -> Fallible<()> {
        if let Kind::Computed(_) = this.kind {
            return Err(read_only(&property));
        }
        if let Some(b) = this.font_face(cx) {
            if priority.is_empty() {
                this.font_face_set(cx, &b, &property, Some(&value));
            }
            return Ok(());
        }
        let Some(prop) = this.parse_name(&property) else {
            return Ok(());
        };
        let important = priority.eq_ignore_ascii_case("important");
        if !important && !priority.is_empty() {
            return Ok(());
        }
        this.set(cx, prop, &property, &value, important)
    }

    fn remove_property<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> Fallible<String> {
        if let Kind::Computed(_) = this.kind {
            return Err(read_only(&property));
        }
        if let Some(b) = this.font_face(cx) {
            let old = this.value(cx, &property);
            this.font_face_set(cx, &b, &property, None);
            return Ok(old);
        }
        let Some(prop) = this.parse_name(&property) else {
            return Ok(String::new());
        };
        // Blink `MutableCSSPropertyValueSet::RemoveProperty`: у shorthand возвращается пустая
        // строка, у longhand и `--*` — прежнее значение.
        let old = match prop {
            NameMatch::Property(p) if p.resolve().is_shorthand() => String::new(),
            _ => this.inline_value(cx, &property),
        };
        this.mutate(cx, false, |b, _| match prop {
            NameMatch::Variable => b.remove_custom(&property),
            NameMatch::Property(p) => b.remove(p),
        });
        Ok(old)
    }

    fn parent_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::cssom_sheets::CssRule>> {
        this.rule.get(cx)
    }

    fn css_float<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.value(cx, "float")
    }

    fn set_css_float<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        this.set(cx, NameMatch::Property(PropertyId::Float), "float", &value, false)
    }

    fn supported_names<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<String> {
        names_of(this.platform).1.to_vec()
    }

    /// Blink `NamedPropertyQuery`: имя проверяется разбором, а не перечнем — `margin-top` и
    /// `WebkitTransform` есть, хотя не перечисляются; `epub*` перечисляются, но не разбираются.
    fn has_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &str) -> bool {
        this.named_property(cx, name).is_some()
    }

    /// Blink `AnonymousNamedGetter`: JS-имя или имя через дефис видимого свойства.
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        let css_name = this.named_property(cx, &name)?;
        Some(this.value(cx, &css_name))
    }

    /// Blink `AnonymousNamedSetter`: имя не свойство — не перехвачено (обычное свойство
    /// объекта); значение — `[LegacyNullToEmptyString] DOMString`, преобразуется только после
    /// проверки имени. Ошибки преобразования и записи (`NoModificationAllowedError` вычисленного
    /// стиля) — исключение без префикса, как у Blink (свой `ExceptionState` без контекста).
    fn named_set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: JsValue<'s>) -> Fallible<Intercept> {
        let Some(css_name) = css_name_of_js(&name) else {
            return Ok(Intercept::DidNotIntercept);
        };
        let Some(prop @ NameMatch::Property(_)) = this.parse_name(&css_name) else {
            return Ok(Intercept::DidNotIntercept);
        };
        let text = if value.is_null() {
            String::new()
        } else {
            match value.to_string(cx) {
                Ok(t) => t,
                Err(e) => return Err(Error::value(cx, e)),
            }
        };
        this.set(cx, prop, &css_name, &text, false)?;
        Ok(Intercept::Intercepted)
    }

    /// Blink `AnonymousNamedDeleter`: «удалено» без изменений (автор может завести своё
    /// свойство с тем же именем).
    fn named_delete<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _name: String) {}
}

/// Писать ли атрибут `style` после изменения блока. `before` — сериализация блока прежнего
/// атрибута (`None` — атрибута нет), `after` — новая. `setProperty`/`removeProperty`: только
/// при изменённой сериализации, пустой блок без атрибута атрибут не создаёт (Blink
/// `SetResult::kUnchanged` → `DidMutate(kNoChanges)`). `cssText =` (`always`): всегда — Blink
/// `SetCSSText` даёт `DidMutate(kPropertyChanged)`, и `SynchronizeStyleAttributeInternal`
/// записывает нормализованную сериализацию, пустую тоже.
fn writes_attribute(before: Option<&str>, after: &str, always: bool) -> bool {
    always || (before != Some(after) && !(before.is_none() && after.is_empty()))
}

/// Итог раскладки для чтения свойства, зависящего от неё.
enum Used {
    /// Бокса нет (`display: none`/`contents`, в цепочке без бокса, вне документа): `transform` —
    /// `none` (`ResolvedTransform` без `LayoutObject`, computed_style_utils.cc:3417), прочие —
    /// вычисленные.
    NoBox,
    Box(Box<UsedBox>),
}

impl Used {
    fn value(&self, style: &ComputedStyle, prop: PropertyId) -> Option<css::Value> {
        match self {
            Used::NoBox => (prop == PropertyId::Transform).then_some(css::Value::Ident(css::ValueId::None)),
            Used::Box(b) => b.value(style, prop),
        }
    }
}

/// Используемые значения раскладки элемента для `getComputedStyle` (Blink
/// `CSSValueFromComputedStyleInternal` с `LayoutObject` элемента в фазе разрешённого значения).
struct UsedBox {
    /// Строчный неатомарный бокс (Blink `LayoutInline`: не `LayoutBox`).
    inline: bool,
    /// Рамка бокса (`PhysicalBorderBoxRect`), без преобразований.
    border_box: (f64, f64),
    /// Поле отступа без рамок и полос прокрутки (`PhysicalPaddingBoxRect`).
    padding_box: (f64, f64),
    /// Поля и внешние отступы: сверху, справа, снизу, слева.
    padding: [f64; 4],
    margin: [f64; 4],
    /// Дорожки grid-контейнера (только для чтения `grid-template-columns`/`-rows`).
    grid: Option<untra_layout::GridTracks>,
    /// Вставки позиционированного бокса (`Layout::used_insets`); `None` — `static`.
    insets: Option<untra_layout::UsedInsets>,
    /// Разрешённый `transform` (`Layout::used_transform`); `None` — `none`.
    transform: Option<untra_layout::UsedTransform>,
}

/// Физические стороны вставок.
const INSETS: [PropertyId; 4] = [PropertyId::Top, PropertyId::Right, PropertyId::Bottom, PropertyId::Left];

/// Нужна ли раскладка для `prop` (Blink `CSSProperty::IsLayoutDependent` по стилю; бокс
/// проверяется раскладкой): shorthand — если нужна хоть одному longhand-у. Только свойства, для
/// которых `Used::value` что-то даёт, и только когда итог от раскладки зависит.
fn wants_layout(style: &ComputedStyle, prop: PropertyId) -> bool {
    use PropertyId as P;
    // `Margin::IsLayoutDependent` (shorthands_custom.cc:4311): хоть одна сторона не фиксированная.
    if prop == P::Margin {
        return [P::MarginTop, P::MarginRight, P::MarginBottom, P::MarginLeft].iter().any(|&l| !is_fixed(style.get(l)));
    }
    if prop.is_shorthand() {
        // `grid`/`grid-template` отдают вычисленные дорожки (`force_computed_value`).
        return prop.longhands().iter().any(|&l| !matches!(l, P::GridTemplateColumns | P::GridTemplateRows) && wants_layout(style, l));
    }
    match prop {
        // `MarginBottom::IsLayoutDependent` — без проверки `IsFixed` (longhands_custom.cc:6885).
        P::MarginTop | P::MarginRight | P::MarginLeft | P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft => {
            !is_fixed(style.get(prop))
        }
        P::MarginBottom
        | P::MarginBlockStart
        | P::MarginBlockEnd
        | P::MarginInlineStart
        | P::MarginInlineEnd
        | P::PaddingBlockStart
        | P::PaddingBlockEnd
        | P::PaddingInlineStart
        | P::PaddingInlineEnd
        | P::Width
        | P::Height
        | P::InlineSize
        | P::BlockSize
        | P::TransformOrigin
        | P::PerspectiveOrigin => true,
        // `IsLayoutGridOrGridLanes`.
        P::GridTemplateColumns | P::GridTemplateRows => {
            matches!(computed_text(style, P::Display, None).as_deref(), Some("grid" | "inline-grid"))
        }
        // `Top::IsLayoutDependent` (longhands_custom.cc:10522) — любой бокс, но у не
        // позиционированного и у фиксированной длины `ValueForPositionOffset` отдаёт вычисленное
        // (computed_style_utils.cc:802-810): итог от раскладки не зависит. Логические — по
        // физическим сторонам (режим письма решает `untra-style`).
        P::Top | P::Right | P::Bottom | P::Left => positioned(style) && !is_fixed(style.get(prop)),
        P::InsetBlockStart | P::InsetBlockEnd | P::InsetInlineStart | P::InsetInlineEnd => {
            positioned(style) && INSETS.iter().any(|&s| !is_fixed(style.get(s)))
        }
        // `Transform::IsLayoutDependent` (:10610); при `transform: none` — `none` без раскладки
        // (`ResolvedTransform`, `HasTransformOperations`).
        P::Transform => !matches!(style.get(P::Transform), None | Some(css::Value::Ident(css::ValueId::None))),
        _ => false,
    }
}

/// `position` не `static` (`LayoutObject::IsPositioned` по стилю).
fn positioned(style: &ComputedStyle) -> bool {
    computed_text(style, PropertyId::Position, None).is_some_and(|p| p != "static")
}

/// `Length::IsFixed`: длина в `px` после вычисления.
fn is_fixed(v: Option<&css::Value>) -> bool {
    matches!(v, Some(css::Value::Numeric(_, css::Unit::Length("px"))))
}

/// Внешний `display: inline` с потоковой внутренней раскладкой (`inline`, `inline flow`,
/// `inline list-item`, `ruby`; `convert::outer_display` раскладки — `Outer::Inline`).
fn inline_display(display: &str) -> bool {
    let words: Vec<&str> = display.split_ascii_whitespace().collect();
    !words.is_empty()
        && words.iter().all(|w| matches!(*w, "inline" | "flow" | "list-item" | "ruby"))
        && words.iter().any(|w| matches!(*w, "inline" | "ruby"))
}

/// `checkbox`/`radio` и `progress`/`meter` со строчным `display` и `appearance: none` — у Blink
/// `LayoutInline` (`LayoutObject::CreateObject`: base_checkable_input_type.cc:57-65,
/// `html_progress_element.cc:53`, `html_meter_element.cc:64`), а раскладка делает их атомарными
/// (заявка G; до её исправления признак строчного бокса для них — здесь).
fn inline_control<T: LayoutTree + ?Sized>(tree: &T, i: u32, style: &ComputedStyle) -> bool {
    matches!(tree.control(i), Some(Control::Check | Control::Bar))
        && computed_text(style, PropertyId::Appearance, None).as_deref() == Some("none")
}

/// CDP `CSS.getComputedStyleForNode` (Blink `InspectorCSSAgent::getComputedStyleForNode`): видимые
/// длинные свойства в порядке `CSSPropertyID` со значениями `getPropertyValue` (используемые значения
/// раскладки — как у `getComputedStyle`), затем пользовательские; нет
/// значения — пустая строка. `None` — у элемента нет вычисленного стиля.
pub(crate) fn inspector_computed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Vec<(String, String)>> {
    let view = style::computed_style(cx, el)?;
    let mut out = Vec::new();
    for p in view.inspector_properties() {
        let used = used_box(cx, el, view.style(), p);
        let style = view.style();
        let v = untra_style::computed_text_with(style, p, &|q| used.as_ref().and_then(|u| u.value(style, q)));
        out.push((p.name().to_string(), v.unwrap_or_default()));
    }
    for name in view.style().custom_property_names() {
        out.push((name.to_string(), view.value(name).unwrap_or_default()));
    }
    Some(out)
}

/// Используемые значения раскладки для чтения `prop` у элемента `el` со стилем `style`
/// (Blink `UpdateStyleAndLayoutIfNeeded`, css_computed_style_declaration.cc:308): раскладка — только
/// если `prop` от неё зависит и вычисленный `display` не `none`/`contents`; `None` — вычисленное
/// значение (раскладка не нужна), `Used::NoBox` — элемент вне документа или без бокса.
fn used_box<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    style: &ComputedStyle,
    prop: PropertyId,
) -> Option<Used> {
    if !wants_layout(style, prop) {
        return None;
    }
    let display = computed_text(style, PropertyId::Display, None).unwrap_or_default();
    if display == "none" || display == "contents" {
        return Some(Used::NoBox);
    }
    let inline_display = inline_display(&display);
    let grid = matches!(prop, PropertyId::GridTemplateColumns | PropertyId::GridTemplateRows);
    let used = style::element_layout(cx, el, |l, tree, scroll, i| {
        // Строчный бокс — Blink `LayoutInline` (не `IsBox()`), по раскладке.
        let inline = l.is_inline_box(i) || (inline_display && inline_control(tree, i, style));
        let rect = l.border_box(i)?;
        // У строчного бокса без фрагментов блочной модели нет; его поля и отступы не читаются.
        let b = l.box_model(scroll, i);
        let (bw, bh) = (rect.size.width.to_f64(), rect.size.height.to_f64());
        // Полосы прокрутки элемента прокрутки окна — у окна, не у него.
        let edges = |e: untra_layout::BoxEdges| [e.top.to_f64(), e.right.to_f64(), e.bottom.to_f64(), e.left.to_f64()];
        let [border, padding, margin] = b.map_or([[0.0; 4]; 3], |b| [edges(b.border), edges(b.padding), edges(b.margin)]);
        let padding_box = if l.scrolling_element(tree) == Some(i) {
            (bw - border[1] - border[3], bh - border[0] - border[2])
        } else {
            let c = l.client_size(tree, i);
            (c.width.to_f64(), c.height.to_f64())
        };
        Some(UsedBox {
            inline,
            border_box: (bw, bh),
            padding_box,
            padding,
            margin,
            grid: if grid { l.grid_tracks(i).cloned() } else { None },
            insets: l.used_insets(i),
            transform: l.used_transform(i),
        })
    })
    .flatten();
    Some(used.map_or(Used::NoBox, |b| Used::Box(Box::new(b))))
}

impl UsedBox {
    /// Используемое значение физического longhand-а `prop` (`None` — вычисленное).
    fn value(&self, style: &ComputedStyle, prop: PropertyId) -> Option<css::Value> {
        use PropertyId as P;
        let side = |p: P| match p {
            P::MarginTop | P::PaddingTop => 0,
            P::MarginRight | P::PaddingRight => 1,
            P::MarginBottom | P::PaddingBottom => 2,
            _ => 3,
        };
        match prop {
            // `LayoutBox::MarginOutsets` у не фиксированного отступа.
            P::MarginTop | P::MarginRight | P::MarginBottom | P::MarginLeft if !self.inline && !is_fixed(style.get(prop)) => {
                Some(px(self.margin[side(prop)]))
            }
            // `LayoutBox::ComputedPaddingOutsets` у не фиксированного поля.
            P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft
                if !self.inline && !is_fixed(style.get(prop)) =>
            {
                Some(px(self.padding[side(prop)]))
            }
            // `ComputedStyleUtils::UsedBoxSize`: `border-box` — рамка, `content-box` — поле отступа
            // (без полос прокрутки) минус вычисленные поля, не меньше нуля (`LayoutBox::ContentWidth`,
            // `ClampNegativeToZero`).
            P::Width | P::Height if !self.inline => {
                let border_box = computed_text(style, P::BoxSizing, None).as_deref() == Some("border-box");
                Some(px(match (prop, border_box) {
                    (P::Width, true) => self.border_box.0,
                    (P::Width, false) => (self.padding_box.0 - self.padding[1] - self.padding[3]).max(0.0),
                    (_, true) => self.border_box.1,
                    (_, false) => (self.padding_box.1 - self.padding[0] - self.padding[2]).max(0.0),
                }))
            }
            // `ReferenceBoxForTransform`/`PhysicalBorderBoxRect`: у строчного бокса — пустая рамка.
            P::TransformOrigin | P::PerspectiveOrigin => {
                let size = if self.inline { (0.0, 0.0) } else { self.border_box };
                origin(style.get(prop)?, size)
            }
            P::GridTemplateColumns | P::GridTemplateRows => {
                let g = self.grid.as_ref()?;
                grid_tracks(style.get(prop)?, if prop == P::GridTemplateColumns { &g.columns } else { &g.rows })
            }
            // `ValueForPositionOffset` (computed_style_utils.cc:767): фиксированная длина —
            // вычисленное (:808); иначе сторона раскладки, без неё — вычисленное (`static`,
            // сторона липкого без ограничения, процент у строчного бокса).
            P::Top | P::Right | P::Bottom | P::Left if !is_fixed(style.get(prop)) => {
                let i = self.insets?;
                let side = match prop {
                    P::Top => i.top,
                    P::Right => i.right,
                    P::Bottom => i.bottom,
                    _ => i.left,
                }?;
                Some(px(side.to_f64()))
            }
            // `ResolvedTransform` (:3414) → `ValueForTransform` (:3138): числа —
            // `CSSNumericLiteralValue` (`kNumber`).
            P::Transform => Some(match self.transform {
                None => css::Value::Ident(css::ValueId::None),
                Some(untra_layout::UsedTransform::Matrix(m)) => matrix(css::ValueId::Matrix, &m),
                Some(untra_layout::UsedTransform::Matrix3d(m)) => matrix(css::ValueId::Matrix3d, &m),
            }),
            _ => None,
        }
    }
}

/// `matrix(…)`/`matrix3d(…)` из чисел.
fn matrix(f: css::ValueId, m: &[f64]) -> css::Value {
    css::Value::Function(f, m.iter().map(|&v| css::Value::Numeric(v, css::Unit::Number)).collect())
}

/// Длина в `px` (`ZoomAdjustedPixelValue`; `-0` — `0px`).
fn px(v: f64) -> css::Value {
    css::Value::Numeric(v + 0.0, css::Unit::Length("px"))
}

/// Точка `transform-origin`/`perspective-origin` от рамки `size` (`FloatValueForLength`,
/// `MinimumValueForLength` — в `float`); `z` — как есть.
fn origin(v: &css::Value, size: (f64, f64)) -> Option<css::Value> {
    let css::Value::List(sep, items) = v else { return None };
    let at = |v: &css::Value, basis: f64| -> Option<f64> {
        let basis = basis as f32;
        Some(match v {
            css::Value::Numeric(n, css::Unit::Length("px")) => *n,
            css::Value::Numeric(n, css::Unit::Percent) => f64::from(basis * *n as f32 / 100.0),
            css::Value::Math(m) => {
                let pp = m.to_pixels_and_percent(&|_, _| None, 1.0)?;
                f64::from(pp.pixels + basis * pp.percent / 100.0)
            }
            _ => return None,
        })
    };
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        out.push(match i {
            0 => px(at(item, size.0)?),
            1 => px(at(item, size.1)?),
            _ => item.clone(),
        });
    }
    Some(css::Value::List(*sep, out))
}

/// Используемые дорожки (`ValueForGridTrackList` у grid-контейнера, computed_style_utils.cc:2138):
/// размеры всех дорожек (неявных и явных) в `px`. Перенесено без имён линий: вычисленный список
/// с именами (`[a]`), `subgrid` или `repeat(auto-fill | auto-fit, …)` — `None` (вычисленное; долг SPEC).
fn grid_tracks(computed: &css::Value, axis: &untra_layout::GridAxis) -> Option<css::Value> {
    fn plain(v: &css::Value) -> bool {
        match v {
            css::Value::Bracketed(_) => false,
            css::Value::Ident(k) => !matches!(k, css::ValueId::Subgrid | css::ValueId::AutoFill | css::ValueId::AutoFit),
            css::Value::List(_, l) | css::Value::Function(_, l) => l.iter().all(plain),
            _ => true,
        }
    }
    if !plain(computed) || axis.sizes.is_empty() {
        return None;
    }
    Some(css::Value::List(css::Sep::Space, axis.sizes.iter().map(|s| px(s.to_f64())).collect()))
}

#[cfg(test)]
mod tests {
    use super::{Pseudo, css_name_of_js, parse_pseudo, writes_attribute};

    /// Когда изменение встроенного стиля пишет атрибут `style`.
    #[test]
    fn style_attribute_writes() {
        // `cssText = ""` без атрибута создаёт `style=""`.
        assert!(writes_attribute(None, "", true));
        // `cssText` с той же сериализацией всё равно переписывает атрибут.
        assert!(writes_attribute(Some("color: red;"), "color: red;", true));
        // `setProperty`/`removeProperty` без изменений атрибут не трогают.
        assert!(!writes_attribute(None, "", false));
        assert!(!writes_attribute(Some("color: red;"), "color: red;", false));
        assert!(writes_attribute(Some("color: red;"), "", false));
        assert!(writes_attribute(None, "color: red;", false));
    }

    /// Blink `ParseCSSPropertyID`: JS-имена и имена через дефис.
    #[test]
    fn js_names() {
        assert_eq!(css_name_of_js("backgroundColor").as_deref(), Some("background-color"));
        assert_eq!(css_name_of_js("background-color").as_deref(), Some("background-color"));
        assert_eq!(css_name_of_js("webkitTransform").as_deref(), Some("-webkit-transform"));
        assert_eq!(css_name_of_js("WebkitTransform").as_deref(), Some("-webkit-transform"));
        assert_eq!(css_name_of_js("float").as_deref(), Some("float"));
        assert_eq!(css_name_of_js("Color"), None);
        assert_eq!(css_name_of_js("border-rightColor"), None);
        assert_eq!(css_name_of_js(""), None);
    }

    /// Blink `ParsePseudoElement`: двоеточия, старые псевдоэлементы, `-webkit-*`, пробелы и
    /// комментарии. Ожидания — Chrome 157 (`getComputedStyle(body, arg).length` и значения).
    #[test]
    fn pseudo_argument() {
        use super::StylePseudo::{After, Backdrop, Before, FirstLetter, FirstLine, Marker, Placeholder, Selection};
        let off = |_: &str| false;
        let on = |n: &str| n == "CSSOMGetComputedStylePseudoElementRequiresColon";
        let el = |k| Pseudo::Element(Some(k));
        let other = Pseudo::Element(None);
        let cases = [
            ("", Pseudo::None),
            (" ", Pseudo::None),
            ("foo", Pseudo::None),
            ("before", el(Before)),
            ("AFTER", el(After)),
            (":before", el(Before)),
            (":after", el(After)),
            ("::AFTER", el(After)),
            ("::bef\\oRE", el(Before)),
            ("::after/**/", el(After)),
            (":/**/:after", el(After)),
            ("::after ", Pseudo::Invalid),
            (" ::after", Pseudo::None),
            ("::first-line", el(FirstLine)),
            ("::first-letter", el(FirstLetter)),
            ("::marker", el(Marker)),
            (":marker", Pseudo::Invalid),
            ("::selection", el(Selection)),
            ("::placeholder", el(Placeholder)),
            ("::backdrop", el(Backdrop)),
            ("::highlight(X)", el(super::StylePseudo::highlight("X"))),
            ("::highlight(*)", Pseudo::Invalid),
            ("::search-text", other),
            ("::view-transition-group(a)", other),
            ("::view-transition-group(*)", Pseudo::Invalid),
            ("::foo", Pseudo::Invalid),
            (":foo", Pseudo::Invalid),
            ("::before x", Pseudo::Invalid),
            ("::after::marker", Pseudo::Invalid),
            ("::before,::after", Pseudo::Invalid),
            (":hover", Pseudo::Invalid),
            ("::-webkit-unknown", Pseudo::None),
            ("::-internal-foo", Pseudo::None),
            ("::-webkit-file-upload-button", Pseudo::None),
            ("::cue", Pseudo::None),
            ("::cue(b)", Pseudo::Invalid),
            ("::-webkit-scrollbar", other),
            ("::-webkit-any-link", Pseudo::Invalid),
            ("::highlight(x)", el(super::StylePseudo::highlight("x"))),
            ("::highlight(x) ", Pseudo::Invalid),
            ("::slotted(div)", Pseudo::Invalid),
            ("::part(x)", Pseudo::Invalid),
            ("\\3a\\3a after", Pseudo::None),
            // WPT css/cssom/getComputedStyle-pseudo.html: замыкающий токен.
            (":before ", Pseudo::Invalid),
            ("::before\t", Pseudo::Invalid),
            ("::before\u{c}", Pseudo::Invalid),
            ("::before\n", Pseudo::Invalid),
            ("::before,", Pseudo::Invalid),
            ("::before@after", Pseudo::Invalid),
            ("::before#after", Pseudo::Invalid),
            ("::\"before\"", Pseudo::Invalid),
            ("::before\u{0}", Pseudo::Invalid),
            ("::before-->", Pseudo::Invalid),
            ("::before0", Pseudo::Invalid),
            (":bef\\oRE", el(Before)),
            ("::\\000041fter", el(After)),
        ];
        for (arg, want) in cases {
            assert_eq!(parse_pseudo(arg, &off), want, "{arg:?}");
        }
        assert_eq!(parse_pseudo("before", &on), Pseudo::None);
        assert_eq!(parse_pseudo(":before", &on), el(Before));
    }
}
