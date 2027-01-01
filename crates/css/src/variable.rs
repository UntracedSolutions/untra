//! Значения с подстановкой и пользовательские свойства: проверка `<declaration-value>` с
//! `var()`/`env()` и хранение исходного текста.
//!
//! Перенесено из Chromium 157 (BSD-3-Clause, Copyright 2015 The Chromium Authors):
//! `third_party/blink/renderer/core/css/parser/css_variable_parser.cc`
//! (`ConsumeUnparsedValue`, `ConsumeVariableReference`, `ConsumeAttributeReference`, `ConsumeEnvVariableReference`,
//! `ConsumeCustomFunction`, `ConsumeInternalAutoBase`, `ConsumeUnparsedDeclaration`,
//! `StripTrailingWhitespaceAndComments`) и
//! `third_party/blink/renderer/core/css/css_variable_data.cc` (`Serialize`),
//! `third_party/blink/renderer/core/css/css_attr_type.cc` (`Consume`).
//!
//! Не поддержаны как функции подстановки: `if()` и `ident()` в имени `var()`; `if()` разбирается
//! как обычная функция; `attr()` с типом `type()` недействительна.

use std::ops::Range;

use cssparser::{ParseError, Parser, Token};

use crate::parse::Context;
use crate::value::Unit;

/// `CSSVariableData::kMaxVariableBytes` (сравнивается с длиной в единицах UTF-16).
const MAX_VARIABLE_LENGTH: usize = 2_097_152;

/// `CSSVariableParser::IsValidVariableName`: не короче трёх символов и начинается с `--`.
pub fn is_valid_name(name: &str) -> bool {
    name.starts_with("--") && name.chars().map(char::len_utf16).sum::<usize>() >= 3
}

/// `ConsumeUnparsedDeclaration` без `!important` (его отделяет вызывающий) на всём входе `p`:
/// исходный текст значения без крайних пробелов и комментариев. `restricted` — блок `{}`
/// верхнего уровня допустим только как единственный компонент; `must_contain_reference` —
/// значение обязано содержать функцию подстановки.
pub(crate) fn unparsed(
    p: &mut Parser,
    restricted: bool,
    must_contain_reference: bool,
    ctx: &Context,
) -> Option<String> {
    p.skip_whitespace();
    let start = p.position();
    let mut scan = Scan {
        ctx,
        references: false,
    };
    if !scan.value(p, restricted, Some(Stop::Eof)) {
        return None;
    }
    if must_contain_reference && !scan.references {
        return None;
    }
    let text = p.slice_from(start);
    if !p.is_exhausted() || utf16_len(text) > MAX_VARIABLE_LENGTH {
        return None;
    }
    Some(strip_trailing_whitespace_and_comments(text).to_string())
}

fn utf16_len(s: &str) -> usize {
    if s.len() <= MAX_VARIABLE_LENGTH {
        return s.len();
    }
    s.chars().map(char::len_utf16).sum()
}

/// `stop_type` в `ConsumeUnparsedValue`: `;` и `!` верхнего уровня завершают значение всегда,
/// запятая — только для `Comma`.
#[derive(Clone, Copy, PartialEq)]
enum Stop {
    Eof,
    Comma,
}

/// Тип значения `attr()` (`CSSAttrType`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AttrType {
    /// `raw-string` и тип по умолчанию.
    String,
    /// `number`, `%` или единица размерности; `None` — неизвестная единица: значения нет.
    Unit(Option<Unit>),
}

/// `CSSAttrType::Consume`; без типа позиция не меняется. `type()` не разбирается.
pub fn attr_type(p: &mut Parser) -> Option<AttrType> {
    p.try_parse(|p| {
        Ok::<_, ()>(match p.next().map_err(|_| ())? {
            Token::Delim('%') => AttrType::Unit(Some(Unit::Percent)),
            Token::Ident(s) => match s.as_ref() {
                "raw-string" => AttrType::String,
                "number" => AttrType::Unit(Some(Unit::Number)),
                u => AttrType::Unit(
                    Unit::from_dimension(u).filter(|u| !matches!(u, Unit::Resolution(_))),
                ),
            },
            _ => return Err(()),
        })
    })
    .ok()
}

type Pe = ParseError<()>;

struct Scan<'a, 'c> {
    ctx: &'a Context<'c>,
    /// `VariableDataFeature::kHasReferences`.
    references: bool,
}

impl Scan<'_, '_> {
    /// `ConsumeUnparsedValue`. `stop` — `None` внутри вложенного блока (там нет ни
    /// завершающих токенов, ни ограничений `restricted`). При завершающем токене парсер стоит
    /// перед ним. `false` — ошибка.
    fn value(&mut self, p: &mut Parser, restricted: bool, stop: Option<Stop>) -> bool {
        let mut components = 0usize;
        let mut brace = false;
        loop {
            let state = p.state();
            let Ok(token) = p.next_including_whitespace() else {
                return true;
            };
            let token = token.clone();
            if let Token::Function(name) = &token {
                let name = name.to_ascii_lowercase();
                let reference: Option<fn(&mut Self, &mut Parser) -> bool> = match name.as_str() {
                    "var" => Some(Self::variable_reference),
                    "inherit" => {
                        if !(self.ctx.enabled)("CSSInheritFunction") {
                            return false;
                        }
                        Some(Self::variable_reference)
                    }
                    "env" => Some(Self::env_reference),
                    "attr" => Some(Self::attribute_reference),
                    "-internal-auto-base" if self.ctx.ua_sheet => Some(Self::internal_auto_base),
                    n if is_valid_name(n) && (self.ctx.enabled)("CSSFunctions") => {
                        Some(Self::custom_function)
                    }
                    _ => None,
                };
                if let Some(f) = reference {
                    if !self.nested(p, f) {
                        return false;
                    }
                    self.references = true;
                    // Функции подстановки не считаются компонентами для `restricted`.
                    continue;
                }
            }
            if let Some(stop) = stop {
                let ends = match &token {
                    Token::Semicolon | Token::Delim('!') => true,
                    Token::Comma => stop == Stop::Comma,
                    _ => false,
                };
                if ends {
                    p.reset(&state);
                    return true;
                }
            }
            match &token {
                // Непарные закрывающие скобки (парные поглощает блок) и неверные токены.
                Token::CloseParenthesis
                | Token::CloseSquareBracket
                | Token::CloseCurlyBracket
                | Token::BadString(_)
                | Token::BadUrl(_) => return false,
                Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock
                    if !self.nested(p, |s, p| s.value(p, false, None)) =>
                {
                    return false;
                }
                _ => {}
            }
            if restricted && stop.is_some() {
                components += 1;
                brace |= matches!(token, Token::CurlyBracketBlock);
                if brace && components > 1 {
                    return false;
                }
            }
        }
    }

    fn nested(&mut self, p: &mut Parser, f: impl FnOnce(&mut Self, &mut Parser) -> bool) -> bool {
        let Some(_guard) = crate::nest::enter() else {
            return false;
        };
        p.parse_nested_block(|p| if f(self, p) { Ok(()) } else { Err(Pe::custom(())) })
            .is_ok()
    }

    /// Запятая и запасное значение (возможно пустое) до конца аргументов.
    fn fallback(&mut self, p: &mut Parser) -> bool {
        if p.is_exhausted() {
            return true;
        }
        if !matches!(p.next(), Ok(Token::Comma)) {
            return false;
        }
        self.value(p, false, Some(Stop::Eof)) && p.is_exhausted()
    }

    /// `ConsumeVariableReference`: `var( <custom-property-name> [, <declaration-value>? ]? )`.
    fn variable_reference(&mut self, p: &mut Parser) -> bool {
        match p.next() {
            Ok(Token::Ident(name)) if is_valid_name(name) => {}
            _ => return false,
        }
        self.fallback(p)
    }

    /// `ConsumeAttributeReference`: `attr( <имя> <attr-type>? [, <declaration-value>? ]? )`.
    fn attribute_reference(&mut self, p: &mut Parser) -> bool {
        p.expect_ident().is_ok()
            && (p.is_exhausted() || {
                attr_type(p);
                self.fallback(p)
            })
    }

    /// `ConsumeEnvVariableReference`: `env( <ident> <integer [0,∞]>* [, <declaration-value>? ]? )`.
    fn env_reference(&mut self, p: &mut Parser) -> bool {
        if !matches!(p.next(), Ok(Token::Ident(_))) {
            return false;
        }
        if (self.ctx.enabled)("ViewportSegments") {
            loop {
                let state = p.state();
                match p.next() {
                    Ok(&Token::Number {
                        int_value, value, ..
                    }) => {
                        if int_value.is_none() || value < 0.0 {
                            return false;
                        }
                    }
                    _ => {
                        p.reset(&state);
                        break;
                    }
                }
            }
        }
        self.fallback(p)
    }

    /// `ConsumeCustomFunction`: аргументы `--foo()` через запятую; аргумент — значение без
    /// `{}` верхнего уровня либо целиком обёрнутое в `{}`.
    fn custom_function(&mut self, p: &mut Parser) -> bool {
        p.skip_whitespace();
        while !p.is_exhausted() {
            let state = p.state();
            if matches!(p.next(), Ok(Token::CurlyBracketBlock)) {
                let ok = self.nested(p, |s, p| {
                    p.skip_whitespace();
                    !p.is_exhausted() && s.value(p, false, Some(Stop::Eof)) && p.is_exhausted()
                });
                if !ok {
                    return false;
                }
            } else {
                p.reset(&state);
                if starts_custom_property_declaration(p) || !self.value(p, true, Some(Stop::Comma))
                {
                    return false;
                }
            }
            // Дальше — запятая или конец; иное (`!`, `;`, пробел после `{}`) — ошибка.
            match p.next_including_whitespace() {
                Ok(Token::Comma) => {
                    p.skip_whitespace();
                    let state = p.state();
                    if p.is_exhausted() || matches!(p.next(), Ok(Token::Comma)) {
                        return false;
                    }
                    p.reset(&state);
                }
                Err(_) => break,
                Ok(_) => return false,
            }
        }
        true
    }

    /// `ConsumeInternalAutoBase` (только в таблице UA): два значения через запятую.
    fn internal_auto_base(&mut self, p: &mut Parser) -> bool {
        p.skip_whitespace();
        if !self.value(p, false, Some(Stop::Comma)) || !matches!(p.next(), Ok(Token::Comma)) {
            return false;
        }
        p.skip_whitespace();
        self.value(p, false, Some(Stop::Comma)) && p.is_exhausted()
    }
}

/// `CSSVariableParser::StartsCustomPropertyDeclaration`.
pub(crate) fn starts_custom_property_declaration(p: &mut Parser) -> bool {
    let s = p.state();
    let r = matches!(p.next_including_whitespace(), Ok(Token::Ident(n)) if is_valid_name(n))
        && matches!(p.next(), Ok(Token::Colon));
    p.reset(&s);
    r
}

fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// `StripTrailingWhitespaceAndComments`: без `/` в Latin-1 тексте — только пробелы; иначе
/// проход с учётом комментариев, строк и экранирования.
pub fn strip_trailing_whitespace_and_comments(text: &str) -> &str {
    if !text.contains('/') && text.chars().all(|c| u32::from(c) <= 0xff) {
        return text.trim_end_matches(is_html_space);
    }
    #[derive(PartialEq)]
    enum St {
        Default,
        Single,
        Double,
        Comment,
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let end_of = |i: usize| chars.get(i + 1).map_or(text.len(), |&(at, _)| at);
    let mut len = 0;
    let mut st = St::Default;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i].1;
        let next = chars.get(i + 1).map(|&(_, c)| c);
        if st == St::Comment {
            if ch == '*' && next == Some('/') {
                i += 1;
                st = St::Default;
            }
            i += 1;
            continue;
        }
        if st == St::Default && is_html_space(ch) {
            i += 1;
            continue;
        }
        if ch == '\\' && next.is_some() {
            i += 1;
            if st == St::Default {
                len = end_of(i);
            }
            i += 1;
            continue;
        }
        if st == St::Default && ch == '/' && next == Some('*') {
            i += 2;
            st = St::Comment;
            continue;
        }
        len = end_of(i);
        st = match (st, ch) {
            (St::Default, '\'') => St::Single,
            (St::Default, '"') => St::Double,
            (St::Single, '\'') | (St::Double, '"') => St::Default,
            (st, _) => st,
        };
        i += 1;
    }
    &text[..len]
}

/// Есть ли в значении `text` после подстановки адрес, задевающий байты `taint` из `attr()`:
/// `url()` (`ConsumeUrlAsToken`, css_parsing_utils.cc:2011) или строка-адрес `image-set()`
/// (`ConsumeImage`, :3860) — такое значение недействительно. Конец адреса — начало следующего
/// значимого токена (`LookAheadOffset`).
pub fn attr_tainted_address(text: &str, taint: &[Range<usize>]) -> bool {
    fn scan(p: &mut Parser, image_set: bool, taint: &[Range<usize>]) -> bool {
        loop {
            p.skip_whitespace();
            let start = p.position().byte_index();
            let Ok(t) = p.next().cloned() else {
                return false;
            };
            let address = match &t {
                Token::UnquotedUrl(_) => true,
                Token::QuotedString(_) => image_set,
                Token::Function(f) => f.eq_ignore_ascii_case("url"),
                _ => false,
            };
            let inner = match &t {
                Token::Function(f) => Some(
                    f.eq_ignore_ascii_case("image-set") || f.eq_ignore_ascii_case("-webkit-image-set"),
                ),
                Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock => Some(false),
                _ => None,
            };
            if let Some(image_set) = inner {
                let mut found = false;
                let _ = p.parse_nested_block(|p| {
                    found = scan(p, image_set, taint);
                    Ok::<(), ParseError<()>>(())
                });
                if found {
                    return true;
                }
            }
            if address {
                p.skip_whitespace();
                let end = p.position().byte_index();
                if taint.iter().any(|r| r.start.max(start) < r.end.min(end)) {
                    return true;
                }
            }
        }
    }
    !taint.is_empty() && scan(&mut Parser::new(text), false, taint)
}

/// `CSSVariableData::Serialize`: `\` в конце исходного текста токенизатор читает как U+FFFD
/// (вне строки) или отбрасывает (в строке); незакрытые строка и `url(` дописываются.
pub(crate) fn serialize(text: &str, out: &mut String) {
    let Some(head) = text.strip_suffix('\\') else {
        out.push_str(text);
        return;
    };
    out.push_str(head);
    #[derive(Clone, Copy, PartialEq)]
    enum Last {
        Other,
        String,
        Url,
    }
    fn scan(p: &mut Parser, last: &mut Last) {
        while let Ok(t) = p.next_including_whitespace() {
            *last = match t {
                Token::QuotedString(_) => Last::String,
                Token::UnquotedUrl(_) => Last::Url,
                _ => Last::Other,
            };
            if matches!(
                t,
                Token::Function(_)
                    | Token::ParenthesisBlock
                    | Token::SquareBracketBlock
                    | Token::CurlyBracketBlock
            ) {
                let _ = p.parse_nested_block(|p| {
                    scan(p, last);
                    Ok::<(), Pe>(())
                });
            }
        }
    }
    let mut last = Last::Other;
    scan(&mut Parser::new(text), &mut last);
    match last {
        Last::String => out.push('"'),
        Last::Url => out.push_str("\u{fffd})"),
        Last::Other => out.push('\u{fffd}'),
    }
}
