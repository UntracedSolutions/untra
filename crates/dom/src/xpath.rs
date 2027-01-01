// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/xml/):
// xpath_evaluator, xpath_expression, xpath_expression_node, xpath_functions, xpath_grammar.y,
// xpath_node_set, xpath_parser, xpath_path, xpath_predicate, xpath_result, xpath_step,
// xpath_util, xpath_value, xpath_variable_reference (.cc/.h). Заголовки исходных файлов:
//
// xpath_evaluator.cc и xpath_evaluator.h:
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
//
// xpath_expression.cc и xpath_expression.h:
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc. All rights reserved.
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
//
// xpath_expression_node.cc и xpath_expression_node.h:
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc.
//
// xpath_functions.cc и xpath_functions.h:
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc.
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
//
// xpath_grammar.y:
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Inc. All rights reserved.
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
//
// xpath_node_set.cc и xpath_node_set.h:
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
//
// xpath_parser.cc и xpath_parser.h:
// Copyright 2005 Maksim Orlovich <maksim@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
//
// xpath_path.cc и xpath_path.h:
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc.
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
//
// xpath_predicate.cc и xpath_predicate.h:
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
//
// xpath_result.cc и xpath_result.h:
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc. All rights reserved.
//
// xpath_step.cc и xpath_step.h:
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc. All rights reserved.
// Copyright (C) 2007 Alexey Proskuryakov <ap@webkit.org>
// Copyright (C) 2006, 2009 Apple Inc.
//
// xpath_util.cc и xpath_util.h:
// Copyright (C) 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006, 2009 Apple Inc.
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
//
// xpath_value.cc и xpath_value.h:
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
//
// xpath_variable_reference.cc и xpath_variable_reference.h:
// Copyright 2005 Frerich Raabe <raabe@kde.org>
// Copyright (C) 2006 Apple Computer, Inc.
//
// Текст лицензии одинаков во всех перечисленных файлах:
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE AUTHOR ``AS IS'' AND ANY EXPRESS OR
// IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES
// OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
// IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT,
// INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT
// NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

//! XPath 1.0 (DOM Level 3 XPath) как в Blink `core/xml/xpath_*`: `XPathEvaluator`,
//! `XPathExpression`, `XPathResult` и `document.evaluate`/`createExpression`/`createNSResolver`.
//!
//! Разбор — лексер Blink (`xpath_parser.cc`, контекст бинарного оператора) и его грамматика
//! (`xpath_grammar.y`) разбором с явным стеком; дерево выражения — плоское ([`Program`]), с
//! оптимизациями шагов Blink
//! (`Step::Optimize`, `OptimizeStepPair`: `//x` → `descendant::x`, слияние предикатов в
//! проверку узла), от них зависит порядок узлов неупорядоченных результатов. Вычисление —
//! как у Blink: контекст (`EvaluationContext`) изменяется и копируется в тех же местах,
//! множества узлов сортируются там же (`Filter`, упорядоченные типы результата, первый узел).
//! Ни разбор, ни вычисление, ни сброс не рекурсивны по стеку потока: глубина выражения, как у
//! Blink, не ограничена.

use crate::Dom;
use crate::document::element_by_id;
use crate::element::{attr_node_for, find_attr, find_by_ns};
use crate::node::{Node, NodeKind, attr_value, doc_of, dom_err, node_name, root_of, tree_version, DocType};
use html5ever::{QualName, ns};
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;
use untra_bindings::{XPathEvaluatorMethods, XPathExpressionMethods, XPathResultMethods};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsObject, JsValue, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot,
};

// ---- дерево выражения ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    Itself,
}

fn axis_by_name(name: &str) -> Option<Axis> {
    Some(match name {
        "ancestor" => Axis::Ancestor,
        "ancestor-or-self" => Axis::AncestorOrSelf,
        "attribute" => Axis::Attribute,
        "child" => Axis::Child,
        "descendant" => Axis::Descendant,
        "descendant-or-self" => Axis::DescendantOrSelf,
        "following" => Axis::Following,
        "following-sibling" => Axis::FollowingSibling,
        "namespace" => Axis::Namespace,
        "parent" => Axis::Parent,
        "preceding" => Axis::Preceding,
        "preceding-sibling" => Axis::PrecedingSibling,
        "self" => Axis::Itself,
        _ => return None,
    })
}

/// Blink `Step::NodeTest`; у проверки имени `ns` `None` — «null» Blink, `Some("")` — пустая строка.
#[derive(Clone, Debug)]
enum NodeTest {
    Text,
    Comment,
    /// Цель (пустая — любая).
    Pi(String),
    Any,
    Name { local: String, ns: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CmpOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fun {
    Boolean,
    Ceiling,
    Concat,
    Contains,
    Count,
    False,
    Floor,
    Id,
    Lang,
    Last,
    LocalName,
    Name,
    NamespaceUri,
    NormalizeSpace,
    Not,
    Number,
    Position,
    Round,
    StartsWith,
    String,
    StringLength,
    Substring,
    SubstringAfter,
    SubstringBefore,
    Sum,
    Translate,
    True,
}

/// Таблица функций Blink (`CreateFunctionMap`): имя, функция, допустимое число аргументов.
fn function_by_name(name: &str) -> Option<(Fun, usize, usize)> {
    const INF: usize = usize::MAX;
    Some(match name {
        "boolean" => (Fun::Boolean, 1, 1),
        "ceiling" => (Fun::Ceiling, 1, 1),
        "concat" => (Fun::Concat, 2, INF),
        "contains" => (Fun::Contains, 2, 2),
        "count" => (Fun::Count, 1, 1),
        "false" => (Fun::False, 0, 0),
        "floor" => (Fun::Floor, 1, 1),
        "id" => (Fun::Id, 1, 1),
        "lang" => (Fun::Lang, 1, 1),
        "last" => (Fun::Last, 0, 0),
        "local-name" => (Fun::LocalName, 0, 1),
        "name" => (Fun::Name, 0, 1),
        "namespace-uri" => (Fun::NamespaceUri, 0, 1),
        "normalize-space" => (Fun::NormalizeSpace, 0, 1),
        "not" => (Fun::Not, 1, 1),
        "number" => (Fun::Number, 0, 1),
        "position" => (Fun::Position, 0, 0),
        "round" => (Fun::Round, 1, 1),
        "starts-with" => (Fun::StartsWith, 2, 2),
        "string" => (Fun::String, 0, 1),
        "string-length" => (Fun::StringLength, 0, 1),
        "substring" => (Fun::Substring, 2, 3),
        "substring-after" => (Fun::SubstringAfter, 2, 2),
        "substring-before" => (Fun::SubstringBefore, 2, 2),
        "sum" => (Fun::Sum, 1, 1),
        "translate" => (Fun::Translate, 3, 3),
        "true" => (Fun::True, 0, 0),
        _ => return None,
    })
}

/// Номер выражения в [`Program`].
type Id = usize;

/// Узел выражения (Blink `xpath::Expression`). Подвыражения — номера в [`Program`]: дерево
/// лежит плоско, и ни разбор, ни вычисление, ни сброс не идут рекурсией по стеку потока
/// (у Blink стек разборщика bison — в куче, а глубина выражения ничем не ограничена).
#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Str(String),
    /// Ссылка на переменную: привязок у DOM XPath нет — пустая строка (Blink `VariableReference`).
    Var,
    Neg(Id),
    Arith(ArOp, Id, Id),
    Cmp(CmpOp, Id, Id),
    And(Id, Id),
    Or(Id, Id),
    Union(Id, Id),
    Call(Fun, Vec<Id>),
    Path(LocPath),
    /// Первичное выражение с предикатами (Blink `Filter`).
    Filter(Id, Vec<Id>),
    /// `FilterExpr / RelativeLocationPath` (Blink `Path`).
    FilterPath(Id, LocPath),
}

/// Blink `IsContextPositionSensitive`.
const POS: u8 = 1;
/// Blink `IsContextSizeSensitive`.
const SIZE: u8 = 2;
/// Blink `ResultType() == kNumberValue`.
const NUM: u8 = 4;

/// Разобранное выражение: узлы в порядке создания (подвыражение раньше родителя) и признаки
/// узлов, вычисленные при создании (как Blink `AddSubExpression`).
#[derive(Clone, Debug, Default)]
struct Program {
    exprs: Vec<Expr>,
    flags: Vec<u8>,
    root: Id,
}

impl Program {
    fn add(&mut self, e: Expr) -> Id {
        let sub = |i: &Id| self.flags[*i] & (POS | SIZE);
        let flags = match &e {
            Expr::Num(_) => NUM,
            Expr::Str(_) | Expr::Var | Expr::Path(_) => 0,
            Expr::Neg(a) => sub(a) | NUM,
            Expr::Arith(_, a, b) => sub(a) | sub(b) | NUM,
            Expr::Cmp(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) | Expr::Union(a, b) => sub(a) | sub(b),
            Expr::Call(f, args) => {
                let mut fl = args.iter().fold(0, |acc, a| acc | sub(a));
                if *f == Fun::Position {
                    fl |= POS;
                }
                if *f == Fun::Last {
                    fl |= SIZE;
                }
                if matches!(
                    f,
                    Fun::Last
                        | Fun::Position
                        | Fun::Count
                        | Fun::StringLength
                        | Fun::Number
                        | Fun::Sum
                        | Fun::Floor
                        | Fun::Ceiling
                        | Fun::Round
                ) {
                    fl |= NUM;
                }
                fl
            }
            // У путей и предикатов фильтра признаков нет.
            Expr::Filter(a, _) | Expr::FilterPath(a, _) => sub(a),
        };
        self.exprs.push(e);
        self.flags.push(flags);
        self.exprs.len() - 1
    }

    fn get(&self, id: Id) -> &Expr {
        &self.exprs[id]
    }

    /// Blink `Predicate::IsContextPositionSensitive`: ещё и числовой предикат (позиция).
    fn pred_position_sensitive(&self, id: Id) -> bool {
        self.flags[id] & (POS | NUM) != 0
    }

    fn size_sensitive(&self, id: Id) -> bool {
        self.flags[id] & SIZE != 0
    }
}

#[derive(Clone, Debug)]
struct Step {
    axis: Axis,
    test: NodeTest,
    /// Предикаты, слитые в проверку узла (Blink `NodeTest::MergedPredicates`).
    merged: Vec<Id>,
    predicates: Vec<Id>,
}

impl Step {
    fn new(axis: Axis, test: NodeTest, predicates: Vec<Id>) -> Step {
        Step { axis, test, merged: Vec::new(), predicates }
    }

    /// Blink `Step::Optimize`.
    fn optimize(&mut self, prog: &Program) {
        let mut remaining = Vec::new();
        for p in std::mem::take(&mut self.predicates) {
            if (!prog.pred_position_sensitive(p) || self.merged.is_empty())
                && !prog.size_sensitive(p)
                && remaining.is_empty()
            {
                self.merged.push(p);
            } else {
                remaining.push(p);
            }
        }
        self.predicates = remaining;
    }

    /// Blink `Step::PredicatesAreContextListInsensitive`.
    fn list_insensitive(&self, prog: &Program) -> bool {
        self.predicates
            .iter()
            .chain(&self.merged)
            .all(|p| !prog.pred_position_sensitive(*p) && !prog.size_sensitive(*p))
    }

    fn descendant_or_self() -> Step {
        Step::new(Axis::DescendantOrSelf, NodeTest::Any, Vec::new())
    }
}

/// Blink `OptimizeStepPair`: `descendant-or-self::node()/child::x` → `descendant::x`.
fn optimize_pair(first: &mut Step, second: &mut Step, prog: &Program) -> bool {
    if first.axis == Axis::DescendantOrSelf
        && matches!(first.test, NodeTest::Any)
        && first.predicates.is_empty()
        && first.merged.is_empty()
        && second.axis == Axis::Child
        && second.list_insensitive(prog)
    {
        first.axis = Axis::Descendant;
        first.test = second.test.clone();
        std::mem::swap(&mut second.merged, &mut first.merged);
        std::mem::swap(&mut second.predicates, &mut first.predicates);
        first.optimize(prog);
        return true;
    }
    false
}

#[derive(Clone, Debug, Default)]
struct LocPath {
    absolute: bool,
    steps: Vec<Step>,
}

impl LocPath {
    /// Blink `LocationPath::AppendStep`. Ведущий `descendant-or-self::node()` от `//` Blink
    /// вставляет после разбора пути (`InsertFirstStep`); здесь он добавляется первым — пара с
    /// первым шагом сворачивается так же (иные пары свернуться с ним не могут).
    fn append(&mut self, mut step: Step, prog: &Program) {
        if let Some(last) = self.steps.last_mut()
            && optimize_pair(last, &mut step, prog)
        {
            return;
        }
        step.optimize(prog);
        self.steps.push(step);
    }
}

// ---- лексер (Blink `Parser::NextTokenInternal`) ----

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    End,
    /// `( ) [ ] @ , | / .`
    Punct(u8),
    DotDot,
    SlashSlash,
    Plus,
    Minus,
    Eq(CmpOp),
    Rel(CmpOp),
    Mul(ArOp),
    And,
    Or,
    Axis(Axis),
    NameTest(String),
    NodeType(String),
    Pi,
    FunctionName(String),
    Literal(String),
    Number(String),
    Var,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharCat {
    NameStart,
    NameCont,
    NotPartOfName,
}

/// Blink `CharCat` (категории Unicode кодовой единицы UTF-16; суррогаты — не часть имени).
fn char_cat(c: u16) -> CharCat {
    if c == u16::from(b'_') {
        return CharCat::NameStart;
    }
    if c == u16::from(b'.') || c == u16::from(b'-') {
        return CharCat::NameCont;
    }
    let Some(ch) = char::from_u32(u32::from(c)) else {
        return CharCat::NotPartOfName;
    };
    match CodePointMapData::<GeneralCategory>::new().get(ch) {
        GeneralCategory::UppercaseLetter
        | GeneralCategory::LowercaseLetter
        | GeneralCategory::OtherLetter
        | GeneralCategory::TitlecaseLetter
        | GeneralCategory::LetterNumber => CharCat::NameStart,
        GeneralCategory::NonspacingMark
        | GeneralCategory::SpacingMark
        | GeneralCategory::EnclosingMark
        | GeneralCategory::ModifierLetter
        | GeneralCategory::DecimalNumber => CharCat::NameCont,
        _ => CharCat::NotPartOfName,
    }
}

/// Blink `IsXMLSpace`.
fn is_xml_space(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0D | 0x0A)
}

struct Lexer {
    data: Vec<u16>,
    pos: usize,
    last: Option<Tok>,
}

impl Lexer {
    fn at(&self, i: usize) -> Option<u16> {
        self.data.get(i).copied()
    }

    /// Blink `PeekCurHelper`/`PeekAheadHelper`: символ до 0xFF, иначе 0.
    fn peek_byte(&self, i: usize) -> u8 {
        match self.at(i) {
            Some(c) if c < 0xFF => c as u8,
            _ => 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.at(self.pos).is_some_and(is_xml_space) {
            self.pos += 1;
        }
    }

    fn text(&self, from: usize, to: usize) -> String {
        String::from_utf16_lossy(&self.data[from..to])
    }

    /// Blink `IsBinaryOperatorContext`.
    fn binary_context(&self) -> bool {
        match &self.last {
            None => false,
            Some(t) => !matches!(
                t,
                Tok::Punct(b'@' | b'(' | b'[' | b',' | b'/' | b'|')
                    | Tok::Axis(_)
                    | Tok::And
                    | Tok::Or
                    | Tok::Mul(_)
                    | Tok::SlashSlash
                    | Tok::Plus
                    | Tok::Minus
                    | Tok::Eq(_)
                    | Tok::Rel(_)
            ),
        }
    }

    fn lex_ncname(&mut self) -> Option<String> {
        let start = self.pos;
        if char_cat(self.at(self.pos)?) != CharCat::NameStart {
            return None;
        }
        while self.at(self.pos).is_some_and(|c| char_cat(c) != CharCat::NotPartOfName) {
            self.pos += 1;
        }
        Some(self.text(start, self.pos))
    }

    /// Blink `LexQName` (ссылка на переменную), с его проверкой `PeekAheadHelper`.
    fn lex_qname(&mut self) -> Option<String> {
        let n1 = self.lex_ncname()?;
        self.skip_ws();
        if self.peek_byte(self.pos + 1) != b':' {
            return Some(n1);
        }
        let n2 = self.lex_ncname()?;
        Some(format!("{n1}:{n2}"))
    }

    fn lex_number(&mut self) -> Tok {
        let start = self.pos;
        let mut seen_dot = false;
        while let Some(c) = self.at(self.pos) {
            if c >= 0xFF {
                break;
            }
            if !(c as u8).is_ascii_digit() {
                if c == u16::from(b'.') && !seen_dot {
                    seen_dot = true;
                } else {
                    break;
                }
            }
            self.pos += 1;
        }
        Tok::Number(self.text(start, self.pos))
    }

    fn lex_string(&mut self) -> Tok {
        let delim = self.data[self.pos];
        let start = self.pos + 1;
        let mut i = start;
        while let Some(c) = self.at(i) {
            if c == delim {
                self.pos = i + 1;
                return Tok::Literal(self.text(start, i));
            }
            i += 1;
        }
        self.pos = i;
        Tok::Error
    }

    fn next_internal(&mut self) -> Tok {
        self.skip_ws();
        if self.pos >= self.data.len() {
            return Tok::End;
        }
        let code = self.peek_byte(self.pos);
        match code {
            b'(' | b')' | b'[' | b']' | b'@' | b',' | b'|' => {
                self.pos += 1;
                return Tok::Punct(code);
            }
            b'\'' | b'"' => return self.lex_string(),
            b'0'..=b'9' => return self.lex_number(),
            b'.' => {
                let next = self.peek_byte(self.pos + 1);
                if next == b'.' {
                    self.pos += 2;
                    return Tok::DotDot;
                }
                if next.is_ascii_digit() {
                    return self.lex_number();
                }
                self.pos += 1;
                return Tok::Punct(b'.');
            }
            b'/' => {
                if self.peek_byte(self.pos + 1) == b'/' {
                    self.pos += 2;
                    return Tok::SlashSlash;
                }
                self.pos += 1;
                return Tok::Punct(b'/');
            }
            b'+' => {
                self.pos += 1;
                return Tok::Plus;
            }
            b'-' => {
                self.pos += 1;
                return Tok::Minus;
            }
            b'=' => {
                self.pos += 1;
                return Tok::Eq(CmpOp::Eq);
            }
            b'!' => {
                if self.peek_byte(self.pos + 1) == b'=' {
                    self.pos += 2;
                    return Tok::Eq(CmpOp::Ne);
                }
                return Tok::Error;
            }
            b'<' | b'>' => {
                let eq = self.peek_byte(self.pos + 1) == b'=';
                self.pos += if eq { 2 } else { 1 };
                return Tok::Rel(match (code, eq) {
                    (b'<', true) => CmpOp::Le,
                    (b'<', false) => CmpOp::Lt,
                    (_, true) => CmpOp::Ge,
                    _ => CmpOp::Gt,
                });
            }
            b'*' => {
                self.pos += 1;
                if self.binary_context() {
                    return Tok::Mul(ArOp::Mul);
                }
                return Tok::NameTest("*".into());
            }
            b'$' => {
                self.pos += 1;
                return if self.lex_qname().is_some() { Tok::Var } else { Tok::Error };
            }
            _ => {}
        }
        let Some(mut name) = self.lex_ncname() else {
            return Tok::Error;
        };
        self.skip_ws();
        if self.binary_context() {
            match name.as_str() {
                "and" => return Tok::And,
                "or" => return Tok::Or,
                "mod" => return Tok::Mul(ArOp::Mod),
                "div" => return Tok::Mul(ArOp::Div),
                _ => {}
            }
        }
        if self.peek_byte(self.pos) == b':' {
            self.pos += 1;
            if self.peek_byte(self.pos) == b':' {
                self.pos += 1;
                return axis_by_name(&name).map_or(Tok::Error, Tok::Axis);
            }
            self.skip_ws();
            if self.peek_byte(self.pos) == b'*' {
                self.pos += 1;
                return Tok::NameTest(format!("{name}:*"));
            }
            let Some(n2) = self.lex_ncname() else {
                return Tok::Error;
            };
            name = format!("{name}:{n2}");
        }
        self.skip_ws();
        if self.peek_byte(self.pos) == b'(' {
            return match name.as_str() {
                "processing-instruction" => Tok::Pi,
                "comment" | "text" | "node" => Tok::NodeType(name),
                _ => Tok::FunctionName(name),
            };
        }
        Tok::NameTest(name)
    }

    fn next(&mut self) -> Tok {
        let t = self.next_internal();
        self.last = Some(t.clone());
        t
    }
}

// ---- разбор (грамматика Blink `xpath_grammar.y`) ----

#[derive(Debug, PartialEq, Eq)]
enum ParseError {
    Syntax,
    Namespace,
}

type PResult<T> = Result<T, ParseError>;

/// Оператор в стеке разбора; приоритет — уровень грамматики Blink (`OrExpr` … `UnionExpr`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Or,
    And,
    Cmp(CmpOp),
    Ar(ArOp),
    Neg,
    Union,
}

impl Op {
    fn prec(self) -> u8 {
        match self {
            Op::Or => 1,
            Op::And => 2,
            Op::Cmp(CmpOp::Eq | CmpOp::Ne) => 3,
            Op::Cmp(_) => 4,
            Op::Ar(ArOp::Add | ArOp::Sub) => 5,
            Op::Ar(_) => 6,
            Op::Neg => 7,
            Op::Union => 8,
        }
    }
}

/// Проверка шага до конца его предикатов: имя раскрывается после них (порядок вызовов
/// распознавателя пространств имён — как у Blink).
enum PendingTest {
    Ready(NodeTest),
    Name(String),
}

struct PendingStep {
    axis: Axis,
    test: PendingTest,
    preds: Vec<Id>,
}

/// Чей путь: `LocationPath` или хвост `FilterExpr / …`.
#[derive(Clone, Copy)]
enum Owner {
    Plain,
    Filter(Id),
}

/// Чем открыто вложенное выражение и куда идёт его значение.
enum Open {
    Top,
    Paren,
    Arg { name: String, args: Vec<Id> },
    FilterPred { prim: Id, preds: Vec<Id> },
    StepPred { owner: Owner, path: LocPath, step: PendingStep },
}

/// Уровень вложенности: операторы и операнды выражения (свёртка по приоритетам).
struct Level {
    ops: Vec<Op>,
    vals: Vec<Id>,
    open: Open,
}

impl Level {
    fn new(open: Open) -> Level {
        Level { ops: Vec::new(), vals: Vec::new(), open }
    }
}

/// Состояние разбора операнда (`PathExpr`) верхнего уровня.
enum St {
    /// Ждём операнд; `neg` — допустим унарный минус (не после `|`).
    Operand { neg: bool },
    FilterTail { prim: Id, preds: Vec<Id> },
    StepPreds { owner: Owner, path: LocPath, step: PendingStep },
    AfterStep { owner: Owner, path: LocPath },
    AfterOperand,
}

/// Разбор грамматики Blink `xpath_grammar.y` без рекурсии: вложенные скобки, аргументы и
/// предикаты — уровни явного стека, бинарные операторы — свёртка по приоритетам.
struct Parser<'r> {
    toks: Vec<Tok>,
    pos: usize,
    /// Blink `ExpandQName`: префикс → пространство имён (`None` — нет распознавателя,
    /// исключение или `null`).
    resolve: &'r mut dyn FnMut(&str) -> Option<String>,
    prog: Program,
    levels: Vec<Level>,
}

impl Parser<'_> {
    fn peek(&self) -> &Tok {
        self.toks.get(self.pos).unwrap_or(&Tok::End)
    }

    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        self.pos += 1;
        t
    }

    fn expect(&mut self, c: u8) -> PResult<()> {
        if *self.peek() == Tok::Punct(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(ParseError::Syntax)
        }
    }

    fn level(&mut self) -> PResult<&mut Level> {
        self.levels.last_mut().ok_or(ParseError::Syntax)
    }

    /// Свёртка операторов уровня с приоритетом не ниже `prec` (все — левоассоциативные).
    fn reduce(&mut self, prec: u8) -> PResult<()> {
        loop {
            let level = self.levels.last_mut().ok_or(ParseError::Syntax)?;
            let Some(&op) = level.ops.last() else { return Ok(()) };
            if op.prec() < prec {
                return Ok(());
            }
            level.ops.pop();
            let r = level.vals.pop().ok_or(ParseError::Syntax)?;
            let e = if op == Op::Neg {
                Expr::Neg(r)
            } else {
                let l = level.vals.pop().ok_or(ParseError::Syntax)?;
                match op {
                    Op::Or => Expr::Or(l, r),
                    Op::And => Expr::And(l, r),
                    Op::Cmp(c) => Expr::Cmp(c, l, r),
                    Op::Ar(a) => Expr::Arith(a, l, r),
                    _ => Expr::Union(l, r),
                }
            };
            let id = self.prog.add(e);
            self.level()?.vals.push(id);
        }
    }

    fn operand_done(&mut self, id: Id) -> PResult<St> {
        self.level()?.vals.push(id);
        Ok(St::AfterOperand)
    }

    fn call(&mut self, name: &str, args: Vec<Id>) -> PResult<Id> {
        match function_by_name(name) {
            Some((f, min, max)) if (min..=max).contains(&args.len()) => Ok(self.prog.add(Expr::Call(f, args))),
            _ => Err(ParseError::Syntax),
        }
    }

    fn statement(mut self) -> PResult<Program> {
        self.levels.push(Level::new(Open::Top));
        let mut st = St::Operand { neg: true };
        loop {
            st = match st {
                St::Operand { neg } => self.operand(neg)?,
                St::FilterTail { prim, preds } => self.filter_tail(prim, preds)?,
                St::StepPreds { owner, path, step } => self.step_preds(owner, path, step)?,
                St::AfterStep { owner, mut path } => match self.peek() {
                    Tok::Punct(b'/') => {
                        self.pos += 1;
                        self.step_head(owner, path)?
                    }
                    Tok::SlashSlash => {
                        self.pos += 1;
                        path.append(Step::descendant_or_self(), &self.prog);
                        self.step_head(owner, path)?
                    }
                    _ => {
                        let e = match owner {
                            Owner::Plain => Expr::Path(path),
                            Owner::Filter(f) => Expr::FilterPath(f, path),
                        };
                        let id = self.prog.add(e);
                        self.operand_done(id)?
                    }
                },
                St::AfterOperand => {
                    let op = match *self.peek() {
                        Tok::Or => Some(Op::Or),
                        Tok::And => Some(Op::And),
                        Tok::Eq(c) | Tok::Rel(c) => Some(Op::Cmp(c)),
                        Tok::Plus => Some(Op::Ar(ArOp::Add)),
                        Tok::Minus => Some(Op::Ar(ArOp::Sub)),
                        Tok::Mul(a) => Some(Op::Ar(a)),
                        Tok::Punct(b'|') => Some(Op::Union),
                        _ => None,
                    };
                    match op {
                        Some(op) => {
                            self.pos += 1;
                            self.reduce(op.prec())?;
                            self.level()?.ops.push(op);
                            St::Operand { neg: op != Op::Union }
                        }
                        None => {
                            self.reduce(0)?;
                            let level = self.levels.pop().ok_or(ParseError::Syntax)?;
                            let [r] = level.vals.as_slice() else { return Err(ParseError::Syntax) };
                            let r = *r;
                            let close = match level.open {
                                Open::Top => b'\0',
                                Open::Paren | Open::Arg { .. } => b')',
                                Open::FilterPred { .. } | Open::StepPred { .. } => b']',
                            };
                            match (level.open, self.bump()) {
                                (Open::Top, Tok::End) => {
                                    self.prog.root = r;
                                    return Ok(self.prog);
                                }
                                (Open::Arg { name, mut args }, Tok::Punct(b',')) => {
                                    args.push(r);
                                    self.levels.push(Level::new(Open::Arg { name, args }));
                                    St::Operand { neg: true }
                                }
                                (_, t) if t != Tok::Punct(close) => return Err(ParseError::Syntax),
                                (Open::Paren, _) => St::FilterTail { prim: r, preds: Vec::new() },
                                (Open::Arg { name, mut args }, _) => {
                                    args.push(r);
                                    St::FilterTail { prim: self.call(&name, args)?, preds: Vec::new() }
                                }
                                (Open::FilterPred { prim, mut preds }, _) => {
                                    preds.push(r);
                                    St::FilterTail { prim, preds }
                                }
                                (Open::StepPred { owner, path, mut step }, _) => {
                                    step.preds.push(r);
                                    St::StepPreds { owner, path, step }
                                }
                                (Open::Top, _) => return Err(ParseError::Syntax),
                            }
                        }
                    }
                }
            };
        }
    }

    /// Начало операнда: унарный минус, первичное выражение или путь.
    fn operand(&mut self, neg: bool) -> PResult<St> {
        Ok(match self.peek() {
            Tok::Minus if neg => {
                self.pos += 1;
                self.level()?.ops.push(Op::Neg);
                St::Operand { neg: true }
            }
            Tok::Var | Tok::Literal(_) | Tok::Number(_) => {
                let e = match self.bump() {
                    Tok::Literal(s) => Expr::Str(s),
                    Tok::Number(s) => Expr::Num(s.parse().unwrap_or(0.0)),
                    _ => Expr::Var,
                };
                St::FilterTail { prim: self.prog.add(e), preds: Vec::new() }
            }
            Tok::Punct(b'(') => {
                self.pos += 1;
                self.levels.push(Level::new(Open::Paren));
                St::Operand { neg: true }
            }
            Tok::FunctionName(_) => {
                let Tok::FunctionName(name) = self.bump() else { return Err(ParseError::Syntax) };
                self.expect(b'(')?;
                if *self.peek() == Tok::Punct(b')') {
                    self.pos += 1;
                    St::FilterTail { prim: self.call(&name, Vec::new())?, preds: Vec::new() }
                } else {
                    self.levels.push(Level::new(Open::Arg { name, args: Vec::new() }));
                    St::Operand { neg: true }
                }
            }
            Tok::Punct(b'/') => {
                self.pos += 1;
                let path = LocPath { absolute: true, steps: Vec::new() };
                if Self::step_start(self.peek()) {
                    self.step_head(Owner::Plain, path)?
                } else {
                    let id = self.prog.add(Expr::Path(path));
                    self.operand_done(id)?
                }
            }
            Tok::SlashSlash => {
                self.pos += 1;
                let mut path = LocPath { absolute: true, steps: Vec::new() };
                path.append(Step::descendant_or_self(), &self.prog);
                self.step_head(Owner::Plain, path)?
            }
            _ => self.step_head(Owner::Plain, LocPath::default())?,
        })
    }

    /// Предикаты первичного выражения и хвост `/ RelativeLocationPath`.
    fn filter_tail(&mut self, prim: Id, preds: Vec<Id>) -> PResult<St> {
        if *self.peek() == Tok::Punct(b'[') {
            self.pos += 1;
            self.levels.push(Level::new(Open::FilterPred { prim, preds }));
            return Ok(St::Operand { neg: true });
        }
        let f = if preds.is_empty() { prim } else { self.prog.add(Expr::Filter(prim, preds)) };
        // Blink: путь после фильтра помечается абсолютным (`SetAbsolute(true)`).
        let mut path = LocPath { absolute: true, steps: Vec::new() };
        match self.peek() {
            Tok::Punct(b'/') => {
                self.pos += 1;
                self.step_head(Owner::Filter(f), path)
            }
            Tok::SlashSlash => {
                self.pos += 1;
                path.append(Step::descendant_or_self(), &self.prog);
                self.step_head(Owner::Filter(f), path)
            }
            _ => self.operand_done(f),
        }
    }

    fn step_start(t: &Tok) -> bool {
        matches!(
            t,
            Tok::NameTest(_) | Tok::NodeType(_) | Tok::Pi | Tok::Axis(_) | Tok::Punct(b'@' | b'.') | Tok::DotDot
        )
    }

    /// Ось и проверка шага (`.` и `..` — без предикатов).
    fn step_head(&mut self, owner: Owner, mut path: LocPath) -> PResult<St> {
        let (axis, t) = match self.bump() {
            Tok::Punct(b'.') => {
                path.append(Step::new(Axis::Itself, NodeTest::Any, Vec::new()), &self.prog);
                return Ok(St::AfterStep { owner, path });
            }
            Tok::DotDot => {
                path.append(Step::new(Axis::Parent, NodeTest::Any, Vec::new()), &self.prog);
                return Ok(St::AfterStep { owner, path });
            }
            Tok::Axis(a) => (a, self.bump()),
            Tok::Punct(b'@') => (Axis::Attribute, self.bump()),
            t => (Axis::Child, t),
        };
        let test = match t {
            Tok::NodeType(_) | Tok::Pi => PendingTest::Ready(self.node_type_test(t)?),
            Tok::NameTest(name) => PendingTest::Name(name),
            _ => return Err(ParseError::Syntax),
        };
        Ok(St::StepPreds { owner, path, step: PendingStep { axis, test, preds: Vec::new() } })
    }

    fn step_preds(&mut self, owner: Owner, mut path: LocPath, step: PendingStep) -> PResult<St> {
        if *self.peek() == Tok::Punct(b'[') {
            self.pos += 1;
            self.levels.push(Level::new(Open::StepPred { owner, path, step }));
            return Ok(St::Operand { neg: true });
        }
        let test = match step.test {
            PendingTest::Ready(t) => t,
            PendingTest::Name(name) => self.expand(&name)?,
        };
        path.append(Step::new(step.axis, test, step.preds), &self.prog);
        Ok(St::AfterStep { owner, path })
    }

    fn node_type_test(&mut self, t: Tok) -> PResult<NodeTest> {
        self.expect(b'(')?;
        let test = match t {
            Tok::NodeType(n) => match n.as_str() {
                "node" => NodeTest::Any,
                "text" => NodeTest::Text,
                _ => NodeTest::Comment,
            },
            _ => match self.peek().clone() {
                Tok::Literal(s) => {
                    self.pos += 1;
                    // Blink `StripWhiteSpace` (пробелы Unicode по краям).
                    NodeTest::Pi(s.trim_matches(is_strip_space).to_owned())
                }
                _ => NodeTest::Pi(String::new()),
            },
        };
        self.expect(b')')?;
        Ok(test)
    }

    /// Blink `ExpandQName`.
    fn expand(&mut self, qname: &str) -> PResult<NodeTest> {
        match qname.split_once(':') {
            Some((prefix, local)) => match (self.resolve)(prefix) {
                Some(ns) => Ok(NodeTest::Name { local: local.to_owned(), ns: Some(ns) }),
                None => Err(ParseError::Namespace),
            },
            None => Ok(NodeTest::Name { local: qname.to_owned(), ns: None }),
        }
    }
}

/// Пробел Unicode для Blink `StripWhiteSpace` (`IsSpaceOrNewline`).
fn is_strip_space(c: char) -> bool {
    let u = c as u32;
    if u <= 0x7F {
        return matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r');
    }
    // Двунаправленный класс WS.
    matches!(u, 0x1680 | 0x2000..=0x200A | 0x2028 | 0x205F | 0x3000)
}

/// Разбор выражения: лексемы — заранее (лексер Blink зависит лишь от предыдущей лексемы).
fn parse(source: &str, resolve: &mut dyn FnMut(&str) -> Option<String>) -> PResult<Program> {
    let mut lx = Lexer { data: source.encode_utf16().collect(), pos: 0, last: None };
    let mut toks = Vec::new();
    loop {
        let t = lx.next();
        let stop = matches!(t, Tok::End | Tok::Error);
        toks.push(t);
        if stop {
            break;
        }
    }
    Parser { toks, pos: 0, resolve, prog: Program::default(), levels: Vec::new() }.statement()
}

/// Blink `XPathExpression::CreateExpression` → исключение разбора.
fn parse_error(source: &str, e: ParseError) -> Error {
    match e {
        ParseError::Namespace => {
            dom_err("NamespaceError", format!("The string '{source}' contains unresolvable namespaces."))
        }
        ParseError::Syntax => {
            dom_err("SyntaxError", format!("The string '{source}' is not a valid XPath expression."))
        }
    }
}

// ---- значения ----

/// Множество узлов (Blink `NodeSet`). Узлы держат корни `Root` (как `Member` в куче у Blink):
/// `Gc` в контейнерах вне `untra-js` запрещены воротами `lint` (ADR 014).
#[derive(Default)]
struct NodeSet(Vec<Root<Node>>);

impl NodeSet {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn push(&mut self, n: Gc<'_, Node>) {
        self.0.push(Root::new(n));
    }

    fn at<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Gc<'s, Node> {
        self.0[i].get(cx)
    }

    fn append(&mut self, other: NodeSet) {
        self.0.extend(other.0);
    }
}

enum Value {
    Set(NodeSet),
    Bool(bool),
    Num(f64),
    Str(String),
}

const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

fn ns_of(q: &QualName) -> Option<String> {
    if q.ns == ns!() { None } else { Some(q.ns.to_string()) }
}

fn attr_name(n: &Node) -> Option<&QualName> {
    match n.kind() {
        NodeKind::Attr { name } => Some(name),
        _ => None,
    }
}

/// Blink `IsValidContextNode`.
fn valid_context(n: &Node) -> bool {
    !matches!(n.kind(), NodeKind::Fragment | NodeKind::Doctype { .. })
}

/// Blink `String::Number(double)` (`ToStringWithFixedPrecision(6)`): ECMAScript
/// `ToPrecision(6)` с округлением половины от нуля и снятием хвостовых нулей без показателя.
pub(crate) fn number_to_string(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v == 0.0 {
        return "0".into();
    }
    if v.is_infinite() {
        return if v < 0.0 { "-Infinity".into() } else { "Infinity".into() };
    }
    // Точное десятичное разложение (у double не больше 767 значащих цифр).
    let exact = format!("{:.767e}", v.abs());
    let (mant, exp) = exact.split_once('e').unwrap_or((&exact, "0"));
    let mut e: i32 = exp.parse().unwrap_or(0);
    let all: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).collect();
    let mut digits: Vec<u8> = all[..6].to_vec();
    if all[6] >= b'5' {
        let mut i = 6;
        loop {
            if i == 0 {
                digits.insert(0, b'1');
                digits.pop();
                e += 1;
                break;
            }
            i -= 1;
            if digits[i] == b'9' {
                digits[i] = b'0';
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let d = String::from_utf8(digits).unwrap_or_default();
    let sign = if v < 0.0 { "-" } else { "" };
    if !(-6..6).contains(&e) {
        let es = if e < 0 { '-' } else { '+' };
        return format!("{sign}{}.{}e{es}{}", &d[..1], &d[1..], e.unsigned_abs());
    }
    let s = if e >= 0 {
        let int = (e + 1) as usize;
        if int == 6 { d } else { format!("{}.{}", &d[..int], &d[int..]) }
    } else {
        format!("0.{}{}", "0".repeat((-e - 1) as usize), d)
    };
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s };
    format!("{sign}{s}")
}

/// Пробел для Blink `SimplifyWhiteSpace` по умолчанию (`IsSpaceOrNewline`).
fn is_space_or_newline(c: char) -> bool {
    is_strip_space(c)
}

/// Blink `Value::ToNumber` строки.
fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_space_or_newline);
    // После `SimplifyWhiteSpace` внутренний пробел остаётся одним — тоже не цифра.
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-') {
        return f64::NAN;
    }
    t.parse().unwrap_or(f64::NAN)
}

/// Blink `FunRound::Round`.
fn round(v: f64) -> f64 {
    if v.is_finite() {
        if v.is_sign_negative() && v >= -0.5 { -0.0 } else { (v + 0.5).floor() }
    } else {
        v
    }
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

// --- узлы и значения ---

fn is_html_doc<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    doc_of(cx, n).is_some_and(|d| d.doc_type() == DocType::Html)
}

/// Blink `xpath::StringValue`.
fn string_value<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> String {
    match n.kind() {
        NodeKind::Attr { .. } => attr_value(cx, n),
        NodeKind::Pi { .. } | NodeKind::Comment | NodeKind::Text | NodeKind::CData => n.data(cx),
        _ => {
            if n.parent(cx).is_some() && !n.is_element() {
                return String::new();
            }
            // Обход поддерева — во вложенной области: ссылки не копятся у вызывающего.
            let root = Root::new(n);
            untra_js::nested(cx, |cx| {
                let n = root.get(cx);
                let mut out = String::new();
                let mut cur = crate::node::next_in_tree(cx, n, n);
                while let Some(c) = cur {
                    if c.is_text() {
                        out.push_str(&c.data(cx));
                    }
                    cur = crate::node::next_in_tree(cx, c, n);
                }
                out
            })
        }
    }
}

/// Строковые значения узлов множества (во вложенной области: ссылки не копятся).
fn string_values(cx: &mut Scope<'_, '_>, set: &NodeSet) -> Vec<String> {
    untra_js::nested(cx, |cx| {
        (0..set.len())
            .map(|j| {
                let n = set.at(cx, j);
                string_value(cx, n)
            })
            .collect()
    })
}

/// Blink `NodeSet::Sort`.
fn sort(cx: &mut Scope<'_, '_>, nodes: &mut NodeSet) {
    if nodes.len() > 1 {
        *nodes = sorted(cx, nodes);
    }
}

/// Blink `NodeSet::FirstNode`.
fn first<'s>(cx: &mut Scope<'s, '_>, nodes: &NodeSet) -> Option<Gc<'s, Node>> {
    match nodes.len() {
        0 => None,
        1 => Some(nodes.at(cx, 0)),
        _ => Some(sorted(cx, nodes).at(cx, 0)),
    }
}

fn to_bool(v: &Value) -> bool {
    match v {
        Value::Set(s) => !s.is_empty(),
        Value::Bool(b) => *b,
        Value::Num(n) => *n != 0.0 && !n.is_nan(),
        Value::Str(s) => !s.is_empty(),
    }
}

fn string_of(cx: &mut Scope<'_, '_>, v: &Value) -> String {
    match v {
        Value::Set(s) => untra_js::nested(cx, |cx| match first(cx, s) {
            Some(n) => string_value(cx, n),
            None => String::new(),
        }),
        Value::Str(s) => s.clone(),
        Value::Num(n) => number_to_string(*n),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
    }
}

fn number_of(cx: &mut Scope<'_, '_>, v: &Value) -> f64 {
    match v {
        Value::Set(_) => string_to_number(&string_of(cx, v)),
        Value::Num(n) => *n,
        Value::Str(s) => string_to_number(s),
        Value::Bool(b) => f64::from(u8::from(*b)),
    }
}

/// Сравнение без множеств узлов (Blink `EqTestOp::Compare` для скаляров).
fn compare_scalars(cx: &mut Scope<'_, '_>, op: CmpOp, l: &Value, r: &Value) -> bool {
    match op {
        CmpOp::Eq | CmpOp::Ne => {
            let equal = if matches!(l, Value::Bool(_)) || matches!(r, Value::Bool(_)) {
                to_bool(l) == to_bool(r)
            } else if matches!(l, Value::Num(_)) || matches!(r, Value::Num(_)) {
                number_of(cx, l) == number_of(cx, r)
            } else {
                string_of(cx, l) == string_of(cx, r)
            };
            if op == CmpOp::Eq { equal } else { !equal }
        }
        CmpOp::Gt => number_of(cx, l) > number_of(cx, r),
        CmpOp::Ge => number_of(cx, l) >= number_of(cx, r),
        CmpOp::Lt => number_of(cx, l) < number_of(cx, r),
        CmpOp::Le => number_of(cx, l) <= number_of(cx, r),
    }
}

/// Blink `EqTestOp::Compare`: множество сравнивается строковыми значениями узлов (они
/// снимаются один раз на множество — у Blink на каждую пару, итог тот же).
fn compare(cx: &mut Scope<'_, '_>, op: CmpOp, l: &Value, r: &Value) -> bool {
    let set_item = |s: String, other: &Value| match other {
        Value::Num(_) => Value::Num(string_to_number(&s)),
        _ => Value::Str(s),
    };
    match (l, r) {
        (Value::Set(ls), Value::Set(rs)) => {
            let rs = string_values(cx, rs);
            if rs.is_empty() {
                return false;
            }
            for a in string_values(cx, ls) {
                let a = Value::Str(a);
                if rs.iter().any(|b| compare_scalars(cx, op, &a, &Value::Str(b.clone()))) {
                    return true;
                }
            }
            false
        }
        (Value::Set(_), Value::Bool(_)) => compare_scalars(cx, op, &Value::Bool(to_bool(l)), r),
        (Value::Set(ls), _) => {
            string_values(cx, ls).into_iter().any(|s| compare_scalars(cx, op, &set_item(s, r), r))
        }
        (Value::Bool(_), Value::Set(_)) => compare_scalars(cx, op, l, &Value::Bool(to_bool(r))),
        (_, Value::Set(rs)) => {
            string_values(cx, rs).into_iter().any(|s| compare_scalars(cx, op, l, &set_item(s, l)))
        }
        _ => compare_scalars(cx, op, l, r),
    }
}

/// Blink `NodeMatchesBasicTest`.
fn basic_test<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, axis: Axis, test: &NodeTest) -> bool {
    match test {
        NodeTest::Text => n.is_text(),
        NodeTest::Comment => matches!(n.kind(), NodeKind::Comment),
        NodeTest::Pi(name) => {
            matches!(n.kind(), NodeKind::Pi { target } if name.is_empty() || target == name)
        }
        NodeTest::Any => true,
        NodeTest::Name { local, ns } => {
            if axis == Axis::Attribute {
                let Some(q) = attr_name(&n) else { return false };
                let ans = ns_of(q);
                if ans.as_deref() == Some(XMLNS_NS) {
                    return false;
                }
                if local == "*" {
                    return ns.as_deref().is_none_or(str::is_empty) || ans == *ns;
                }
                let owner = n.owner_element(cx);
                if ns.is_none()
                    && ans.is_none()
                    && owner.is_some_and(|o| o.is_html_element_any_ns())
                    && is_html_doc(cx, n)
                {
                    return str::eq_ignore_ascii_case(&q.local, local);
                }
                return &*q.local == local.as_str() && ans == *ns;
            }
            let Some(q) = n.qual_name() else { return false };
            let ens = ns_of(q);
            if local == "*" {
                return ns.as_deref().is_none_or(str::is_empty) || *ns == ens;
            }
            if is_html_doc(cx, n) {
                if n.is_html_element_any_ns() {
                    return str::eq_ignore_ascii_case(&q.local, local) && (ns.is_none() || *ns == ens);
                }
                return &*q.local == local.as_str() && *ns == ens && ns.is_some();
            }
            &*q.local == local.as_str() && *ns == ens
        }
    }
}

/// Blink `NodeTraversal::Previous`.
fn previous<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(mut p) = n.prev_sibling(cx) {
        while let Some(l) = p.last_child(cx) {
            p = l;
        }
        return Some(p);
    }
    n.parent(cx)
}

fn push_if<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, step: &Step, out: &mut NodeSet) {
    if basic_test(cx, n, step.axis, &step.test) {
        out.push(n);
    }
}

fn push_descendants<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, step: &Step, out: &mut NodeSet) {
    let mut cur = crate::node::next_in_tree(cx, root, root);
    while let Some(n) = cur {
        push_if(cx, n, step, out);
        cur = crate::node::next_in_tree(cx, n, root);
    }
}

/// Узлы оси, прошедшие проверку шага (Blink `Step::NodesInAxis` с `NodeMatchesBasicTest`;
/// слитые предикаты — потом, по порядку узлов). Обход — во вложенной области: ссылки,
/// полученные по пути, не копятся в стеке корней.
fn nodes_in_axis(cx: &mut Scope<'_, '_>, step: &Step, context: &Root<Node>) -> NodeSet {
    untra_js::nested(cx, |cx| {
        let context = context.get(cx);
        let mut out = NodeSet::default();
        let owner = context.owner_element(cx);
        match step.axis {
            Axis::Child => {
                if !context.is_attr() {
                    let mut cur = context.first_child(cx);
                    while let Some(n) = cur {
                        push_if(cx, n, step, &mut out);
                        cur = n.next_sibling(cx);
                    }
                }
            }
            Axis::Descendant => {
                if !context.is_attr() {
                    push_descendants(cx, context, step, &mut out);
                }
            }
            Axis::Parent => {
                let p = if context.is_attr() { owner } else { context.parent(cx) };
                if let Some(p) = p {
                    push_if(cx, p, step, &mut out);
                }
            }
            Axis::Ancestor | Axis::AncestorOrSelf => {
                if step.axis == Axis::AncestorOrSelf {
                    push_if(cx, context, step, &mut out);
                }
                let mut n = context;
                if let Some(o) = owner {
                    n = o;
                    push_if(cx, n, step, &mut out);
                }
                let mut cur = n.parent(cx);
                while let Some(p) = cur {
                    push_if(cx, p, step, &mut out);
                    cur = p.parent(cx);
                }
            }
            Axis::FollowingSibling | Axis::PrecedingSibling => {
                if !context.is_attr() {
                    let next = step.axis == Axis::FollowingSibling;
                    let mut cur = if next { context.next_sibling(cx) } else { context.prev_sibling(cx) };
                    while let Some(n) = cur {
                        push_if(cx, n, step, &mut out);
                        cur = if next { n.next_sibling(cx) } else { n.prev_sibling(cx) };
                    }
                }
            }
            Axis::Following => {
                if let Some(o) = owner {
                    let root = root_of(cx, o);
                    let mut cur = crate::node::next_in_tree(cx, o, root);
                    while let Some(n) = cur {
                        push_if(cx, n, step, &mut out);
                        cur = crate::node::next_in_tree(cx, n, root);
                    }
                } else {
                    let mut p = context;
                    while let Some(parent) = p.parent(cx) {
                        let mut sib = p.next_sibling(cx);
                        while let Some(n) = sib {
                            push_if(cx, n, step, &mut out);
                            push_descendants(cx, n, step, &mut out);
                            sib = n.next_sibling(cx);
                        }
                        p = parent;
                    }
                }
            }
            Axis::Preceding => {
                let mut n = owner.unwrap_or(context);
                while let Some(parent) = n.parent(cx) {
                    let mut cur = previous(cx, n);
                    while let Some(p) = cur {
                        if Gc::ptr_eq(p, parent) {
                            break;
                        }
                        push_if(cx, p, step, &mut out);
                        cur = previous(cx, p);
                    }
                    n = parent;
                }
            }
            Axis::Attribute => {
                if !context.is_element() {
                    return out;
                }
                if let NodeTest::Name { local, ns } = &step.test
                    && local != "*"
                {
                    let i = match ns {
                        None => find_attr(cx, context, local),
                        Some(ns) => find_by_ns(cx, context, Some(ns), local),
                    };
                    if let Some(i) = i {
                        let q = context.with_attrs(cx, |a| a[i].name.clone());
                        if ns_of(&q).as_deref() != Some(XMLNS_NS) {
                            let a = attr_node_for(cx, context, &q);
                            push_if(cx, a, step, &mut out);
                        }
                    }
                    return out;
                }
                let names: Vec<QualName> = context.with_attrs(cx, |a| a.iter().map(|x| x.name.clone()).collect());
                for q in names {
                    let a = attr_node_for(cx, context, &q);
                    push_if(cx, a, step, &mut out);
                }
            }
            Axis::Namespace => {}
            Axis::Itself => push_if(cx, context, step, &mut out),
            Axis::DescendantOrSelf => {
                push_if(cx, context, step, &mut out);
                if !context.is_attr() {
                    push_descendants(cx, context, step, &mut out);
                }
            }
        }
        out
    })
}

// --- вычисление: явный стек кадров ---

/// Blink `xpath::EvaluationContext` в слоте машины. Слоты живут стеком вместе с кадрами:
/// копия контекста (`EvaluationContext cloned = context`) — новый слот кадра, ссылка на
/// контекст (`Evaluate(context)`) — номер слота родителя.
struct CtxSlot {
    node: Root<Node>,
    size: usize,
    position: usize,
}

/// Чей ряд предикатов отбирает узлы.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PredMode {
    /// Слитые предикаты шага (Blink `NodeMatches`): узел за узлом, до первого ложного.
    Merged,
    /// Остальные предикаты шага (Blink `Step::Evaluate`).
    Step,
    /// Предикаты фильтра (Blink `Filter::Evaluate`: размер и позиция — до перебора).
    Filter,
}

struct Preds<'p> {
    preds: &'p [Id],
    mode: PredMode,
    c: usize,
    nodes: NodeSet,
    kept: NodeSet,
    /// Номер предиката.
    i: usize,
    /// Номер узла.
    j: usize,
    /// Ждём значение предиката `i` для узла `j`.
    pending: bool,
}

enum Frame<'p> {
    /// Выражение `e` в контексте `c`: `st` — шаг, `aux` — слот копии контекста, `base` —
    /// высота стека слотов при входе (сброс на выходе).
    Expr { e: Id, c: usize, st: usize, aux: usize, base: usize },
    /// Blink `LocationPath::Evaluate(context, nodes)`: шаг `i`, входной узел `j`.
    Steps { path: &'p LocPath, c: usize, i: usize, input: NodeSet, j: usize, out: NodeSet, phase: u8 },
    Preds(Box<Preds<'p>>),
}

/// Вычислитель: кадры, значения и контексты — в куче; ссылки `Gc` берутся во вложенных
/// областях пачки шагов и не копятся в стеке корней вызова.
struct Machine<'p> {
    prog: &'p Program,
    frames: Vec<Frame<'p>>,
    values: Vec<Value>,
    ctxs: Vec<CtxSlot>,
    /// Blink `had_type_conversion_error`.
    err: bool,
}

/// Шагов машины на одну вложенную область.
const BATCH: usize = 16;

impl<'p> Machine<'p> {
    fn run(cx: &mut Scope<'_, '_>, prog: &'p Program, context: Gc<'_, Node>) -> (Value, bool) {
        let mut m = Machine {
            prog,
            frames: Vec::new(),
            values: Vec::new(),
            ctxs: vec![CtxSlot { node: Root::new(context), size: 1, position: 1 }],
            err: false,
        };
        m.eval(prog.root, 0);
        while !m.frames.is_empty() {
            untra_js::nested(cx, |cx| {
                for _ in 0..BATCH {
                    let Some(f) = m.frames.pop() else { break };
                    m.advance(cx, f);
                }
            });
        }
        let v = m.values.pop().unwrap_or(Value::Bool(false));
        (v, m.err)
    }

    fn eval(&mut self, e: Id, c: usize) {
        self.frames.push(Frame::Expr { e, c, st: 0, aux: 0, base: self.ctxs.len() });
    }

    fn copy_ctx(&mut self, c: usize) -> usize {
        let s = &self.ctxs[c];
        let slot = CtxSlot { node: s.node.clone(), size: s.size, position: s.position };
        self.ctxs.push(slot);
        self.ctxs.len() - 1
    }

    fn pop(&mut self) -> Value {
        self.values.pop().unwrap_or(Value::Bool(false))
    }

    fn finish(&mut self, base: usize, v: Value) {
        self.ctxs.truncate(base);
        self.values.push(v);
    }

    /// Blink `Value::ToNodeSet(&context)` / `ModifiableNodeSet`: не множество — ошибка.
    fn take_set(&mut self, v: Value) -> NodeSet {
        match v {
            Value::Set(s) => s,
            _ => {
                self.err = true;
                NodeSet::default()
            }
        }
    }

    fn advance(&mut self, cx: &mut Scope<'_, '_>, f: Frame<'p>) {
        match f {
            Frame::Expr { e, c, st, aux, base } => self.expr(cx, e, c, st, aux, base),
            Frame::Steps { path, c, i, input, j, out, phase } => self.steps(cx, path, c, i, input, j, out, phase),
            Frame::Preds(p) => self.preds(p),
        }
    }

    fn resume(&mut self, e: Id, c: usize, st: usize, aux: usize, base: usize) {
        self.frames.push(Frame::Expr { e, c, st, aux, base });
    }

    fn expr(&mut self, cx: &mut Scope<'_, '_>, e: Id, c: usize, st: usize, aux: usize, base: usize) {
        let prog = self.prog;
        match prog.get(e) {
            Expr::Num(n) => self.finish(base, Value::Num(*n)),
            Expr::Str(s) => self.finish(base, Value::Str(s.clone())),
            Expr::Var => self.finish(base, Value::Str(String::new())),
            Expr::Neg(a) => {
                if st == 0 {
                    self.resume(e, c, 1, aux, base);
                    self.eval(*a, c);
                } else {
                    let v = self.pop();
                    let n = number_of(cx, &v);
                    self.finish(base, Value::Num(-n));
                }
            }
            Expr::Arith(_, a, b)
            | Expr::Cmp(_, a, b)
            | Expr::And(a, b)
            | Expr::Or(a, b)
            | Expr::Union(a, b) => match st {
                0 => {
                    // Правая часть — в копии контекста, снятой до левой.
                    let c2 = self.copy_ctx(c);
                    self.resume(e, c, 1, c2, base);
                    self.eval(*a, c);
                }
                1 => {
                    if let Expr::And(..) | Expr::Or(..) = prog.get(e) {
                        let short = matches!(prog.get(e), Expr::Or(..));
                        let l = self.pop();
                        let l = to_bool(&l);
                        if l == short {
                            self.finish(base, Value::Bool(l));
                            return;
                        }
                    }
                    self.resume(e, c, 2, aux, base);
                    self.eval(*b, aux);
                }
                _ => {
                    let r = self.pop();
                    let v = match prog.get(e) {
                        Expr::And(..) | Expr::Or(..) => Value::Bool(to_bool(&r)),
                        Expr::Arith(op, ..) => {
                            let l = self.pop();
                            let (l, r) = (number_of(cx, &l), number_of(cx, &r));
                            Value::Num(match op {
                                ArOp::Add => l + r,
                                ArOp::Sub => l - r,
                                ArOp::Mul => l * r,
                                ArOp::Div => l / r,
                                ArOp::Mod => l % r,
                            })
                        }
                        Expr::Cmp(op, ..) => {
                            let l = self.pop();
                            Value::Bool(compare(cx, *op, &l, &r))
                        }
                        _ => {
                            let l = self.pop();
                            let mut set = self.take_set(l);
                            let rs = self.take_set(r);
                            set.append(rs);
                            dedup(cx, &mut set);
                            Value::Set(set)
                        }
                    };
                    self.finish(base, v);
                }
            },
            Expr::Call(f, args) => self.call(cx, e, *f, args, c, st, aux, base),
            Expr::Path(p) => {
                if st == 0 {
                    let c2 = self.copy_ctx(c);
                    let mut context = self.ctxs[c2].node.clone();
                    let n = context.get(cx);
                    if p.absolute && !n.is_document() && !n.is_attr() {
                        // Blink: подключённый — его документ, иначе `HighestAncestorOrSelf`
                        // (у `Attr` предков нет — он сам).
                        context = Root::new(root_of(cx, n));
                    }
                    self.resume(e, c, 1, c2, base);
                    self.frames.push(Frame::Steps {
                        path: p,
                        c: c2,
                        i: 0,
                        input: NodeSet(vec![context]),
                        j: 0,
                        out: NodeSet::default(),
                        phase: 0,
                    });
                } else {
                    let v = self.pop();
                    self.finish(base, v);
                }
            }
            Expr::Filter(p, preds) => match st {
                0 => {
                    self.resume(e, c, 1, aux, base);
                    self.eval(*p, c);
                }
                1 => {
                    let v = self.pop();
                    let mut nodes = self.take_set(v);
                    sort(cx, &mut nodes);
                    self.resume(e, c, 2, aux, base);
                    self.frames.push(Frame::Preds(Box::new(Preds {
                        preds,
                        mode: PredMode::Filter,
                        c,
                        nodes,
                        kept: NodeSet::default(),
                        i: 0,
                        j: 0,
                        pending: false,
                    })));
                }
                _ => {
                    let v = self.pop();
                    self.finish(base, v);
                }
            },
            Expr::FilterPath(f, p) => match st {
                0 => {
                    self.resume(e, c, 1, aux, base);
                    self.eval(*f, c);
                }
                1 => {
                    let v = self.pop();
                    let input = self.take_set(v);
                    self.resume(e, c, 2, aux, base);
                    self.frames.push(Frame::Steps {
                        path: p,
                        c,
                        i: 0,
                        input,
                        j: 0,
                        out: NodeSet::default(),
                        phase: 0,
                    });
                }
                _ => {
                    let v = self.pop();
                    self.finish(base, v);
                }
            },
        }
    }

    /// Шаги пути: узлы оси, слитые предикаты, остальные предикаты, удаление повторов.
    #[allow(clippy::too_many_arguments)]
    fn steps(
        &mut self,
        cx: &mut Scope<'_, '_>,
        path: &'p LocPath,
        c: usize,
        mut i: usize,
        mut input: NodeSet,
        mut j: usize,
        mut out: NodeSet,
        mut phase: u8,
    ) {
        let Some(step) = path.steps.get(i) else {
            self.values.push(Value::Set(input));
            return;
        };
        match phase {
            0 => {
                if j == input.len() {
                    // Узлы одной оси от одного узла не повторяются.
                    if input.len() > 1 {
                        dedup(cx, &mut out);
                    }
                    input = std::mem::take(&mut out);
                    i += 1;
                    j = 0;
                } else {
                    // Blink `Step::Evaluate`: позиция с нуля, `NodeMatches` считает её по узлам
                    // оси, прошедшим проверку, и ставит узел контекста перед слитым предикатом.
                    let found = nodes_in_axis(cx, step, &input.0[j]);
                    let slot = &mut self.ctxs[c];
                    slot.position = found.len();
                    if !step.merged.is_empty()
                        && let Some(last) = found.0.last()
                    {
                        slot.node = last.clone();
                    }
                    phase = 1;
                    if step.merged.is_empty() || found.is_empty() {
                        self.values.push(Value::Set(found));
                    } else {
                        self.frames.push(Frame::Steps { path, c, i, input, j, out, phase });
                        self.frames.push(Frame::Preds(Box::new(Preds {
                            preds: &step.merged,
                            mode: PredMode::Merged,
                            c,
                            nodes: found,
                            kept: NodeSet::default(),
                            i: 0,
                            j: 0,
                            pending: false,
                        })));
                        return;
                    }
                }
            }
            1 => {
                let v = self.pop();
                let nodes = self.take_set(v);
                if step.predicates.is_empty() || nodes.is_empty() {
                    out.append(nodes);
                    j += 1;
                    phase = 0;
                } else {
                    self.frames.push(Frame::Steps { path, c, i, input, j, out, phase: 2 });
                    self.frames.push(Frame::Preds(Box::new(Preds {
                        preds: &step.predicates,
                        mode: PredMode::Step,
                        c,
                        nodes,
                        kept: NodeSet::default(),
                        i: 0,
                        j: 0,
                        pending: false,
                    })));
                    return;
                }
            }
            _ => {
                let v = self.pop();
                let nodes = self.take_set(v);
                out.append(nodes);
                j += 1;
                phase = 0;
            }
        }
        self.frames.push(Frame::Steps { path, c, i, input, j, out, phase });
    }

    /// Отбор узлов предикатами (Blink `Predicate::Evaluate`: число — сравнение с позицией).
    fn preds(&mut self, mut p: Box<Preds<'p>>) {
        if p.pending {
            p.pending = false;
            let v = self.pop();
            // Слот копии контекста предиката — последний.
            self.ctxs.pop();
            let ok = match v {
                Value::Num(n) => (p.j + 1) as f64 == n,
                v => to_bool(&v),
            };
            if p.mode == PredMode::Merged {
                if ok && p.i + 1 < p.preds.len() {
                    p.i += 1;
                } else {
                    if ok {
                        let n = p.nodes.0[p.j].clone();
                        p.kept.0.push(n);
                    }
                    p.i = 0;
                    p.j += 1;
                }
            } else {
                if ok {
                    let n = p.nodes.0[p.j].clone();
                    p.kept.0.push(n);
                }
                p.j += 1;
                if p.j == p.nodes.len() {
                    p.nodes = std::mem::take(&mut p.kept);
                    p.i += 1;
                    p.j = 0;
                }
            }
        }
        if p.mode == PredMode::Merged {
            if p.j == p.nodes.len() {
                self.values.push(Value::Set(std::mem::take(&mut p.kept)));
                return;
            }
        } else {
            loop {
                if p.i == p.preds.len() {
                    self.values.push(Value::Set(std::mem::take(&mut p.nodes)));
                    return;
                }
                if p.j == 0 && p.mode == PredMode::Filter {
                    let slot = &mut self.ctxs[p.c];
                    slot.size = p.nodes.len();
                    slot.position = 0;
                }
                if p.j < p.nodes.len() {
                    break;
                }
                p.i += 1;
            }
        }
        let size = if p.mode == PredMode::Merged { self.ctxs[p.c].size } else { p.nodes.len() };
        let slot = &mut self.ctxs[p.c];
        slot.node = p.nodes.0[p.j].clone();
        slot.size = size;
        slot.position = p.j + 1;
        let copy = self.copy_ctx(p.c);
        let e = p.preds[p.i];
        p.pending = true;
        self.frames.push(Frame::Preds(p));
        self.frames.push(Frame::Expr { e, c: copy, st: 0, aux: 0, base: self.ctxs.len() });
    }

    // --- функции (Blink `xpath_functions.cc`) ---

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        cx: &mut Scope<'_, '_>,
        e: Id,
        f: Fun,
        args: &'p [Id],
        c: usize,
        st: usize,
        aux: usize,
        base: usize,
    ) {
        if st == 0 && !args.is_empty() {
            // Снимок контекста до первого аргумента: остальные аргументы — в его копиях.
            let snap = self.copy_ctx(c);
            self.resume(e, c, 1, snap, base);
            return;
        }
        if st >= 1 && st <= args.len() {
            let k = st - 1;
            let ctx = if k == 0 && f != Fun::Concat { c } else { self.copy_ctx(aux) };
            self.resume(e, c, st + 1, aux, base);
            self.eval(args[k], ctx);
            return;
        }
        let at = self.values.len() - args.len();
        let vals: Vec<Value> = self.values.drain(at..).collect();
        // Ссылки, взятые функцией (узлы `id()`, предки `lang()`…), — во вложенной области.
        let v = untra_js::nested(cx, |cx| self.apply(cx, f, &vals, c));
        self.finish(base, v);
    }

    fn apply<'s>(&mut self, cx: &mut Scope<'s, '_>, f: Fun, args: &[Value], c: usize) -> Value {
        let size = self.ctxs[c].size;
        let position = self.ctxs[c].position;
        // Узел контекста — после вычисления аргументов (Blink читает `context.node` после
        // `Arg(0)->Evaluate(context)`).
        let node = self.ctxs[c].node.get(cx);
        let node_or_arg = |cx: &mut Scope<'s, '_>| match args.first() {
            None => string_value(cx, node),
            Some(v) => string_of(cx, v),
        };
        match f {
            Fun::Last => Value::Num(size as f64),
            Fun::Position => Value::Num(position as f64),
            Fun::Count => match &args[0] {
                Value::Set(s) => Value::Num(s.len() as f64),
                _ => {
                    self.err = true;
                    Value::Num(0.0)
                }
            },
            Fun::Id => {
                let mut list = String::new();
                match &args[0] {
                    Value::Set(s) => {
                        for v in string_values(cx, s) {
                            list.push_str(&v);
                            list.push(' ');
                        }
                    }
                    v => list = string_of(cx, v),
                }
                let scope = doc_of(cx, node).unwrap_or_else(|| root_of(cx, node));
                let mut out = NodeSet::default();
                let scope = Root::new(scope);
                for id in list.split([' ', '\n', '\r', '\t']).filter(|s| !s.is_empty()) {
                    // Поиск обходит дерево — своя вложенная область на каждый идентификатор.
                    untra_js::nested(cx, |cx| {
                        let scope = scope.get(cx);
                        if let Some(el) = element_by_id(cx, scope, id) {
                            out.push(el);
                        }
                    });
                }
                dedup(cx, &mut out);
                Value::Set(out)
            }
            Fun::LocalName | Fun::NamespaceUri | Fun::Name => {
                let n = match args.first() {
                    None => Some(node),
                    Some(Value::Set(s)) => first(cx, s),
                    Some(_) => None,
                };
                let Some(n) = n else { return Value::Str(String::new()) };
                let (prefix, local, ns) = match n.kind() {
                    NodeKind::Element { name, .. } | NodeKind::Attr { name } => (
                        name.prefix.as_ref().map(|p| p.to_string()),
                        name.local.to_string(),
                        ns_of(name).unwrap_or_default(),
                    ),
                    NodeKind::Pi { target } => (None, target.clone(), String::new()),
                    _ => (None, String::new(), String::new()),
                };
                Value::Str(match f {
                    Fun::LocalName => local,
                    Fun::NamespaceUri => ns,
                    _ => match prefix {
                        Some(p) if !p.is_empty() => format!("{p}:{local}"),
                        _ => local,
                    },
                })
            }
            Fun::String => Value::Str(node_or_arg(cx)),
            Fun::Concat => {
                let mut out = String::new();
                for a in args {
                    out.push_str(&string_of(cx, a));
                }
                Value::Str(out)
            }
            Fun::StartsWith | Fun::Contains | Fun::SubstringBefore | Fun::SubstringAfter => {
                let s1 = string_of(cx, &args[0]);
                let s2 = string_of(cx, &args[1]);
                match f {
                    Fun::StartsWith => Value::Bool(s2.is_empty() || s1.starts_with(&s2)),
                    Fun::Contains => Value::Bool(s2.is_empty() || s1.contains(&s2)),
                    Fun::SubstringBefore => Value::Str(if s2.is_empty() {
                        String::new()
                    } else {
                        s1.find(&s2).map(|i| s1[..i].to_owned()).unwrap_or_default()
                    }),
                    _ => Value::Str(s1.find(&s2).map(|i| s1[i + s2.len()..].to_owned()).unwrap_or_default()),
                }
            }
            Fun::Substring => {
                let s = utf16(&string_of(cx, &args[0]));
                let pos = round(number_of(cx, &args[1]));
                let len = match args.get(2) {
                    Some(a) => round(number_of(cx, a)),
                    None => f64::INFINITY,
                };
                let max = s.len() as f64;
                let end = pos + len;
                let (from, to) = if pos.is_nan() || end.is_nan() {
                    (1, 1)
                } else {
                    let from = pos.clamp(1.0, max + 1.0);
                    let to = end.clamp(from, max + 1.0);
                    (from as usize, to as usize)
                };
                if to <= from {
                    return Value::Str(String::new());
                }
                Value::Str(String::from_utf16_lossy(&s[from - 1..to - 1]))
            }
            Fun::StringLength => Value::Num(utf16(&node_or_arg(cx)).len() as f64),
            Fun::NormalizeSpace => {
                let s = utf16(&node_or_arg(cx));
                let mut out: Vec<u16> = Vec::with_capacity(s.len());
                for word in s.split(|ch| is_xml_space(*ch)).filter(|w| !w.is_empty()) {
                    if !out.is_empty() {
                        out.push(u16::from(b' '));
                    }
                    out.extend_from_slice(word);
                }
                Value::Str(String::from_utf16_lossy(&out))
            }
            Fun::Translate => {
                let s1 = utf16(&string_of(cx, &args[0]));
                let s2 = utf16(&string_of(cx, &args[1]));
                let s3 = utf16(&string_of(cx, &args[2]));
                let mut out = Vec::with_capacity(s1.len());
                for ch in s1 {
                    match s2.iter().position(|x| *x == ch) {
                        None => out.push(ch),
                        Some(i) if i < s3.len() => out.push(s3[i]),
                        Some(_) => {}
                    }
                }
                Value::Str(String::from_utf16_lossy(&out))
            }
            Fun::Boolean | Fun::Not => {
                let b = to_bool(&args[0]);
                Value::Bool(if f == Fun::Not { !b } else { b })
            }
            Fun::True => Value::Bool(true),
            Fun::False => Value::Bool(false),
            Fun::Lang => {
                let lang = utf16(&string_of(cx, &args[0]));
                let mut cur = Some(node);
                let mut value = None;
                while let Some(n) = cur {
                    if n.is_element() {
                        value = n.with_attrs(cx, |a| {
                            a.iter().find(|x| x.name.ns == ns!(xml) && &*x.name.local == "lang").map(|x| x.value.clone())
                        });
                        if value.is_some() {
                            break;
                        }
                    }
                    cur = n.parent(cx);
                }
                let Some(value) = value else { return Value::Bool(false) };
                let v = utf16(&value);
                let starts = v.len() >= lang.len()
                    && v[..lang.len()].iter().zip(&lang).all(|(a, b)| ascii_lower(*a) == ascii_lower(*b));
                Value::Bool(starts && (lang.len() == v.len() || v[lang.len()] == u16::from(b'-')))
            }
            Fun::Number => match args.first() {
                None => Value::Num(string_to_number(&string_value(cx, node))),
                Some(a) => Value::Num(number_of(cx, a)),
            },
            Fun::Sum => {
                let Value::Set(s) = &args[0] else { return Value::Num(0.0) };
                Value::Num(string_values(cx, s).iter().map(|v| string_to_number(v)).sum())
            }
            Fun::Floor => Value::Num(number_of(cx, &args[0]).floor()),
            Fun::Ceiling => Value::Num(number_of(cx, &args[0]).ceil()),
            Fun::Round => Value::Num(round(number_of(cx, &args[0]))),
        }
    }
}

fn ascii_lower(c: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&c) { c + 32 } else { c }
}

/// Удаление повторов с сохранением первого вхождения (Blink `HeapHashSet` при добавлении).
fn dedup(cx: &mut Scope<'_, '_>, v: &mut NodeSet) {
    if v.len() < 2 {
        return;
    }
    let set = &*v;
    let keep = untra_js::nested(cx, |cx| {
        let mut idx: Vec<usize> = (0..set.len()).collect();
        idx.sort_by(|a, b| Gc::ptr_cmp(set.at(cx, *a), set.at(cx, *b)).then(a.cmp(b)));
        let mut keep = vec![true; set.len()];
        for w in idx.windows(2) {
            if Gc::ptr_eq(set.at(cx, w[0]), set.at(cx, w[1])) {
                keep[w[1]] = false;
            }
        }
        keep
    });
    let mut i = 0;
    v.0.retain(|_| {
        let k = keep[i];
        i += 1;
        k
    });
}

/// Порядок документа (Blink `NodeSet::Sort`, вид `TraversalSort`): атрибуты — сразу после
/// владельца в порядке его списка; деревья — в порядке первого появления. Обход — во вложенной
/// области: ссылки, полученные по пути, не копятся в стеке корней вызова.
fn sorted(cx: &mut Scope<'_, '_>, set: &NodeSet) -> NodeSet {
    untra_js::nested(cx, |cx| {
        let len = set.len();
        // Порядок по адресу — для проверки членства при обходе (у Blink — `HeapHashSet`).
        let mut keys: Vec<usize> = (0..len).collect();
        keys.sort_by(|a, b| Gc::ptr_cmp(set.at(cx, *a), set.at(cx, *b)));
        // Атрибуты: владелец, место в его списке, номер в множестве.
        let mut attrs: Vec<(Root<Node>, usize, usize)> = Vec::new();
        let mut roots = NodeSet::default();
        for j in 0..len {
            let n = set.at(cx, j);
            let mut base = n;
            if let (Some(owner), Some(name)) = (n.owner_element(cx), attr_name(&n)) {
                let i = owner
                    .with_attrs(cx, |a| a.iter().position(|x| crate::node::same_name(&x.name, name)))
                    .unwrap_or(usize::MAX);
                attrs.push((Root::new(owner), i, j));
                base = owner;
            }
            let r = root_of(cx, base);
            if !(0..roots.len()).any(|k| Gc::ptr_eq(roots.at(cx, k), r)) {
                roots.push(r);
            }
        }
        attrs.sort_by(|a, b| Gc::ptr_cmp(a.0.get(cx), b.0.get(cx)).then(a.1.cmp(&b.1)));
        let mut out = NodeSet::default();
        for k in 0..roots.len() {
            let r = roots.at(cx, k);
            let mut cur = Some(r);
            while let Some(n) = cur {
                if !n.is_attr() && keys.binary_search_by(|x| Gc::ptr_cmp(set.at(cx, *x), n)).is_ok() {
                    out.push(n);
                }
                if n.is_element() && !attrs.is_empty() {
                    let start = attrs.partition_point(|a| Gc::ptr_cmp(a.0.get(cx), n).is_lt());
                    for a in attrs[start..].iter().take_while(|a| Gc::ptr_eq(a.0.get(cx), n)) {
                        out.push(set.at(cx, a.2));
                    }
                }
                cur = crate::node::next_in_tree(cx, n, r);
            }
        }
        // Узлы `Attr` без владельца — свои корни.
        for j in 0..len {
            let n = set.at(cx, j);
            if n.is_attr() && n.owner_element(cx).is_none() {
                out.push(n);
            }
        }
        out
    })
}

// ---- интерфейсы ----

/// Blink `V8XPathNSResolver::lookupNamespaceURI`: колбэк-интерфейс (функция или объект с
/// `lookupNamespaceURI`); исключение и `null` — неразрешённый префикс (`ExpandQName`).
fn lookup<'s>(cx: &mut Scope<'s, '_>, resolver: JsObject<'s>, prefix: &str) -> Option<String> {
    let arg = JsValue::string(cx, prefix);
    let r = match resolver.as_function() {
        Some(f) => {
            let this = JsValue::undefined(cx);
            f.call(cx, this, &[arg])
        }
        None => {
            let m = resolver.get(cx, "lookupNamespaceURI").ok()?;
            let f = m.as_function()?;
            f.call(cx, resolver.into(), &[arg])
        }
    };
    let v = r.ok()?;
    if v.is_null() || v.is_undefined() {
        return None;
    }
    v.to_string(cx).ok()
}

fn compile<'s>(cx: &mut Scope<'s, '_>, source: &str, resolver: Option<JsObject<'s>>) -> Fallible<Program> {
    let mut resolve = |prefix: &str| resolver.and_then(|r| lookup(cx, r, prefix));
    parse(source, &mut resolve).map_err(|e| parse_error(source, e))
}

/// `XPathEvaluator` (и `document.evaluate`, Blink `DocumentXPathEvaluator`).
#[derive(Trace)]
pub struct XPathEvaluator {
    wrapper: WrapperSlot,
}

impl Wrappable for XPathEvaluator {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "XPathEvaluator"
    }
}

/// `XPathExpression`: разобранное выражение.
#[derive(Trace)]
pub struct XPathExpression {
    wrapper: WrapperSlot,
    #[no_trace]
    prog: Program,
}

impl Wrappable for XPathExpression {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "XPathExpression"
    }
}

#[derive(Clone)]
enum Scalar {
    None,
    Bool(bool),
    Num(f64),
    Str(String),
}

const NUMBER_TYPE: u16 = 1;
const STRING_TYPE: u16 = 2;
const BOOLEAN_TYPE: u16 = 3;
const UNORDERED_NODE_ITERATOR_TYPE: u16 = 4;
const ORDERED_NODE_ITERATOR_TYPE: u16 = 5;
const UNORDERED_NODE_SNAPSHOT_TYPE: u16 = 6;
const ORDERED_NODE_SNAPSHOT_TYPE: u16 = 7;
const ANY_UNORDERED_NODE_TYPE: u16 = 8;
const FIRST_ORDERED_NODE_TYPE: u16 = 9;

/// `XPathResult` (Blink `XPathResult`): итог вычисления, приведённый к запрошенному типу.
#[derive(Trace)]
pub struct XPathResult {
    wrapper: WrapperSlot,
    #[no_trace]
    ty: u16,
    #[no_trace]
    scalar: Scalar,
    /// Множество узлов (упорядоченное для упорядоченных типов).
    nodes: MemberVec<Node>,
    document: Member<Node>,
    #[no_trace]
    version: u64,
    position: GcCell<usize>,
}

impl Wrappable for XPathResult {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "XPathResult"
    }
}

/// Blink `XPathExpression::evaluate` (с `XPathResult` и его `ConvertTo`).
fn evaluate<'s>(cx: &mut Scope<'s, '_>, prog: &Program, context: Gc<'s, Node>, ty: u16) -> Fallible<Gc<'s, XPathResult>> {
    if !valid_context(&context) {
        let name = node_name(cx, context);
        return Err(dom_err(
            "NotSupportedError",
            format!("The node provided is '{name}', which is not a valid context node type."),
        ));
    }
    let (value, err) = Machine::run(cx, prog, context);
    if err {
        return Err(dom_err("SyntaxError", "Type conversion failed while evaluating the expression."));
    }
    let not_set = || {
        Error::Type("The result is not a node set, and therefore cannot be converted to the desired type.".into())
    };
    let (mut result_ty, scalar, mut nodes) = match value {
        Value::Bool(b) => (BOOLEAN_TYPE, Scalar::Bool(b), None),
        Value::Num(n) => (NUMBER_TYPE, Scalar::Num(n), None),
        Value::Str(s) => (STRING_TYPE, Scalar::Str(s), None),
        Value::Set(s) => (UNORDERED_NODE_ITERATOR_TYPE, Scalar::None, Some(s)),
    };
    let scalar = match ty {
        NUMBER_TYPE | STRING_TYPE | BOOLEAN_TYPE => {
            let v = match (&scalar, nodes.take()) {
                (_, Some(s)) => Value::Set(s),
                (Scalar::Bool(b), None) => Value::Bool(*b),
                (Scalar::Num(n), None) => Value::Num(*n),
                (Scalar::Str(s), None) => Value::Str(s.clone()),
                (Scalar::None, None) => Value::Set(NodeSet::default()),
            };
            result_ty = ty;
            match ty {
                NUMBER_TYPE => Scalar::Num(number_of(cx, &v)),
                STRING_TYPE => Scalar::Str(string_of(cx, &v)),
                _ => Scalar::Bool(to_bool(&v)),
            }
        }
        UNORDERED_NODE_ITERATOR_TYPE
        | ORDERED_NODE_ITERATOR_TYPE
        | UNORDERED_NODE_SNAPSHOT_TYPE
        | ORDERED_NODE_SNAPSHOT_TYPE
        | ANY_UNORDERED_NODE_TYPE
        | FIRST_ORDERED_NODE_TYPE => {
            let Some(s) = nodes.as_mut() else { return Err(not_set()) };
            if matches!(ty, ORDERED_NODE_ITERATOR_TYPE | ORDERED_NODE_SNAPSHOT_TYPE | FIRST_ORDERED_NODE_TYPE) {
                sort(cx, s);
            }
            result_ty = ty;
            scalar
        }
        // `ANY_TYPE` (0) и неизвестные значения — тип самого значения.
        _ => scalar,
    };
    let document = doc_of(cx, context).unwrap_or(context);
    let r = Gc::new(
        cx,
        XPathResult {
            wrapper: WrapperSlot::new(),
            ty: result_ty,
            scalar,
            nodes: MemberVec::new(),
            document: Member::empty(),
            version: tree_version(),
            position: GcCell::new(0),
        },
    );
    let nodes = nodes.unwrap_or_default();
    let result = Root::new(r);
    untra_js::nested(cx, |cx| {
        let r = result.get(cx);
        for j in 0..nodes.len() {
            let n = nodes.at(cx, j);
            r.nodes.push(cx, n);
        }
    });
    r.document.set(cx, Some(document));
    Ok(r)
}

impl XPathEvaluatorMethods<Dom> for XPathEvaluator {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(Gc::new(cx, XPathEvaluator { wrapper: WrapperSlot::new() }))
    }

    fn create_expression<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        expression: String,
        resolver: Option<JsObject<'s>>,
    ) -> Fallible<Gc<'s, XPathExpression>> {
        create_expression(cx, &expression, resolver)
    }

    fn create_ns_resolver<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, node_resolver: Gc<'s, Node>) -> Gc<'s, Node> {
        node_resolver
    }

    fn evaluate<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        expression: String,
        context_node: Gc<'s, Node>,
        resolver: Option<JsObject<'s>>,
        type_: u16,
        _in_result: Option<JsObject<'s>>,
    ) -> Fallible<Gc<'s, XPathResult>> {
        document_evaluate(cx, &expression, context_node, resolver, type_)
    }
}

/// Blink `XPathEvaluator::createExpression`.
pub(crate) fn create_expression<'s>(
    cx: &mut Scope<'s, '_>,
    expression: &str,
    resolver: Option<JsObject<'s>>,
) -> Fallible<Gc<'s, XPathExpression>> {
    let expr = compile(cx, expression, resolver)?;
    Ok(Gc::new(cx, XPathExpression { wrapper: WrapperSlot::new(), prog: expr }))
}

/// Blink `XPathEvaluator::evaluate`: проверка контекста до разбора.
pub(crate) fn document_evaluate<'s>(
    cx: &mut Scope<'s, '_>,
    expression: &str,
    context_node: Gc<'s, Node>,
    resolver: Option<JsObject<'s>>,
    ty: u16,
) -> Fallible<Gc<'s, XPathResult>> {
    if !valid_context(&context_node) {
        let name = node_name(cx, context_node);
        return Err(dom_err(
            "NotSupportedError",
            format!("The node provided is '{name}', which is not a valid context node type."),
        ));
    }
    let expr = compile(cx, expression, resolver)?;
    evaluate(cx, &expr, context_node, ty)
}

impl XPathExpressionMethods<Dom> for XPathExpression {
    fn evaluate<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        context_node: Gc<'s, Node>,
        type_: u16,
        _in_result: Option<JsObject<'s>>,
    ) -> Fallible<Gc<'s, XPathResult>> {
        evaluate(cx, &this.prog, context_node, type_)
    }
}

impl XPathResult {
    fn is_iterator(&self) -> bool {
        matches!(self.ty, UNORDERED_NODE_ITERATOR_TYPE | ORDERED_NODE_ITERATOR_TYPE)
    }

    fn is_snapshot(&self) -> bool {
        matches!(self.ty, UNORDERED_NODE_SNAPSHOT_TYPE | ORDERED_NODE_SNAPSHOT_TYPE)
    }
}

impl XPathResultMethods<Dom> for XPathResult {
    fn result_type<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        this.ty
    }

    fn number_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Fallible<f64> {
        match (&this.scalar, this.ty) {
            (Scalar::Num(n), NUMBER_TYPE) => Ok(*n),
            _ => Err(Error::Type("The result type is not a number.".into())),
        }
    }

    fn string_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Fallible<String> {
        match (&this.scalar, this.ty) {
            (Scalar::Str(s), STRING_TYPE) => Ok(s.clone()),
            _ => Err(Error::Type("The result type is not a string.".into())),
        }
    }

    fn boolean_value<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Fallible<bool> {
        match (&this.scalar, this.ty) {
            (Scalar::Bool(b), BOOLEAN_TYPE) => Ok(*b),
            _ => Err(Error::Type("The result type is not a boolean.".into())),
        }
    }

    fn single_node_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        if !matches!(this.ty, ANY_UNORDERED_NODE_TYPE | FIRST_ORDERED_NODE_TYPE) {
            return Err(Error::Type("The result type is not a single node.".into()));
        }
        Ok(this.nodes.get(cx, 0))
    }

    fn invalid_iterator_state<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.is_iterator() && tree_version() != this.version
    }

    fn snapshot_length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<u32> {
        if !this.is_snapshot() {
            return Err(Error::Type("The result type is not a snapshot.".into()));
        }
        Ok(this.nodes.len(cx) as u32)
    }

    fn iterate_next<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<Gc<'s, Node>>> {
        if !this.is_iterator() {
            return Err(Error::Type("The result type is not an iterator.".into()));
        }
        if tree_version() != this.version {
            return Err(dom_err("InvalidStateError", "The document has mutated since the result was returned."));
        }
        let i = this.position.get(cx);
        let Some(n) = this.nodes.get(cx, i) else { return Ok(None) };
        this.position.set(cx, i + 1);
        Ok(Some(n))
    }

    fn snapshot_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<Option<Gc<'s, Node>>> {
        if !this.is_snapshot() {
            return Err(Error::Type("The result type is not a snapshot.".into()));
        }
        Ok(this.nodes.get(cx, index as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PResult<Program> {
        let mut none = |_: &str| None;
        parse(s, &mut none)
    }

    #[test]
    fn numbers_format_like_wtf() {
        assert_eq!(number_to_string(1.0), "1");
        assert_eq!(number_to_string(-2.5), "-2.5");
        assert_eq!(number_to_string(0.1), "0.1");
        assert_eq!(number_to_string(1.0 / 3.0), "0.333333");
        assert_eq!(number_to_string(123456.0), "123456");
        assert_eq!(number_to_string(1_000_000.0), "1.00000e+6");
        assert_eq!(number_to_string(1_234_565.0), "1.23457e+6");
        assert_eq!(number_to_string(999_999.5), "1.00000e+6");
        assert_eq!(number_to_string(0.000_001), "0.000001");
        assert_eq!(number_to_string(0.000_000_1), "1.00000e-7");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn string_numbers() {
        assert_eq!(string_to_number(" 12 "), 12.0);
        assert_eq!(string_to_number("-.5"), -0.5);
        assert_eq!(string_to_number("1."), 1.0);
        assert!(string_to_number("1e3").is_nan());
        assert!(string_to_number("+1").is_nan());
        assert!(string_to_number("1 2").is_nan());
        assert!(string_to_number("").is_nan());
        assert!(string_to_number("-").is_nan());
    }

    #[test]
    fn rounding() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert!(round(-0.3).is_sign_negative());
    }

    #[test]
    fn grammar() {
        for ok in [
            "/", "//a", "a/b//c", "@*", "child::*[1]", "..", ".", "a|b", "-1", "1 div 2", "count(//a)",
            "id('x')/b", "(//a)[2]", "//a[@b='c' and position() < 3]", "text()", "processing-instruction('x')",
            "$v", "descendant-or-self::node()", "* * *", "a[last()]", "'a' = \"b\"", "1 != 2", "a >= b",
            "concat('a', 'b', 'c')",
        ] {
            assert!(p(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "a/", "//", ".[1]", "foo()", "count()", "1 +", "a::b", "'x", "!", "a b", "(1", "concat('a')",
            "text(1)", "@", "1.2.3",
        ] {
            assert_eq!(p(bad).err(), Some(ParseError::Syntax), "{bad}");
        }
        assert_eq!(p("x:y").err(), Some(ParseError::Namespace));
        assert_eq!(p("//x:*").err(), Some(ParseError::Namespace));
    }

    #[test]
    fn lexer_binary_context() {
        let mut lx = Lexer { data: utf16("div div div"), pos: 0, last: None };
        assert_eq!(lx.next(), Tok::NameTest("div".into()));
        assert_eq!(lx.next(), Tok::Mul(ArOp::Div));
        assert_eq!(lx.next(), Tok::NameTest("div".into()));
        let mut lx = Lexer { data: utf16("x:*"), pos: 0, last: None };
        assert_eq!(lx.next(), Tok::NameTest("x:*".into()));
    }

    #[test]
    fn name_chars_by_general_category() {
        // Lu/Ll/Lo/Lt/Nl — начало имени; Mn/Mc/Me/Lm/Nd — продолжение; иное и суррогаты — не имя.
        for c in ['я', 'Ж', '中', 'ǅ', 'Ⅻ', '_'] {
            assert!(char_cat(c as u16) == CharCat::NameStart, "{c}");
        }
        for c in ['\u{301}', '\u{903}', '\u{20DD}', 'ʰ', '٣', '.', '-'] {
            assert!(char_cat(c as u16) == CharCat::NameCont, "{c}");
        }
        for c in [0x00B7, 0x2013, 0x00A0, 0xD800, 0xDC00] {
            assert!(char_cat(c) == CharCat::NotPartOfName, "{c:x}");
        }
        let mut lx = Lexer { data: utf16("и\u{301}мя٣·x"), pos: 0, last: None };
        assert_eq!(lx.next(), Tok::NameTest("и\u{301}мя٣".into()));
    }

    fn path(s: &str) -> LocPath {
        let prog = p(s).unwrap();
        let Expr::Path(lp) = prog.get(prog.root) else { panic!("{s}") };
        lp.clone()
    }

    #[test]
    fn descendant_shortcut() {
        let lp = path("//a");
        assert_eq!(lp.steps.len(), 1);
        assert_eq!(lp.steps[0].axis, Axis::Descendant);
        // Позиционный предикат не даёт свернуть `//a[1]`.
        let lp = path("//a[1]");
        assert_eq!(lp.steps.len(), 2);
        assert_eq!(lp.steps[1].merged.len(), 1);
        let lp = path("//a[@x]");
        assert_eq!(lp.steps.len(), 1);
        assert_eq!(lp.steps[0].merged.len(), 1);
    }

    /// Глубина выражения не ограничена (у Blink стек разборщика — в куче): разбор и сброс
    /// без рекурсии по стеку потока.
    #[test]
    fn deep_nesting_parses() {
        const N: usize = 100_000;
        let parens = format!("{}1{}", "(".repeat(N), ")".repeat(N));
        let prog = p(&parens).unwrap();
        assert!(matches!(prog.get(prog.root), Expr::Num(_)));
        let minus = format!("{}1", "-".repeat(N));
        let prog = p(&minus).unwrap();
        assert_eq!(prog.exprs.len(), N + 1);
        let preds = format!("a{}", "[b".repeat(N) + &"]".repeat(N));
        assert!(p(&preds).is_ok());
        assert_eq!(p(&format!("{}1{}", "(".repeat(N), ")".repeat(N - 1))).err(), Some(ParseError::Syntax));
    }
}
