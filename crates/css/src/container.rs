// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   parser/container_query_parser.cc (ConsumeContainerQuery, ParseContainerQuerySet)
//   container_query.cc (ContainerQuery::Serialize)
//   css_container_rule.cc (containerName, containerQuery)

//! Запросы контейнера `@container`: разбор prelude и сериализация. Условие — дерево
//! `Condition` с признаками размера на верхнем уровне и функциями `style()`,
//! `scroll-state()`, `anchored()`; вычисляет его вызывающий (`Condition::eval_with`).

use cssparser::{Parser, Token};

use crate::media::{Condition, container_condition};
use crate::parse::{Context, single_container_name};
use crate::sheet::Rule;
use crate::value::{Value, serialize_identifier};

/// `ContainerQuery`: имя контейнера (`ContainerSelector`) и/или условие; хотя бы одно есть.
#[derive(Clone, PartialEq, Debug)]
pub struct ContainerQuery {
    pub name: Option<String>,
    pub condition: Option<Condition>,
}

/// `ContainerQuerySet`: запросы через запятую; правило применяется, если выполнен хотя бы
/// один.
#[derive(Clone, PartialEq, Debug)]
pub struct ContainerQuerySet {
    pub queries: Vec<ContainerQuery>,
}

/// `StyleRuleContainer` / `CSSContainerRule`.
#[derive(Clone, Debug)]
pub struct ContainerRule {
    pub queries: ContainerQuerySet,
    pub rules: Vec<Rule>,
}

impl ContainerQuerySet {
    /// `ContainerQueryParser::ParseContainerQuerySet` на всём тексте prelude; `None` —
    /// prelude недопустим и правило отбрасывается.
    pub fn parse(text: &str, ctx: &Context) -> Option<ContainerQuerySet> {
        let mut p = Parser::new(text);
        let mut queries = Vec::new();
        loop {
            queries.push(query(&mut p, ctx)?);
            if p.is_exhausted() || p.try_parse(|p| p.expect_comma()).is_err() {
                break;
            }
        }
        p.is_exhausted().then_some(ContainerQuerySet { queries })
    }

    /// `CSSContainerRule.conditionText` (`ContainerQuerySet::Serialize`).
    pub fn css_text(&self) -> String {
        self.queries.iter().map(ContainerQuery::css_text).collect::<Vec<_>>().join(", ")
    }

    /// `CSSContainerRule.containerName`: имя единственного запроса, иначе пусто.
    pub fn container_name(&self) -> String {
        let mut out = String::new();
        if let [ContainerQuery { name: Some(n), .. }] = self.queries.as_slice() {
            serialize_identifier(n, &mut out);
        }
        out
    }

    /// `CSSContainerRule.containerQuery`: условие единственного запроса, иначе пусто.
    pub fn container_query(&self) -> String {
        match self.queries.as_slice() {
            [ContainerQuery { condition: Some(c), .. }] => c.css_text(),
            _ => String::new(),
        }
    }
}

impl ContainerQuery {
    /// `ContainerQuery::Serialize`.
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        if let Some(n) = &self.name {
            serialize_identifier(n, &mut out);
            if self.condition.is_some() {
                out.push(' ');
            }
        }
        if let Some(c) = &self.condition {
            out.push_str(&c.css_text());
        }
        out
    }
}

/// `ConsumeContainerQuery`: `<container-name>? <container-condition>?`. Слово, не годное в
/// имена (`not`, `and`, CSS-wide…), остаётся условию.
fn query(p: &mut Parser, ctx: &Context) -> Option<ContainerQuery> {
    let state = p.state();
    let at_ident = matches!(p.next(), Ok(Token::Ident(_)));
    p.reset(&state);
    let name = if at_ident {
        match single_container_name(p, ctx) {
            Some(Value::CustomIdent(n)) => Some(n),
            _ => None,
        }
    } else {
        None
    };
    let condition = container_condition(p, ctx);
    (name.is_some() || condition.is_some()).then_some(ContainerQuery { name, condition })
}
