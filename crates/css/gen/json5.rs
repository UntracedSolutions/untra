//! Небольшой разборщик JSON5 для данных Blink (`css_properties.json5`): комментарии, ключи без
//! кавычек, строки в одинарных и двойных кавычках, висячие запятые. Числа хранятся исходным
//! текстом. Без новых зависимостей; образец — `bindings/gen/json5.rs`.

#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, k: &str) -> Option<&Value> {
        match self {
            Value::Obj(m) => m.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> &[Value] {
        match self {
            Value::Arr(a) => a,
            _ => &[],
        }
    }
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn line(&self) -> usize {
        self.s[..self.i.min(self.s.len())]
            .iter()
            .filter(|c| **c == b'\n')
            .count()
            + 1
    }
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{}: ожидалось {what}", self.line()))
    }
    fn ws(&mut self) {
        loop {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.s[self.i..].starts_with(b"//") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1;
                }
            } else if self.s[self.i..].starts_with(b"/*") {
                match self.s[self.i + 2..].windows(2).position(|w| w == b"*/") {
                    Some(p) => self.i += p + 4,
                    None => self.i = self.s.len(),
                }
            } else {
                return;
            }
        }
    }
    fn string(&mut self) -> Result<String, String> {
        let q = self.s[self.i];
        self.i += 1;
        let mut out = Vec::new();
        while self.i < self.s.len() && self.s[self.i] != q {
            if self.s[self.i] == b'\\' {
                self.i += 1;
                match self.s.get(self.i) {
                    Some(b'n') => out.push(b'\n'),
                    Some(b't') => out.push(b'\t'),
                    Some(b'r') => out.push(b'\r'),
                    Some(b'b') => out.push(0x08),
                    Some(b'f') => out.push(0x0c),
                    Some(b'0') if !self.s.get(self.i + 1).is_some_and(u8::is_ascii_digit) => {
                        out.push(0)
                    }
                    Some(c @ (b'\\' | b'\'' | b'"' | b'/')) => out.push(*c),
                    Some(b'u') => {
                        let c = self.unicode_escape()?;
                        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                    _ => return self.err("известная escape-последовательность"),
                }
            } else {
                out.push(self.s[self.i]);
            }
            self.i += 1;
        }
        if self.i >= self.s.len() {
            return self.err("конец строки");
        }
        self.i += 1;
        String::from_utf8(out).map_err(|_| format!("{}: строка не UTF-8", self.line()))
    }
    /// Четыре шестнадцатеричные цифры после `\u` (курсор на `u`); курсор — на последней цифре.
    fn hex4(&mut self) -> Result<u32, String> {
        let Some(digits) = self.s.get(self.i + 1..self.i + 5) else {
            return self.err("4 цифры после `\\u`");
        };
        let mut v = 0;
        for d in digits {
            match (*d as char).to_digit(16) {
                Some(x) => v = v * 16 + x,
                None => return self.err("4 цифры после `\\u`"),
            }
        }
        self.i += 4;
        Ok(v)
    }
    /// `\uXXXX`, суррогатная пара — двумя последовательностями подряд.
    fn unicode_escape(&mut self) -> Result<char, String> {
        let hi = self.hex4()?;
        let code = if (0xD800..0xDC00).contains(&hi) {
            if self.s.get(self.i + 1..self.i + 3) != Some(b"\\u") {
                return self.err("вторая половина суррогатной пары");
            }
            self.i += 2;
            let lo = self.hex4()?;
            if !(0xDC00..0xE000).contains(&lo) {
                return self.err("вторая половина суррогатной пары");
            }
            0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
        } else {
            hi
        };
        match char::from_u32(code) {
            Some(c) => Ok(c),
            None => self.err("скалярное значение Unicode"),
        }
    }
    fn word(&mut self) -> String {
        let st = self.i;
        while self.i < self.s.len()
            && (self.s[self.i].is_ascii_alphanumeric() || b"_$.+-".contains(&self.s[self.i]))
        {
            self.i += 1;
        }
        String::from_utf8_lossy(&self.s[st..self.i]).into_owned()
    }
    fn value(&mut self) -> Result<Value, String> {
        self.ws();
        match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                let mut m = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b'}') {
                        self.i += 1;
                        return Ok(Value::Obj(m));
                    }
                    let k = match self.s.get(self.i) {
                        Some(b'"' | b'\'') => self.string()?,
                        _ => self.word(),
                    };
                    if k.is_empty() {
                        return self.err("ключ");
                    }
                    self.ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return self.err("`:`");
                    }
                    self.i += 1;
                    let v = self.value()?;
                    m.push((k, v));
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {}
                        _ => return self.err("`,` или `}`"),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                let mut a = Vec::new();
                loop {
                    self.ws();
                    if self.s.get(self.i) == Some(&b']') {
                        self.i += 1;
                        return Ok(Value::Arr(a));
                    }
                    a.push(self.value()?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {}
                        _ => return self.err("`,` или `]`"),
                    }
                }
            }
            Some(b'"' | b'\'') => self.string().map(Value::Str),
            Some(_) => {
                let w = self.word();
                match w.as_str() {
                    "true" => Ok(Value::Bool(true)),
                    "false" => Ok(Value::Bool(false)),
                    "null" => Ok(Value::Null),
                    _ => match w.parse::<f64>() {
                        Ok(_) => Ok(Value::Num(w)),
                        Err(_) => self.err("значение"),
                    },
                }
            }
            None => self.err("значение"),
        }
    }
}

pub fn parse(src: &str) -> Result<Value, String> {
    let mut p = P {
        s: src.as_bytes(),
        i: 0,
    };
    let v = p.value()?;
    p.ws();
    if p.i < p.s.len() {
        return p.err("конец файла");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::{Value, parse};

    fn s(src: &str) -> Result<String, String> {
        let v = parse(src)?;
        Ok(v.get("k")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    #[test]
    fn escapes() {
        assert_eq!(s(r#"{k: "a\"b\\c\/d\n"}"#).unwrap(), "a\"b\\c/d\n");
        assert_eq!(s(r"{k: 'éA'}").unwrap(), "\u{e9}A");
        assert_eq!(s(r#"{k: "😀"}"#).unwrap(), "\u{1F600}");
        assert!(s(r#"{k: "\u00"}"#).is_err());
        assert!(s(r#"{k: "\uZZZZ"}"#).is_err());
        assert!(s(r#"{k: "\ud83d"}"#).is_err());
        assert!(s(r#"{k: "\ude00"}"#).is_err());
        assert!(s(r#"{k: "\q"}"#).is_err());
    }

    #[test]
    fn json5_forms() {
        let v = parse("// c\n{a: [1, 'x', true, null,], /* c */ \"b\": -2.5,}").unwrap();
        let a = v.get("a").map(Value::as_arr).unwrap_or_default();
        assert_eq!(a.len(), 4);
        assert!(matches!(a[2], Value::Bool(true)) && matches!(a[3], Value::Null));
        assert!(matches!(v.get("b"), Some(Value::Num(n)) if n == "-2.5"));
    }
}
