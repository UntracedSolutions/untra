//! Полевое состояние признаков (ADR 023): ворота признаков — места формы окна,
//! которые зависят только от одного признака, — и слой `features.json`.

use super::features::{Features, PLATFORMS, bit_of};
use super::idl::{DefKind, ExtVal, MemberKind, Special};
use super::json5::{self, Value};
use super::model::Model;
use std::collections::{BTreeMap, BTreeSet};

/// Место формы: владелец в записи путей `./x shape` и ключ.
pub type Place = (String, String);

/// Признак → места формы окна, выставленность которых зависит от него и только
/// от него (остальные условия для окна выполнены). Места — независимо от
/// состояния признака. Член с единственным собственным признаком, которого нет
/// у интерфейса, — место этого признака: владелец (объект интерфейса или его
/// прототип) есть, только если выставлен интерфейс. Члены экземпляра
/// (`[LegacyUnforgeable]`) вне глобального объекта и члены интерфейсов без
/// объекта на глобальном не входят.
pub fn items(m: &Model) -> BTreeMap<String, BTreeSet<Place>> {
    // Место → признаки каждого определения, которое его даёт.
    let mut by_place: BTreeMap<Place, Vec<BTreeSet<String>>> = BTreeMap::new();
    let mut add = |owner: &str, key: &str, g: BTreeSet<String>| {
        by_place.entry((owner.to_string(), key.to_string())).or_default().push(g);
    };
    for i in m.ifaces.values() {
        let Some(ig) = &i.gate else { continue };
        let ns = i.kind == DefKind::Namespace;
        let cbi = i.kind == DefKind::CallbackInterface;
        let has_object = !i.ext.has("LegacyNoInterfaceObject")
            && (!cbi || i.members.iter().any(|x| matches!(x.m.kind, MemberKind::Const { .. })));
        if i.testing() || !has_object {
            continue;
        }
        add("globalThis", &i.name, ig.clone());
        for a in i.ext.list("LegacyWindowAlias") {
            add("globalThis", &a, ig.clone());
        }
        for v in i.ext.all("LegacyFactoryFunction") {
            if let ExtVal::Named(f, _) = v {
                add("globalThis", f, ig.clone());
            }
        }
        let global = i.ext.has("Global");
        let proto = format!("{}.prototype", i.name);
        let own_to_string = i.members.iter().any(|x| x.gate.is_some() && x.m.name == "toString");
        for mem in &i.members {
            let Some(mg) = &mem.gate else { continue };
            // Владелец членов не `[Global]` — объект интерфейса или его
            // прототип: место зависит от признаков члена, которых нет у интерфейса.
            let own: BTreeSet<String> = mg.difference(ig).cloned().collect();
            let g: BTreeSet<String> = if global || own.is_empty() { ig.union(mg).cloned().collect() } else { own };
            let unforgeable = mem.unforgeable || mem.m.ext.has("LegacyUnforgeable");
            // Владелец нестатического члена; `None` — экземпляр вне глобального.
            let inst: Option<&str> = if ns {
                Some(&i.name)
            } else if global {
                Some("globalThis")
            } else if unforgeable {
                None
            } else {
                Some(&proto)
            };
            let owner = |is_static: bool| if is_static { Some(i.name.as_str()) } else { inst };
            let name = mem.m.name.as_str();
            let stringifier = match &mem.m.kind {
                MemberKind::Const { .. } => {
                    add(&i.name, name, g.clone());
                    if !(ns || cbi) {
                        add(&proto, name, g);
                    }
                    continue;
                }
                MemberKind::Attr { is_static, stringifier, .. } => {
                    if let Some(o) = owner(*is_static) {
                        add(o, name, g.clone());
                    }
                    *stringifier
                }
                MemberKind::Op { is_static, specials, .. } => {
                    if !name.is_empty() {
                        if let Some(o) = owner(*is_static) {
                            add(o, name, g.clone());
                        }
                        false
                    } else {
                        specials.iter().any(|s| matches!(s, Special::Stringifier))
                    }
                }
                MemberKind::Stringifier => true,
                // `iterable`/`maplike`/`setlike` ставятся безусловно; конструктор —
                // не место формы.
                _ => false,
            };
            if stringifier
                && !own_to_string
                && let Some(o) = inst
            {
                add(o, "toString", g);
            }
        }
    }
    let mut out: BTreeMap<String, BTreeSet<Place>> = BTreeMap::new();
    for (place, gs) in by_place {
        let first = &gs[0];
        if first.len() == 1 && gs.iter().all(|g| g == first) {
            let f = first.iter().next().expect("один признак").clone();
            out.entry(f).or_default().insert(place);
        }
    }
    out
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// JSON ворот (`FEATURE_GATES`), одной строкой: `platform` — платформа статуса,
/// у признака `source` — состояние по исходникам до полевого слоя (`None` —
/// зависит от неизвестного, `null`), `items` — места. Признаки — по имени.
pub fn json(platform: &str, items: &BTreeMap<String, BTreeSet<Place>>, source: impl Fn(&str) -> Option<bool>) -> String {
    let mut o = format!("{{\"platform\":{},\"features\":{{", json_str(platform));
    for (k, (f, places)) in items.iter().enumerate() {
        if k > 0 {
            o.push(',');
        }
        let src = match source(f) {
            Some(true) => "true",
            Some(false) => "false",
            None => "null",
        };
        o.push_str(&format!("{}:{{\"source\":{src},\"items\":[", json_str(f)));
        for (j, (owner, key)) in places.iter().enumerate() {
            if j > 0 {
                o.push(',');
            }
            o.push_str(&format!("[{},{}]", json_str(owner), json_str(key)));
        }
        o.push_str("]}");
    }
    o.push_str("}}");
    o
}

/// Полевой слой поверх масок признаков: состояние названных признаков на
/// платформе записи заменяется записанным.
pub fn apply(masks: &mut BTreeMap<String, u8>, field: &[(String, &str, bool)]) -> Result<(), String> {
    for (name, p, on) in field {
        let bit = bit_of(p).ok_or_else(|| format!("неизвестная платформа {p}"))?;
        let m = masks.entry(name.clone()).or_default();
        if *on {
            *m |= bit;
        } else {
            *m &= !bit;
        }
    }
    Ok(())
}

/// Платформа каталога эталона: `macos-*` → Mac, `linux-*` → Linux, `windows-*` → Win.
pub fn platform_of_dir(dir: &str) -> Option<&'static str> {
    [("macos-", "Mac"), ("linux-", "Linux"), ("windows-", "Win")]
        .iter()
        .find(|(p, _)| dir.starts_with(p))
        .map(|(_, n)| *n)
}

/// Каталоги эталона с файлом слоя (`has_file`) и их платформы. Два каталога
/// одной платформы с файлом — ошибка: какой применять, неоднозначно.
pub fn field_dirs(dirs: &[String], has_file: impl Fn(&str) -> bool) -> Result<Vec<(String, &'static str)>, String> {
    let mut taken: BTreeMap<&'static str, &str> = BTreeMap::new();
    let mut out = Vec::new();
    for d in dirs {
        let Some(p) = platform_of_dir(d) else { continue };
        if !has_file(d) {
            continue;
        }
        if let Some(prev) = taken.insert(p, d) {
            return Err(format!("reference/{prev} и reference/{d}: features.json одной платформы {p} — какой применять, неоднозначно"));
        }
        out.push((d.clone(), p));
    }
    Ok(out)
}

/// Подсказка к записи, которая не совпадает с исходниками.
pub const STALE: &str = "features.json устарел: ./x collect features";

/// Разбор `features.json` платформы `platform`:
/// `{"platform":P,"features":{"<Имя>":{"state":bool,"source":bool|null,"present":N,"total":M},…}}`.
/// `source(имя)` — состояние признака на платформе по исходникам сейчас (`None` —
/// зависит от неизвестного). Возвращает признаки и их полевое состояние.
/// Неизвестный признак, другая платформа, иной формат — ошибка; запись без
/// `source` или с `source` не как сейчас — ошибка с [`STALE`]; запись, чей
/// `state` равен известному состоянию по исходникам, — ошибка (лишняя).
pub fn field_layer(
    text: &str,
    platform: &str,
    f: &Features,
    source: impl Fn(&str) -> Option<bool>,
) -> Result<Vec<(String, bool)>, String> {
    let v = json5::parse(text)?;
    let Value::Obj(top) = &v else {
        return Err("ожидался объект".into());
    };
    if top.len() != 2 {
        return Err("ожидались ровно ключи platform и features".into());
    }
    match v.get("platform") {
        Some(Value::Str(p)) if p == platform => {}
        Some(Value::Str(p)) => return Err(format!("platform {p}, по каталогу — {platform}")),
        _ => return Err("platform — не строка".into()),
    }
    if !PLATFORMS.contains(&platform) {
        return Err(format!("неизвестная платформа {platform}"));
    }
    let Some(Value::Obj(fs)) = v.get("features") else {
        return Err("features — не объект".into());
    };
    let shown = |s: Option<bool>| match s {
        Some(true) => "true",
        Some(false) => "false",
        None => "null",
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (name, e) in fs {
        if !f.contains(name) {
            return Err(format!("{name}: признака нет в runtime_enabled_features.json5"));
        }
        if !seen.insert(name) {
            return Err(format!("{name}: повтор"));
        }
        if matches!(e, Value::Obj(_)) && e.get("source").is_none() {
            return Err(format!("{name}: нет ключа source — {STALE}"));
        }
        let ok = matches!(e, Value::Obj(x) if x.len() == 4)
            && matches!(e.get("present"), Some(Value::Num))
            && matches!(e.get("total"), Some(Value::Num));
        let (state, file_src) = match (e.get("state"), e.get("source")) {
            (Some(Value::Bool(s)), Some(Value::Bool(src))) if ok => (*s, Some(*src)),
            (Some(Value::Bool(s)), Some(Value::Null)) if ok => (*s, None),
            _ => {
                return Err(format!(
                    "{name}: ожидалось {{\"state\": bool, \"source\": bool | null, \"present\": N, \"total\": M}}"
                ));
            }
        };
        let now = source(name);
        if file_src != now {
            return Err(format!("{name}: source {}, по исходникам {} — {STALE}", shown(file_src), shown(now)));
        }
        if now == Some(state) {
            return Err(format!("{name}: лишняя запись — state {state} совпадает с исходниками"));
        }
        out.push((name.clone(), state));
    }
    Ok(out)
}
