//! Генератор раскладки полей `ComputedStyle` по группам (как `ComputedStyleBase` Blink):
//! `css_properties.json5` и `computed_style_extra_fields.json5` (`third_party/chromium-data`) →
//! таблицы групп, мест longhand-ов и дополнительных полей в OUT_DIR. Разбор json5 и порядок
//! `PropertyId` — общие генераторы `css` (`css/gen`).
#![forbid(unsafe_code)]

#[path = "../css/gen/json5.rs"]
mod json5;
#[path = "../css/gen/pool.rs"]
mod pool;
#[expect(
    dead_code,
    reason = "из генератора `css` нужен только порядок свойств (`build`), не вывод таблиц"
)]
#[path = "../css/gen/props.rs"]
mod props;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use json5::Value;

fn main() {
    if let Err(e) = run() {
        eprintln!("генератор раскладки полей ComputedStyle: {e}");
        std::process::exit(1);
    }
}

fn read(file: &Path) -> Result<Value, String> {
    println!("cargo:rerun-if-changed={}", file.display());
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    json5::parse(&text).map_err(|e| format!("{}:{e}", file.display()))
}

fn run() -> Result<(), String> {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let blink =
        manifest_dir.join("../../third_party/chromium-data/third_party/blink/renderer/core");
    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("../css/gen").display()
    );
    let props_file = blink.join("css/css_properties.json5");
    let props_root = read(&props_file)?;
    let table = props::build(&props_root).map_err(|e| format!("{}: {e}", props_file.display()))?;
    let props_data = props_root
        .get("data")
        .map(Value::as_arr)
        .unwrap_or_default();
    let extra_root = read(&blink.join("style/computed_style_extra_fields.json5"))?;
    let extra_data = extra_root
        .get("data")
        .map(Value::as_arr)
        .unwrap_or_default();
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
    // Виды `invalidate` (css_properties.json5, `parameters.invalidate.valid_values`).
    let kinds: Vec<&str> = props_root
        .get("parameters")
        .and_then(|p| p.get("invalidate"))
        .and_then(|p| p.get("valid_values"))
        .map(Value::as_arr)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    if kinds.is_empty() || kinds.len() > 64 {
        return Err(format!("{}: виды invalidate: {}", props_file.display(), kinds.len()));
    }
    let mut src = emit(&table, props_data, extra_data);
    src.push_str(&emit_invalidate(&table, props_data, extra_data, &kinds)?);
    std::fs::write(out.join("groups.rs"), src)
        .map_err(|e| e.to_string())
}

/// Группа поля: `field_group` (`*[->subgroup]` — одна группа редких полей; распределение по
/// частоте из `css_properties_ranking.json5` не взято), без него — пустая строка.
fn group_name(e: &Value) -> String {
    match e.get("field_group").and_then(Value::as_str) {
        None => String::new(),
        Some(g) if g.starts_with('*') => "*".to_owned(),
        Some(g) => g.to_owned(),
    }
}

/// Биты видов `invalidate` записи (`kinds[k]` — бит `k`); без поля — 0 (`default: []`).
fn invalidate_bits(e: &Value, kinds: &[&str]) -> Result<u64, String> {
    let mut bits = 0u64;
    for v in e.get("invalidate").map(Value::as_arr).unwrap_or_default() {
        let name = v.as_str().unwrap_or_default();
        let k = kinds
            .iter()
            .position(|&n| n == name)
            .ok_or_else(|| format!("вид invalidate {name:?} вне valid_values"))?;
        bits |= 1 << k;
    }
    Ok(bits)
}

/// Таблицы `invalidate` (Blink `ComputedStyleBase::FieldInvalidationDiff`): виды по порядку
/// битов, биты longhand-ов в порядке `PropertyId` (как `SLOTS`) и дополнительных полей (как
/// `EXTRA`).
fn emit_invalidate(
    t: &props::Table,
    props_data: &[Value],
    extra_data: &[Value],
    kinds: &[&str],
) -> Result<String, String> {
    let mut o = String::new();
    let _ = writeln!(o, "pub(crate) static INVALIDATE_KINDS: [&str; {}] = [", kinds.len());
    for k in kinds {
        let _ = writeln!(o, "    {k:?},");
    }
    o.push_str("];\n\n");
    let _ = writeln!(o, "pub(crate) static SLOT_INVALIDATE: [u64; {}] = [", t.order.len());
    for e in &t.order {
        let bits = invalidate_bits(&props_data[e.src], kinds)?;
        let _ = writeln!(o, "    {bits:#x}, // {}", t.props[e.src].name);
    }
    o.push_str("];\n\n");
    let mut rows = Vec::new();
    for e in extra_data {
        if let Some(name) = e.get("name").and_then(Value::as_str) {
            rows.push((name, invalidate_bits(e, kinds)?));
        }
    }
    let _ = writeln!(o, "pub(crate) static EXTRA_INVALIDATE: [u64; {}] = [", rows.len());
    for (name, bits) in rows {
        let _ = writeln!(o, "    {bits:#x}, // {name}");
    }
    o.push_str("];\n");
    Ok(o)
}

#[derive(Default)]
struct Groups {
    /// (имя, наследуется, число полей) в порядке появления.
    list: Vec<(String, bool, usize)>,
    index: HashMap<(String, bool), usize>,
}

impl Groups {
    fn place(&mut self, name: String, inherited: bool) -> (usize, usize) {
        let list = &mut self.list;
        let g = *self
            .index
            .entry((name.clone(), inherited))
            .or_insert_with(|| {
                list.push((name, inherited, 0));
                list.len() - 1
            });
        self.list[g].2 += 1;
        (g, self.list[g].2 - 1)
    }
}

fn emit(t: &props::Table, props_data: &[Value], extra_data: &[Value]) -> String {
    let mut groups = Groups::default();
    // Longhand-ы (`PropertyId::is_longhand`, не алиасы) — в порядке `PropertyId`; запись
    // `Prop` — `data[src]`.
    let slots: Vec<(&str, Option<(usize, usize)>)> = t
        .order
        .iter()
        .enumerate()
        .map(|(k, e)| {
            let p = &t.props[e.src];
            let longhand = k < t.alias_offset && p.is_property && p.longhands.is_empty();
            let at = longhand.then(|| groups.place(group_name(&props_data[e.src]), p.inherited));
            (p.name.as_str(), at)
        })
        .collect();
    let mut extra = Vec::new();
    for e in extra_data {
        let Some(name) = e.get("name").and_then(Value::as_str) else {
            continue;
        };
        let inherited = matches!(e.get("inherited"), Some(Value::Bool(true)));
        let at = groups.place(group_name(e), inherited);
        extra.push((name, at, e));
    }

    let mut o = String::new();
    o.push_str(
        "// Сгенерировано build.rs из css_properties.json5 и computed_style_extra_fields.json5; \
         не править.\n\n",
    );
    let _ = writeln!(
        o,
        "pub(crate) static GROUPS: [Group; {}] = [",
        groups.list.len()
    );
    for (name, inherited, len) in &groups.list {
        let _ = writeln!(
            o,
            "    Group {{ inherited: {inherited}, len: {len} }}, // {name:?}"
        );
    }
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "pub(crate) static SLOTS: [Option<(u16, u16)>; {}] = [",
        slots.len()
    );
    for (name, at) in &slots {
        match at {
            Some((g, s)) => {
                let _ = writeln!(o, "    Some(({g}, {s})), // {name}");
            }
            None => {
                let _ = writeln!(o, "    None, // {name}");
            }
        }
    }
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "#[cfg(test)]\npub(crate) static SLOT_NAMES: [&str; {}] = [",
        slots.len()
    );
    for (name, _) in &slots {
        let _ = writeln!(o, "    {name:?},");
    }
    o.push_str("];\n\n");
    let mut strs = pool::StrPool::default();
    let mut sref = |x: Option<&str>| {
        x.map_or("S { o: 0, l: u16::MAX }".to_owned(), |x| {
            let (o, l) = strs.add(x);
            format!("S {{ o: {o}, l: {l} }}")
        })
    };
    let mut rows = String::new();
    for (name, (g, s), e) in &extra {
        let _ = writeln!(
            rows,
            "    Extra {{ name: {}, at: ({g}, {s}), template: {}, default: {} }},",
            sref(Some(name)),
            sref(e.get("field_template").and_then(Value::as_str)),
            sref(e.get("default_value").and_then(Value::as_str)),
        );
    }
    let _ = writeln!(o, "pub(crate) static EXTRA: [Extra; {}] = [", extra.len());
    o.push_str(&rows);
    o.push_str("];\n\n");
    o.push_str(&strs.emit("EXTRA_STR"));
    o
}
