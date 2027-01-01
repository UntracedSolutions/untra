//! Генератор типов CDP из `.pdl` Chromium (ADR 055 п. 6).
//!
//! Только `std`, поэтому собирается отдельно от крейта (которому нужен результат):
//! `rustc --edition 2024 -O crates/cdp/examples/gen_protocol.rs -o <tmp>/gen && <tmp>/gen <каталог с browser_protocol.pdl и js_protocol.pdl> crates/cdp/src/protocol.rs`
//! Результат — `crates/cdp/src/protocol.rs` (коммитится; руками не правится, правится этот файл).
//! Домены: команды и события — только перечисленные в `DOMAINS`; типы — их все плюс достижимые из них в других доменах.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::{env, fs, path::Path, process};

const DOMAINS: &[&str] = &["Browser", "Target", "Page", "Runtime", "Network", "Emulation", "Input"];

#[derive(Default, Clone)]
struct Field {
    name: String,
    ty: String,
    optional: bool,
    array: bool,
    /// Значения встроенного `enum` (тип остаётся строкой).
    inline_enum: bool,
}

#[derive(Default)]
struct Type {
    name: String,
    base: String,
    array_of: Option<String>,
    values: Vec<String>,
    props: Vec<Field>,
}

#[derive(Default)]
struct Method {
    name: String,
    params: Vec<Field>,
    returns: Vec<Field>,
}

#[derive(Default)]
struct Domain {
    name: String,
    types: Vec<Type>,
    commands: Vec<Method>,
    events: Vec<Method>,
}

fn read_pdl(path: &Path, out: &mut String) {
    let text = fs::read_to_string(path).unwrap_or_else(|e| die(&format!("{}: {e}", path.display())));
    for line in text.lines() {
        if let Some(inc) = line.strip_prefix("include ") {
            read_pdl(&path.parent().unwrap().join(inc.trim()), out);
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn die(msg: &str) -> ! {
    eprintln!("gen_protocol: {msg}");
    process::exit(1)
}

fn strip_flags(s: &str) -> &str {
    let mut s = s.trim();
    loop {
        let mut cut = false;
        for f in ["experimental ", "deprecated "] {
            if let Some(r) = s.strip_prefix(f) {
                s = r;
                cut = true;
            }
        }
        if !cut {
            return s;
        }
    }
}

fn parse(text: &str) -> Vec<Domain> {
    let mut domains: Vec<Domain> = Vec::new();
    // раздел внутри элемента: properties/parameters/returns/enum
    let mut section = String::new();
    let mut in_event = false;
    for raw in text.lines() {
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        let line = strip_flags(raw);
        match indent {
            0 => {
                if let Some(n) = line.strip_prefix("domain ") {
                    domains.push(Domain { name: n.trim().to_string(), ..Default::default() });
                }
            }
            2 => {
                section.clear();
                in_event = line.starts_with("event ");
                let Some(d) = domains.last_mut() else { continue };
                if let Some(rest) = line.strip_prefix("type ") {
                    let (name, ext) = rest.split_once(" extends ").unwrap_or_else(|| die(&format!("type: {rest}")));
                    let mut t = Type { name: name.into(), ..Default::default() };
                    if let Some(item) = ext.strip_prefix("array of ") {
                        t.base = "array".into();
                        t.array_of = Some(item.trim().into());
                    } else {
                        t.base = ext.trim().into();
                    }
                    d.types.push(t);
                } else if let Some(n) = line.strip_prefix("command ") {
                    d.commands.push(Method { name: n.trim().into(), ..Default::default() });
                } else if let Some(n) = line.strip_prefix("event ") {
                    d.events.push(Method { name: n.trim().into(), ..Default::default() });
                }
            }
            4 => {
                section = line.trim().to_string();
            }
            6 => {
                let Some(d) = domains.last_mut() else { continue };
                if section == "enum" {
                    d.types.last_mut().unwrap().values.push(line.trim().into());
                    continue;
                }
                let mut s = raw.trim();
                let mut optional = false;
                loop {
                    if let Some(r) = s.strip_prefix("optional ") {
                        optional = true;
                        s = r;
                    } else if let Some(r) = s.strip_prefix("experimental ").or_else(|| s.strip_prefix("deprecated ")) {
                        s = r;
                    } else {
                        break;
                    }
                }
                let mut f = Field { optional, ..Default::default() };
                if let Some(r) = s.strip_prefix("array of ") {
                    let (ty, name) = r.rsplit_once(' ').unwrap();
                    (f.array, f.ty, f.name) = (true, ty.into(), name.into());
                } else if let Some(name) = s.strip_prefix("enum ") {
                    (f.ty, f.name, f.inline_enum) = ("string".into(), name.trim().into(), true);
                } else {
                    let (ty, name) = s.rsplit_once(' ').unwrap_or_else(|| die(&format!("field: {s}")));
                    (f.ty, f.name) = (ty.trim().into(), name.into());
                }
                match (section.as_str(), indent) {
                    ("properties", _) => d.types.last_mut().unwrap().props.push(f),
                    ("parameters", _) | ("returns", _) => {
                        let target = if in_event {
                            d.events.last_mut().unwrap()
                        } else {
                            d.commands.last_mut().unwrap()
                        };
                        if section == "returns" {
                            target.returns.push(f)
                        } else {
                            target.params.push(f)
                        }
                    }
                    _ => {}
                }
            }
            _ => {} // значения встроенного enum (отступ 8), описания
        }
    }
    domains
}

fn snake(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let prev_lower = i > 0 && (chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = i + 1 < chars.len() && chars[i + 1].is_lowercase();
            if i > 0 && (prev_lower || (chars[i - 1].is_uppercase() && next_lower)) {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else if c.is_alphanumeric() {
            out.push(*c);
        } else {
            out.push('_');
        }
    }
    const KW: &[&str] = &["type", "ref", "self", "crate", "super", "move", "match", "loop", "in", "as", "box", "fn", "mod", "use", "where", "async", "await", "dyn", "static", "const", "enum", "struct", "trait", "impl", "let", "mut", "pub", "return", "unsafe", "yield", "try", "macro", "final", "override", "priv", "typeof", "unsized", "virtual", "abstract", "become", "do"];
    if KW.contains(&out.as_str()) {
        if matches!(out.as_str(), "self" | "crate" | "super") { format!("{out}_") } else { format!("r#{out}") }
    } else {
        out
    }
}

fn pascal(s: &str) -> String {
    let mut out = String::new();
    let mut up = true;
    for c in s.chars() {
        if c.is_alphanumeric() {
            if up {
                out.extend(c.to_uppercase());
            } else {
                out.push(c);
            }
            up = false;
        } else {
            up = true;
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'V');
    }
    out
}

struct Ctx;

impl Ctx {
    fn rust_type(&self, f: &Field, enclosing: &str) -> String {
        let base = match f.ty.as_str() {
            "string" | "binary" => "String".to_string(),
            "integer" => "i64".into(),
            "number" => "f64".into(),
            "boolean" => "bool".into(),
            "any" | "object" => "serde_json::Value".into(),
            t => match t.split_once('.') {
                Some((d, n)) => format!("super::{}::{n}", d.to_lowercase()),
                None => t.to_string(),
            },
        };
        let base = if f.array { format!("Vec<{base}>") } else { base };
        if f.optional {
            if f.ty == enclosing && !f.array { format!("Option<Box<{base}>>") } else { format!("Option<{base}>") }
        } else {
            base
        }
    }

    fn fields(&self, fs: &[Field], enclosing: &str, out: &mut String) {
        for f in fs {
            let name = snake(&f.name);
            let _ = write!(out, "    #[serde(rename = \"{}\"", f.name);
            if f.optional {
                out.push_str(", default, skip_serializing_if = \"Option::is_none\"");
            }
            let _ = writeln!(out, ")]\n    pub {}: {},", name, self.rust_type(f, enclosing));
        }
    }

    fn emit_type(&self, t: &Type, out: &mut String) {
        let derive = "#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]";
        if t.base == "string" && !t.values.is_empty() {
            let _ = writeln!(out, "{derive}\npub enum {} {{", t.name);
            let mut seen = BTreeSet::new();
            for v in &t.values {
                let mut n = pascal(v);
                while !seen.insert(n.clone()) {
                    n.push('_');
                }
                let _ = writeln!(out, "    #[serde(rename = \"{v}\")]\n    {n},");
            }
            out.push_str("}\n");
        } else if t.base == "object" && !t.props.is_empty() {
            let _ = writeln!(out, "{derive}\npub struct {} {{", t.name);
            self.fields(&t.props, &t.name, out);
            out.push_str("}\n");
        } else {
            let ty = if let Some(item) = &t.array_of {
                let f = Field { ty: item.clone(), array: true, ..Default::default() };
                self.rust_type(&f, "")
            } else {
                let f = Field { ty: t.base.clone(), ..Default::default() };
                self.rust_type(&f, "")
            };
            let _ = writeln!(out, "pub type {} = {ty};", t.name);
        }
    }

    fn emit_method(&self, dom: &str, m: &Method, event: bool, out: &mut String) {
        let derive = "#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]";
        let base = pascal(&m.name);
        let (pname, rname) = if event { (format!("{base}Event"), String::new()) } else { (format!("{base}Params"), format!("{base}Returns")) };
        let _ = writeln!(out, "{derive}\npub struct {pname} {{");
        self.fields(&m.params, &pname, out);
        out.push_str("}\n");
        let _ = writeln!(out, "impl {pname} {{\n    pub const METHOD: &'static str = \"{dom}.{}\";\n}}", m.name);
        if !event {
            let _ = writeln!(out, "{derive}\npub struct {rname} {{");
            self.fields(&m.returns, &rname, out);
            out.push_str("}\n");
        }
    }
}

fn collect_refs(t: &Type, out: &mut Vec<String>) {
    out.push(t.base.clone());
    out.extend(t.array_of.clone());
    out.extend(t.props.iter().map(|f| f.ty.clone()));
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        die("usage: gen_protocol <pdl dir> <out.rs>");
    }
    let dir = Path::new(&args[1]);
    let mut text = String::new();
    read_pdl(&dir.join("browser_protocol.pdl"), &mut text);
    read_pdl(&dir.join("js_protocol.pdl"), &mut text);
    let all = parse(&text);
    let by_name: BTreeMap<String, &Domain> = all.iter().map(|d| (d.name.clone(), d)).collect();
    for d in DOMAINS {
        if !by_name.contains_key(*d) {
            die(&format!("нет домена {d}"));
        }
    }
    // Нужные типы: все типы выбранных доменов + достижимые по ссылкам.
    let mut need: BTreeSet<(String, String)> = BTreeSet::new();
    let mut work: Vec<(String, String)> = Vec::new();
    for dn in DOMAINS {
        let d = by_name[*dn];
        for t in &d.types {
            work.push((dn.to_string(), t.name.clone()));
        }
        for m in d.commands.iter().chain(&d.events) {
            for f in m.params.iter().chain(&m.returns) {
                work.push((dn.to_string(), f.ty.clone()));
            }
        }
    }
    while let Some((dn, ty)) = work.pop() {
        let (dn, ty) = match ty.split_once('.') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (dn, ty),
        };
        let Some(d) = by_name.get(&dn) else { continue };
        let Some(t) = d.types.iter().find(|t| t.name == ty) else { continue };
        if need.insert((dn.clone(), ty)) {
            let mut refs = Vec::new();
            collect_refs(t, &mut refs);
            work.extend(refs.into_iter().map(|r| (dn.clone(), r)));
        }
    }
    let ctx = Ctx;
    let mut out = String::from("// Сгенерировано crates/cdp/examples/gen_protocol.rs из .pdl Chromium 157.0.8103.78 (js_protocol — V8 152.2.0).\n// Не править руками: правится генератор (ADR 055 п. 6).\n\n");
    let mut mods: BTreeSet<String> = need.iter().map(|(d, _)| d.clone()).collect();
    mods.extend(DOMAINS.iter().map(|d| d.to_string()));
    for dn in &mods {
        let d = by_name[dn];
        let _ = writeln!(out, "pub mod {} {{\n    #![allow(unused_imports)]", dn.to_lowercase());
        let mut body = String::new();
        for t in d.types.iter().filter(|t| need.contains(&(dn.clone(), t.name.clone()))) {
            ctx.emit_type(t, &mut body);
        }
        if DOMAINS.contains(&dn.as_str()) {
            for m in &d.commands {
                ctx.emit_method(dn, m, false, &mut body);
            }
            for m in &d.events {
                ctx.emit_method(dn, m, true, &mut body);
            }
        }
        for l in body.lines() {
            let _ = writeln!(out, "    {l}");
        }
        out.push_str("}\n\n");
    }
    fs::write(&args[2], out).unwrap_or_else(|e| die(&e.to_string()));
}
