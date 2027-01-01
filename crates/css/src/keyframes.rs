// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   parser/css_parser_impl.cc (ConsumeKeyframesRule, ConsumeKeyframeStyleRule,
//     ConsumeKeyframeKeyList, ParseKeyframeKeyList, ParseKeyframeRule)
//   properties/css_parsing_utils.cc (IsValidIdentAnimationName, ConsumeTimelineRangeName)
//   style_rule_keyframe.cc (KeyText, CssText)
//   css_keyframes_rule.cc (cssText, findRule, appendRule, deleteRule)
//   animation/css/css_animations.cc (animation-timing-function в кадре)

//! `@keyframes` и кадры: типизированный разбор, нормализация ключей, `cssText`.

use crate::decl::DeclarationBlock;
use crate::keywords::ValueId as K;
use crate::parse::Context;
use crate::properties::PropertyId;
use crate::timing::TimingFunction;
use crate::value::{Value, format_number, serialize_identifier};

/// `TimelineOffset::NamedRange`: имя диапазона в ключе кадра.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeName {
    Contain,
    Cover,
    Entry,
    EntryCrossing,
    Exit,
    ExitCrossing,
    Scroll,
}

impl RangeName {
    /// `ConsumeTimelineRangeName` (без учёта регистра).
    pub fn from_name(s: &str) -> Option<RangeName> {
        const ALL: [(&str, RangeName); 7] = [
            ("contain", RangeName::Contain),
            ("cover", RangeName::Cover),
            ("entry", RangeName::Entry),
            ("entry-crossing", RangeName::EntryCrossing),
            ("exit", RangeName::Exit),
            ("exit-crossing", RangeName::ExitCrossing),
            ("scroll", RangeName::Scroll),
        ];
        ALL.iter().find(|(n, _)| n.eq_ignore_ascii_case(s)).map(|(_, r)| *r)
    }

    pub fn name(self) -> &'static str {
        match self {
            RangeName::Contain => "contain",
            RangeName::Cover => "cover",
            RangeName::Entry => "entry",
            RangeName::EntryCrossing => "entry-crossing",
            RangeName::Exit => "exit",
            RangeName::ExitCrossing => "exit-crossing",
            RangeName::Scroll => "scroll",
        }
    }
}

/// Один ключ кадра (`KeyframeOffset`): доля 0..1 (для диапазона — любая) и необязательное имя
/// диапазона. `from` — 0, `to` — 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyframeOffset {
    pub range: Option<RangeName>,
    pub offset: f64,
}

/// `StyleRuleKeyframe`: ключи и объявления кадра.
#[derive(Clone, Debug)]
pub struct KeyframeRule {
    keys: Vec<KeyframeOffset>,
    declarations: DeclarationBlock,
}

impl KeyframeRule {
    pub fn new(keys: Vec<KeyframeOffset>, declarations: DeclarationBlock) -> Self {
        KeyframeRule { keys, declarations }
    }

    /// `StyleRuleKeyframe::Keys`.
    pub fn keys(&self) -> &[KeyframeOffset] {
        &self.keys
    }

    /// `StyleRuleKeyframe::KeyText` (`CSSKeyframeRule.keyText`): `from` → `0%`, `to` → `100%`.
    pub fn key_text(&self) -> String {
        let mut out = String::new();
        for (i, k) in self.keys.iter().enumerate() {
            if i != 0 {
                out.push_str(", ");
            }
            if let Some(r) = k.range {
                out.push_str(r.name());
                out.push(' ');
            }
            out.push_str(&format_number(k.offset * 100.0));
            out.push('%');
        }
        out
    }

    /// `CSSKeyframeRule.keyText` setter: `false` и без изменений при недопустимом списке.
    pub fn set_key_text(&mut self, text: &str) -> bool {
        match parse_key_list(text) {
            Some(keys) => {
                self.keys = keys;
                true
            }
            None => false,
        }
    }

    /// `StyleRuleKeyframe::Properties`.
    pub fn declarations(&self) -> &DeclarationBlock {
        &self.declarations
    }

    pub fn declarations_mut(&mut self) -> &mut DeclarationBlock {
        &mut self.declarations
    }

    /// `StyleRuleKeyframe::CssText`.
    pub fn css_text(&self, enabled: &dyn Fn(&str) -> bool) -> String {
        let decls = self.declarations.css_text(enabled);
        let mut out = self.key_text();
        out.push_str(" { ");
        out.push_str(&decls);
        if !decls.is_empty() {
            out.push(' ');
        }
        out.push('}');
        out
    }

    /// Функция времени кадра: первый элемент `animation-timing-function` кадра
    /// (`CSSAnimations::CreateKeyframeEffectModel`). `None` — свойства нет или оно CSS-wide
    /// слово (тогда `initial`, а для `inherit` — значение родителя, решает стиль).
    /// Позиции `end` и `jump-end` в значении неразличимы, получается `End`.
    pub fn timing_function(&self) -> Option<TimingFunction> {
        let d = self
            .declarations
            .declarations()
            .filter(|d| d.property == PropertyId::AnimationTimingFunction)
            .last()?;
        match &d.value {
            Value::List(_, items) => TimingFunction::from_value(items.first()?),
            v => TimingFunction::from_value(v),
        }
    }

    /// `CSSParser::ParseKeyframeRule` (`CSSKeyframesRule.appendRule`): ровно одно правило кадра.
    pub fn parse(text: &str, ctx: &Context) -> Option<KeyframeRule> {
        crate::sheet::parse_keyframe_rule_text(text, ctx)
    }
}

/// `CSSParserImpl::ParseKeyframeKeyList` (`findRule`, `keyText`): `None` — список недопустим.
pub fn parse_key_list(text: &str) -> Option<Vec<KeyframeOffset>> {
    let mut p = cssparser::Parser::new(text);
    let keys = crate::parse::keyframe_key_list(&mut p)?;
    p.is_exhausted().then_some(keys)
}

/// `IsValidIdentAnimationName`.
pub(crate) fn valid_animation_name(ident: &str, ctx: &Context) -> bool {
    !ident.is_empty()
        && !ident.eq_ignore_ascii_case("none")
        && !ident.eq_ignore_ascii_case("default")
        && !K::from_name(ident).is_some_and(|id| crate::parse::is_css_wide_in(id, ctx))
}

/// `StyleRuleKeyframes` / `CSSKeyframesRule`.
#[derive(Clone, Debug)]
pub struct KeyframesRule {
    name: String,
    vendor_prefixed: bool,
    keyframes: Vec<KeyframeRule>,
}

impl KeyframesRule {
    pub fn new(name: String, vendor_prefixed: bool, keyframes: Vec<KeyframeRule>) -> Self {
        KeyframesRule { name, vendor_prefixed, keyframes }
    }

    /// `CSSKeyframesRule.name`.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn set_name(&mut self, name: &str) {
        self.name = name.to_string();
    }

    /// `@-webkit-keyframes`.
    pub fn is_vendor_prefixed(&self) -> bool {
        self.vendor_prefixed
    }

    /// `StyleRuleKeyframes::Keyframes` (`cssRules`).
    pub fn keyframes(&self) -> &[KeyframeRule] {
        &self.keyframes
    }

    pub fn keyframes_mut(&mut self) -> &mut Vec<KeyframeRule> {
        &mut self.keyframes
    }

    /// `CSSKeyframesRule.appendRule`: `false`, если правило не разобрано.
    pub fn append_rule(&mut self, text: &str, ctx: &Context) -> bool {
        match KeyframeRule::parse(text, ctx) {
            Some(r) => {
                self.keyframes.push(r);
                true
            }
            None => false,
        }
    }

    /// `CSSKeyframesRule.deleteRule` по ключу (`FindKeyframeIndex`): `false`, если не нашлось.
    pub fn delete_rule(&mut self, key_text: &str) -> bool {
        match self.find_keyframe_index(key_text) {
            Some(i) => {
                self.keyframes.remove(i);
                true
            }
            None => false,
        }
    }

    /// `StyleRuleKeyframes::FindKeyframeIndex`: последний кадр с теми же ключами
    /// (`findRule` отдаёт последний подходящий).
    pub fn find_keyframe_index(&self, key_text: &str) -> Option<usize> {
        let keys = parse_key_list(key_text)?;
        self.keyframes.iter().rposition(|k| k.keys == keys)
    }

    /// `CSSKeyframesRule::cssText`.
    pub fn css_text(&self, enabled: &dyn Fn(&str) -> bool) -> String {
        let mut out = String::from(if self.vendor_prefixed {
            "@-webkit-keyframes "
        } else {
            "@keyframes "
        });
        serialize_identifier(&self.name, &mut out);
        out.push_str(" { \n");
        for k in &self.keyframes {
            out.push_str("  ");
            out.push_str(&k.css_text(enabled));
            out.push('\n');
        }
        out.push('}');
        out
    }
}
