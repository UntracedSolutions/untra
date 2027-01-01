//! Разбор IDL Chromium (диалект Blink) в синтаксическое дерево.
//!
//! Свой разборщик вместо приведения диалекта к WebIDL: Blink расширяет
//! грамматику (`ObservableArray<T>`, `[Exposed(Window Feature)]`, списки строк
//! в расширенных атрибутах), а разбор должен падать с путём и строкой, а не
//! пропускать непонятное.

/// Лексема и её строка в файле.
#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Id(String),
    Num(String),
    Str(String),
    Punct(&'static str),
}

const PUNCTS: &[&str] = &[
    "...", "(", ")", "[", "]", "{", "}", "<", ">", ",", ";", ":", "=", "?", "*", "-", ".",
];

fn lex(src: &str) -> Result<Vec<(Tok, u32)>, String> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut line = 1u32;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if src[i..].starts_with("//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if src[i..].starts_with("/*") {
            let end = src[i + 2..]
                .find("*/")
                .ok_or_else(|| format!("{line}: незакрытый комментарий"))?;
            line += src[i..i + 2 + end].matches('\n').count() as u32;
            i += end + 4;
        } else if c == b'"' {
            let end = src[i + 1..]
                .find('"')
                .ok_or_else(|| format!("{line}: незакрытая строка"))?;
            out.push((Tok::Str(src[i + 1..i + 1 + end].to_string()), line));
            i += end + 2;
        } else if c.is_ascii_digit()
            || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let s = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric()
                    || b[i] == b'.'
                    || ((b[i] == b'-' || b[i] == b'+') && matches!(b[i - 1], b'e' | b'E')
                        && !src[s..i].starts_with("0x")))
            {
                i += 1;
            }
            out.push((Tok::Num(src[s..i].to_string()), line));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            // Идентификатор WebIDL допускает `-` после первого знака (`margin-top`).
            while i < b.len()
                && (b[i].is_ascii_alphanumeric()
                    || b[i] == b'_'
                    || (b[i] == b'-' && b.get(i + 1).is_some_and(u8::is_ascii_alphanumeric)))
            {
                i += 1;
            }
            out.push((Tok::Id(src[s..i].to_string()), line));
        } else if let Some(p) = PUNCTS.iter().find(|p| src[i..].starts_with(**p)) {
            out.push((Tok::Punct(p), line));
            i += p.len();
        } else {
            return Err(format!(
                "{line}: неожиданный символ {:?}",
                src[i..].chars().next().unwrap_or('?')
            ));
        }
    }
    Ok(out)
}

/// Значение расширенного атрибута.
#[derive(Clone, Debug)]
pub enum ExtVal {
    /// `[X]`
    None,
    /// `[X=Ident]`, `[X="str"]`, `[X=1]`, `[X=*]`
    Ident(String),
    /// `[X=(a, b)]` (идентификаторы или строки)
    List(Vec<String>),
    /// `[X(args)]` — аргументы разбираются, но генератору не нужны
    Args,
    /// `[X=Name(args)]`
    Named(String, Vec<Arg>),
    /// `[Exposed(Window Feature, Worker Feature2)]` — пары «глобал признак»
    Pairs(Vec<(String, String)>),
}

#[derive(Clone, Debug, Default)]
pub struct Ext(pub Vec<(String, ExtVal)>);

impl Ext {
    pub fn get(&self, k: &str) -> Option<&ExtVal> {
        self.0.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }
    pub fn has(&self, k: &str) -> bool {
        self.get(k).is_some()
    }
    /// Значение как список (`[X=Y]` → `[Y]`, `[X=(A,B)]` → `[A, B]`).
    pub fn list(&self, k: &str) -> Vec<String> {
        match self.get(k) {
            Some(ExtVal::Ident(s)) => vec![s.clone()],
            Some(ExtVal::List(l)) => l.clone(),
            _ => vec![],
        }
    }
    /// Все значения атрибута, который может повторяться.
    pub fn all(&self, k: &str) -> impl Iterator<Item = &ExtVal> {
        self.0.iter().filter(move |(n, _)| n == k).map(|(_, v)| v)
    }
}

/// Тип IDL. Объединение — `name == "or"`, члены в `args`. `ext` — расширенные
/// атрибуты типа (`[EnforceRange] long`), у аргумента — и атрибуты перед ним.
#[derive(Clone, Debug)]
pub struct Type {
    pub name: String,
    pub args: Vec<Type>,
    pub nullable: bool,
    pub ext: Ext,
}

/// Значение по умолчанию (WebIDL `DefaultValue`).
#[derive(Clone, Debug)]
pub enum DefVal {
    Null,
    Undefined,
    Bool(bool),
    /// Число как в IDL, со знаком: `-1`, `0x10`, `1.5`, `NaN`, `-Infinity`.
    Num(String),
    Str(String),
    /// `[]`
    EmptySeq,
    /// `{}`
    EmptyDict,
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub name: String,
    pub ty: Type,
    pub optional: bool,
    pub variadic: bool,
    pub default: Option<DefVal>,
}

#[derive(Clone, Debug)]
pub enum Special {
    Getter,
    Setter,
    Deleter,
    LegacyCaller,
    Stringifier,
}

#[derive(Clone, Debug)]
pub enum MemberKind {
    Const {
        value: String,
    },
    Attr {
        readonly: bool,
        is_static: bool,
        stringifier: bool,
    },
    Op {
        is_static: bool,
        specials: Vec<Special>,
        args: Vec<Arg>,
    },
    Ctor {
        args: Vec<Arg>,
    },
    /// `stringifier;`
    Stringifier,
    Iterable {
        pair: bool,
        is_async: bool,
        /// Типы `<V>` или `<K, V>`.
        types: Vec<Type>,
        /// Аргументы асинхронного `async iterable<..>(..)` (WebIDL §2.5.10).
        args: Vec<Arg>,
    },
    Maplike {
        readonly: bool,
    },
    Setlike {
        readonly: bool,
        /// Тип значения `setlike<V>`.
        value: Type,
    },
    /// Поле словаря: `required` и значение по умолчанию.
    Field {
        required: bool,
        default: Option<DefVal>,
    },
}

#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    pub ty: Type,
    pub kind: MemberKind,
    pub ext: Ext,
    pub line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DefKind {
    Interface,
    Mixin,
    CallbackInterface,
    Namespace,
    Dictionary,
    Enum,
    Typedef,
    Callback,
    Includes,
}

#[derive(Clone, Debug)]
pub struct Def {
    pub kind: DefKind,
    pub partial: bool,
    pub name: String,
    /// Родитель интерфейса или словаря; у `includes` — миксин.
    pub parent: Option<String>,
    pub ext: Ext,
    pub members: Vec<Member>,
    /// Значения перечисления.
    pub values: Vec<String>,
    /// Тип `typedef`.
    pub ty: Option<Type>,
    pub line: u32,
}

struct P {
    t: Vec<(Tok, u32)>,
    i: usize,
}

type R<T> = Result<T, String>;

impl P {
    fn line(&self) -> u32 {
        self.t
            .get(self.i)
            .or(self.t.last())
            .map_or(0, |x| x.1)
    }
    fn err<T>(&self, what: &str) -> R<T> {
        let near: Vec<String> = self.t[self.i.min(self.t.len())..]
            .iter()
            .take(6)
            .map(|(t, _)| match t {
                Tok::Id(s) | Tok::Num(s) => s.clone(),
                Tok::Str(s) => format!("\"{s}\""),
                Tok::Punct(p) => (*p).to_string(),
            })
            .collect();
        Err(format!("{}: ожидалось {what}, найдено `{}`", self.line(), near.join(" ")))
    }
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i).map(|x| &x.0)
    }
    fn peek_at(&self, k: usize) -> Option<&Tok> {
        self.t.get(self.i + k).map(|x| &x.0)
    }
    fn is_p(&self, p: &str) -> bool {
        matches!(self.peek(), Some(Tok::Punct(x)) if *x == p)
    }
    fn is_id(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Id(x)) if x == s)
    }
    fn eat_p(&mut self, p: &str) -> bool {
        if self.is_p(p) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_id(&mut self, s: &str) -> bool {
        if self.is_id(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect_p(&mut self, p: &str) -> R<()> {
        if self.eat_p(p) {
            Ok(())
        } else {
            self.err(&format!("`{p}`"))
        }
    }
    /// Идентификатор; ведущий `_` снимается (WebIDL: экранирование ключевых слов).
    fn ident(&mut self) -> R<String> {
        match self.peek() {
            Some(Tok::Id(s)) => {
                let s = s.strip_prefix('_').unwrap_or(s).to_string();
                self.i += 1;
                Ok(s)
            }
            _ => self.err("идентификатор"),
        }
    }

    fn ext_attrs(&mut self) -> R<Ext> {
        let mut ext = Ext::default();
        while self.eat_p("[") {
            if self.eat_p("]") {
                continue;
            }
            loop {
                let name = self.ident()?;
                let val = if self.eat_p("=") {
                    if self.eat_p("(") {
                        let mut l = Vec::new();
                        while !self.eat_p(")") {
                            match self.peek() {
                                Some(Tok::Id(s) | Tok::Str(s) | Tok::Num(s)) => {
                                    l.push(s.clone());
                                    self.i += 1;
                                }
                                _ => return self.err("элемент списка"),
                            }
                            if !self.is_p(")") {
                                self.expect_p(",")?;
                            }
                        }
                        ExtVal::List(l)
                    } else if self.eat_p("*") {
                        ExtVal::Ident("*".into())
                    } else {
                        let v = match self.peek() {
                            Some(Tok::Id(s) | Tok::Str(s) | Tok::Num(s)) => s.clone(),
                            _ => return self.err("значение атрибута"),
                        };
                        self.i += 1;
                        if self.is_p("(") {
                            ExtVal::Named(v, self.args()?)
                        } else {
                            ExtVal::Ident(v)
                        }
                    }
                } else if self.is_p("(") {
                    // `[Exposed(Window A, Worker B)]` — пары идентификаторов;
                    // иначе — обычный список аргументов.
                    if matches!(self.peek_at(1), Some(Tok::Id(_)))
                        && matches!(self.peek_at(2), Some(Tok::Id(_)))
                        && matches!(self.peek_at(3), Some(Tok::Punct(",") | Tok::Punct(")")))
                        && name == "Exposed"
                    {
                        self.i += 1;
                        let mut l = Vec::new();
                        while !self.eat_p(")") {
                            let g = self.ident()?;
                            let f = self.ident()?;
                            l.push((g, f));
                            if !self.is_p(")") {
                                self.expect_p(",")?;
                            }
                        }
                        ExtVal::Pairs(l)
                    } else {
                        self.args()?;
                        ExtVal::Args
                    }
                } else {
                    ExtVal::None
                };
                ext.0.push((name, val));
                if self.eat_p("]") {
                    break;
                }
                self.expect_p(",")?;
            }
        }
        Ok(ext)
    }

    /// Тип без расширенных атрибутов спереди.
    fn ty(&mut self) -> R<Type> {
        let ext = self.ext_attrs()?;
        let mut t = if self.eat_p("(") {
            let mut v = vec![self.ty()?];
            while self.eat_id("or") {
                v.push(self.ty()?);
            }
            self.expect_p(")")?;
            Type {
                name: "or".into(),
                args: v,
                nullable: false,
                ext,
            }
        } else {
            let mut name = self.ident()?;
            match name.as_str() {
                "unsigned" | "unrestricted" => {
                    let n = self.ident()?;
                    name = format!("{name} {n}");
                    if n == "long" && self.eat_id("long") {
                        name.push_str(" long");
                    }
                }
                "long" if self.eat_id("long") => name.push_str(" long"),
                _ => {}
            }
            let mut args = Vec::new();
            if self.eat_p("<") {
                loop {
                    args.push(self.ty()?);
                    if self.eat_p(">") {
                        break;
                    }
                    self.expect_p(",")?;
                }
            }
            Type {
                name,
                args,
                nullable: false,
                ext,
            }
        };
        if self.eat_p("?") {
            t.nullable = true;
        }
        Ok(t)
    }

    fn default_value(&mut self) -> R<DefVal> {
        if self.eat_p("[") {
            self.expect_p("]")?;
            return Ok(DefVal::EmptySeq);
        }
        if self.eat_p("{") {
            self.expect_p("}")?;
            return Ok(DefVal::EmptyDict);
        }
        let neg = self.eat_p("-");
        let sign = if neg { "-" } else { "" };
        let v = match self.peek() {
            Some(Tok::Num(n)) => DefVal::Num(format!("{sign}{n}")),
            Some(Tok::Id(n)) if n == "Infinity" || n == "NaN" => DefVal::Num(format!("{sign}{n}")),
            Some(Tok::Id(n)) if !neg && n == "null" => DefVal::Null,
            Some(Tok::Id(n)) if !neg && n == "undefined" => DefVal::Undefined,
            Some(Tok::Id(n)) if !neg && (n == "true" || n == "false") => DefVal::Bool(n == "true"),
            Some(Tok::Str(s)) if !neg => DefVal::Str(s.clone()),
            _ => return self.err("значение по умолчанию"),
        };
        self.i += 1;
        Ok(v)
    }

    fn args(&mut self) -> R<Vec<Arg>> {
        self.expect_p("(")?;
        let mut v = Vec::new();
        while !self.eat_p(")") {
            let ext = self.ext_attrs()?;
            let optional = self.eat_id("optional");
            let mut ty = self.ty()?;
            ty.ext.0.extend(ext.0);
            let variadic = self.eat_p("...");
            let name = self.ident()?;
            let default = if self.eat_p("=") {
                Some(self.default_value()?)
            } else {
                None
            };
            v.push(Arg {
                name,
                ty,
                optional: optional || variadic,
                variadic,
                default,
            });
            if !self.is_p(")") {
                self.expect_p(",")?;
            }
        }
        Ok(v)
    }

    fn const_value(&mut self) -> R<String> {
        let neg = self.eat_p("-");
        let v = match self.peek() {
            Some(Tok::Id(s) | Tok::Num(s)) => s.clone(),
            _ => return self.err("значение константы"),
        };
        self.i += 1;
        Ok(if neg { format!("-{v}") } else { v })
    }

    fn member(&mut self, dict: bool) -> R<Member> {
        let ext = self.ext_attrs()?;
        let line = self.line();
        let undef = || Type {
            name: "undefined".into(),
            args: vec![],
            nullable: false,
            ext: Ext::default(),
        };
        let mk = |name: String, ty: Type, kind: MemberKind, ext: Ext| Member {
            name,
            ty,
            kind,
            ext,
            line,
        };
        if dict {
            let required = self.eat_id("required");
            let ty = self.ty()?;
            let name = self.ident()?;
            let default = if self.eat_p("=") {
                Some(self.default_value()?)
            } else {
                None
            };
            self.expect_p(";")?;
            return Ok(mk(name, ty, MemberKind::Field { required, default }, ext));
        }
        if self.eat_id("const") {
            let ty = self.ty()?;
            let name = self.ident()?;
            self.expect_p("=")?;
            let value = self.const_value()?;
            self.expect_p(";")?;
            return Ok(mk(name, ty, MemberKind::Const { value }, ext));
        }
        if self.is_id("constructor") && matches!(self.peek_at(1), Some(Tok::Punct("("))) {
            self.i += 1;
            let args = self.args()?;
            self.expect_p(";")?;
            return Ok(mk(String::new(), undef(), MemberKind::Ctor { args }, ext));
        }
        if self.is_id("stringifier") && matches!(self.peek_at(1), Some(Tok::Punct(";"))) {
            self.i += 2;
            return Ok(mk(String::new(), undef(), MemberKind::Stringifier, ext));
        }
        let readonly_like = self.is_id("readonly")
            && matches!(self.peek_at(1), Some(Tok::Id(s)) if s == "maplike" || s == "setlike");
        if readonly_like || self.is_id("maplike") || self.is_id("setlike") {
            let readonly = self.eat_id("readonly");
            let kw = self.ident()?;
            self.expect_p("<")?;
            let mut targs = vec![self.ty()?];
            while self.eat_p(",") {
                targs.push(self.ty()?);
            }
            self.expect_p(">")?;
            self.expect_p(";")?;
            let kind = if kw == "maplike" {
                MemberKind::Maplike { readonly }
            } else {
                MemberKind::Setlike { readonly, value: targs.swap_remove(0) }
            };
            return Ok(mk(String::new(), undef(), kind, ext));
        }
        // `async iterable<..>`; в Blink также `async_iterable<..>`.
        let is_async = (self.is_id("async")
            && matches!(self.peek_at(1), Some(Tok::Id(s)) if s == "iterable"))
            || self.is_id("async_iterable");
        if is_async || self.is_id("iterable") {
            self.eat_id("async");
            self.ident()?;
            self.expect_p("<")?;
            let mut types = vec![self.ty()?];
            while self.eat_p(",") {
                types.push(self.ty()?);
            }
            let n = types.len();
            self.expect_p(">")?;
            let args = if self.is_p("(") { self.args()? } else { Vec::new() };
            self.expect_p(";")?;
            let kind = MemberKind::Iterable {
                pair: n == 2,
                is_async,
                types,
                args,
            };
            return Ok(mk(String::new(), undef(), kind, ext));
        }
        let mut is_static = false;
        let mut stringifier = false;
        let mut specials = Vec::new();
        loop {
            if self.eat_id("static") {
                is_static = true;
            } else if self.eat_id("stringifier") {
                stringifier = true;
            } else if self.eat_id("inherit") {
                // `inherit attribute`: форма та же, что у обычного атрибута.
            } else if self.eat_id("getter") {
                specials.push(Special::Getter);
            } else if self.eat_id("setter") {
                specials.push(Special::Setter);
            } else if self.eat_id("deleter") {
                specials.push(Special::Deleter);
            } else if self.eat_id("legacycaller") {
                specials.push(Special::LegacyCaller);
            } else {
                break;
            }
        }
        let readonly = self.is_id("readonly")
            && matches!(self.peek_at(1), Some(Tok::Id(s)) if s == "attribute");
        if readonly {
            self.i += 1;
        }
        if self.is_id("attribute") {
            self.i += 1;
            let ty = self.ty()?;
            let name = self.ident()?;
            self.expect_p(";")?;
            let kind = MemberKind::Attr {
                readonly,
                is_static,
                stringifier,
            };
            return Ok(mk(name, ty, kind, ext));
        }
        if stringifier {
            specials.push(Special::Stringifier);
        }
        let ty = self.ty()?;
        let name = if self.is_p("(") {
            String::new()
        } else {
            self.ident()?
        };
        let args = self.args()?;
        self.expect_p(";")?;
        let kind = MemberKind::Op {
            is_static,
            specials,
            args,
        };
        Ok(mk(name, ty, kind, ext))
    }

    fn body(&mut self, dict: bool) -> R<Vec<Member>> {
        self.expect_p("{")?;
        let mut v = Vec::new();
        while !self.eat_p("}") {
            if self.peek().is_none() {
                return self.err("`}`");
            }
            v.push(self.member(dict)?);
        }
        self.expect_p(";")?;
        Ok(v)
    }

    fn definition(&mut self) -> R<Def> {
        let ext = self.ext_attrs()?;
        let line = self.line();
        let mut d = Def {
            kind: DefKind::Interface,
            partial: false,
            name: String::new(),
            parent: None,
            ext,
            members: vec![],
            values: vec![],
            ty: None,
            line,
        };
        if self.eat_id("callback") {
            if self.eat_id("interface") {
                d.kind = DefKind::CallbackInterface;
                d.name = self.ident()?;
                d.members = self.body(false)?;
            } else {
                d.kind = DefKind::Callback;
                d.name = self.ident()?;
                self.expect_p("=")?;
                d.ty = Some(self.ty()?);
                self.args()?;
                self.expect_p(";")?;
            }
            return Ok(d);
        }
        d.partial = self.eat_id("partial");
        if self.eat_id("interface") {
            if self.eat_id("mixin") {
                d.kind = DefKind::Mixin;
                d.name = self.ident()?;
            } else {
                d.name = self.ident()?;
                if self.eat_p(":") {
                    d.parent = Some(self.ident()?);
                }
            }
            d.members = self.body(false)?;
        } else if self.eat_id("namespace") {
            d.kind = DefKind::Namespace;
            d.name = self.ident()?;
            d.members = self.body(false)?;
            // WebIDL §3.13: у операций пространства имён нет получателя — как у статических.
            for m in &mut d.members {
                if let MemberKind::Op { is_static, .. } = &mut m.kind {
                    *is_static = true;
                }
            }
        } else if self.eat_id("dictionary") {
            d.kind = DefKind::Dictionary;
            d.name = self.ident()?;
            if self.eat_p(":") {
                d.parent = Some(self.ident()?);
            }
            d.members = self.body(true)?;
        } else if !d.partial && self.eat_id("enum") {
            d.kind = DefKind::Enum;
            d.name = self.ident()?;
            self.expect_p("{")?;
            while !self.eat_p("}") {
                match self.peek() {
                    Some(Tok::Str(s)) => {
                        d.values.push(s.clone());
                        self.i += 1;
                    }
                    _ => return self.err("строка перечисления"),
                }
                if !self.is_p("}") {
                    self.expect_p(",")?;
                }
            }
            self.expect_p(";")?;
        } else if !d.partial && self.eat_id("typedef") {
            d.kind = DefKind::Typedef;
            d.ty = Some(self.ty()?);
            d.name = self.ident()?;
            self.expect_p(";")?;
        } else if !d.partial
            && matches!(self.peek_at(1), Some(Tok::Id(s)) if s == "includes")
        {
            d.kind = DefKind::Includes;
            d.name = self.ident()?;
            self.ident()?;
            d.parent = Some(self.ident()?);
            self.expect_p(";")?;
        } else {
            return self.err("определение");
        }
        Ok(d)
    }
}

/// Разбирает файл IDL; ошибка — «строка: что ожидалось».
pub fn parse(src: &str) -> Result<Vec<Def>, String> {
    let mut p = P { t: lex(src)?, i: 0 };
    let mut v = Vec::new();
    while p.peek().is_some() {
        v.push(p.definition()?);
    }
    Ok(v)
}
