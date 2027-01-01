// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/build/scripts/):
//   make_element_factory.py (`_interface`, `_js_interface`), blinkbuild/name_style_converter.py
//   (`SPECIAL_TOKENS`, `tokenize_name`, `to_upper_camel_case`).

//! Таблицы «тег → интерфейс» пространств HTML, SVG и MathML (`core/html/html_tag_names.json5`,
//! `core/svg/svg_tag_names.json5`, `core/mathml/mathml_tag_names.json5`) по правилам
//! генераторов Blink (`make_element_factory.py`, `make_element_type_helpers.py`):
//! интерфейс JS — `JSInterfaceName`, иначе `interfaceName`, иначе
//! `<namespace>` + имя тега в `UpperCamelCase` (`NameStyleConverter`) + `Element`;
//! `runtimeEnabled` — признак тега: выключен — элемента нет в фабрике, создаётся запасной
//! (`fallbackJSInterfaceName`, иначе `fallbackInterfaceName`).

use crate::json5::Value;

/// Тег: локальное имя, интерфейс JS, признак тега, имя класса
/// выведено по умолчанию (а не задано `interfaceName`).
#[derive(Clone, Debug)]
pub struct Tag {
    pub name: String,
    pub js: String,
    pub feature: Option<String>,
    pub derived: bool,
}

/// Таблица тегов пространства имён.
#[derive(Clone, Debug, Default)]
pub struct Tags {
    /// `metadata.namespace` (`HTML`, `SVG`, `MathML`): базовый интерфейс — `<namespace>Element`.
    pub namespace: String,
    /// Запасной интерфейс JS (`metadata.fallbackJSInterfaceName`, иначе `fallbackInterfaceName`).
    pub fallback: String,
    pub tags: Vec<Tag>,
}

/// `SPECIAL_TOKENS` (`name_style_converter.py`), порядок — как там (по длине).
const SPECIAL_TOKENS: &[&str] = &[
    "WebCodecs", "WebSocket", "String16", "Float32", "Float64", "Base64", "IFrame", "Latin1", "MathML",
    "PlugIn", "SQLite", "Uint16", "Uint32", "WebGL2", "webgl2", "WebGPU", "ASCII", "CSSOM", "CType",
    "DList", "Int16", "Int32", "MPath", "OList", "TSpan", "UList", "UTF16", "Uint8", "WebGL", "XPath",
    "ETC1", "etc1", "HTML", "Int8", "S3TC", "s3tc", "SPv2", "UTF8", "sRGB", "URLs", "API", "CSS", "DNS",
    "DOM", "EXT", "RTC", "SVG", "XSS", "2D", "AX", "FE", "JS", "V0", "V8", "v8", "XR",
];

/// Длина совпадения `_TOKEN_RE` в начале `s` (альтернативы по порядку: особые токены,
/// `[A-Z]?[a-z]+`, `[A-Z]+(?![a-z])`, `[0-9][Dd](?![a-z])`, `[0-9]+`).
fn token_at(s: &[u8]) -> Option<usize> {
    if let Some(t) = SPECIAL_TOKENS.iter().find(|t| s.starts_with(t.as_bytes())) {
        return Some(t.len());
    }
    let run = |from: usize, f: fn(&u8) -> bool| s[from..].iter().take_while(|c| f(c)).count();
    let lower = |i: usize| s.get(i).is_some_and(u8::is_ascii_lowercase);
    let up = usize::from(s.first().is_some_and(u8::is_ascii_uppercase));
    let low = run(up, u8::is_ascii_lowercase);
    if low > 0 {
        return Some(up + low);
    }
    let caps = run(0, u8::is_ascii_uppercase);
    // Жадно с откатом: последняя прописная перед строчной уходит следующему токену.
    let caps = if lower(caps) { caps - 1 } else { caps };
    if caps > 0 {
        return Some(caps);
    }
    if s.first().is_some_and(u8::is_ascii_digit) && matches!(s.get(1), Some(b'D' | b'd')) && !lower(2) {
        return Some(2);
    }
    let digits = run(0, u8::is_ascii_digit);
    (digits > 0).then_some(digits)
}

/// `tokenize_name`: сначала особый токен с цифрами в начале без учёта регистра, затем
/// `findall` по `_TOKEN_RE` (символы вне токенов — разделители).
fn tokenize(name: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = name;
    if let Some(t) = SPECIAL_TOKENS
        .iter()
        .filter(|t| t.bytes().any(|c| c.is_ascii_digit()))
        .find(|t| rest.get(..t.len()).is_some_and(|p| p.eq_ignore_ascii_case(t)))
    {
        out.push(&rest[..t.len()]);
        rest = &rest[t.len()..];
    }
    let mut i = 0;
    while i < rest.len() {
        match token_at(&rest.as_bytes()[i..]) {
            Some(n) => {
                out.push(&rest[i..i + n]);
                i += n;
            }
            None => i += 1,
        }
    }
    out
}

/// `NameStyleConverter.to_upper_camel_case`: первый токен в нижнем регистре, совпавший с
/// особым токеном без учёта регистра, заменяется им; у каждого токена первая буква — заглавная.
fn upper_camel(name: &str) -> String {
    let mut out = String::new();
    for (i, t) in tokenize(name).into_iter().enumerate() {
        let t = match SPECIAL_TOKENS.iter().find(|s| i == 0 && t.to_lowercase() == t && s.to_lowercase() == t) {
            Some(s) => *s,
            None => t,
        };
        let mut c = t.chars();
        if let Some(f) = c.next() {
            out.extend(f.to_uppercase());
            out.push_str(c.as_str());
        }
    }
    out
}

/// Имя класса по умолчанию (`make_element_factory.py`, `_interface`; `HTML` → `Html` — как там).
fn default_interface(ns: &str, name: &str) -> String {
    let n = upper_camel(name);
    let n = if n == "HTML" { "Html".to_string() } else { n };
    format!("{ns}{n}Element")
}

pub fn parse(v: &Value) -> Result<Tags, String> {
    let meta = v.get("metadata").ok_or("нет metadata")?;
    let namespace = meta.get("namespace").and_then(Value::as_str).ok_or("нет metadata.namespace")?.to_string();
    // Запасной интерфейс JS (`_js_interface` запасного): `fallbackJSInterfaceName` (SVG,
    // MathML), иначе `fallbackInterfaceName` (HTML).
    let fallback = meta
        .get("fallbackJSInterfaceName")
        .or_else(|| meta.get("fallbackInterfaceName"))
        .and_then(Value::as_str)
        .ok_or("нет metadata.fallbackInterfaceName")?
        .to_string();
    let mut tags = Vec::new();
    for e in v.get("data").ok_or("нет data")?.as_arr() {
        let (name, iface, js, feature) = match e {
            Value::Str(s) => (s.clone(), None, None, None),
            Value::Obj(_) => {
                let s = |k: &str| e.get(k).and_then(Value::as_str).map(String::from);
                (s("name").ok_or("запись без name")?, s("interfaceName"), s("JSInterfaceName"), s("runtimeEnabled"))
            }
            _ => return Err("запись data — строка или объект".into()),
        };
        if tags.iter().any(|t: &Tag| t.name == name) {
            return Err(format!("тег {name} повторён"));
        }
        let derived = iface.is_none();
        let class = iface.unwrap_or_else(|| default_interface(&namespace, &name));
        tags.push(Tag {
            name,
            js: js.unwrap_or(class),
            feature,
            derived,
        });
    }
    tags.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Tags { namespace, fallback, tags })
}
