//! Лексер C++ для файлов `.cc` выборки Chromium с условиями препроцессора в
//! модели платформ `runtime_enabled_features.json5` (`features::PLATFORMS`), и
//! разбор объявлений `BASE_FEATURE`. Это не разборщик C++: только лексемы,
//! `#if`/`#elif`/`#else`/`#endif` и целевые конструкции.

use super::features::PLATFORMS;
use std::collections::{BTreeMap, BTreeSet};

/// Флаг сборки `BUILDFLAG(IS_…)` → платформа из `PLATFORMS` (по имени).
/// Остальные флаги и `defined(…)` — вне модели платформ: значение неизвестно.
fn platform_flag(flag: &str) -> Option<u8> {
    let bit = |name: &str| {
        PLATFORMS
            .iter()
            .position(|p| p.eq_ignore_ascii_case(name))
            .map(|i| 1u8 << i)
    };
    match flag {
        "IS_ANDROID" => bit("Android"),
        "IS_WIN" => bit("Win"),
        "IS_CHROMEOS" => bit("ChromeOS"),
        "IS_MAC" => bit("Mac"),
        "IS_LINUX" => bit("Linux"),
        "IS_IOS" => bit("iOS"),
        "IS_FUCHSIA" => bit("Fuchsia"),
        "IS_APPLE" => Some(bit("Mac")? | bit("iOS")?),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ident,
    Str,
    Num,
    Punct,
}

#[derive(Clone, Debug)]
pub struct Tok {
    pub s: String,
    pub kind: Kind,
    pub line: u32,
    /// Платформы, где лексема точно в сборке.
    pub on: u8,
    /// Платформы, где это зависит от условия вне модели платформ.
    pub unk: u8,
    /// Строка директивы, из-за которой лексема под неизвестным условием.
    pub why: u32,
}

/// Лексема в сборке платформы: `unk` — под условием вне модели платформ.
#[derive(Clone, Copy)]
pub struct VTok<'a> {
    pub t: &'a Tok,
    pub unk: bool,
}

/// Лексемы файла и тексты директив `#if`/`#elif` по строкам.
pub struct Lexed {
    pub toks: Vec<Tok>,
    pub conds: BTreeMap<u32, String>,
}

impl Lexed {
    /// Лексемы, которые есть в сборке платформы `bit` (точно или под неизвестным условием).
    pub fn view(&self, bit: u8) -> Vec<VTok<'_>> {
        self.toks
            .iter()
            .filter(|t| (t.on | t.unk) & bit != 0)
            .map(|t| VTok {
                t,
                unk: t.unk & bit != 0,
            })
            .collect()
    }
}

/// Состояние ветки для одной платформы.
#[derive(Clone, Copy, PartialEq)]
enum St {
    On,
    Off,
    Unk,
}

#[derive(Clone)]
struct Frame {
    /// По платформам: состояние объемлющей области, «ветка уже взята» (`None` — неизвестно), текущая ветка.
    outer: Vec<St>,
    taken: Vec<Option<bool>>,
    cur: Vec<St>,
    /// Строка директивы, от которой неизвестность (по платформам).
    why: Vec<u32>,
    outer_why: Vec<u32>,
}

fn and3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn or3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn combine(outer: St, v: Option<bool>) -> St {
    match (outer, v) {
        (St::Off, _) | (_, Some(false)) => St::Off,
        (St::On, Some(true)) => St::On,
        _ => St::Unk,
    }
}

/// Условие `#if`: `BUILDFLAG(…)`, `defined …`, `!`, `&&`, `||`, скобки, числа.
/// Что не разобрано — неизвестно (`None`) на всех платформах.
fn eval_cond(text: &str, bit: u8) -> Option<bool> {
    let toks = match lex_plain(text) {
        Ok(t) => t,
        Err(_) => return None,
    };
    let mut i = 0;
    let v = cond_or(&toks, &mut i, bit)?;
    if i == toks.len() { v } else { None }
}

type CondRes = Option<Option<bool>>;

fn cond_or(t: &[(String, Kind)], i: &mut usize, bit: u8) -> CondRes {
    let mut v = cond_and(t, i, bit)?;
    while t.get(*i).is_some_and(|x| x.0 == "||") {
        *i += 1;
        v = or3(v, cond_and(t, i, bit)?);
    }
    Some(v)
}

fn cond_and(t: &[(String, Kind)], i: &mut usize, bit: u8) -> CondRes {
    let mut v = cond_un(t, i, bit)?;
    while t.get(*i).is_some_and(|x| x.0 == "&&") {
        *i += 1;
        v = and3(v, cond_un(t, i, bit)?);
    }
    Some(v)
}

fn cond_un(t: &[(String, Kind)], i: &mut usize, bit: u8) -> CondRes {
    let (s, k) = t.get(*i)?;
    *i += 1;
    match (s.as_str(), k) {
        ("!", _) => Some(cond_un(t, i, bit)?.map(|v| !v)),
        ("(", _) => {
            let v = cond_or(t, i, bit)?;
            (t.get(*i)?.0 == ")").then(|| *i += 1)?;
            Some(v)
        }
        ("BUILDFLAG" | "defined", _) => {
            let paren = t.get(*i).is_some_and(|x| x.0 == "(");
            if paren {
                *i += 1;
            }
            let (flag, fk) = t.get(*i)?;
            if *fk != Kind::Ident {
                return None;
            }
            *i += 1;
            if paren {
                (t.get(*i)?.0 == ")").then(|| *i += 1)?;
            }
            Some(if s == "BUILDFLAG" {
                platform_flag(flag).map(|m| m & bit != 0)
            } else {
                None
            })
        }
        (n, Kind::Num) => Some(n.parse::<u64>().ok().map(|v| v != 0)),
        (_, Kind::Ident) => Some(None),
        _ => None,
    }
}

/// Лексемы без препроцессора (для условий директив).
fn lex_plain(src: &str) -> Result<Vec<(String, Kind)>, String> {
    let l = lex(src)?;
    Ok(l.toks.into_iter().map(|t| (t.s, t.kind)).collect())
}

/// Лексемы файла с условиями препроцессора.
pub fn lex(src: &str) -> Result<Lexed, String> {
    let n = PLATFORMS.len();
    let s = src.as_bytes();
    let mut toks = Vec::new();
    let mut conds = BTreeMap::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut i = 0;
    let mut line = 1u32;
    let mut line_start = true;
    let masks = |stack: &[Frame]| -> (u8, u8, u32) {
        let Some(f) = stack.last() else {
            return ((1u8 << n) - 1, 0, 0);
        };
        let (mut on, mut unk, mut why) = (0u8, 0u8, 0u32);
        for p in 0..n {
            match f.cur[p] {
                St::On => on |= 1 << p,
                St::Unk => {
                    unk |= 1 << p;
                    why = f.why[p];
                }
                St::Off => {}
            }
        }
        (on, unk, why)
    };
    while i < s.len() {
        let c = s[i];
        if c == b'\n' {
            line += 1;
            line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if s[i..].starts_with(b"//") {
            while i < s.len() && s[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if s[i..].starts_with(b"/*") {
            let end = s[i + 2..]
                .windows(2)
                .position(|w| w == b"*/")
                .ok_or(format!("{line}: незакрытый комментарий"))?;
            line += s[i..i + 2 + end].iter().filter(|c| **c == b'\n').count() as u32;
            i += end + 4;
            continue;
        }
        if c == b'#' && line_start {
            // Директива с продолжениями строк `\`.
            let dline = line;
            let mut text = Vec::new();
            i += 1;
            while i < s.len() && s[i] != b'\n' {
                if s[i] == b'\\' && s.get(i + 1) == Some(&b'\n') {
                    line += 1;
                    i += 2;
                    text.push(b' ');
                    continue;
                }
                if s[i..].starts_with(b"//") {
                    while i < s.len() && s[i] != b'\n' {
                        i += 1;
                    }
                    break;
                }
                text.push(s[i]);
                i += 1;
            }
            let text = String::from_utf8_lossy(&text).trim().to_string();
            let (word, rest) = text
                .split_once(|c: char| c.is_whitespace() || c == '(' || c == '!')
                .map(|(w, _)| (w, text[w.len()..].trim()))
                .unwrap_or((text.as_str(), ""));
            let rest = match word {
                "ifdef" => format!("defined({rest})"),
                "ifndef" => format!("!defined({rest})"),
                _ => rest.to_string(),
            };
            match word {
                "if" | "ifdef" | "ifndef" => {
                    let (on, unk, why) = masks(&stack);
                    let outer: Vec<St> = (0..n)
                        .map(|p| {
                            if on & (1 << p) != 0 {
                                St::On
                            } else if unk & (1 << p) != 0 {
                                St::Unk
                            } else {
                                St::Off
                            }
                        })
                        .collect();
                    let outer_why = vec![why; n];
                    let mut f = Frame {
                        taken: vec![Some(false); n],
                        cur: outer.clone(),
                        why: outer_why.clone(),
                        outer,
                        outer_why,
                    };
                    branch(&mut f, Some(&rest), dline);
                    conds.insert(dline, text.clone());
                    stack.push(f);
                }
                "elif" => {
                    let f = stack.last_mut().ok_or(format!("{dline}: #elif без #if"))?;
                    branch(f, Some(&rest), dline);
                    conds.insert(dline, text.clone());
                }
                "else" => {
                    let f = stack.last_mut().ok_or(format!("{dline}: #else без #if"))?;
                    branch(f, None, dline);
                }
                "endif" => {
                    stack.pop().ok_or(format!("{dline}: #endif без #if"))?;
                }
                _ => {}
            }
            continue;
        }
        line_start = false;
        let (on, unk, why) = masks(&stack);
        let st = i;
        let kind = if c.is_ascii_alphabetic() || c == b'_' {
            while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == b'_') {
                i += 1;
            }
            // Сырая строка `R"d(…)d"` и префиксы строк.
            if i < s.len() && s[i] == b'"' && s[st..i].ends_with(b"R") {
                let q = i + 1;
                let open = s[q..]
                    .iter()
                    .position(|c| *c == b'(')
                    .ok_or(format!("{line}: сырая строка"))?;
                let delim = [b")", &s[q..q + open], b"\""].concat();
                let end = s[q + open..]
                    .windows(delim.len())
                    .position(|w| w == delim.as_slice())
                    .ok_or(format!("{line}: незакрытая сырая строка"))?;
                let body = &s[q + open + 1..q + open + end];
                let sline = line;
                line += s[st..q + open + end].iter().filter(|c| **c == b'\n').count() as u32;
                i = q + open + end + delim.len();
                toks.push(Tok {
                    s: String::from_utf8_lossy(body).into_owned(),
                    kind: Kind::Str,
                    line: sline,
                    on,
                    unk,
                    why,
                });
                continue;
            }
            if i < s.len() && (s[i] == b'"' || s[i] == b'\'') && matches!(&s[st..i], b"u8" | b"u" | b"U" | b"L") {
                // Префикс строки: дальше — сама строка.
                continue;
            }
            Kind::Ident
        } else if c.is_ascii_digit() {
            while i < s.len() && (s[i].is_ascii_alphanumeric() || b"._'".contains(&s[i])) {
                i += 1;
            }
            Kind::Num
        } else if c == b'"' || c == b'\'' {
            i += 1;
            let mut out = Vec::new();
            while i < s.len() && s[i] != c {
                if s[i] == b'\n' {
                    return Err(format!("{line}: перевод строки в строке"));
                }
                if s[i] == b'\\' {
                    i += 1;
                }
                if i < s.len() {
                    out.push(s[i]);
                }
                i += 1;
            }
            if i >= s.len() {
                return Err(format!("{line}: незакрытая строка"));
            }
            i += 1;
            toks.push(Tok {
                s: String::from_utf8_lossy(&out).into_owned(),
                kind: if c == b'"' { Kind::Str } else { Kind::Num },
                line,
                on,
                unk,
                why,
            });
            continue;
        } else {
            i += if s[i..].starts_with(b"::") || s[i..].starts_with(b"&&") || s[i..].starts_with(b"||") {
                2
            } else {
                1
            };
            Kind::Punct
        };
        toks.push(Tok {
            s: String::from_utf8_lossy(&s[st..i]).into_owned(),
            kind,
            line,
            on,
            unk,
            why,
        });
    }
    if !stack.is_empty() {
        return Err(format!("{line}: незакрытый #if"));
    }
    Ok(Lexed { toks, conds })
}

/// Следующая ветка `#if`/`#elif` (`cond`) или `#else` (`None`).
fn branch(f: &mut Frame, cond: Option<&str>, dline: u32) {
    for p in 0..f.outer.len() {
        let v = match cond {
            Some(c) => eval_cond(c, 1 << p),
            None => Some(true),
        };
        let here = and3(f.taken[p].map(|t| !t), v);
        f.cur[p] = combine(f.outer[p], here);
        f.why[p] = if f.outer[p] == St::Unk {
            f.outer_why[p]
        } else {
            dline
        };
        f.taken[p] = or3(f.taken[p], v);
    }
}

/// Состояние `base::Feature` по умолчанию на платформах.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decl {
    /// Платформы, где объявление разобрано.
    pub known: u8,
    /// Из них — где `FEATURE_ENABLED_BY_DEFAULT`.
    pub enabled: u8,
    /// Где объявлено, но состояние зависит от условия вне модели платформ:
    /// строка директивы.
    pub unknown_at: Option<(u32, String)>,
    /// Строка объявления и файл (от `third_party/chromium-data`).
    pub line: u32,
    pub file: String,
    /// Почему состояние неизвестно, если не из-за условия сборки.
    pub note: Option<String>,
}

/// Объявления `BASE_FEATURE(kX, ["X",] base::FEATURE_{ENABLED,DISABLED}_BY_DEFAULT)`
/// (`base::FeatureState::FEATURE_…` — так же) в области имён по окружающим
/// `namespace … {`; ключ — полное имя без ведущего `::` (`blink::features::kX`).
/// Состояние под условием `#if` — по платформам; под условием вне модели
/// платформ — неизвестно. Иная форма аргументов — ошибка.
pub fn base_features(l: &Lexed) -> Result<BTreeMap<String, Decl>, String> {
    let n = PLATFORMS.len();
    let t = &l.toks;
    let mut out: BTreeMap<String, Decl> = BTreeMap::new();
    // Стек фигурных скобок: `Some(имя)` — пространство имён (пустое — безымянное).
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let s = t[i].s.as_str();
        match s {
            "namespace" => {
                let mut j = i + 1;
                let mut name = String::new();
                while j < t.len() && (t[j].kind == Kind::Ident || t[j].s == "::") {
                    name.push_str(&t[j].s);
                    j += 1;
                }
                if t.get(j).is_some_and(|x| x.s == "{") {
                    stack.push(Some(name));
                    i = j + 1;
                    continue;
                }
            }
            "{" => stack.push(None),
            "}" => {
                stack.pop().ok_or(format!("{}: лишняя `}}`", t[i].line))?;
            }
            "BASE_FEATURE" if stack.iter().all(Option::is_some) => {
                let line = t[i].line;
                let err = |w: &str| format!("{line}: BASE_FEATURE: ожидалось {w}");
                if t.get(i + 1).map(|x| x.s.as_str()) != Some("(") {
                    return Err(err("`(`"));
                }
                // Аргументы — в сборке каждой платформы: `)` может быть под `#if`.
                let args_of = |bit: u8| -> Result<(Vec<&Tok>, usize), String> {
                    let mut depth = 1;
                    let mut a = Vec::new();
                    for (j, x) in t.iter().enumerate().skip(i + 2) {
                        if (x.on | x.unk) & bit == 0 {
                            continue;
                        }
                        match x.s.as_str() {
                            "(" => depth += 1,
                            ")" => {
                                depth -= 1;
                                if depth == 0 {
                                    return Ok((a, j + 1));
                                }
                            }
                            _ => {}
                        }
                        a.push(x);
                    }
                    Err(err("`)`"))
                };
                let mut j = i + 2;
                let ns: Vec<&str> = stack
                    .iter()
                    .filter_map(|x| x.as_deref())
                    .filter(|x| !x.is_empty())
                    .collect();
                let mut name = None;
                let mut d = Decl {
                    line,
                    ..Decl::default()
                };
                for p in 0..n {
                    let bit = 1u8 << p;
                    if (t[i].on | t[i].unk) & bit == 0 {
                        continue;
                    }
                    let (a, end) = args_of(bit)?;
                    j = j.max(end);
                    let id = a.first().filter(|x| x.kind == Kind::Ident).ok_or_else(|| err("имя"))?;
                    name.get_or_insert_with(|| id.s.clone());
                    if t[i].unk & bit != 0 || a.iter().any(|x| x.unk & bit != 0) {
                        let w = a.iter().find(|x| x.unk & bit != 0).map_or(t[i].why, |x| x.why);
                        let at = if t[i].unk & bit != 0 { t[i].why } else { w };
                        d.unknown_at
                            .get_or_insert_with(|| (at, l.conds.get(&at).cloned().unwrap_or_default()));
                        continue;
                    }
                    let parts: Vec<Vec<&str>> = a
                        .split(|x| x.s == ",")
                        .map(|g| g.iter().map(|x| x.s.as_str()).collect())
                        .collect();
                    let state = match parts.as_slice() {
                        [_, st] => st,
                        [_, s, st] if a[2].kind == Kind::Str && s.len() == 1 => st,
                        _ => return Err(err("`kX, [\"X\",] base::FEATURE_…_BY_DEFAULT`")),
                    };
                    let st = state.concat();
                    let on = match st.as_str() {
                        "base::FEATURE_ENABLED_BY_DEFAULT"
                        | "base::FeatureState::FEATURE_ENABLED_BY_DEFAULT" => true,
                        "base::FEATURE_DISABLED_BY_DEFAULT"
                        | "base::FeatureState::FEATURE_DISABLED_BY_DEFAULT" => false,
                        _ => return Err(err(&format!("состояние, а не `{st}`"))),
                    };
                    d.known |= bit;
                    if on {
                        d.enabled |= bit;
                    }
                }
                if let Some(name) = name {
                    let key = ns.iter().map(|x| format!("{x}::")).collect::<String>() + &name;
                    match out.get_mut(&key) {
                        None => {
                            out.insert(key, d);
                        }
                        Some(prev) => {
                            if prev.known & d.known != 0 {
                                return Err(format!("{line}: {key} объявлен повторно"));
                            }
                            prev.known |= d.known;
                            prev.enabled |= d.enabled;
                            prev.unknown_at = prev.unknown_at.take().or(d.unknown_at);
                            if prev.known == 0 {
                                prev.line = d.line;
                            }
                        }
                    }
                }
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    if !stack.is_empty() {
        return Err("незакрытая `{`".into());
    }
    Ok(out)
}

/// Интерфейсы снимка контекста Blink (`v8_context_snapshot_impl.cc`, таблица
/// `type_info_table`: `V8<Имя>::GetWrapperTypeInfo()`) — их члены `[RuntimeEnabled]`
/// без условия контекста ставятся на объекты контекста после снятия снимка
/// (`InstallContextIndependentProps`), а не шаблоном.
pub fn snapshot_interfaces(src: &str) -> Result<BTreeSet<String>, String> {
    let start = src.find("type_info_table[] = {").ok_or("нет таблицы type_info_table")?;
    let body = &src[start..];
    let body = &body[..body.find("};").ok_or("незакрытая таблица type_info_table")?];
    let out: BTreeSet<String> = body
        .split("::GetWrapperTypeInfo()")
        .filter_map(|s| {
            let id = s.rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).next()?;
            id.strip_prefix("V8").filter(|n| !n.is_empty()).map(str::to_string)
        })
        .collect();
    if out.is_empty() {
        return Err("пустая таблица type_info_table".into());
    }
    Ok(out)
}
