// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   build/scripts/core/css/css_properties.py
//   build/scripts/core/css/make_css_property_names.py
//   build/scripts/core/css/templates/css_property_names.h.tmpl
//   build/scripts/blinkbuild/name_style_converter.py

//! Таблица свойств из `css_properties.json5` по правилам Blink
//! `build/scripts/core/css/css_properties.py` (Chromium 157, BSD):
//! порядок `CSSPropertyID` (longhand, затем shorthand: приоритет по убыванию, `-internal-visited-*`
//! раньше, имя без ведущего `-`; затем алиасы в порядке файла), копирование алиасов с целевого
//! свойства, цепочки `alternative_of`, список `computable` и JS-имена (`to_lower_camel_case`).

use crate::json5::Value;
use crate::pool::{ListPool, StrPool};
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub struct Prop {
    /// Имя записи в json5.
    pub name: String,
    pub alias_for: Option<String>,
    pub alternative_of: Option<String>,
    pub longhands: Vec<String>,
    pub runtime_flag: Option<String>,
    pub computable: Option<bool>,
    pub is_property: bool,
    pub is_descriptor: bool,
    pub inherited: bool,
    pub interpolable: bool,
    pub layout_dependent: bool,
    pub affected_by_all: bool,
    pub valid_for_marker: bool,
    pub valid_for_first_letter: bool,
    pub valid_for_first_line: bool,
    pub valid_for_highlight: bool,
    pub valid_for_keyframe: bool,
    pub highlight_from_originating: bool,
    pub priority: i64,
    pub surrogate_for: Option<String>,
    pub keywords: Vec<String>,
    pub typedom_types: Vec<String>,
    pub typedom_keywords: Vec<String>,
    pub typedom_custom_ident: bool,
    pub separator: Option<String>,
    pub field_template: Option<String>,
    pub default_value: Option<String>,
}

fn opt_str(v: &Value, k: &str) -> Result<Option<String>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("`{k}`: ожидалась строка")),
    }
}

fn opt_bool(v: &Value, k: &str) -> Result<Option<bool>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("`{k}`: ожидалось true/false")),
    }
}

fn str_list(v: &Value, k: &str) -> Result<Vec<String>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Arr(a)) => a
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("`{k}`: ожидались строки"))
            })
            .collect(),
        Some(_) => Err(format!("`{k}`: ожидался список")),
    }
}

/// Значение параметра записи или его `default` из `parameters` (как `generate_property_class`).
fn param_bool(e: &Value, params: &Value, k: &str) -> Result<bool, String> {
    if let Some(b) = opt_bool(e, k)? {
        return Ok(b);
    }
    let d = params
        .get(k)
        .ok_or_else(|| format!("нет параметра `{k}`"))?;
    Ok(opt_bool(d, "default")?.unwrap_or(false))
}

fn at<T>(name: &str, r: Result<T, String>) -> Result<T, String> {
    r.map_err(|m| format!("{name}: {m}"))
}

impl Prop {
    fn parse(e: &Value, params: &Value) -> Result<Prop, String> {
        let name = opt_str(e, "name")?.ok_or("запись без `name`")?;
        let priority = match e.get("priority") {
            None => 0,
            Some(Value::Num(n)) => n
                .parse::<i64>()
                .map_err(|_| format!("{name}: priority {n}"))?,
            Some(_) => return Err(format!("{name}: priority не число")),
        };
        let default_value = match e.get("default_value") {
            None | Some(Value::Null) => None,
            Some(Value::Str(s)) => Some(s.clone()),
            Some(Value::Num(n)) => Some(n.clone()),
            Some(Value::Bool(b)) => Some(b.to_string()),
            Some(_) => return Err(format!("{name}: default_value")),
        };
        Ok(Prop {
            alias_for: at(&name, opt_str(e, "alias_for"))?,
            alternative_of: at(&name, opt_str(e, "alternative_of"))?,
            longhands: at(&name, str_list(e, "longhands"))?,
            runtime_flag: at(&name, opt_str(e, "runtime_flag"))?,
            computable: at(&name, opt_bool(e, "computable"))?,
            is_property: at(&name, param_bool(e, params, "is_property"))?,
            is_descriptor: at(&name, param_bool(e, params, "is_descriptor"))?,
            inherited: at(&name, param_bool(e, params, "inherited"))?,
            interpolable: at(&name, param_bool(e, params, "interpolable"))?,
            layout_dependent: at(&name, param_bool(e, params, "layout_dependent"))?,
            affected_by_all: at(&name, param_bool(e, params, "affected_by_all"))?,
            valid_for_marker: at(&name, param_bool(e, params, "valid_for_marker"))?,
            valid_for_first_letter: at(&name, param_bool(e, params, "valid_for_first_letter"))?,
            valid_for_first_line: at(&name, param_bool(e, params, "valid_for_first_line"))?,
            valid_for_highlight: at(&name, param_bool(e, params, "valid_for_highlight"))?,
            valid_for_keyframe: at(&name, param_bool(e, params, "valid_for_keyframe"))?,
            highlight_from_originating: at(
                &name,
                param_bool(e, params, "highlight_style_comes_from_originating_element"),
            )?,
            priority,
            surrogate_for: at(&name, opt_str(e, "surrogate_for"))?,
            keywords: at(&name, str_list(e, "keywords"))?,
            typedom_types: at(&name, str_list(e, "typedom_types"))?,
            // `css_properties.py`: без `typedom_keywords` действуют `keywords`.
            typedom_keywords: match e.get("typedom_keywords") {
                Some(_) => at(&name, str_list(e, "typedom_keywords"))?,
                None => at(&name, str_list(e, "keywords"))?,
            },
            typedom_custom_ident: at(&name, param_bool(e, params, "typedom_custom_ident"))?,
            separator: at(&name, opt_str(e, "separator"))?,
            field_template: at(&name, opt_str(e, "field_template"))?,
            default_value,
            name,
        })
    }

    fn is_internal(&self) -> bool {
        self.name.starts_with("-internal-")
    }
}

/// Имена свойств — `-?[a-z]+(-[a-z]+)*`. Для них токены `NameStyleConverter` — слова между `-`
/// (специальные токены Blink содержат заглавные буквы или цифры и здесь не встречаются);
/// другие имена — повод сознательно расширить правило, а не угадывать.
fn check_name(n: &str) -> Result<(), String> {
    let body = n.strip_prefix('-').unwrap_or(n);
    let ok = !body.is_empty()
        && body
            .split('-')
            .all(|w| !w.is_empty() && w.bytes().all(|c| c.is_ascii_lowercase()));
    if ok {
        Ok(())
    } else {
        Err(format!("{n}: имя вне правила токенизации генератора"))
    }
}

fn words(n: &str) -> impl Iterator<Item = &str> {
    n.split('-').filter(|w| !w.is_empty())
}

fn cap(w: &str) -> String {
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

/// `NameStyleConverter::to_lower_camel_case`.
pub fn lower_camel(n: &str) -> String {
    let mut out = String::new();
    for (i, w) in words(n).enumerate() {
        if i == 0 {
            out.push_str(w);
        } else {
            out.push_str(&cap(w));
        }
    }
    out
}

fn upper_camel(n: &str) -> String {
    words(n).map(cap).collect()
}

/// Свойство в итоговом порядке `CSSPropertyID` (после копирования алиасов).
pub struct Entry {
    pub src: usize,
    pub variant: String,
    /// Цель алиаса (индекс в итоговом порядке).
    pub alias_of: Option<usize>,
    pub alternative: Option<usize>,
    pub alternative_of: Option<usize>,
    pub surrogate_for: Option<usize>,
    pub longhands: Vec<usize>,
    pub exposed_name: String,
}

pub struct Table {
    pub props: Vec<Prop>,
    pub order: Vec<Entry>,
    pub alias_offset: usize,
    pub computable: Vec<usize>,
}

pub fn build(root: &Value) -> Result<Table, String> {
    let params = root.get("parameters").ok_or("нет `parameters`")?;
    let data = root.get("data").ok_or("нет `data`")?.as_arr();
    let props = data
        .iter()
        .map(|e| Prop::parse(e, params))
        .collect::<Result<Vec<_>, _>>()?;
    let mut by_name = BTreeMap::new();
    for (i, p) in props.iter().enumerate() {
        check_name(&p.name)?;
        if by_name.insert(p.name.clone(), i).is_some() {
            return Err(format!("{}: повтор имени", p.name));
        }
    }
    let src_of = |n: &str, who: &str| -> Result<usize, String> {
        by_name
            .get(n)
            .copied()
            .ok_or_else(|| format!("{who}: нет свойства {n}"))
    };

    // Порядок `add_properties`.
    let key = |p: &Prop| {
        let bare = p.name.strip_prefix('-').unwrap_or(&p.name).to_owned();
        let visited = !(bare.starts_with("internal-visited-")
            || bare.starts_with("internal-forced-visited-"));
        (-p.priority, visited, bare)
    };
    let mut longhands: Vec<usize> = (0..props.len())
        .filter(|&i| props[i].alias_for.is_none() && props[i].longhands.is_empty())
        .collect();
    let mut shorthands: Vec<usize> = (0..props.len())
        .filter(|&i| props[i].alias_for.is_none() && !props[i].longhands.is_empty())
        .collect();
    let aliases: Vec<usize> = (0..props.len())
        .filter(|&i| props[i].alias_for.is_some())
        .collect();
    let mut keys = BTreeMap::new();
    for &i in longhands.iter().chain(&shorthands) {
        if let Some(prev) = keys.insert(key(&props[i]), i) {
            return Err(format!(
                "{} и {}: одинаковый ключ сортировки",
                props[prev].name, props[i].name
            ));
        }
    }
    longhands.sort_by_key(|&i| key(&props[i]));
    shorthands.sort_by_key(|&i| key(&props[i]));
    let alias_offset = longhands.len() + shorthands.len();
    let order_src: Vec<usize> = longhands
        .iter()
        .chain(&shorthands)
        .chain(&aliases)
        .copied()
        .collect();
    let mut pos = vec![usize::MAX; props.len()];
    for (k, &i) in order_src.iter().enumerate() {
        pos[i] = k;
    }

    // Алиас — копия цели (`expand_aliases`): своё только имя, `alternative*`, `computable`.
    let target = |i: usize| -> Result<usize, String> {
        match &props[i].alias_for {
            None => Ok(i),
            Some(t) => {
                let ti = src_of(t, &props[i].name)?;
                if props[ti].alias_for.is_some() {
                    return Err(format!("{}: алиас алиаса {t}", props[i].name));
                }
                Ok(ti)
            }
        }
    };
    let mut alternative = vec![None; props.len()];
    for (i, p) in props.iter().enumerate() {
        if let Some(main) = &p.alternative_of {
            let m = src_of(main, &p.name)?;
            if alternative[m].replace(i).is_some() {
                return Err(format!("{main}: больше одной альтернативы"));
            }
        }
    }
    let ultimate = |mut i: usize| -> Result<usize, String> {
        for _ in 0..props.len() {
            match &props[i].alternative_of {
                None => return Ok(i),
                Some(m) => i = src_of(m, &props[i].name)?,
            }
        }
        Err(format!("{}: цикл alternative_of", props[i].name))
    };

    let mut variants = BTreeMap::new();
    let mut order = Vec::with_capacity(order_src.len());
    for &i in &order_src {
        let p = &props[i];
        let t = target(i)?;
        let variant = if p.alias_for.is_some() {
            format!("Alias{}", upper_camel(&p.name))
        } else {
            upper_camel(&p.name)
        };
        if variants.insert(variant.clone(), i).is_some() {
            return Err(format!("{}: повтор имени варианта {variant}", p.name));
        }
        if !props[t].longhands.is_empty() && !props[t].is_property {
            return Err(format!("{}: shorthand без is_property", p.name));
        }
        let longhands = props[t]
            .longhands
            .iter()
            .map(|l| {
                let li = src_of(l, &p.name)?;
                if props[li].alias_for.is_some() {
                    return Err(format!("{}: longhand {l} — алиас", p.name));
                }
                Ok(pos[li])
            })
            .collect::<Result<Vec<_>, String>>()?;
        let surrogate_for = match &props[t].surrogate_for {
            Some(s) => Some(pos[src_of(s, &p.name)?]),
            None => None,
        };
        order.push(Entry {
            src: i,
            variant,
            alias_of: p.alias_for.as_ref().map(|_| pos[t]),
            alternative: alternative[i].map(|a| pos[a]),
            alternative_of: match &p.alternative_of {
                Some(m) => Some(pos[src_of(m, &p.name)?]),
                None => None,
            },
            surrogate_for,
            longhands,
            exposed_name: props[ultimate(i)?].name.clone(),
        });
    }
    for e in &order {
        if let Some(a) = e.alternative
            && effective(&props, &order, a).runtime_flag.is_none()
        {
            return Err(format!(
                "{}: альтернатива без runtime_flag",
                props[order[a].src].name
            ));
        }
    }

    // `CSSProperties.computable`: без префикса по имени конечного свойства, затем с `-`.
    let is_computable = |k: usize| {
        let e = &order[k];
        let p = &props[e.src];
        if p.is_internal() {
            return false;
        }
        if let Some(c) = p.computable {
            return c;
        }
        let eff = effective(&props, &order, k);
        e.alias_of.is_none() && eff.is_property && eff.longhands.is_empty()
    };
    let mut unprefixed: Vec<usize> = (0..order.len())
        .filter(|&k| !order[k].exposed_name.starts_with('-') && is_computable(k))
        .collect();
    let mut prefixed: Vec<usize> = (0..order.len())
        .filter(|&k| order[k].exposed_name.starts_with('-') && is_computable(k))
        .collect();
    unprefixed.sort_by(|&a, &b| order[a].exposed_name.cmp(&order[b].exposed_name));
    prefixed.sort_by(|&a, &b| order[a].exposed_name.cmp(&order[b].exposed_name));
    let computable = unprefixed.into_iter().chain(prefixed).collect();

    Ok(Table {
        props,
        order,
        alias_offset,
        computable,
    })
}

/// Запись, с которой скопированы свойства алиаса (для неалиаса — своя).
fn effective<'a>(props: &'a [Prop], order: &[Entry], k: usize) -> &'a Prop {
    let e = &order[k];
    &props[order[e.alias_of.unwrap_or(k)].src]
}

const KEYWORD_TEMPLATES: [&str; 4] = [
    "keyword",
    "keyword_custom",
    "multi_keyword",
    "bitset_keyword",
];

fn opt_id(t: &Table, k: Option<usize>) -> String {
    match k {
        Some(k) => format!("Some(PropertyId::{})", t.order[k].variant),
        None => "None".into(),
    }
}

pub fn emit(t: &Table) -> String {
    let mut o = String::new();
    let n = t.order.len();
    o.push_str("// Сгенерировано build.rs из css_properties.json5; не править.\n\n");
    o.push_str("/// Свойство CSS в порядке `CSSPropertyID` Blink (без `kInvalid`, `kVariable`): longhand,\n");
    o.push_str("/// shorthand, затем алиасы (`Alias*`).\n");
    o.push_str("#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]\n#[repr(u16)]\npub enum PropertyId {\n");
    for e in &t.order {
        let _ = writeln!(o, "    /// `{}`", t.props[e.src].name);
        let _ = writeln!(o, "    {},", e.variant);
    }
    o.push_str("}\n\n");
    let _ = writeln!(o, "pub(crate) const COUNT: usize = {n};");
    let _ = writeln!(
        o,
        "pub(crate) const ALIAS_OFFSET: usize = {};\n",
        t.alias_offset
    );
    let _ = writeln!(o, "pub(crate) static ALL: [PropertyId; {n}] = [");
    for e in &t.order {
        let _ = writeln!(o, "    PropertyId::{},", e.variant);
    }
    o.push_str("];\n\n");
    let mut strs = StrPool::default();
    let mut words: ListPool<(usize, usize)> = ListPool::default();
    let mut lhs: ListPool<String> = ListPool::default();
    let mut rows = String::new();
    let sref = |strs: &mut StrPool, x: &str| {
        let (o, l) = strs.add(x);
        format!("S {{ o: {o}, l: {l} }}")
    };
    for (k, e) in t.order.iter().enumerate() {
        let p = &t.props[e.src];
        let eff = effective(&t.props, &t.order, k);
        let (kind, init) = match &eff.default_value {
            None => (0, sref(&mut strs, "")),
            Some(v)
                if eff
                    .field_template
                    .as_deref()
                    .is_some_and(|f| KEYWORD_TEMPLATES.contains(&f)) =>
            {
                (1, sref(&mut strs, v))
            }
            Some(v) => (2, sref(&mut strs, v)),
        };
        let longhands: Vec<String> = e
            .longhands
            .iter()
            .map(|&l| format!("PropertyId::{}", t.order[l].variant))
            .collect();
        let (lo, ln) = lhs.add(&longhands);
        let mut list = |strs: &mut StrPool, v: &[String]| {
            let items: Vec<(usize, usize)> = v.iter().map(|x| strs.add(x)).collect();
            let (o, n) = words.add(&items);
            format!("L {{ o: {o}, n: {n} }}")
        };
        let keywords = list(&mut strs, &eff.keywords);
        let typedom = list(&mut strs, &eff.typedom_types);
        let typedom_keywords = list(&mut strs, &eff.typedom_keywords);
        let separator = eff.separator.as_ref().and_then(|s| s.bytes().next()).unwrap_or(0);
        let runtime_flag = match &eff.runtime_flag {
            Some(f) => sref(&mut strs, f),
            None => "S { o: 0, l: u16::MAX }".to_owned(),
        };
        let _ = writeln!(
            rows,
            "    Data {{ source_name: {}, name: {}, js_name: {}, shorthand: {}, alias_of: {}, \
             alternative: {}, alternative_of: {}, surrogate_for: {}, runtime_flag: {}, internal: {}, \
             is_property: {}, is_descriptor: {}, inherited: {}, interpolable: {}, layout_dependent: {}, \
             affected_by_all: {}, valid_for: [{}, {}, {}, {}, {}, {}], priority: {}, longhands: L {{ o: {lo}, n: {ln} }}, \
             keywords: {keywords}, typedom_types: {typedom}, typedom_keywords: {typedom_keywords}, \
             typedom_custom_ident: {}, separator: {separator}, initial_kind: {kind}, initial: {init} }},",
            sref(&mut strs, &p.name),
            sref(&mut strs, &e.exposed_name),
            sref(&mut strs, &lower_camel(&e.exposed_name)),
            !eff.longhands.is_empty(),
            opt_id(t, e.alias_of),
            opt_id(t, e.alternative),
            opt_id(t, e.alternative_of),
            opt_id(t, e.surrogate_for),
            runtime_flag,
            p.is_internal(),
            eff.is_property,
            eff.is_descriptor,
            eff.inherited,
            eff.interpolable,
            eff.layout_dependent,
            eff.affected_by_all,
            eff.valid_for_marker,
            eff.valid_for_first_letter,
            eff.valid_for_first_line,
            eff.valid_for_highlight,
            eff.highlight_from_originating,
            eff.valid_for_keyframe,
            eff.priority,
            eff.typedom_custom_ident,
        );
    }
    let _ = writeln!(o, "pub(crate) static DATA: [Data; {n}] = [");
    o.push_str(&rows);
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "pub(crate) static COMPUTABLE: [PropertyId; {}] = [",
        t.computable.len()
    );
    for &k in &t.computable {
        let _ = writeln!(o, "    PropertyId::{},", t.order[k].variant);
    }
    o.push_str("];\n\n");
    // `gperf_properties`: все, кроме альтернатив (у них то же имя для страницы).
    let mut names: Vec<(&str, &str)> = t
        .order
        .iter()
        .filter(|e| e.alternative_of.is_none())
        .map(|e| (t.props[e.src].name.as_str(), e.variant.as_str()))
        .collect();
    names.sort();
    let _ = writeln!(
        o,
        "pub(crate) static BY_NAME: [(S, PropertyId); {}] = [",
        names.len()
    );
    for (nm, v) in names {
        let (so, sl) = strs.add(nm);
        let _ = writeln!(o, "    (S {{ o: {so}, l: {sl} }}, PropertyId::{v}),");
    }
    o.push_str("];\n\n");
    o.push_str(&strs.emit("STR"));
    o.push_str(&words.emit("WORDS", "S", |&(o, l)| format!("S {{ o: {o}, l: {l} }}")));
    o.push_str(&lhs.emit("LONGHANDS", "PropertyId", Clone::clone));
    o
}
