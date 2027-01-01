// Copyright 2016 The Chromium Authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the Chromium LICENSE file (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78,
// third_party/blink/renderer/modules/eventsource/event_source_parser.cc (+ _test.cc).

//! Разборщик потока `text/event-stream` (HTML §9.2.6, Blink `EventSourceParser`): строки
//! с `\r\n`/`\r`/`\n`, BOM в начале потока, поля `event`/`data`/`id`/`retry`.

/// Задержка повторного подключения по умолчанию (Blink `EventSource::kDefaultReconnectDelay`).
pub(crate) const DEFAULT_RECONNECT_DELAY: u64 = 3000;

const BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// То, что разбор сообщает объекту (Blink `EventSourceParser::Client`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    /// `OnMessageEvent`: тип (`message`, если поля `event` не было), данные и `lastEventId`.
    Message { event: String, data: String, id: String },
    /// `OnReconnectionTimeSet`.
    Retry(u64),
}

pub(crate) struct Parser {
    /// Незаконченная строка.
    line: Vec<u8>,
    is_recognizing_bom: bool,
    is_recognizing_crlf: bool,
    is_stopped: bool,
    /// Значение поля `event` текущего события; `None` — не было.
    event_type: Option<String>,
    /// Накопленные `data` (каждая строка — с `\n` в конце).
    data: Vec<u8>,
    id: String,
    last_event_id: String,
}

impl Parser {
    pub(crate) fn new(last_event_id: &str) -> Self {
        Parser {
            line: Vec::new(),
            is_recognizing_bom: true,
            is_recognizing_crlf: false,
            is_stopped: false,
            event_type: None,
            data: Vec::new(),
            id: last_event_id.to_string(),
            last_event_id: last_event_id.to_string(),
        }
    }

    pub(crate) fn last_event_id(&self) -> &str {
        &self.last_event_id
    }

    /// Blink `EventSourceParser::Stop`.
    pub(crate) fn stop(&mut self) {
        self.is_stopped = true;
    }

    /// Blink `EventSourceParser::AddBytes`: `client` зовётся на каждое событие и смену задержки;
    /// `false` — разбор остановлен (`Stop` из обработчика): остаток байт отбрасывается.
    pub(crate) fn add_bytes(&mut self, bytes: &[u8], client: &mut dyn FnMut(Item) -> bool) {
        // Строка — `self.line` и `bytes[start..(следующий перевод строки)]`.
        let mut start = 0;
        let mut i = 0;
        while i < bytes.len() && !self.is_stopped {
            // BOM не содержит CR и LF, поэтому BOM и перевод строки разбираются отдельно.
            if self.is_recognizing_bom && self.line.len() + (i - start) == BOM.len() {
                let mut line = self.line.clone();
                line.extend_from_slice(&bytes[start..i]);
                self.is_recognizing_bom = false;
                if line == BOM {
                    start = i;
                    self.line.clear();
                    i += 1;
                    continue;
                }
            }
            if self.is_recognizing_crlf && bytes[i] == b'\n' {
                // Вторая половина `\r\n`.
                self.is_recognizing_crlf = false;
                start += 1;
                i += 1;
                continue;
            }
            self.is_recognizing_crlf = false;
            if bytes[i] == b'\r' || bytes[i] == b'\n' {
                self.line.extend_from_slice(&bytes[start..i]);
                self.parse_line(client);
                self.line.clear();
                start = i + 1;
                self.is_recognizing_crlf = bytes[i] == b'\r';
                self.is_recognizing_bom = false;
            }
            i += 1;
        }
        if self.is_stopped {
            return;
        }
        self.line.extend_from_slice(&bytes[start.min(bytes.len())..]);
    }

    fn parse_line(&mut self, client: &mut dyn FnMut(Item) -> bool) {
        let line = std::mem::take(&mut self.line);
        let keep = self.parse_fields(&line, client);
        self.line = line;
        if !keep {
            self.is_stopped = true;
        }
    }

    fn parse_fields(&mut self, line: &[u8], client: &mut dyn FnMut(Item) -> bool) -> bool {
        if line.is_empty() {
            self.last_event_id = self.id.clone();
            // Пустая строка — отправка события.
            let mut keep = true;
            if !self.data.is_empty() {
                debug_assert_eq!(self.data.last(), Some(&b'\n'));
                let data = from_utf8(&self.data[..self.data.len() - 1]);
                let event = self.event_type.take().filter(|t| !t.is_empty()).unwrap_or_else(|| "message".to_string());
                keep = client(Item::Message { event, data, id: self.last_event_id.clone() });
                self.data.clear();
            }
            self.event_type = None;
            return keep;
        }
        let (name_end, value_start) = match line.iter().position(|&b| b == b':') {
            None => (line.len(), line.len()),
            Some(p) => {
                let mut v = p + 1;
                if v < line.len() && line[v] == b' ' {
                    v += 1;
                }
                (p, v)
            }
        };
        let name = from_utf8(&line[..name_end]);
        let value = &line[value_start..];
        match name.as_str() {
            "event" => {
                self.event_type = Some(from_utf8(value));
                true
            }
            "data" => {
                self.data.extend_from_slice(value);
                self.data.push(b'\n');
                true
            }
            "id" => {
                if !value.contains(&0) {
                    self.id = from_utf8(value);
                }
                true
            }
            "retry" => {
                if value.is_empty() {
                    client(Item::Retry(DEFAULT_RECONNECT_DELAY))
                } else if value.iter().all(u8::is_ascii_digit) {
                    // `StringToUint64` строгий: переполнение — ошибка, значение пропущено.
                    match from_utf8(value).parse::<u64>() {
                        Ok(t) => client(Item::Retry(t)),
                        Err(_) => true,
                    }
                } else {
                    true
                }
            }
            // Неизвестное поле игнорируется.
            _ => true,
        }
    }
}

/// Blink `FromUTF8`: UTF-8 с заменой неверных последовательностей на U+FFFD.
fn from_utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> (Parser, Vec<Item>) {
        let mut p = Parser::new("");
        let mut out = Vec::new();
        for c in chunks {
            p.add_bytes(c, &mut |i| {
                out.push(i);
                true
            });
        }
        (p, out)
    }

    fn one_by_one(s: &[u8]) -> (Parser, Vec<Item>) {
        let chunks: Vec<&[u8]> = s.chunks(1).collect();
        run(&chunks)
    }

    fn msg(event: &str, data: &str, id: &str) -> Item {
        Item::Message { event: event.into(), data: data.into(), id: id.into() }
    }

    #[test]
    fn empty_message_event_is_not_dispatched() {
        let (p, e) = run(&[b"\n"]);
        assert!(e.is_empty());
        assert_eq!(p.last_event_id(), "");
    }

    #[test]
    fn dispatch_simple_message_event() {
        let (p, e) = run(&[b"data:hello\n\n"]);
        assert_eq!(e, [msg("message", "hello", "")]);
        assert_eq!(p.last_event_id(), "");
    }

    #[test]
    fn construct_with_last_event_id() {
        let mut p = Parser::new("hoge");
        assert_eq!(p.last_event_id(), "hoge");
        let mut e = Vec::new();
        p.add_bytes(b"data:hello\n\n", &mut |i| {
            e.push(i);
            true
        });
        assert_eq!(e, [msg("message", "hello", "hoge")]);
        assert_eq!(p.last_event_id(), "hoge");
    }

    #[test]
    fn dispatch_message_event_with_last_event_id() {
        let (p, e) = run(&[b"id:99\ndata:hello\n"]);
        assert_eq!(p.last_event_id(), "");
        assert!(e.is_empty());
        let (p, e) = run(&[b"id:99\ndata:hello\n", b"\n"]);
        assert_eq!(e, [msg("message", "hello", "99")]);
        assert_eq!(p.last_event_id(), "99");
    }

    #[test]
    fn last_event_id_can_be_updated_even_when_data_is_empty() {
        let (p, e) = run(&[b"id:99\n"]);
        assert_eq!(p.last_event_id(), "");
        assert!(e.is_empty());
        let (p, e) = run(&[b"id:99\n", b"\n"]);
        assert!(e.is_empty());
        assert_eq!(p.last_event_id(), "99");
    }

    #[test]
    fn dispatch_message_event_with_custom_event_type() {
        let (_, e) = run(&[b"event:foo\ndata:hello\n\n"]);
        assert_eq!(e, [msg("foo", "hello", "")]);
    }

    #[test]
    fn retry_takes_effect_even_when_not_dispatching() {
        let (_, e) = run(&[b"retry:999\n"]);
        assert_eq!(e, [Item::Retry(999)]);
    }

    #[test]
    fn event_type_should_be_reset() {
        let (_, e) = run(&[b"event:foo\ndata:hello\n\ndata:bye\n\n"]);
        assert_eq!(e, [msg("foo", "hello", ""), msg("message", "bye", "")]);
    }

    #[test]
    fn data_should_be_reset() {
        let (_, e) = run(&[b"data:hello\n\n\n"]);
        assert_eq!(e, [msg("message", "hello", "")]);
    }

    #[test]
    fn last_event_id_should_not_be_reset() {
        let (p, e) = run(&[b"id:99\ndata:hello\n\ndata:bye\n\n"]);
        assert_eq!(p.last_event_id(), "99");
        assert_eq!(e, [msg("message", "hello", "99"), msg("message", "bye", "99")]);
    }

    #[test]
    fn various_new_lines_should_be_allowed() {
        let (_, e) = one_by_one(b"data:hello\r\n\rdata:bye\r\r");
        assert_eq!(e, [msg("message", "hello", ""), msg("message", "bye", "")]);
    }

    #[test]
    fn retry_with_empty_value_should_restore_default_value() {
        let (_, e) = run(&[b"retry\n"]);
        assert_eq!(e, [Item::Retry(DEFAULT_RECONNECT_DELAY)]);
    }

    #[test]
    fn non_digit_retry_should_be_ignored() {
        let (_, e) = run(&[
            b"retry:a0\n",
            b"retry:xi\n",
            b"retry:2a\n",
            b"retry:09a\n",
            b"retry:1\x08\n",
            b"retry:  1234\n",
            b"retry:456 \n",
        ]);
        assert!(e.is_empty());
    }

    #[test]
    fn unrecognized_field_should_be_ignored() {
        let (_, e) = run(&[b"data:hello\nhoge:fuga\npiyo\n\n"]);
        assert_eq!(e, [msg("message", "hello", "")]);
    }

    #[test]
    fn comment_should_be_ignored() {
        let (_, e) = run(&[b"data:hello\n:event:a\n\n"]);
        assert_eq!(e, [msg("message", "hello", "")]);
    }

    #[test]
    fn bom_should_be_ignored() {
        // Первая строка распознана (BOM), вторая — нет (BOM — часть имени поля).
        let (_, e) = run(&[b"\xef\xbb\xbfdata:hello\n", b"\xef\xbb\xbfdata:bye\n", b"\n"]);
        assert_eq!(e, [msg("message", "hello", "")]);
    }

    #[test]
    fn bom_should_be_ignored_one_by_one() {
        let (_, e) = one_by_one(b"\xef\xbb\xbfdata:hello\n\xef\xbb\xbfdata:bye\n\n");
        assert_eq!(e, [msg("message", "hello", "")]);
    }

    #[test]
    fn colonless_line_should_be_treated_as_name_only_field() {
        let (_, e) = run(&[b"data:hello\nevent:a\nevent\n\n"]);
        assert_eq!(e, [msg("message", "hello", "")]);
    }

    #[test]
    fn at_most_one_leading_space_can_be_skipped() {
        let (_, e) = run(&[b"data:  hello  \nevent:  type \n\n"]);
        assert_eq!(e, [msg(" type ", " hello  ", "")]);
    }

    #[test]
    fn data_should_accumulate() {
        let (_, e) = run(&[b"data\ndata:hello\ndata: world\ndata\n\n"]);
        assert_eq!(e, [msg("message", "\nhello\nworld\n", "")]);
    }

    #[test]
    fn event_should_not_accumulate() {
        let (_, e) = run(&[b"data:hello\nevent:a\nevent:b\n\n"]);
        assert_eq!(e, [msg("b", "hello", "")]);
    }

    #[test]
    fn feed_data_one_by_one() {
        let (_, e) = one_by_one(b"data:hello\r\ndata:world\revent:a\revent:b\nid:4\n\nid:8\ndata:bye\r\n\r");
        assert_eq!(e, [msg("b", "hello\nworld", "4"), msg("message", "bye", "8")]);
    }

    #[test]
    fn invalid_utf8_sequence() {
        let (_, e) = run(&[b"data:\xffhello\xc2\ndata:bye\n\n"]);
        assert_eq!(e, [msg("message", "\u{fffd}hello\u{fffd}\nbye", "")]);
    }

    #[test]
    fn stop_while_parsing() {
        let mut p = Parser::new("");
        let mut e = Vec::new();
        p.add_bytes(b"data:hello\nid:99\n\nid:44\ndata:bye\n\n", &mut |i| {
            e.push(i);
            false
        });
        assert_eq!(e, [msg("message", "hello", "99")]);
        assert_eq!(p.last_event_id(), "99");
    }

    #[test]
    fn ignore_id_having_null_character() {
        let (p, e) = run(&[b"id:99\ndata:hello\n\nid:4\x0023\ndata:bye\n\n"]);
        assert_eq!(p.last_event_id(), "99");
        assert_eq!(e, [msg("message", "hello", "99"), msg("message", "bye", "99")]);
    }
}
