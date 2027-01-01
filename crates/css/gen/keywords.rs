//! Ключевые слова значений: `css_value_keywords.json5` → `ValueId` (`CSSValueID` без `kInvalid`)
//! в порядке файла по правилам Blink `make_css_value_keywords.py`: имя хранится как в файле
//! (`rotateX`), поиск — по нижнему регистру ASCII.

use crate::json5::Value;

pub struct Keyword {
    pub name: String,
    pub variant: String,
    /// `mode: "QuirksOrUASheet"` и подобные — слово разрешено только вне авторских листов.
    pub mode: Option<String>,
}

fn variant(name: &str) -> Result<String, String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(format!("ключевое слово вне [A-Za-z0-9-]: {name:?}"));
    }
    let mut v: String = name
        .split('-')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect();
    // `name_utilities.py::enum_key_for_css_keyword`: `-infinity` → `kNegativeInfinity`.
    if name == "-infinity" {
        v.insert_str(0, "Negative");
    }
    // `self` — ключевое слово Rust.
    if v == "Self" {
        v.push_str("Kw");
    }
    if v.starts_with(|c: char| c.is_ascii_digit()) {
        v.insert(0, 'N');
    }
    Ok(v)
}

pub fn build(root: &Value) -> Result<Vec<Keyword>, String> {
    let data = root.get("data").ok_or("нет data")?;
    let mut out: Vec<Keyword> = Vec::new();
    for e in data.as_arr() {
        let (name, mode) = match e {
            Value::Str(s) => (s.clone(), None),
            Value::Obj(_) => (
                e.get("name")
                    .and_then(Value::as_str)
                    .ok_or("ключевое слово без name")?
                    .to_string(),
                e.get("mode").and_then(Value::as_str).map(str::to_string),
            ),
            _ => return Err("неожиданная запись в data".into()),
        };
        let variant = variant(&name)?;
        if out
            .iter()
            .any(|k| k.name.eq_ignore_ascii_case(&name) || k.variant == variant)
        {
            return Err(format!("повтор ключевого слова {name:?}"));
        }
        out.push(Keyword {
            name,
            variant,
            mode,
        });
    }
    Ok(out)
}

pub fn emit(kw: &[Keyword]) -> String {
    let mut o = String::new();
    o.push_str(
        "/// `CSSValueID` без `kInvalid`: порядок `css_value_keywords.json5`.\n\
         #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]\n#[repr(u16)]\npub enum ValueId {\n",
    );
    for k in kw {
        o.push_str(&format!("    {},\n", k.variant));
    }
    o.push_str("}\n\n");
    o.push_str(&format!(
        "pub(crate) const VALUE_COUNT: usize = {};\n",
        kw.len()
    ));
    o.push_str("pub(crate) static VALUE_IDS: [ValueId; VALUE_COUNT] = [\n");
    for k in kw {
        o.push_str(&format!("    ValueId::{},\n", k.variant));
    }
    o.push_str("];\n");
    // Имена одной строкой, концы — в `VALUE_NAME_ENDS` (индекс i: имя `[ends[i-1], ends[i])`).
    let mut all = String::new();
    let mut ends = Vec::with_capacity(kw.len());
    for k in kw {
        all.push_str(&k.name);
        ends.push(all.len());
    }
    o.push_str(&format!("pub(crate) static VALUE_STR: &str = {all:?};\n"));
    o.push_str(&format!(
        "pub(crate) static VALUE_NAME_ENDS: [u32; VALUE_COUNT] = {ends:?};\n"
    ));
    o.push_str("pub(crate) static VALUE_UA_ONLY: [bool; VALUE_COUNT] = [\n");
    for k in kw {
        o.push_str(&format!("    {},\n", k.mode.is_some()));
    }
    o.push_str("];\n");
    o.push_str("pub(crate) fn value_from_lower(s: &str) -> Option<ValueId> {\n    Some(match s {\n");
    for k in kw {
        o.push_str(&format!(
            "        {:?} => ValueId::{},\n",
            k.name.to_ascii_lowercase(),
            k.variant
        ));
    }
    o.push_str("        _ => return None,\n    })\n}\n");
    o
}
