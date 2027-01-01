// Copyright (C) 2011, 2013 Google Inc.  All rights reserved.
// Copyright (C) 2011, 2012, 2013 Apple Inc.  All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/html/track/vtt/
//   vtt_parser.cc, vtt_scanner.cc, vtt_cue.cc (ParseSettings), buffered_line_reader.cc.

//! Разбор файла WebVTT (Blink `VTTParser`): подпись, блоки заголовка, cues с метками времени и
//! настройками. Блоки `REGION` не разбираются: `WebVTTRegions` в Chrome 157 выключен
//! (`runtime_enabled_features.json5`, `experimental`); содержимое `STYLE` пропускается
//! (отрисовки cues нет).

/// Настройки cue (Blink `VTTCue`): общие у разборщика и `VTTCue`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    /// `vertical`: `""`, `"rl"`, `"lr"`.
    pub(crate) vertical: &'static str,
    pub(crate) snap_to_lines: bool,
    /// `line`: `None` — `auto`.
    pub(crate) line: Option<f64>,
    /// `position`: `None` — `auto`.
    pub(crate) position: Option<f64>,
    pub(crate) size: f64,
    pub(crate) align: &'static str,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { vertical: "", snap_to_lines: true, line: None, position: None, size: 100.0, align: "center" }
    }
}

/// Разобранный cue.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedCue {
    pub(crate) id: String,
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) text: String,
    pub(crate) settings: Settings,
}

/// Blink `VTTParser::ParseState`.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Initial,
    Header,
    Style,
    Id,
    TimingsAndSettings,
    CueText,
    BadCue,
}

/// Blink `VTTScanner`: остаток разбираемой строки.
struct Scanner<'a>(&'a str);

impl<'a> Scanner<'a> {
    fn scan(&mut self, s: &str) -> bool {
        match self.0.strip_prefix(s) {
            Some(rest) => {
                self.0 = rest;
                true
            }
            None => false,
        }
    }
    /// `SkipWhile<IsASpace>`.
    fn skip_space(&mut self) {
        self.0 = self.0.trim_start_matches(is_space);
    }
    fn skip_delimiters(&mut self) {
        self.0 = self.0.trim_start_matches(is_delimiter);
    }
    /// `SubrangeUntil<IsValidSettingDelimiter>`: значение до разделителя.
    fn until_delimiter(&mut self) -> Scanner<'a> {
        let (value, rest) = self.0.split_at(self.0.find(is_delimiter).unwrap_or(self.0.len()));
        self.0 = rest;
        Scanner(value)
    }
    fn at_end(&self) -> bool {
        self.0.is_empty()
    }
    /// Ведущие цифры ASCII.
    fn digits(&mut self) -> &'a str {
        let n = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let (d, rest) = self.0.split_at(n);
        self.0 = rest;
        d
    }
    /// `ScanDigits`: число цифр и значение (переполнение — наибольшее `unsigned`).
    fn scan_digits(&mut self) -> (usize, u32) {
        let d = self.digits();
        (d.len(), if d.is_empty() { 0 } else { d.parse().unwrap_or(u32::MAX) })
    }
    /// `ScanDouble`: `[0-9]+ ("." [0-9]+)?`; при неудаче положение прежнее, но при переполнении —
    /// отказ с положением после числа.
    fn scan_double(&mut self) -> Option<f64> {
        let start = self.0;
        if self.digits().is_empty() {
            return None;
        }
        if self.scan(".") && self.digits().is_empty() {
            self.0 = start;
            return None;
        }
        start[..start.len() - self.0.len()].parse().ok().filter(|v: &f64| v.is_finite())
    }
    /// `ScanPercentage` сканера: число и `%`; без `%` положение прежнее, без числа — как оставил
    /// [`Scanner::scan_double`].
    fn scan_percentage(&mut self) -> Option<f64> {
        let start = self.0;
        let v = self.scan_double()?;
        if self.scan("%") {
            return Some(v);
        }
        self.0 = start;
        None
    }
}

/// Blink `IsASpace`.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t'..='\r')
}

/// Blink `VTTParser::IsValidSettingDelimiter`.
fn is_delimiter(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

fn valid_percentage(v: f64) -> bool {
    (0.0..=100.0).contains(&v)
}

/// Blink `VTTParser::CollectTimeStamp`: секунды.
pub(crate) fn time_stamp(text: &str) -> Option<f64> {
    collect_time_stamp(&mut Scanner(text))
}

fn collect_time_stamp(input: &mut Scanner<'_>) -> Option<f64> {
    let (digits, mut v1) = input.scan_digits();
    if digits == 0 {
        return None;
    }
    let hours = digits != 2 || v1 > 59;
    let two = |input: &mut Scanner<'_>| {
        if !input.scan(":") {
            return None;
        }
        let (n, v) = input.scan_digits();
        (n == 2).then_some(v)
    };
    let mut v2 = two(input)?;
    let v3;
    if hours || input.0.starts_with(':') {
        v3 = two(input)?;
    } else {
        v3 = v2;
        v2 = v1;
        v1 = 0;
    }
    if !input.scan(".") {
        return None;
    }
    let (n, ms) = input.scan_digits();
    if n != 3 || v2 > 59 || v3 > 59 {
        return None;
    }
    // `base::TimeDelta` — целые микросекунды, `InSecondsF` — деление.
    let seconds = u64::from(v1) * 3600 + u64::from(v2) * 60 + u64::from(v3);
    let micros = (seconds * 1000 + u64::from(ms)) * 1000;
    Some(micros as f64 / 1e6)
}

impl Settings {
    /// Blink `VTTCue::ParseSettings`. Выравнивание после запятой (`line:5,center`) проверяется, но
    /// не хранится: `lineAlign`/`positionAlign` выключены (`WebVTTLineAndPositionAlignment`).
    fn parse(&mut self, text: &str) {
        let mut input = Scanner(text);
        loop {
            input.skip_delimiters();
            if input.at_end() {
                return;
            }
            // Blink `SettingName`: имя, затем `:`; иначе остаток слова пропускается.
            let name = ["vertical", "line", "position", "size", "align"].into_iter().find(|n| input.scan(n));
            let name = name.filter(|_| input.scan(":"));
            let mut value = input.until_delimiter();
            match name {
                Some("vertical") => {
                    if let Some(v) = keyword(value.0, &["rl", "lr"]) {
                        self.vertical = v;
                    }
                }
                Some("line") => self.parse_line(value),
                Some("position") => {
                    if let Some(v) = value.scan_percentage().filter(|v| valid_percentage(*v))
                        && aligned(&value, &["line-left", "center", "line-right"])
                    {
                        self.position = Some(v);
                    }
                }
                Some("size") => {
                    if let Some(v) = value.scan_percentage().filter(|v| valid_percentage(*v))
                        && value.at_end()
                    {
                        self.size = v;
                    }
                }
                Some("align") => {
                    if let Some(v) = keyword(value.0, &["start", "center", "end", "left", "right"]) {
                        self.align = v;
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_line(&mut self, mut value: Scanner<'_>) {
        let (number, percentage) = match value.scan_percentage() {
            Some(v) if valid_percentage(v) => (v, true),
            Some(_) => return,
            None => {
                let negative = value.scan("-");
                let Some(v) = value.scan_double() else { return };
                (if negative && v != 0.0 { -v } else { v }, false)
            }
        };
        if aligned(&value, &["start", "center", "end"]) {
            self.line = Some(number);
            self.snap_to_lines = !percentage;
        }
    }
}

/// Слово целиком из списка.
fn keyword(value: &str, words: &[&'static str]) -> Option<&'static str> {
    words.iter().copied().find(|w| *w == value)
}

/// Остаток `line`/`position` после числа: пусто или запятая и выравнивание из списка.
fn aligned(value: &Scanner<'_>, words: &[&'static str]) -> bool {
    value.at_end() || value.0.strip_prefix(',').is_some_and(|v| keyword(v, words).is_some())
}

/// Blink `BufferedLineReader`: строки до LF, CR или CRLF; последняя без конца — если не пуста.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let Some(i) = rest.find(['\n', '\r']) else { return Some(std::mem::take(&mut rest)) };
        let line = &rest[..i];
        rest = rest[i..].strip_prefix("\r\n").unwrap_or(&rest[i + 1..]);
        Some(line)
    })
}

struct Parser {
    state: State,
    cues: Vec<ParsedCue>,
    previous_line: String,
    id: String,
    start: f64,
    end: f64,
    settings: String,
    content: String,
}

/// Blink `VTTParser` над файлом целиком: `None` — подписи `WEBVTT` нет (`FileFailedToParse`),
/// в том числе у пустого файла (без данных Blink разборщик не создаёт — тоже отказ).
pub(crate) fn parse(bytes: &[u8]) -> Option<Vec<ParsedCue>> {
    // `TextResourceDecoder` с UTF-8: BOM решает кодировку (`Encoding::decode`).
    let (text, ..) = encoding_rs::UTF_8.decode(bytes);
    let text = text.replace('\0', "\u{fffd}");
    let mut p = Parser {
        state: State::Initial,
        cues: Vec::new(),
        previous_line: String::new(),
        id: String::new(),
        start: 0.0,
        end: 0.0,
        settings: String::new(),
        content: String::new(),
    };
    for line in lines(&text) {
        p.state = match p.state {
            State::Initial => {
                // Blink `HasRequiredFileIdentifier`.
                let rest = line.strip_prefix("WEBVTT")?;
                if !(rest.is_empty() || rest.starts_with(is_delimiter)) {
                    return None;
                }
                State::Header
            }
            State::Header => p.collect_block(line),
            State::Style => {
                if line.is_empty() || line.contains("-->") { p.check_and_recover_cue(line) } else { State::Style }
            }
            State::Id if line.is_empty() => State::Id,
            State::Id => {
                p.reset_cue_values();
                // Blink `CollectCueId`.
                if line.contains("-->") {
                    p.collect_timings(line)
                } else {
                    p.id = line.to_owned();
                    State::TimingsAndSettings
                }
            }
            State::TimingsAndSettings if line.is_empty() => State::Id,
            State::TimingsAndSettings => p.collect_timings(line),
            State::CueText => p.collect_text(line),
            State::BadCue => {
                if line.is_empty() {
                    State::Id
                } else if line.contains("-->") {
                    p.recover_cue(line)
                } else {
                    State::BadCue
                }
            }
        };
    }
    match p.state {
        State::Initial => None,
        // Blink `FlushPendingCue`.
        State::CueText => {
            p.create_cue();
            Some(p.cues)
        }
        _ => Some(p.cues),
    }
}

impl Parser {
    /// Blink `CollectWebVTTBlock`.
    fn collect_block(&mut self, line: &str) -> State {
        if !self.previous_line.contains("-->") && line.strip_prefix("STYLE").is_some_and(|r| r.chars().all(is_space)) {
            return State::Style;
        }
        let state = self.check_and_recover_cue(line);
        if state != State::Header {
            if !self.previous_line.is_empty() && !self.previous_line.contains("-->") {
                self.id = self.previous_line.clone();
            }
            return state;
        }
        if self.previous_line.is_empty() {
            self.previous_line = line.to_owned();
        } else {
            self.previous_line.clear();
        }
        state
    }

    /// Blink `CheckAndRecoverCue`.
    fn check_and_recover_cue(&mut self, line: &str) -> State {
        if line.contains("-->") {
            let state = self.recover_cue(line);
            if state != State::BadCue {
                return state;
            }
        }
        State::Header
    }

    /// Blink `RecoverCue`.
    fn recover_cue(&mut self, line: &str) -> State {
        self.reset_cue_values();
        self.collect_timings(line)
    }

    /// Blink `CollectTimingsAndSettings`.
    fn collect_timings(&mut self, line: &str) -> State {
        let mut input = Scanner(line);
        input.skip_space();
        let Some(start) = collect_time_stamp(&mut input) else { return State::BadCue };
        self.start = start;
        input.skip_space();
        if !input.scan("-->") {
            return State::BadCue;
        }
        input.skip_space();
        let Some(end) = collect_time_stamp(&mut input) else { return State::BadCue };
        self.end = end;
        input.skip_space();
        self.settings = input.0.to_owned();
        State::CueText
    }

    /// Blink `CollectCueText`.
    fn collect_text(&mut self, line: &str) -> State {
        if line.is_empty() {
            self.create_cue();
            return State::Id;
        }
        if line.contains("-->") {
            self.create_cue();
            return self.recover_cue(line);
        }
        if !self.content.is_empty() {
            self.content.push('\n');
        }
        self.content.push_str(line);
        State::CueText
    }

    /// Blink `CreateNewCue`.
    fn create_cue(&mut self) {
        let mut settings = Settings::default();
        settings.parse(&self.settings);
        self.cues.push(ParsedCue {
            id: self.id.clone(),
            start: self.start,
            end: self.end,
            text: self.content.clone(),
            settings,
        });
    }

    /// Blink `ResetCueValues`.
    fn reset_cue_values(&mut self) {
        self.id.clear();
        self.settings.clear();
        self.start = 0.0;
        self.end = 0.0;
        self.content.clear();
    }
}

// --- текст cue (`vtt_tokenizer.cc`, `VTTTreeBuilder`) ---

/// Метка текста cue (Blink `VTTToken`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Token {
    Text(String),
    /// Имя, классы через пробел, аннотация.
    Start(String, String, String),
    End(String),
    Timestamp(String),
}

/// Blink `kVTTEndOfFileMarker`: страж в конце входа; такой же символ в самом тексте действует
/// так же, как у Blink.
const END: char = '\u{ffff}';

/// Blink `IsTokenizerWhitespace`.
fn is_tokenizer_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c')
}

/// Вход токенайзера (Blink `SegmentedString` со стражем).
struct Input {
    chars: Vec<char>,
    at: usize,
}

impl Input {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Blink `ProcessEntity` (после `&`): раскрытая ссылка или `&`.
    fn entity(&mut self, out: &mut String, additional: Option<char>) {
        let start = self.at;
        if !self.consume_entity(out, additional) {
            self.at = start;
            out.push('&');
        }
    }

    /// Blink `ConsumeHTMLEntity`; при `false` положение восстанавливает вызывающий.
    fn consume_entity(&mut self, out: &mut String, additional: Option<char>) -> bool {
        match self.peek() {
            Some('#') => {
                self.at += 1;
                let radix = if matches!(self.peek(), Some('x' | 'X')) {
                    self.at += 1;
                    16
                } else {
                    10
                };
                let mut value: Option<u32> = None;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(radix)) {
                    // Больше U+10FFFF — недопустимое значение до конца числа.
                    value = Some(value.unwrap_or(0).saturating_mul(radix).saturating_add(d).min(0x11_0000));
                    self.at += 1;
                }
                let Some(value) = value else { return false };
                if self.peek() == Some(';') {
                    self.at += 1;
                }
                out.push(legal_entity(value));
                true
            }
            Some(c) if c.is_ascii_alphabetic() => self.consume_named(out, additional),
            _ => false,
        }
    }

    /// Blink `ConsumeNamedEntity`: самое длинное имя таблицы.
    fn consume_named(&mut self, out: &mut String, additional: Option<char>) -> bool {
        let start = self.at;
        let mut name = String::new();
        let mut found = None;
        while let Some(c) = self.chars.get(start + name.chars().count()).copied() {
            name.push(c);
            // Таблица содержит и все начала имён — со значением (0, 0).
            let Some(&value) = html5ever::data::NAMED_ENTITIES.get(name.as_str()) else { break };
            if value.0 != 0 {
                found = Some((name.len(), c, value));
            }
        }
        let Some((len, last, (a, b))) = found else { return false };
        self.at = start + len;
        let next = self.peek().unwrap_or(END);
        if last != ';' && additional.is_some() && (next.is_ascii_alphanumeric() || next == '=') {
            return false;
        }
        out.extend([a, b].into_iter().filter(|v| *v != 0).filter_map(char::from_u32));
        true
    }

    /// Blink `VTTTokenizer::NextToken`.
    fn next(&mut self) -> Option<Token> {
        if self.peek()? == END {
            self.at += 1;
            return None;
        }
        let mut result = String::new();
        loop {
            match self.peek()? {
                '&' => {
                    self.at += 1;
                    self.entity(&mut result, None);
                }
                '<' if result.is_empty() => {
                    self.at += 1;
                    return self.tag();
                }
                '<' => return Some(Token::Text(result)),
                END => {
                    self.at += 1;
                    return Some(Token::Text(result));
                }
                c => {
                    result.push(c);
                    self.at += 1;
                }
            }
        }
    }

    /// Символы до `>` или конца; ограничитель съеден.
    fn rest_of_tag(&mut self, out: &mut String) {
        while let Some(c) = self.peek() {
            self.at += 1;
            if matches!(c, '>' | END) {
                return;
            }
            out.push(c);
        }
    }

    /// Состояния `kTagState` … `kTimestampTagState`.
    fn tag(&mut self) -> Option<Token> {
        let mut name = String::new();
        match self.peek()? {
            '/' => {
                self.at += 1;
                self.rest_of_tag(&mut name);
                return Some(Token::End(name));
            }
            c if c.is_ascii_digit() => {
                self.rest_of_tag(&mut name);
                return Some(Token::Timestamp(name));
            }
            _ => {}
        }
        let (mut classes, mut class, mut in_class) = (String::new(), String::new(), false);
        loop {
            let c = self.peek()?;
            self.at += 1;
            let end = matches!(c, '>' | END);
            if end || c == '.' || is_tokenizer_space(c) {
                if in_class {
                    // Blink `AddNewClass`.
                    if !classes.is_empty() {
                        classes.push(' ');
                    }
                    classes.push_str(&std::mem::take(&mut class));
                }
                if end {
                    return Some(Token::Start(name, classes, String::new()));
                }
                if c != '.' {
                    break;
                }
                in_class = true;
            } else if in_class {
                class.push(c);
            } else {
                name.push(c);
            }
        }
        let mut annotation = String::new();
        loop {
            let c = self.peek()?;
            self.at += 1;
            match c {
                '&' => self.entity(&mut annotation, Some('>')),
                '>' | END => return Some(Token::Start(name, classes, annotation)),
                c => annotation.push(c),
            }
        }
    }
}

/// Blink `AppendLegalEntityFor`.
fn legal_entity(value: u32) -> char {
    let c1 = value.checked_sub(0x80).and_then(|i| html5ever::data::C1_REPLACEMENTS.get(i as usize).copied().flatten());
    c1.or_else(|| char::from_u32(value).filter(|c| *c != '\0')).unwrap_or('\u{fffd}')
}

/// Метки текста cue по порядку.
pub(crate) fn tokens(text: &str) -> Vec<Token> {
    let mut input = Input { chars: text.chars().chain([END]).collect(), at: 0 };
    std::iter::from_fn(|| input.next()).collect()
}

/// Blink `SerializeTimeStamp`: `чч:мм:сс.ммм`.
pub(crate) fn serialize_time_stamp(seconds: f64) -> String {
    let ms = (seconds * 1000.0) as u64;
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}.{:03}", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}
