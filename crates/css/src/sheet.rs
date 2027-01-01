// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/parser/css_parser_impl.cc (ParseStyleSheet, ConsumeRuleList,
//     ComputeNewAllowedRules, ConsumeAtRuleContents, ConsumeErroneousAtRule,
//     ConsumeEndOfPreludeForAtRuleWith[out]Block, ConsumeStringOrURI, ConsumeCascadeLayerName,
//     ConsumeImportRule, ConsumeNamespaceRule, ConsumeMediaRule, ConsumeSupportsRule,
//     ConsumeLayerRule, ConsumeRuleListOrNestedDeclarationList, AllowedNestedRules,
//     ConsumeStyleRule, ConsumeBlockContents, EmitDeclarationsRuleIfNeeded, ConsumeDeclaration,
//     FilterProperties)
//   core/css/parser/css_parser_impl.h (kRegularRules, kTopLevelRules, kNestedGroupRules)
//   core/css/parser/css_at_rule_id.cc (CssAtRuleID)
//   core/css/properties/css_parsing_utils.cc (ConsumeUrlRequestModifiers)

//! Разбор таблицы стилей по CSS Syntax 3 в дерево правил без DOM.

use cssparser::{Delimiter, ParseError, Parser, Token};
use selectors::SelectorList;
use selectors::parser::ParseRelative;

use crate::decl::{CustomDeclaration, Declaration, DeclarationBlock, Item};
use crate::keywords::ValueId;
use crate::container::{ContainerQuerySet, ContainerRule};
use crate::media::MediaList;
use crate::keyframes::{KeyframeRule, KeyframesRule};
use crate::scope::ScopeRule;
use crate::parse::{Context, PropertyRule, custom_property_value, parse_value};
use crate::variable::starts_custom_property_declaration;
use crate::selector::{SelectorImpl, parse_selectors_mode};
use crate::supports::consume_condition;
use crate::{NameMatch, PropertyId};

#[path = "font_rules.rs"]
mod font_rules;
use font_rules::FontRule;
pub use font_rules::{FontFeatureValuesRule, FontPaletteValuesRule};

type Pe = ParseError<()>;

/// Имя каскадного слоя (`a.b` → `["a", "b"]`); пустое — анонимный слой.
pub type LayerName = Vec<String>;

/// Таблица стилей: правила верхнего уровня в порядке исходника.
#[derive(Clone, Debug, Default)]
pub struct StyleSheet {
    pub rules: Vec<Rule>,
}

impl StyleSheet {
    /// Карта `@namespace` листа (`StyleSheetContents::namespaces_`) по правилам верхнего уровня.
    pub fn namespaces(&self) -> crate::selector::Namespaces {
        let mut ns = crate::selector::Namespaces::default();
        for r in &self.rules {
            if let Rule::Namespace(n) = r {
                ns.add(n.prefix.as_deref(), &n.uri);
            }
        }
        ns
    }
}

#[derive(Clone, Debug)]
pub enum Rule {
    Style(StyleRule),
    /// `CSSNestedDeclarations`: объявления после вложенного правила (или внутри вложенного
    /// условного правила).
    NestedDeclarations(DeclarationBlock),
    Media(MediaRule),
    Supports(SupportsRule),
    Import(ImportRule),
    Namespace(NamespaceRule),
    /// `@layer a;`, `@layer a, b.c;`.
    LayerStatement(Vec<LayerName>),
    /// `@layer a { … }`, `@layer { … }`.
    LayerBlock(LayerBlockRule),
    /// Известное Blink at-правило без своего варианта: имя, prelude и тело как текст. Разобранный
    /// вид есть у `@container`, `@scope`, `@keyframes`, `@property` и `@font-face` (одноимённые
    /// методы `UnparsedRule`).
    Unparsed(UnparsedRule),
}

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub selectors: SelectorList<SelectorImpl>,
    pub declarations: DeclarationBlock,
    /// Вложенные правила (`&`), включая `NestedDeclarations`.
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct MediaRule {
    pub media: MediaList,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct SupportsRule {
    /// `CSSSupportsRule.conditionText`: prelude со сжатыми пробелами.
    pub condition: String,
    pub supported: bool,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct LayerBlockRule {
    pub name: LayerName,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct ImportRule {
    pub href: String,
    /// `layer` — анонимный слой (пустое имя), `layer(a.b)` — именованный.
    pub layer: Option<LayerName>,
    /// Текст внутри `supports(…)`.
    pub supports: Option<String>,
    /// Условие `supports()` выполнено (без `supports()` — истина).
    pub supported: bool,
    pub media: MediaList,
    pub modifiers: UrlModifiers,
}

/// `CSSUrlRequestModifiers`: `cross-origin()`, `integrity()`, `referrer-policy()` в `url()`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UrlModifiers {
    pub cross_origin: Option<ValueId>,
    pub integrity: Option<String>,
    pub referrer_policy: Option<ValueId>,
}

impl UrlModifiers {
    /// `CSSUrlRequestModifiers::AppendCssText`.
    pub fn append_css_text(&self, out: &mut String) {
        if let Some(c) = self.cross_origin {
            out.push_str(" cross-origin(");
            out.push_str(c.name());
            out.push(')');
        }
        if let Some(i) = &self.integrity {
            out.push_str(" integrity(");
            crate::value::serialize_string(i, out);
            out.push(')');
        }
        if let Some(r) = self.referrer_policy {
            out.push_str(" referrer-policy(");
            out.push_str(r.name());
            out.push(')');
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NamespaceRule {
    pub prefix: Option<String>,
    pub uri: String,
}

#[derive(Clone, Debug)]
pub struct UnparsedRule {
    /// Имя строчными, без `@`.
    pub name: String,
    pub prelude: String,
    /// Содержимое `{…}`; `None` — правило-инструкция.
    pub block: Option<String>,
    /// `@container`: разобранные запросы и правила блока.
    container: Option<Box<ContainerRule>>,
    /// `@scope`: границы и правила блока.
    scope: Option<Box<ScopeRule>>,
    /// `@keyframes`, `@-webkit-keyframes`: имя и кадры.
    keyframes: Option<Box<KeyframesRule>>,
    /// `@property`: имя и дескрипторы.
    property: Option<Box<PropertyRule>>,
    /// `@font-feature-values`, `@font-palette-values`.
    font: Option<FontRule>,
}

/// Доступ на запись к `KeyframesRule` внутри `UnparsedRule` (`Deref`/`DerefMut`).
pub struct KeyframesMut<'a>(&'a mut UnparsedRule);

impl std::ops::Deref for KeyframesMut<'_> {
    type Target = KeyframesRule;
    fn deref(&self) -> &KeyframesRule {
        self.0.keyframes.as_deref().expect("keyframes")
    }
}

impl std::ops::DerefMut for KeyframesMut<'_> {
    fn deref_mut(&mut self) -> &mut KeyframesRule {
        self.0.keyframes.as_deref_mut().expect("keyframes")
    }
}

impl Drop for KeyframesMut<'_> {
    fn drop(&mut self) {
        let Some(k) = self.0.keyframes.as_deref() else { return };
        let mut name = String::new();
        crate::value::serialize_identifier(k.name(), &mut name);
        let all = |_: &str| true;
        let body: Vec<String> = k.keyframes().iter().map(|f| f.css_text(&all)).collect();
        self.0.prelude = name;
        self.0.block = Some(body.join(" "));
    }
}

impl UnparsedRule {
    /// `CSSKeyframesRule` для `@keyframes` и `@-webkit-keyframes` (правило с недопустимым
    /// именем отброшено при разборе).
    pub fn keyframes(&self) -> Option<&KeyframesRule> {
        self.keyframes.as_deref()
    }

    /// Изменяемый `CSSKeyframesRule`. Ограничитель при отпускании пересобирает `prelude` и
    /// `block` из кадров, так что `name`/`block` правила остаются согласованными с правкой.
    pub fn keyframes_mut(&mut self) -> Option<KeyframesMut<'_>> {
        if self.keyframes.is_some() {
            Some(KeyframesMut(self))
        } else {
            None
        }
    }

    /// `CSSContainerRule` для `@container` (prelude у таких правил всегда допустим).
    pub fn container(&self) -> Option<&ContainerRule> {
        self.container.as_deref()
    }

    /// `CSSPropertyRule` для `@property` (неверное правило отброшено при разборе).
    pub fn property(&self) -> Option<&PropertyRule> {
        self.property.as_deref()
    }

    /// `CSSScopeRule` для `@scope` (prelude у таких правил всегда допустим).
    pub fn scope(&self) -> Option<&ScopeRule> {
        self.scope.as_deref()
    }

    /// `CSSFontFeatureValuesRule` для `@font-feature-values`.
    pub fn font_feature_values(&self) -> Option<&FontFeatureValuesRule> {
        match &self.font {
            Some(FontRule::Features(r)) => Some(r),
            _ => None,
        }
    }

    /// Правка `CSSFontFeatureValuesRule` из CSSOM; `prelude` и `block` пересобираются. `None` —
    /// другое правило.
    pub fn edit_font_feature_values<T>(&mut self, f: impl FnOnce(&mut FontFeatureValuesRule) -> T) -> Option<T> {
        let Some(FontRule::Features(r)) = &mut self.font else { return None };
        let out = f(r);
        self.prelude = r.font_family();
        self.block = Some(r.body_text());
        Some(out)
    }

    /// `CSSFontPaletteValuesRule` для `@font-palette-values`.
    pub fn font_palette_values(&self) -> Option<&FontPaletteValuesRule> {
        match &self.font {
            Some(FontRule::Palette(r)) => Some(r),
            _ => None,
        }
    }

    /// Грань `@font-face` (`FontFace::Create` для правила); `None` для других правил и для
    /// правила без верных `font-family` и `src`.
    pub fn font_face(&self, ctx: &Context) -> Option<crate::font_face::FontFaceRule> {
        if self.name != "font-face" {
            return None;
        }
        crate::font_face::FontFaceRule::parse(self.block.as_deref()?, ctx)
    }
}

/// `CSSParserImpl::ParseStyleSheet`.
pub fn parse_stylesheet(text: &str, ctx: &Context) -> StyleSheet {
    parse_stylesheet_in(text, ctx, &crate::selector::Namespaces::default())
}

/// [`parse_stylesheet`] с начальной картой `@namespace` — разбор правила для уже существующего
/// листа (`insertRule`: `CSSParserImpl::ParseRule` получает его `StyleSheetContents`).
pub fn parse_stylesheet_in(text: &str, ctx: &Context, ns: &crate::selector::Namespaces) -> StyleSheet {
    let mut p = Parser::new(text);
    let mut rules = Vec::new();
    // Карта `@namespace` собирается по ходу разбора (`ParserAddNamespace`).
    crate::selector::with_namespaces(ns, || {
        rule_list(&mut p, ctx, Level::Top, true, &mut rules);
    });
    StyleSheet { rules }
}

// --- Допустимые правила (`AllowedRules`) ---

#[derive(Clone, Copy, PartialEq)]
enum Level {
    /// `kTopLevelRules`: состояние `@import`/`@namespace` по `ComputeNewAllowedRules`.
    Top,
    /// `kRegularRules`: тело условного правила вне правила стиля.
    Regular,
    /// `AllowedNestedRules(kStyle)`: `kNestedGroupRules | @private`.
    Nested,
}

#[derive(Clone, Copy)]
struct Allowed {
    level: Level,
    import: bool,
    namespace: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum At {
    Media,
    Supports,
    Layer,
    Import,
    Namespace,
    Charset,
    /// Неразбираемое правило: имя, нужен ли блок, допустимо ли во вложенном контексте и вне
    /// него.
    Opaque(&'static str, bool, bool, bool),
    Invalid,
}

/// `CssAtRuleID` (только имена, допустимые в контекстах, которые здесь разбираются).
fn at_rule_id(name: &str, ctx: &Context) -> At {
    const OPAQUE: &[(&str, Option<&str>, bool, bool, bool)] = &[
        // (имя, признак, блок, во вложенном, в обычном)
        ("-webkit-keyframes", None, true, false, true),
        ("container", None, true, true, true),
        ("counter-style", None, true, false, true),
        ("font-face", None, true, false, true),
        ("font-feature-values", None, true, false, true),
        ("font-palette-values", None, true, false, true),
        ("keyframes", None, true, false, true),
        ("page", None, true, false, true),
        ("position-try", None, true, false, true),
        ("property", None, true, false, true),
        ("scope", None, true, true, true),
        ("starting-style", None, true, true, true),
        ("view-transition", None, true, true, true),
        ("apply", Some("CSSMixins"), false, true, false),
        ("custom-media", Some("CSSCustomMedia"), false, false, true),
        ("function", Some("CSSFunctions"), true, false, true),
        ("location", Some("RouteMatching"), true, false, true),
        ("mixin", Some("CSSMixins"), true, false, true),
        ("navigation", Some("RouteMatching"), true, true, true),
        ("private", Some("CSSPrivate"), true, true, false),
    ];
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "media" => return At::Media,
        "supports" => return At::Supports,
        "layer" => return At::Layer,
        "import" => return At::Import,
        "namespace" => return At::Namespace,
        "charset" => return At::Charset,
        _ => {}
    }
    for &(n, flag, block, nested, regular) in OPAQUE {
        if n == lower && flag.is_none_or(|f| (ctx.enabled)(f)) {
            return At::Opaque(n, block, nested, regular);
        }
    }
    At::Invalid
}

impl Allowed {
    fn has(&self, id: At) -> bool {
        match id {
            At::Media | At::Supports | At::Layer => true,
            At::Import => self.level == Level::Top && self.import,
            At::Namespace => self.level == Level::Top && self.namespace,
            At::Charset => self.level == Level::Top,
            At::Opaque(_, _, nested, regular) => {
                if self.level == Level::Nested {
                    nested
                } else {
                    regular
                }
            }
            At::Invalid => false,
        }
    }
}

// --- Список правил (`ConsumeRuleList`) ---

fn rule_list(p: &mut Parser, ctx: &Context, level: Level, cdo_cdc: bool, out: &mut Vec<Rule>) {
    let mut allowed = Allowed {
        level,
        import: true,
        namespace: true,
    };
    let mut seen_import_or_namespace = false;
    loop {
        let state = p.state();
        let rule = match p.next_including_whitespace() {
            Err(_) => break,
            Ok(Token::WhiteSpace(_)) => continue,
            Ok(Token::CDO | Token::CDC) if cdo_cdc => continue,
            Ok(Token::AtKeyword(name)) => {
                let name = name.to_string();
                p.skip_whitespace();
                at_rule(p, ctx, &name, allowed, false)
            }
            Ok(_) => {
                p.reset(&state);
                style_rule(p, ctx, false, &mut false)
            }
        };
        if let Some(rule) = rule {
            // `ComputeNewAllowedRules`.
            match &rule {
                Rule::LayerStatement(_) if !seen_import_or_namespace => {}
                Rule::Import(_) => seen_import_or_namespace = true,
                Rule::Namespace(_) => {
                    seen_import_or_namespace = true;
                    allowed.import = false;
                }
                _ => {
                    allowed.import = false;
                    allowed.namespace = false;
                }
            }
            out.push(rule);
        }
    }
}

/// `ConsumeRuleListOrNestedDeclarationList`: тело условного правила.
fn group_body(p: &mut Parser, ctx: &Context, nesting: bool) -> Vec<Rule> {
    let mut rules = Vec::new();
    if nesting {
        block_contents(p, ctx, Some(0), &mut Vec::new(), &mut rules);
    } else {
        rule_list(p, ctx, Level::Regular, false, &mut rules);
    }
    rules
}

// --- Вспомогательное для потока ---

/// Вид следующего токена (с пробелами).
#[derive(Clone, Copy, PartialEq)]
enum Peek {
    Eof,
    Brace,
    Semicolon,
    Ident,
    Other,
}

/// Следующий токен (с пробелами) без продвижения.
fn peek(p: &mut Parser) -> Peek {
    let s = p.state();
    let t = match p.next_including_whitespace() {
        Err(_) => Peek::Eof,
        Ok(Token::CurlyBracketBlock) => Peek::Brace,
        Ok(Token::Semicolon) => Peek::Semicolon,
        Ok(Token::Ident(_)) => Peek::Ident,
        Ok(_) => Peek::Other,
    };
    p.reset(&s);
    t
}

/// `SkipUntilPeekedTypeIs<kLeftBraceToken, kSemicolonToken>` (`semicolon` — со `;`).
fn skip_until(p: &mut Parser, brace: bool, semicolon: bool) {
    loop {
        let s = p.state();
        match p.next_including_whitespace() {
            Err(_) => return,
            Ok(Token::CurlyBracketBlock) if brace => {}
            Ok(Token::Semicolon) if semicolon => {}
            // Блок дочитывается сразу, иначе следующее сохранённое состояние окажется внутри него.
            Ok(
                Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock,
            ) => {
                let _ = p.parse_nested_block(|p| {
                    while p.next_including_whitespace_and_comments().is_ok() {}
                    Ok::<(), Pe>(())
                });
                continue;
            }
            Ok(_) => continue,
        }
        p.reset(&s);
        return;
    }
}

/// Текст до `{` или `;` верхнего уровня; поток — перед ними.
fn prelude_text(p: &mut Parser) -> String {
    let start = p.position();
    skip_until(p, true, true);
    p.slice_from(start).to_string()
}

/// Блок `{…}` целиком: поток стоит перед ним.
fn block<T>(p: &mut Parser, f: impl FnOnce(&mut Parser) -> T) -> Option<T> {
    match p.next() {
        Ok(Token::CurlyBracketBlock) => {}
        _ => return None,
    }
    let _guard = crate::nest::enter()?;
    p.parse_nested_block(|p| {
        let r = f(p);
        while p.next_including_whitespace_and_comments().is_ok() {}
        Ok::<T, Pe>(r)
    })
    .ok()
}

fn block_text(p: &mut Parser) -> Option<String> {
    block(p, |p| {
        let start = p.position();
        while p.next_including_whitespace_and_comments().is_ok() {}
        p.slice_from(start).to_string()
    })
}

/// `ConsumeErroneousAtRule`.
fn erroneous(p: &mut Parser) {
    skip_until(p, true, true);
    let _ = p.next();
}

/// `ConsumeEndOfPreludeForAtRuleWithoutBlock`.
fn end_without_block(p: &mut Parser) -> bool {
    p.skip_whitespace();
    match peek(p) {
        Peek::Eof => true,
        Peek::Semicolon => {
            let _ = p.next();
            true
        }
        _ => {
            erroneous(p);
            false
        }
    }
}

/// `ConsumeEndOfPreludeForAtRuleWithBlock`.
fn end_with_block(p: &mut Parser) -> bool {
    p.skip_whitespace();
    match peek(p) {
        Peek::Eof => false,
        Peek::Brace => true,
        _ => {
            erroneous(p);
            false
        }
    }
}

// --- At-правила (`ConsumeAtRuleContents`) ---

fn at_rule(p: &mut Parser, ctx: &Context, name: &str, allowed: Allowed, nesting: bool) -> Option<Rule> {
    let id = at_rule_id(name, ctx);
    if !allowed.has(id) {
        erroneous(p);
        return None;
    }
    match id {
        At::Media => media_rule(p, ctx, nesting),
        At::Supports => supports_rule(p, ctx, nesting),
        At::Layer => layer_rule(p, ctx, nesting),
        At::Import => import_rule(p, ctx),
        At::Namespace => namespace_rule(p, ctx),
        // `ConsumeCharsetRule`: проверка `!stream.AtEnd()` при строке в prelude всегда
        // истинна, поэтому правило всегда ошибочно.
        At::Charset | At::Invalid => {
            erroneous(p);
            None
        }
        At::Opaque("container", ..) => container_rule(p, ctx, nesting),
        At::Opaque("scope", ..) => scope_rule(p, ctx),
        At::Opaque(name @ ("keyframes" | "-webkit-keyframes"), ..) => keyframes_rule(p, ctx, name),
        At::Opaque("property", ..) => property_rule(p, ctx),
        At::Opaque("font-feature-values", ..) => font_rules::feature_values_rule(p, ctx),
        At::Opaque("font-palette-values", ..) => font_rules::palette_values_rule(p, ctx),
        At::Opaque(name, needs_block, ..) => {
            let prelude = prelude_text(p).trim_end().to_string();
            if needs_block {
                if !end_with_block(p) {
                    return None;
                }
                let body = block_text(p)?;
                Some(Rule::Unparsed(UnparsedRule {
                    name: name.to_string(),
                    prelude,
                    block: Some(body),
                    container: None,
                    scope: None,
                    keyframes: None,
                    property: None,
                    font: None,
                }))
            } else if end_without_block(p) {
                Some(Rule::Unparsed(UnparsedRule {
                    name: name.to_string(),
                    prelude,
                    block: None,
                    container: None,
                    scope: None,
                    keyframes: None,
                    property: None,
                    font: None,
                }))
            } else {
                None
            }
        }
    }
}

/// `ConsumeContainerRule`: недопустимый prelude отбрасывает правило вместе с блоком.
/// Хранится как `Unparsed` (имя, prelude, текст блока) с разобранным правилом в
/// `UnparsedRule::container`.
fn container_rule(p: &mut Parser, ctx: &Context, nesting: bool) -> Option<Rule> {
    let prelude = prelude_text(p).trim_end().to_string();
    let Some(queries) = ContainerQuerySet::parse(&prelude, ctx) else {
        erroneous(p);
        return None;
    };
    if !end_with_block(p) {
        return None;
    }
    let (body, rules) = block(p, |p| {
        let state = p.state();
        let start = p.position();
        while p.next_including_whitespace_and_comments().is_ok() {}
        let body = p.slice_from(start).to_string();
        p.reset(&state);
        (body, group_body(p, ctx, nesting))
    })?;
    Some(Rule::Unparsed(UnparsedRule {
        name: "container".into(),
        prelude,
        block: Some(body),
        container: Some(Box::new(ContainerRule { queries, rules })),
        keyframes: None,
        property: None,
        font: None,
        scope: None,
    }))
}

/// `ConsumeScopeRule`: недопустимый prelude отбрасывает правило; тело — как вложенный контекст
/// (`CSSNestingType::kScope`).
fn scope_rule(p: &mut Parser, ctx: &Context) -> Option<Rule> {
    let prelude = prelude_text(p).trim_end().to_string();
    let Some((start, end)) = crate::scope::parse_prelude(&prelude) else {
        erroneous(p);
        return None;
    };
    if !end_with_block(p) {
        return None;
    }
    let (body, rules) = block(p, |p| {
        let state = p.state();
        let from = p.position();
        while p.next_including_whitespace_and_comments().is_ok() {}
        let body = p.slice_from(from).to_string();
        p.reset(&state);
        (body, group_body(p, ctx, true))
    })?;
    Some(Rule::Unparsed(UnparsedRule {
        name: "scope".into(),
        prelude,
        block: Some(body),
        container: None,
        scope: Some(Box::new(ScopeRule { start, end, rules })),
        keyframes: None,
        property: None,
        font: None,
    }))
}

/// `ConsumeKeyframesRule`: недопустимое имя отбрасывает правило вместе с блоком. Хранится как
/// `Unparsed` (имя, prelude, текст блока) с разобранным правилом в `UnparsedRule::keyframes`.
fn keyframes_rule(p: &mut Parser, ctx: &Context, rule_name: &str) -> Option<Rule> {
    p.skip_whitespace();
    let state = p.state();
    let name = match p.next() {
        Ok(Token::Ident(n)) if crate::keyframes::valid_animation_name(n, ctx) => Some(n.to_string()),
        Ok(Token::QuotedString(s)) if !s.is_empty() => Some(s.to_string()),
        _ => None,
    };
    let Some(name) = name else {
        p.reset(&state);
        erroneous(p);
        return None;
    };
    p.skip_whitespace();
    let prelude = p.slice_from(state.position()).trim_end().to_string();
    if !end_with_block(p) {
        return None;
    }
    let (body, keyframes) = block(p, |p| {
        let state = p.state();
        let start = p.position();
        while p.next_including_whitespace_and_comments().is_ok() {}
        let body = p.slice_from(start).to_string();
        p.reset(&state);
        (body, keyframe_list(p, ctx))
    })?;
    Some(Rule::Unparsed(UnparsedRule {
        name: rule_name.to_string(),
        prelude,
        block: Some(body),
        container: None,
        scope: None,
        keyframes: Some(Box::new(KeyframesRule::new(
            name,
            rule_name == "-webkit-keyframes",
            keyframes,
        ))),
        property: None,
        font: None,
    }))
}

/// `ConsumePropertyRule`: недопустимое имя или тело отбрасывают правило целиком. Хранится как
/// `Unparsed` с разобранным правилом в `UnparsedRule::property`.
fn property_rule(p: &mut Parser, ctx: &Context) -> Option<Rule> {
    p.skip_whitespace();
    let state = p.state();
    let name = match p.next() {
        Ok(Token::Ident(n)) if crate::variable::is_valid_name(n) => n.to_string(),
        _ => {
            p.reset(&state);
            erroneous(p);
            return None;
        }
    };
    let prelude = p.slice_from(state.position()).trim_end().to_string();
    if !end_with_block(p) {
        return None;
    }
    let (body, rule) = block(p, |p| {
        let start = p.position();
        let rule = PropertyRule::parse_block(name, p, ctx);
        (p.slice_from(start).to_string(), rule)
    })?;
    Some(Rule::Unparsed(UnparsedRule {
        name: "property".into(),
        prelude,
        block: Some(body),
        container: None,
        scope: None,
        keyframes: None,
        property: Some(Box::new(rule?)),
        font: None,
    }))
}

/// `ConsumeRuleList(kKeyframeRules)`: at-правила ошибочны, остальное — правила кадров.
fn keyframe_list(p: &mut Parser, ctx: &Context) -> Vec<KeyframeRule> {
    let mut out = Vec::new();
    loop {
        p.skip_whitespace();
        let state = p.state();
        match p.next() {
            Err(_) => break,
            Ok(Token::AtKeyword(_)) => erroneous(p),
            Ok(_) => {
                p.reset(&state);
                if let Some(r) = keyframe_rule(p, ctx) {
                    out.push(r);
                }
            }
        }
    }
    out
}

/// `ConsumeKeyframeStyleRule`: ключи из prelude до `{`; блок потребляется всегда.
fn keyframe_rule(p: &mut Parser, ctx: &Context) -> Option<KeyframeRule> {
    let start = p.position();
    skip_until(p, true, false);
    if peek(p) != Peek::Brace {
        let _ = p.next();
        return None;
    }
    let prelude = p.slice_from(start).to_string();
    let decls = block(p, |p| declaration_items(p, ctx, true))?;
    let keys = crate::keyframes::parse_key_list(&prelude)?;
    Some(KeyframeRule::new(keys, decls))
}

/// `CSSParser::ParseKeyframeRule`: ровно одно правило кадра.
pub(crate) fn parse_keyframe_rule_text(text: &str, ctx: &Context) -> Option<KeyframeRule> {
    let mut p = Parser::new(text);
    p.skip_whitespace();
    let r = keyframe_rule(&mut p, ctx)?;
    p.is_exhausted().then_some(r)
}

/// `ConsumeMediaRule`.
fn media_rule(p: &mut Parser, ctx: &Context, nesting: bool) -> Option<Rule> {
    let media = MediaList::parse(&prelude_text(p), ctx);
    if !end_with_block(p) {
        return None;
    }
    let rules = block(p, |p| group_body(p, ctx, nesting))?;
    Some(Rule::Media(MediaRule { media, rules }))
}

/// `ConsumeSupportsRule`.
fn supports_rule(p: &mut Parser, ctx: &Context, nesting: bool) -> Option<Rule> {
    let start = p.position();
    let Some(supported) = consume_condition(p, ctx) else {
        erroneous(p);
        return None;
    };
    p.skip_whitespace();
    let condition = simplify_white_space(p.slice_from(start));
    if !end_with_block(p) {
        return None;
    }
    let rules = block(p, |p| group_body(p, ctx, nesting))?;
    Some(Rule::Supports(SupportsRule {
        condition,
        supported,
        rules,
    }))
}

/// `String::SimplifyWhiteSpace`.
fn simplify_white_space(s: &str) -> String {
    s.split(|c: char| c.is_ascii_whitespace() || c == '\x0b')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `ConsumeCascadeLayerName`: самый длинный префикс-`<layer-name>`; при неудаче поток не
/// сдвигается.
fn layer_name(p: &mut Parser) -> Option<LayerName> {
    let mut name = Vec::new();
    loop {
        let s = p.state();
        match p.next_including_whitespace() {
            Ok(Token::Ident(part)) => name.push(part.to_string()),
            _ => {
                p.reset(&s);
                break;
            }
        }
        let s = p.state();
        let dot_ident = matches!(p.next_including_whitespace(), Ok(Token::Delim('.')))
            && peek(p) == Peek::Ident;
        if !dot_ident {
            p.reset(&s);
            break;
        }
    }
    if name.is_empty() {
        return None;
    }
    p.skip_whitespace();
    Some(name)
}

/// `ConsumeLayerRule`.
fn layer_rule(p: &mut Parser, ctx: &Context, nesting: bool) -> Option<Rule> {
    let mut names = Vec::new();
    loop {
        if matches!(peek(p), Peek::Eof | Peek::Brace | Peek::Semicolon) {
            break;
        }
        if !names.is_empty() {
            if p.try_parse(|p| p.expect_comma()).is_err() {
                erroneous(p);
                return None;
            }
            p.skip_whitespace();
        }
        let Some(name) = layer_name(p) else {
            erroneous(p);
            return None;
        };
        names.push(name);
    }
    if peek(p) != Peek::Brace {
        if names.is_empty() || nesting {
            erroneous(p);
            return None;
        }
        if !end_without_block(p) {
            return None;
        }
        return Some(Rule::LayerStatement(names));
    }
    if names.len() > 1 {
        erroneous(p);
        return None;
    }
    let name = names.pop().unwrap_or_default();
    if !end_with_block(p) {
        return None;
    }
    let rules = block(p, |p| group_body(p, ctx, nesting))?;
    Some(Rule::LayerBlock(LayerBlockRule { name, rules }))
}

/// `ConsumeStringOrURI`; `modifiers` — разбирать модификаторы запроса в `url("…" …)`.
fn string_or_uri(p: &mut Parser, ctx: &Context, modifiers: Option<&mut UrlModifiers>) -> Option<String> {
    let s = p.state();
    let r = match p.next() {
        Ok(Token::QuotedString(v) | Token::UnquotedUrl(v)) => Some(v.to_string()),
        Ok(Token::Function(f)) if f.eq_ignore_ascii_case("url") => {
            let parse_modifiers = (ctx.enabled)("CSSURLRequestModifiers");
            p.parse_nested_block(|p| {
                let uri = match p.next() {
                    Ok(Token::QuotedString(v)) => v.to_string(),
                    _ => return Err::<String, Pe>(Pe::custom(())),
                };
                p.skip_whitespace();
                match modifiers {
                    Some(m) if parse_modifiers => {
                        *m = url_modifiers(p).ok_or_else(|| Pe::custom(()))?;
                    }
                    _ => {}
                }
                p.expect_exhausted()?;
                Ok(uri)
            })
            .ok()
        }
        _ => {
            p.reset(&s);
            return None;
        }
    };
    p.skip_whitespace();
    r
}

/// `ConsumeUrlRequestModifiers`.
pub(crate) fn url_modifiers(p: &mut Parser) -> Option<UrlModifiers> {
    const REFERRER: &[&str] = &[
        "no-referrer",
        "no-referrer-when-downgrade",
        "same-origin",
        "origin",
        "strict-origin",
        "origin-when-cross-origin",
        "strict-origin-when-cross-origin",
        "unsafe-url",
    ];
    let keyword = |p: &mut Parser, set: &[&str]| -> Result<ValueId, Pe> {
        let id = match p.next()? {
            Token::Ident(s) => ValueId::from_name(s),
            _ => None,
        };
        let id = id.filter(|id| set.contains(&id.name())).ok_or_else(|| Pe::custom(()))?;
        p.expect_exhausted()?;
        Ok(id)
    };
    let mut m = UrlModifiers::default();
    while !p.is_exhausted() {
        let f = match p.next() {
            Ok(Token::Function(f)) => f.to_ascii_lowercase(),
            _ => return None,
        };
        match f.as_str() {
            "cross-origin" if m.cross_origin.is_none() => {
                let set = &["anonymous", "use-credentials"];
                m.cross_origin = Some(p.parse_nested_block(|p| keyword(p, set)).ok()?);
            }
            "integrity" if m.integrity.is_none() => {
                m.integrity = Some(
                    p.parse_nested_block(|p| {
                        let v = p.expect_string()?.to_string();
                        p.expect_exhausted()?;
                        Ok::<String, Pe>(v)
                    })
                    .ok()?,
                );
            }
            "referrer-policy" if m.referrer_policy.is_none() => {
                m.referrer_policy = Some(p.parse_nested_block(|p| keyword(p, REFERRER)).ok()?);
            }
            _ => return None,
        }
        p.skip_whitespace();
    }
    Some(m)
}

/// `ConsumeImportRule`.
fn import_rule(p: &mut Parser, ctx: &Context) -> Option<Rule> {
    let mut modifiers = UrlModifiers::default();
    let Some(href) = string_or_uri(p, ctx, Some(&mut modifiers)) else {
        erroneous(p);
        return None;
    };
    let mut layer = None;
    let s = p.state();
    match p.next() {
        Ok(Token::Ident(v)) if v.eq_ignore_ascii_case("layer") => {
            p.skip_whitespace();
            layer = Some(Vec::new());
        }
        Ok(Token::Function(f)) if f.eq_ignore_ascii_case("layer") => {
            let name = p
                .parse_nested_block(|p| {
                    p.skip_whitespace();
                    let name = layer_name(p).ok_or_else(|| Pe::custom(()))?;
                    p.expect_exhausted()?;
                    Ok::<LayerName, Pe>(name)
                })
                .ok();
            match name {
                Some(n) => layer = Some(n),
                // Недопустимый `layer()` остаётся `<general-enclosed>` медиа-списка.
                None => p.reset(&s),
            }
        }
        _ => p.reset(&s),
    }
    p.skip_whitespace();
    let mut supports = None;
    let mut supported = true;
    let s = p.state();
    match p.next() {
        Ok(Token::Function(f))
            if f.eq_ignore_ascii_case("supports") && (ctx.enabled)("CSSSupportsForImportRules") =>
        {
            let r = p.parse_nested_block(|p| {
                p.skip_whitespace();
                let start = p.position();
                let s = p.state();
                let decl = peek(p) == Peek::Ident && declaration(p, ctx, false).is_some();
                let r = if decl {
                    Some(true)
                } else {
                    p.reset(&s);
                    let r = consume_condition(p, ctx);
                    if r.is_some() {
                        p.skip_whitespace();
                    }
                    r
                };
                let text = p.slice_from(start).to_string();
                while p.next_including_whitespace_and_comments().is_ok() {}
                Ok::<_, Pe>((r, text))
            });
            let Ok((Some(r), text)) = r else {
                erroneous(p);
                return None;
            };
            supported = r;
            supports = Some(text);
        }
        _ => p.reset(&s),
    }
    p.skip_whitespace();
    let media = MediaList::parse(&prelude_text(p), ctx);
    if !end_without_block(p) {
        return None;
    }
    Some(Rule::Import(ImportRule {
        href,
        layer,
        supports,
        supported,
        media,
        modifiers,
    }))
}

/// `ConsumeNamespaceRule`.
fn namespace_rule(p: &mut Parser, ctx: &Context) -> Option<Rule> {
    let s = p.state();
    let prefix = match p.next() {
        Ok(Token::Ident(v)) => {
            let v = v.to_string();
            p.skip_whitespace();
            Some(v)
        }
        _ => {
            p.reset(&s);
            None
        }
    };
    let Some(uri) = string_or_uri(p, ctx, None) else {
        erroneous(p);
        return None;
    };
    if !end_without_block(p) {
        return None;
    }
    crate::selector::add_namespace(prefix.as_deref(), &uri);
    Some(Rule::Namespace(NamespaceRule { prefix, uri }))
}

// --- Правила стиля и вложенность ---

/// `ConsumeStyleRule`; `invalid` — `invalid_rule_error` (селектор недопустим, блок съеден).
fn style_rule(p: &mut Parser, ctx: &Context, nested: bool, invalid: &mut bool) -> Option<Rule> {
    let ambiguity = starts_custom_property_declaration(p);
    let (delims, relative) = if nested {
        (Delimiter::CurlyBracketBlock | Delimiter::Semicolon, ParseRelative::ForNesting)
    } else {
        (Delimiter::CurlyBracketBlock, ParseRelative::No)
    };
    let selectors = p
        .parse_until_before(delims, |p| parse_selectors_mode(p, relative, ctx.ua_sheet).ok_or_else(|| Pe::custom(())))
        .ok();
    if peek(p) != Peek::Brace {
        return None;
    }
    if ambiguity {
        if !nested {
            block(p, |_| ());
        }
        return None;
    }
    let Some(selectors) = selectors else {
        block(p, |_| ());
        *invalid = true;
        return None;
    };
    let (declarations, rules) = block(p, |p| {
        let mut props = Vec::new();
        let mut rules = Vec::new();
        block_contents(p, ctx, None, &mut props, &mut rules);
        (DeclarationBlock::from_parsed(props), rules)
    })?;
    Some(Rule::Style(StyleRule {
        selectors,
        declarations,
        rules,
    }))
}

/// `ConsumeBlockContents` с `rule_type = kStyle`, `nesting_type = kNesting`. `start` —
/// `nested_declarations_start_index` (`None` — `kNotFound`).
fn block_contents(
    p: &mut Parser,
    ctx: &Context,
    mut start: Option<usize>,
    props: &mut Vec<Item>,
    rules: &mut Vec<Rule>,
) {
    let allowed = Allowed {
        level: Level::Nested,
        import: false,
        namespace: false,
    };
    loop {
        let state = p.state();
        let child = match p.next_including_whitespace() {
            Err(_) => break,
            Ok(Token::WhiteSpace(_) | Token::Semicolon) => continue,
            Ok(Token::AtKeyword(name)) => {
                let name = name.to_string();
                p.skip_whitespace();
                at_rule(p, ctx, &name, allowed, true)
            }
            Ok(Token::Function(_)) => {
                skip_past_semicolon(p);
                continue;
            }
            Ok(t) => {
                let ident = matches!(t, Token::Ident(_));
                p.reset(&state);
                if ident {
                    let d = p.parse_until_before(Delimiter::Semicolon, |p| {
                        declaration(p, ctx, false).ok_or_else(|| Pe::custom(()))
                    });
                    if let Ok(d) = d {
                        let _ = p.next();
                        props.extend(d);
                        continue;
                    }
                    // Неудачное объявление: та же позиция разбирается как вложенное правило.
                    // Если `{` верхнего уровня не встретится раньше `;`, правило отбрасывается
                    // вместе с `;`, как и в Blink.
                    p.reset(&state);
                }
                let mut invalid = false;
                match style_rule(p, ctx, true, &mut invalid) {
                    Some(r) => Some(r),
                    None if invalid => continue,
                    None => {
                        skip_past_semicolon(p);
                        continue;
                    }
                }
            }
        };
        if let Some(child) = child {
            emit_declarations(start, props, rules);
            start = Some(props.len());
            rules.push(child);
        }
    }
    emit_declarations(start, props, rules);
}

fn skip_past_semicolon(p: &mut Parser) {
    skip_until(p, false, true);
    let _ = p.next();
}

/// `EmitDeclarationsRuleIfNeeded`.
fn emit_declarations(start: Option<usize>, props: &mut Vec<Item>, rules: &mut Vec<Rule>) {
    let Some(start) = start else { return };
    if start >= props.len() {
        return;
    }
    let tail = props.split_off(start);
    rules.push(Rule::NestedDeclarations(DeclarationBlock::from_parsed(tail)));
}

/// `ConsumeDeclaration` (`kStyle`) на всём входе `p`: longhands объявления или одно
/// пользовательское свойство. `None` — объявление недопустимо.
fn declaration(p: &mut Parser, ctx: &Context, keyframe: bool) -> Option<Vec<Item>> {
    let name = p.expect_ident().ok()?.to_string();
    p.expect_colon().ok()?;
    let r = p.parse_until_before(Delimiter::Bang, |p| {
        let start = p.position();
        while p.next_including_whitespace_and_comments().is_ok() {}
        Ok::<String, Pe>(p.slice_from(start).to_string())
    });
    let value = r.ok()?;
    let important = !p.is_exhausted();
    if important {
        cssparser::parse_important(p).ok()?;
        p.expect_exhausted().ok()?;
    }
    match PropertyId::parse_name(&name, ctx.enabled, ctx.ua_sheet)? {
        NameMatch::Variable if keyframe && important => None,
        NameMatch::Property(prop)
            if keyframe
                && crate::parse::css_wide_keyword(&value, ctx).is_none()
                && (important || !prop.resolve().valid_for_keyframe()) =>
        {
            None
        }
        NameMatch::Variable => Some(vec![Item::Custom(CustomDeclaration {
            value: custom_property_value(&value, ctx)?,
            name,
            important,
        })]),
        NameMatch::Property(prop) => Some(
            parse_value(prop, &value, ctx)?
                .into_iter()
                .map(|(property, value)| {
                    Item::Std(Declaration {
                        property,
                        value,
                        important,
                    })
                })
                .collect(),
        ),
    }
}

/// `CSSParser::ParseInlineStyleDeclaration` (атрибут `style`, `cssText` объявления): список
/// объявлений без правил. Недопустимые объявления и at-правила пропускаются до `;`; из повторов
/// остаётся последнее, важные — после обычных (`FilterProperties`).
pub fn parse_declaration_list(text: &str, ctx: &Context) -> DeclarationBlock {
    declaration_items(&mut Parser::new(text), ctx, false)
}

/// `CSSParserImpl::ParseDeclarationList` для изменяемого набора кадра (`kCSSKeyframeRuleMode`,
/// `CSSKeyframeRule.style.cssText`): режим `kKeyframe` — без `!important` и свойств, недопустимых
/// в кадре.
pub fn parse_keyframe_declaration_list(text: &str, ctx: &Context) -> DeclarationBlock {
    declaration_items(&mut Parser::new(text), ctx, true)
}

/// Тело `parse_declaration_list`; `keyframe` — блок кадра (`kKeyframe`): без `!important` и
/// свойств, недопустимых в кадре.
fn declaration_items(p: &mut Parser, ctx: &Context, keyframe: bool) -> DeclarationBlock {
    let mut items = Vec::new();
    loop {
        let state = p.state();
        match p.next_including_whitespace() {
            Err(_) => break,
            Ok(Token::WhiteSpace(_) | Token::Semicolon) => continue,
            Ok(Token::Ident(_)) => {
                p.reset(&state);
                let d = p.parse_until_before(Delimiter::Semicolon, |p| {
                    declaration(p, ctx, keyframe).ok_or_else(|| Pe::custom(()))
                });
                if let Ok(d) = d {
                    items.extend(d);
                }
                let _ = p.next();
            }
            // At-правило занимает прелюдию до `;` или блока `{}` (`ConsumeAtRule`).
            Ok(Token::AtKeyword(_)) => {
                while let Ok(t) = p.next() {
                    if matches!(t, Token::Semicolon | Token::CurlyBracketBlock) {
                        break;
                    }
                }
            }
            Ok(_) => {
                p.reset(&state);
                skip_past_semicolon(p);
            }
        }
    }
    DeclarationBlock::from_parsed(items)
}
