// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   style_scope.cc (StyleScope::Consume, ConsumeEnclosedBoundary)
//   css_scope_rule.cc (PreludeText, start, end)

//! Правило `@scope`: границы области `(<scope-start>) to (<scope-end>)` как списки селекторов.

use cssparser::{ParseError, Parser, ToCss, Token};
use selectors::SelectorList;
use selectors::parser::ParseRelative;

use crate::selector::{SelectorImpl, parse_selectors};
use crate::sheet::Rule;

/// `StyleRuleScope`: `start`/`end` — `None`, если граница не задана; оба `None` — неявная область
/// (корень — родитель владельца таблицы).
#[derive(Clone, Debug)]
pub struct ScopeRule {
    pub start: Option<SelectorList<SelectorImpl>>,
    pub end: Option<SelectorList<SelectorImpl>>,
    pub rules: Vec<Rule>,
}

fn list_text(list: &SelectorList<SelectorImpl>) -> String {
    let mut s = String::new();
    let _ = list.to_css(&mut s);
    s
}

impl ScopeRule {
    /// `CSSScopeRule.start`.
    pub fn start_text(&self) -> Option<String> {
        self.start.as_ref().map(list_text)
    }

    /// `CSSScopeRule.end`.
    pub fn end_text(&self) -> Option<String> {
        self.end.as_ref().map(list_text)
    }

    /// `CSSScopeRule::PreludeText`.
    pub fn prelude_text(&self) -> String {
        let mut out = String::new();
        if let Some(s) = self.start_text() {
            out.push('(');
            out.push_str(&s);
            out.push(')');
        }
        if let Some(e) = self.end_text() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str("to (");
            out.push_str(&e);
            out.push(')');
        }
        out
    }
}

type Boundary = Option<SelectorList<SelectorImpl>>;

/// `ConsumeEnclosedBoundary`: `( <selector-list> )` без псевдоэлементов.
fn boundary(p: &mut Parser) -> Option<SelectorList<SelectorImpl>> {
    p.try_parse(|p| {
        p.expect_parenthesis_block().map_err(|_| ())?;
        p.parse_nested_block(|p| {
            p.skip_whitespace();
            let list = parse_selectors(p, ParseRelative::No).ok_or_else(|| ParseError::custom(()))?;
            p.skip_whitespace();
            if !p.is_exhausted() || list.slice().iter().any(|s| s.has_pseudo_element()) {
                return Err(ParseError::custom(()));
            }
            Ok(list)
        })
        .map_err(|_: ParseError<()>| ())
    })
    .ok()
}

/// `StyleScope::Consume` на всём тексте prelude. Внешний `None` — prelude недопустим (правило
/// отбрасывается); пустой prelude — неявная область `(None, None)`.
pub(crate) fn parse_prelude(text: &str) -> Option<(Boundary, Boundary)> {
    let mut p = Parser::new(text);
    p.skip_whitespace();
    let mut start = None;
    let mut end = None;
    if look_ahead_is_paren(&mut p) {
        start = Some(boundary(&mut p)?);
    }
    p.skip_whitespace();
    if !p.is_exhausted() {
        p.try_parse(|p| {
            match p.next() {
                Ok(Token::Ident(i)) if i.eq_ignore_ascii_case("to") => {}
                _ => return Err(()),
            }
            p.skip_whitespace();
            end = Some(boundary(p).ok_or(())?);
            Ok(())
        })
        .ok()?;
    }
    p.skip_whitespace();
    p.is_exhausted().then_some((start, end))
}

fn look_ahead_is_paren(p: &mut Parser) -> bool {
    let state = p.state();
    let r = matches!(p.next(), Ok(Token::ParenthesisBlock));
    p.reset(&state);
    r
}
