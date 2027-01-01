//! `content/child/runtime_features.cc`: как Chromium меняет флаги признаков
//! Blink после json5. Разбираются две конструкции:
//! - таблицы `RuntimeFeatureToChromiumFeatureMap<…> имя[] = {{включатель,
//!   base::Feature[, режим]}, …}` — «признак ← `base::Feature`, режим» с
//!   семантикой `SetRuntimeFeatureFromChromiumFeature` (переопределений нет);
//! - операторы `WebRuntimeFeatures::EnableX(выражение)` и
//!   `WebRuntimeFeatures::EnableFeatureFromString("X", выражение)`, в том числе
//!   под `if (выражение)`/`else`, где выражение — `true`/`false`,
//!   `WebRuntimeFeatures::IsXEnabled()`, `base::FeatureList::IsEnabled(ns::kY)`,
//!   `!`, `&&`, `||`, скобки.
//!
//! Остальной код пропускается (условие, которое не разобрано, пропускает весь
//! `if`). Непонятное внутри таблицы — ошибка. Шаги исполняются в порядке текста
//! для каждой платформы своей сборкой (`#if BUILDFLAG(…)`, `gen/cpp.rs`).

use super::cpp::{Decl, Kind, Lexed, VTok};
use super::features::{Features, PLATFORMS};
use std::collections::{BTreeMap, BTreeSet};

/// Режим записи таблицы (`RuntimeFeatureEnableOptions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    /// `kDefault`: включённый `base::Feature` включает признак; иначе без изменений.
    Default,
    /// `kSetOnlyIfOverridden`: только при переопределении, которого нет.
    SetOnlyIfOverridden,
}

const MODES: &[(&str, Mode)] = &[
    ("kDefault", Mode::Default),
    ("kSetOnlyIfOverridden", Mode::SetOnlyIfOverridden),
];

/// Запись таблицы: признак Blink ← `base::Feature` (полное имя), режим.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    pub line: u32,
    pub feature: String,
    pub base: String,
    pub mode: Mode,
    /// Строка условия сборки вне модели платформ, под которым запись.
    pub guard: Option<u32>,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Const(bool),
    /// `IsXEnabled()`: признак Blink.
    Blink(String),
    /// `base::FeatureList::IsEnabled(ns::kY)`.
    Base(String),
    /// Под условием сборки вне модели платформ (строка директивы).
    Cond(u32),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum Step {
    Table(Entry),
    Set { line: u32, feature: String, value: Expr },
    If { cond: Expr, then: Vec<Step>, els: Vec<Step> },
}

/// Неизвестное при вычислении: `base::Feature` без разобранного объявления или
/// условие сборки вне модели платформ (строка в `runtime_features.cc`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unk {
    Base(String),
    Cond(u32),
}

pub struct Program {
    /// Шаги по платформам (`PLATFORMS`).
    pub steps: Vec<Vec<Step>>,
    /// Модель таблиц: запись → маска платформ.
    pub tables: BTreeMap<Entry, u8>,
    /// Строки операторов `Enable…`: без `base::Feature` и с ним.
    pub rules: BTreeSet<u32>,
    pub base_rules: BTreeSet<u32>,
    pub conds: BTreeMap<u32, String>,
}

struct P<'a, 'f> {
    t: Vec<VTok<'a>>,
    i: usize,
    f: &'f Features,
    aliases: BTreeSet<String>,
    modes_seen: bool,
}

type R<T> = Result<T, String>;

impl<'a> P<'a, '_> {
    fn s(&self, k: usize) -> &str {
        self.t.get(self.i + k).map_or("", |x| x.t.s.as_str())
    }
    fn line(&self) -> u32 {
        self.t
            .get(self.i)
            .or(self.t.last())
            .map_or(0, |x| x.t.line)
    }
    fn expect(&mut self, s: &str) -> R<()> {
        if self.s(0) != s {
            return Err(format!("{}: ожидалось `{s}`", self.line()));
        }
        self.i += 1;
        Ok(())
    }
    /// Индекс после парной закрывающей скобки для открывающей в `at`.
    fn close(&self, at: usize) -> R<usize> {
        let mut depth = 0i32;
        for j in at..self.t.len() {
            match self.t[j].t.s.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(j + 1);
                    }
                }
                _ => {}
            }
        }
        Err(format!("{}: нет парной скобки", self.t[at].t.line))
    }
    /// Индекс `;` или `{` на нулевой глубине скобок, начиная с `i`.
    fn until(&self, stops: &[&str]) -> R<usize> {
        let mut j = self.i;
        while j < self.t.len() {
            let s = self.t[j].t.s.as_str();
            if stops.contains(&s) {
                return Ok(j);
            }
            j = match s {
                "(" | "[" | "{" => self.close(j)?,
                ")" | "]" | "}" => return Err(format!("{}: лишняя `{s}`", self.t[j].t.line)),
                _ => j + 1,
            };
        }
        Err(format!("{}: нет конца объявления", self.line()))
    }

    /// Область имён или файл: пространства имён, `enum`, `using`, функции.
    fn items(&mut self, out: &mut Vec<Step>) -> R<()> {
        while self.i < self.t.len() && self.s(0) != "}" {
            match self.s(0) {
                "namespace" => {
                    self.i += 1;
                    while self.t.get(self.i).is_some_and(|x| x.t.kind == Kind::Ident || x.t.s == "::") {
                        self.i += 1;
                    }
                    self.expect("{")?;
                    self.items(out)?;
                    self.expect("}")?;
                }
                "enum" => self.enum_()?,
                ";" => self.i += 1,
                _ => {
                    let j = self.until(&[";", "{"])?;
                    self.using(self.i, j);
                    if self.t[j].t.s == ";" {
                        self.i = j + 1;
                        continue;
                    }
                    let prev = self.t[j - 1].t.s.as_str();
                    if matches!(prev, ")" | "const" | "override" | "noexcept") {
                        self.i = j + 1;
                        self.block(out)?;
                        self.expect("}")?;
                    } else {
                        self.i = self.close(j)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// `using A = WebRuntimeFeatures;` — псевдоним класса признаков.
    fn using(&mut self, from: usize, end: usize) {
        let w: Vec<&str> = self.t[from..end].iter().map(|x| x.t.s.as_str()).collect();
        if let ["using", a, "=", rest @ ..] = w.as_slice()
            && is_wrf(rest)
        {
            self.aliases.insert(a.to_string());
        }
    }

    /// `enum RuntimeFeatureEnableOptions { … };` — режимы таблиц: известны
    /// только `MODES`, иначе формат файла изменился.
    fn enum_(&mut self) -> R<()> {
        let line = self.line();
        let j = self.until(&[";", "{"])?;
        let name = self.t[j - 1].t.s.clone();
        if self.t[j].t.s == ";" {
            self.i = j + 1;
            return Ok(());
        }
        let end = self.close(j)?;
        if name == "RuntimeFeatureEnableOptions" {
            let body = &self.t[j + 1..end - 1];
            let names: BTreeSet<&str> = body
                .split(|x| x.t.s == ",")
                .filter(|g| !g.is_empty())
                .map(|g| g[0].t.s.as_str())
                .collect();
            let known: BTreeSet<&str> = MODES.iter().map(|m| m.0).collect();
            if names != known {
                return Err(format!("{line}: режимы {names:?}, известны {known:?}"));
            }
            self.modes_seen = true;
        }
        self.i = end;
        Ok(())
    }

    fn block(&mut self, out: &mut Vec<Step>) -> R<()> {
        while self.i < self.t.len() && self.s(0) != "}" {
            self.stmt(out)?;
        }
        Ok(())
    }

    fn why(&self, from: usize, to: usize) -> Option<u32> {
        self.t[from..to].iter().find(|x| x.unk).map(|x| x.t.why)
    }

    fn stmt(&mut self, out: &mut Vec<Step>) -> R<()> {
        match self.s(0) {
            "{" => {
                self.i += 1;
                self.block(out)?;
                self.expect("}")
            }
            ";" => {
                self.i += 1;
                Ok(())
            }
            "if" => {
                self.i += 1;
                if self.s(0) != "(" {
                    // `if constexpr` и подобное — пропуск.
                    let mut skip = Vec::new();
                    self.i += 1;
                    self.i = self.close(self.i)?;
                    self.stmt(&mut skip)?;
                    if self.s(0) == "else" {
                        self.i += 1;
                        self.stmt(&mut skip)?;
                    }
                    return Ok(());
                }
                let (a, b) = (self.i + 1, self.close(self.i)? - 1);
                let cond = expr_of(&self.t[a..b], self.f, &self.aliases).map(|c| match self.why(a, b) {
                    Some(w) => Expr::And(Box::new(Expr::Cond(w)), Box::new(c)),
                    None => c,
                });
                self.i = b + 1;
                let mut then = Vec::new();
                self.stmt(&mut then)?;
                let mut els = Vec::new();
                if self.s(0) == "else" {
                    self.i += 1;
                    self.stmt(&mut els)?;
                }
                if let Some(cond) = cond {
                    out.push(Step::If { cond, then, els });
                }
                Ok(())
            }
            "for" | "while" | "switch" => {
                self.i += 1;
                self.i = self.close(self.i)?;
                self.stmt(&mut Vec::new())
            }
            "do" => {
                self.i += 1;
                self.stmt(&mut Vec::new())?;
                self.i = self.until(&[";"])? + 1;
                Ok(())
            }
            _ => {
                let (a, b) = (self.i, self.until(&[";"])?);
                self.i = b + 1;
                self.using(a, b);
                let w = &self.t[a..b];
                let mut k = 0;
                while w.get(k).is_some_and(|x| matches!(x.t.s.as_str(), "const" | "static" | "constexpr")) {
                    k += 1;
                }
                if w.get(k).is_some_and(|x| x.t.s == "RuntimeFeatureToChromiumFeatureMap")
                    && w.get(k + 1).is_some_and(|x| x.t.s == "<")
                {
                    return self.table(a + k + 2, b, out);
                }
                if let Some((feature, value)) = set_of(w, self.f, &self.aliases)? {
                    let step = Step::Set {
                        line: w[0].t.line,
                        feature,
                        value,
                    };
                    out.push(match self.why(a, b) {
                        Some(why) => Step::If {
                            cond: Expr::Cond(why),
                            then: vec![step],
                            els: Vec::new(),
                        },
                        None => step,
                    });
                }
                Ok(())
            }
        }
    }

    /// Таблица от аргументов шаблона (`at`) до `;` (`end`).
    fn table(&self, at: usize, end: usize, out: &mut Vec<Step>) -> R<()> {
        let t = &self.t[at..end];
        let line = |k: usize| t.get(k).or(t.last()).map_or(0, |x| x.t.line);
        let err = |k: usize, w: &str| format!("{}: таблица: ожидалось {w}", line(k));
        let mut k = 0;
        let mut depth = 1;
        while k < t.len() && depth > 0 {
            match t[k].t.s.as_str() {
                "<" => depth += 1,
                ">" => depth -= 1,
                _ => {}
            }
            k += 1;
        }
        let w = |k: usize| t.get(k).map_or("", |x| x.t.s.as_str());
        if depth != 0 || t.get(k).is_none_or(|x| x.t.kind != Kind::Ident) {
            return Err(err(k, "имя таблицы"));
        }
        k += 1;
        for s in ["[", "]", "=", "{"] {
            if w(k) != s {
                return Err(err(k, &format!("`{s}`")));
            }
            k += 1;
        }
        loop {
            if w(k) == "}" {
                k += 1;
                break;
            }
            if w(k) != "{" {
                return Err(err(k, "`{` записи"));
            }
            let e = k + 1 + t[k + 1..]
                .iter()
                .position(|x| x.t.s == "}")
                .ok_or_else(|| err(k, "`}` записи"))?;
            let parts: Vec<&[VTok]> = t[k + 1..e].split(|x| x.t.s == ",").collect();
            let ln = t[k].t.line;
            let feature = match parts.first().copied().unwrap_or(&[]) {
                [s] if s.t.kind == Kind::Str => s.t.s.clone(),
                [q @ .., c, m] if c.t.s == "::" && is_wrf_v(q, &self.aliases) => m
                    .t
                    .s
                    .strip_prefix("Enable")
                    .ok_or_else(|| err(k + 1, "`EnableX`"))?
                    .to_string(),
                _ => return Err(err(k + 1, "включатель (`wf::EnableX` или строка)")),
            };
            if !self.f.contains(&feature) {
                return Err(format!("{ln}: таблица: признак {feature} не найден в runtime_enabled_features.json5"));
            }
            let base = parts
                .get(1)
                .and_then(|p| qual(p))
                .ok_or_else(|| err(k + 1, "`ns::kY`"))?;
            let mode = match parts.get(2) {
                None => Mode::Default,
                Some([m]) => MODES
                    .iter()
                    .find(|x| x.0 == m.t.s)
                    .map(|x| x.1)
                    .ok_or_else(|| err(k + 1, "режим"))?,
                Some(_) => return Err(err(k + 1, "режим")),
            };
            if parts.len() > 3 {
                return Err(err(k + 1, "не больше трёх полей"));
            }
            let guard = t[k..=e].iter().find(|x| x.unk).map(|x| x.t.why);
            out.push(Step::Table(Entry {
                line: ln,
                feature,
                base,
                mode,
                guard,
            }));
            k = e + 1;
            match w(k) {
                "," => k += 1,
                "}" => {}
                _ => return Err(err(k, "`,` или `}`")),
            }
        }
        if k != t.len() {
            return Err(err(k, "`;`"));
        }
        Ok(())
    }
}

fn is_wrf(w: &[&str]) -> bool {
    matches!(w, ["WebRuntimeFeatures"] | ["blink", "::", "WebRuntimeFeatures"] | ["::", "blink", "::", "WebRuntimeFeatures"])
}

fn is_wrf_v(q: &[VTok], aliases: &BTreeSet<String>) -> bool {
    let w: Vec<&str> = q.iter().map(|x| x.t.s.as_str()).collect();
    is_wrf(&w) || (w.len() == 1 && aliases.contains(w[0]))
}

/// Полное имя `a::b::kY` (ведущий `::` снимается); иначе `None`.
fn qual(t: &[VTok]) -> Option<String> {
    let t = match t.first() {
        Some(x) if x.t.s == "::" => &t[1..],
        _ => t,
    };
    let mut out = String::new();
    for (n, x) in t.iter().enumerate() {
        let ok = if n % 2 == 0 { x.t.kind == Kind::Ident } else { x.t.s == "::" };
        if !ok {
            return None;
        }
        out.push_str(&x.t.s);
    }
    (!t.is_empty() && t.len() % 2 == 1).then_some(out)
}

/// Оператор `WebRuntimeFeatures::EnableX(e)` / `EnableFeatureFromString("X", e)`.
fn set_of(w: &[VTok], f: &Features, aliases: &BTreeSet<String>) -> R<Option<(String, Expr)>> {
    let Some(c) = w.iter().position(|x| x.t.s == "(") else {
        return Ok(None);
    };
    if c < 2 || w[c - 2].t.s != "::" || !is_wrf_v(&w[..c - 2], aliases) || w.last().is_none_or(|x| x.t.s != ")") {
        return Ok(None);
    }
    let args = &w[c + 1..w.len() - 1];
    let m = w[c - 1].t.s.as_str();
    if m == "EnableFeatureFromString" {
        let [s, comma, rest @ ..] = args else {
            return Ok(None);
        };
        if s.t.kind != Kind::Str || comma.t.s != "," {
            return Ok(None);
        }
        if !f.contains(&s.t.s) {
            return Err(format!("{}: признак {} не найден в runtime_enabled_features.json5", s.t.line, s.t.s));
        }
        return Ok(expr_of(rest, f, aliases).map(|e| (s.t.s.clone(), e)));
    }
    match m.strip_prefix("Enable") {
        Some(x) if f.contains(x) => Ok(expr_of(args, f, aliases).map(|e| (x.to_string(), e))),
        _ => Ok(None),
    }
}

/// Выражение условия; `None` — не разобрано.
fn expr_of(t: &[VTok], f: &Features, aliases: &BTreeSet<String>) -> Option<Expr> {
    let mut i = 0;
    let e = ex_or(t, &mut i, f, aliases)?;
    (i == t.len()).then_some(e)
}

fn ex_or(t: &[VTok], i: &mut usize, f: &Features, al: &BTreeSet<String>) -> Option<Expr> {
    let mut e = ex_and(t, i, f, al)?;
    while t.get(*i).is_some_and(|x| x.t.s == "||") {
        *i += 1;
        e = Expr::Or(Box::new(e), Box::new(ex_and(t, i, f, al)?));
    }
    Some(e)
}

fn ex_and(t: &[VTok], i: &mut usize, f: &Features, al: &BTreeSet<String>) -> Option<Expr> {
    let mut e = ex_un(t, i, f, al)?;
    while t.get(*i).is_some_and(|x| x.t.s == "&&") {
        *i += 1;
        e = Expr::And(Box::new(e), Box::new(ex_un(t, i, f, al)?));
    }
    Some(e)
}

fn ex_un(t: &[VTok], i: &mut usize, f: &Features, al: &BTreeSet<String>) -> Option<Expr> {
    let cur = t.get(*i).map_or("", |x| x.t.s.as_str());
    match cur {
        "!" => {
            *i += 1;
            return Some(Expr::Not(Box::new(ex_un(t, i, f, al)?)));
        }
        "(" => {
            *i += 1;
            let e = ex_or(t, i, f, al)?;
            (t.get(*i)?.t.s == ")").then(|| *i += 1)?;
            return Some(e);
        }
        "true" | "false" => {
            *i += 1;
            return Some(Expr::Const(cur == "true"));
        }
        _ => {}
    }
    // Вызов: квалифицированное имя, `(`, аргументы, `)`.
    let open = *i + t[*i..].iter().position(|x| x.t.s == "(")?;
    let close = open + 1 + t[open + 1..].iter().position(|x| x.t.s == ")")?;
    let callee: Vec<&str> = t[*i..open].iter().map(|x| x.t.s.as_str()).collect();
    let args = &t[open + 1..close];
    let e = match callee.as_slice() {
        [q @ .., "::", m] if args.is_empty() && (is_wrf(q) || (q.len() == 1 && al.contains(q[0]))) => {
            let name = m.strip_prefix("Is")?.strip_suffix("Enabled")?;
            f.contains(name).then(|| Expr::Blink(name.to_string()))?
        }
        ["base", "::", "FeatureList", "::", "IsEnabled"] => Expr::Base(qual(args)?),
        _ => return None,
    };
    *i = close + 1;
    Some(e)
}

/// Разбор файла: шаги по платформам и модель таблиц.
pub fn parse(l: &Lexed, f: &Features) -> R<Program> {
    let mut steps = Vec::new();
    for p in 0..PLATFORMS.len() {
        let mut ps = P {
            t: l.view(1 << p),
            i: 0,
            f,
            aliases: BTreeSet::new(),
            modes_seen: false,
        };
        let mut out = Vec::new();
        ps.items(&mut out)?;
        if ps.i != ps.t.len() {
            return Err(format!("{}: лишняя `}}`", ps.line()));
        }
        if !ps.modes_seen {
            return Err("нет `enum RuntimeFeatureEnableOptions`".into());
        }
        steps.push(out);
    }
    let mut prog = Program {
        steps: Vec::new(),
        tables: BTreeMap::new(),
        rules: BTreeSet::new(),
        base_rules: BTreeSet::new(),
        conds: l.conds.clone(),
    };
    for (p, s) in steps.iter().enumerate() {
        collect(s, 1 << p, false, &mut prog);
    }
    if prog.tables.is_empty() {
        return Err("нет таблиц `RuntimeFeatureToChromiumFeatureMap`".into());
    }
    prog.steps = steps;
    Ok(prog)
}

fn has_base(e: &Expr) -> bool {
    match e {
        Expr::Base(_) => true,
        Expr::Not(a) => has_base(a),
        Expr::And(a, b) | Expr::Or(a, b) => has_base(a) || has_base(b),
        _ => false,
    }
}

fn collect(steps: &[Step], bit: u8, base: bool, prog: &mut Program) {
    for s in steps {
        match s {
            Step::Table(e) => *prog.tables.entry(e.clone()).or_default() |= bit,
            Step::Set { line, value, .. } => {
                if base || has_base(value) {
                    prog.base_rules.insert(*line);
                } else {
                    prog.rules.insert(*line);
                }
            }
            Step::If { cond, then, els } => {
                let b = base || has_base(cond);
                collect(then, bit, b, prog);
                collect(els, bit, b, prog);
            }
        }
    }
}

/// Вычисление флагов.
pub struct Eval<'a> {
    pub f: &'a Features,
    pub decls: &'a BTreeMap<String, Decl>,
}

struct Run<'a, 'b> {
    ev: &'b Eval<'a>,
    raw: BTreeMap<String, u8>,
    bit: u8,
    force: &'b [(Unk, bool)],
    seen: &'b mut BTreeSet<Unk>,
}

impl Run<'_, '_> {
    fn unknown(&mut self, u: Unk) -> Option<bool> {
        if let Some((_, v)) = self.force.iter().find(|(f, _)| *f == u) {
            return Some(*v);
        }
        self.seen.insert(u);
        None
    }
    fn base(&mut self, name: &str) -> Option<bool> {
        match self.ev.decls.get(name) {
            Some(d) if d.known & self.bit != 0 => Some(d.enabled & self.bit != 0),
            _ => self.unknown(Unk::Base(name.to_string())),
        }
    }
    fn eval(&mut self, e: &Expr) -> R<Option<bool>> {
        Ok(match e {
            Expr::Const(v) => Some(*v),
            Expr::Blink(n) => Some(self.ev.f.enabled(&self.raw, n, self.bit)?),
            Expr::Base(n) => self.base(n),
            Expr::Cond(l) => self.unknown(Unk::Cond(*l)),
            Expr::Not(a) => self.eval(a)?.map(|v| !v),
            Expr::And(a, b) => match (self.eval(a)?, self.eval(b)?) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Expr::Or(a, b) => match (self.eval(a)?, self.eval(b)?) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
        })
    }
    fn set(&mut self, feature: &str, v: bool) {
        let m = self.raw.entry(feature.to_string()).or_default();
        if v {
            *m |= self.bit;
        } else {
            *m &= !self.bit;
        }
    }
    fn exec(&mut self, steps: &[Step]) -> R<()> {
        for s in steps {
            match s {
                Step::Table(e) => {
                    if let Some(g) = e.guard
                        && self.unknown(Unk::Cond(g)) != Some(true)
                    {
                        // Для отчёта: от какого `base::Feature` запись зависит.
                        if e.mode == Mode::Default {
                            self.base(&e.base);
                        }
                        continue;
                    }
                    // `SetRuntimeFeatureFromChromiumFeature` без переопределения:
                    // `kDefault` — включённый `base::Feature` включает признак.
                    if e.mode == Mode::Default && self.base(&e.base) == Some(true) {
                        self.set(&e.feature, true);
                    }
                }
                Step::Set { feature, value, .. } => {
                    if let Some(v) = self.eval(value)? {
                        self.set(feature, v);
                    }
                }
                Step::If { cond, then, els } => match self.eval(cond)? {
                    Some(true) => self.exec(then)?,
                    Some(false) => self.exec(els)?,
                    None => {}
                },
            }
        }
        Ok(())
    }
}

impl Program {
    /// Маски признаков после json5 и этого файла. `force` — значения
    /// неизвестных (для отчёта); `seen` — встреченные неизвестные.
    pub fn run(&self, ev: &Eval, force: &[(Unk, bool)], seen: &mut BTreeSet<Unk>) -> R<BTreeMap<String, u8>> {
        ev.f.masks(&self.run_raw(ev, force, seen)?)
    }

    /// Флаги признаков после json5 и этого файла.
    fn run_raw(&self, ev: &Eval, force: &[(Unk, bool)], seen: &mut BTreeSet<Unk>) -> R<BTreeMap<String, u8>> {
        let mut raw = ev.f.raw();
        for (p, steps) in self.steps.iter().enumerate() {
            let mut r = Run {
                ev,
                raw,
                bit: 1 << p,
                force,
                seen,
            };
            r.exec(steps)?;
            raw = r.raw;
        }
        Ok(raw)
    }
}

fn platforms(m: u8) -> String {
    if m == (1 << PLATFORMS.len()) - 1 {
        return "все".into();
    }
    if m == 0 {
        return "нет".into();
    }
    PLATFORMS
        .iter()
        .enumerate()
        .filter(|(b, _)| m & (1 << b) != 0)
        .map(|(_, p)| *p)
        .collect::<Vec<_>>()
        .join(",")
}

/// Признаки, состояние которых зависит от неизвестного: по каждому неизвестному
/// из `seen` — маски платформ, где исходы «включено» и «выключено» расходятся
/// с `actual` (масками без принуждения).
pub fn unknown_diffs<'u>(
    prog: &Program,
    ev: &Eval,
    actual: &BTreeMap<String, u8>,
    seen: &'u BTreeSet<Unk>,
) -> R<Vec<(&'u Unk, BTreeMap<String, u8>)>> {
    let actual_raw = prog.run_raw(ev, &[], &mut BTreeSet::new())?;
    let mut out = Vec::new();
    for u in seen {
        let mut diff: BTreeMap<String, u8> = BTreeMap::new();
        // Неизвестный `base::Feature` — при выполненных условиях сборки вне
        // модели платформ (иначе записи под ними его не покажут).
        let conds = seen.iter().filter(|c| matches!(c, Unk::Cond(_)) && matches!(u, Unk::Base(_)));
        for v in [true, false] {
            let force: Vec<(Unk, bool)> = std::iter::once((u.clone(), v))
                .chain(conds.clone().map(|c| (c.clone(), true)))
                .collect();
            let r = prog.run_raw(ev, &force, &mut BTreeSet::new())?;
            if r == actual_raw {
                continue;
            }
            let m = ev.f.masks(&r)?;
            for (k, a) in actual {
                let d = m.get(k).copied().unwrap_or(0) ^ a;
                if d != 0 {
                    *diff.entry(k.clone()).or_default() |= d;
                }
            }
        }
        out.push((u, diff));
    }
    Ok(out)
}

/// Отчёт `feature_report.txt`: признаки, выставленность которых зависит от
/// неизвестного (`diffs` — `unknown_diffs`); `used` — признаки условий
/// интерфейсов и членов окна; `field` — полевое состояние (ADR 023):
/// признак, платформа, состояние.
pub fn report(
    prog: &Program,
    ev: &Eval,
    actual: &BTreeMap<String, u8>,
    diffs: &[(&Unk, BTreeMap<String, u8>)],
    used: &BTreeSet<String>,
    field: &[(String, &str, bool)],
    path: &str,
) -> R<String> {
    let mut out = String::new();
    out.push_str(&format!(
        "# {path}: записей таблиц {}, правил без base::Feature {}, с base::Feature {}\n",
        prog.tables.len(),
        prog.rules.len(),
        prog.base_rules.len()
    ));
    out.push_str("# Изменено этим файлом относительно json5: признак\tбыло\tстало\tокно\n");
    let before = ev.f.masks(&ev.f.raw())?;
    for (k, a) in actual {
        let b = before.get(k).copied().unwrap_or(0);
        if b != *a {
            let w = if used.contains(k) { "окно" } else { "-" };
            out.push_str(&format!("{k}\t{}\t{}\t{w}\n", platforms(b), platforms(*a)));
        }
    }
    out.push_str("# Зависит от неизвестного: признак\tнеизвестное\tплатформы\tокно\n");
    for (u, diff) in diffs {
        let what = match u {
            Unk::Base(n) => match ev.decls.get(n) {
                None => format!("base::Feature {n}: нет объявления"),
                Some(d) => match (&d.note, &d.unknown_at) {
                    (Some(note), _) => format!("base::Feature {n}: {}: {note}", d.file),
                    (None, Some((l, c))) => format!(
                        "base::Feature {n}: {}:{} — условие сборки :{l} `{c}`",
                        d.file, d.line
                    ),
                    (None, None) => format!("base::Feature {n}: {}:{}", d.file, d.line),
                },
            },
            Unk::Cond(l) => format!(
                "условие сборки {path}:{l} `{}`",
                prog.conds.get(l).map_or("", String::as_str)
            ),
        };
        for (k, m) in diff {
            let w = if used.contains(k) { "окно" } else { "-" };
            out.push_str(&format!("{k}\t{what}\t{}\t{w}\n", platforms(*m)));
        }
    }
    out.push_str("# Полевое состояние (features.json, ADR 023): признак\tплатформа\tсостояние\tокно\n");
    for (k, p, v) in field {
        let w = if used.contains(k) { "окно" } else { "-" };
        out.push_str(&format!("{k}\t{p}\t{}\t{w}\n", if *v { "включён" } else { "выключен" }));
    }
    out.push_str("# Таблицы: строка\tпризнак\tbase::Feature\tрежим\tплатформы\tобъявление\n");
    for (e, m) in &prog.tables {
        let d = match ev.decls.get(&e.base) {
            None => "нет".to_string(),
            Some(d) => format!(
                "{}:{} включён: {}",
                d.file,
                d.line,
                platforms(d.enabled)
            ),
        };
        let g = e.guard.map_or(String::new(), |g| format!(" (условие :{g})"));
        out.push_str(&format!(
            "{}\t{}\t{}\t{:?}\t{}{g}\t{d}\n",
            e.line,
            e.feature,
            e.base,
            e.mode,
            platforms(*m)
        ));
    }
    Ok(out)
}
