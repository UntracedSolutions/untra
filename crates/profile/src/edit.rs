//! Правка профиля пользователем (`untra profile set`): любое поле развёрнутого профиля. Отказ — только на ошибку
//! формата (`check_format`), тогда текст не меняется; сочетания, которых у настоящего Chrome не бывает, называет
//! `lint`. Ничего не генерируется и не подставляется: значение — ровно то, что передал пользователь (ADR 005).

use crate::short::{self, ShortFile};
use crate::types::{CanvasBackend, GpuClass, GpuCustom, Profile};
use crate::{Violation, check_format, derive, gpu_custom, pack, schema, unique};
use serde_json::Value;
use std::collections::BTreeSet;

/// Другие имена полей.
const ALIASES: &[(&str, &str)] = &[
    ("machine.cpu_name", "meta.machine.cpu_name"),
    ("privacy.do_not_track", "navigator.do_not_track"),
    ("privacy.global_privacy_control", "navigator.global_privacy_control"),
    ("gpu.webgl.params.UNMASKED_VENDOR_WEBGL", "gpu.unmasked_vendor"),
    ("gpu.webgl2.params.UNMASKED_VENDOR_WEBGL", "gpu.unmasked_vendor"),
    ("gpu.webgl.params.UNMASKED_RENDERER_WEBGL", "gpu.unmasked_renderer"),
    ("gpu.webgl2.params.UNMASKED_RENDERER_WEBGL", "gpu.unmasked_renderer"),
];

/// Поля, которые `set` не меняет, и почему.
const LOCKED: &[(&str, &str)] = &[
    ("net.tls_profile", "is not configurable: the TLS handshake is that of the Chrome version of the program"),
    ("net.http2_profile", "is not configurable: HTTP/2 is that of the Chrome version of the program"),
    ("net.trust_anchor_ids", CLIENT_HELLO),
    ("net.server_padding", CLIENT_HELLO),
    ("net.header_order", "is not configurable yet"),
    ("gpu.vendor", "is not what a site sees: set gpu.webgl.params.VENDOR and gpu.webgl2.params.VENDOR"),
    ("gpu.renderer", "is not what a site sees: set gpu.webgl.params.RENDERER and gpu.webgl2.params.RENDERER"),
    ("gpu.version", "is not what a site sees: set gpu.webgl.params.VERSION and gpu.webgl2.params.VERSION"),
    (
        "gpu.shading_language_version",
        "is not what a site sees: set gpu.webgl.params.SHADING_LANGUAGE_VERSION and gpu.webgl2.params.SHADING_LANGUAGE_VERSION",
    ),
    ("gpu.extensions", "is not what a site sees: set gpu.webgl.extensions and gpu.webgl2.extensions"),
    ("gpu.shader_precisions", "is not what a site sees: set gpu.webgl.shader_precisions and gpu.webgl2.shader_precisions"),
    ("meta.gpu_custom", "is a note of gpu.custom: set gpu.custom"),
];

const CLIENT_HELLO: &str = "is not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program";

/// Почему `set` не меняет поле `path`; `None` — меняет.
pub(crate) fn locked(path: &str) -> Option<&'static str> {
    LOCKED.iter().find(|(k, _)| *k == path || inside(path, k)).map(|(_, why)| *why)
}

const FAMILIES: &str = "fonts.families";

/// Причина отказа.
#[derive(Debug)]
pub enum EditError {
    /// Поля нет или оно не меняется, значение не разобрать.
    Key(String),
    /// Результат — не профиль (`check_format`): файл не меняется.
    Rules(Vec<Violation>),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::Key(m) => f.write_str(m),
            EditError::Rules(v) => {
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        writeln!(f)?;
                    }
                    write!(f, "rule {}: {}", x.rule, x.message)?;
                }
                Ok(())
            }
        }
    }
}

fn list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Поле, в которое `set` пишет `key`, если у значения есть другое имя.
pub fn alias(key: &str) -> Option<&'static str> {
    ALIASES.iter().find(|(a, _)| *a == key).map(|(_, to)| *to)
}

fn canonical(key: &str) -> &str {
    ALIASES.iter().find(|(a, _)| *a == key).map_or(key, |(_, to)| to)
}

/// Указатель JSON на поле: `/` внутри имени (тип MIME) — часть имени.
fn pointer(key: &str) -> String {
    short::pointer(&key.replace('/', "~1"))
}

/// Лежит ли поле `path` внутри раздела `section`.
pub(crate) fn inside(path: &str, section: &str) -> bool {
    path.strip_prefix(section).is_some_and(|r| r.starts_with('.'))
}

/// Подсхема поля; `None` — такого поля нет ни у одного профиля.
fn node<'a>(root: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(root, |s, part| schema::field(root, s, part))
}

fn schema_json() -> Result<Value, EditError> {
    serde_json::from_str(crate::SCHEMA_JSON).map_err(|e| EditError::Key(format!("schema cannot be parsed: {e}")))
}

fn no_field(key: &str) -> EditError {
    EditError::Key(format!("profile has no field `{key}`"))
}

/// `fonts.families`: полный список (JSON или через запятую) либо только `+имя`/`-имя` к списку `cur`.
fn families(cur: Option<&Value>, raw: &str) -> Result<Value, EditError> {
    let items = match raw.trim_start().starts_with('[') {
        true => serde_json::from_str(raw)
            .map_err(|e| EditError::Key(format!("{FAMILIES}: value `{raw}` cannot be parsed: {e}")))?,
        false => list(raw),
    };
    let signed = items.iter().filter(|i| i.starts_with(['+', '-'])).count();
    if signed == 0 {
        return Ok(items.into());
    }
    if signed != items.len() {
        return Err(EditError::Key(format!("{FAMILIES}: either a full list or only +name/-name")));
    }
    let mut out = short::strings(cur);
    for i in &items {
        let name = &i[1..];
        if i.starts_with('-') {
            out.retain(|f| f != name);
        } else if !out.iter().any(|f| f == name) {
            out.push(name.to_string());
        }
    }
    out.sort();
    Ok(out.into())
}

/// Значение поля из `raw`: JSON, строка как есть или список через запятую — первое, что годится подсхеме `node`.
fn parse(root: &Value, node: &Value, cur: Option<&Value>, key: &str, raw: &str) -> Result<Value, EditError> {
    let json = match unique::parse(raw) {
        Ok((_, true)) => return Err(EditError::Key(format!("{key}: a key is repeated in the value"))),
        Ok((v, false)) => Some(v),
        Err(_) => None,
    };
    let not_json = json.is_none();
    // Поле без типа в схеме остаётся строкой, если было ею: `5` — тоже строка.
    let json = json.filter(|j| j.is_string() || j.is_null() || !cur.is_some_and(Value::is_string));
    let mut why = Vec::new();
    for value in json.into_iter().chain([raw.into(), list(raw).into()]) {
        let errors = schema::errors_at(root, node, &value);
        if errors.is_empty() {
            return Ok(value);
        }
        why.push(errors);
    }
    let why = why.first().and_then(|e| e.first()).cloned().unwrap_or_default();
    if !not_json {
        return Err(EditError::Rules(vec![Violation::new("schema", format!("{key}: {why}"))]));
    }
    Err(EditError::Key(match cur {
        Some(Value::Object(_)) => format!("`{key}` is a section: specify a field inside it or give the section as JSON"),
        _ => format!("{key}: value `{raw}` cannot be parsed: {why}"),
    }))
}

/// Ставит поле `key` профиля `v` и возвращает путь записанного: у поля в отсутствующем разделе это сам раздел.
fn assign(root: &Value, v: &mut Value, key: &str, raw: &str) -> Result<String, EditError> {
    let node = node(root, key).ok_or_else(|| no_field(key))?;
    let parts: Vec<&str> = key.split('.').collect();
    let (mut cur, mut found) = (&*v, 0);
    while let Some(next) = parts.get(found).and_then(|p| cur.get(p)) {
        (cur, found) = (next, found + 1);
    }
    let last = parts.len() - 1;
    let present = (found > last).then_some(cur);
    if present.is_none() && std::ptr::eq(node, schema::any()) {
        return Err(no_field(key));
    }
    let new = match key {
        FAMILIES => families(present, raw)?,
        _ => parse(root, node, present, key, raw)?,
    };
    // Раздел со значением `null` заменяется, как и отсутствующий.
    let at = if cur.is_null() { found.saturating_sub(1) } else { found }.min(last);
    let new = parts[at + 1..].iter().rev().fold(new, |x, k| serde_json::json!({ *k: x }));
    let at = parts[..=at].join(".").replace('/', "~1");
    pack::put(v, &short::pointer(&at), Some(new)).map_err(EditError::Key)?;
    Ok(at)
}

/// Значение поля развёрнутого профиля; `None` — необязательного поля в нём нет.
pub fn get(text: &str, key: &str) -> Result<Option<Value>, EditError> {
    let key = canonical(key);
    node(&schema_json()?, key).ok_or_else(|| no_field(key))?;
    let p = crate::load(text).map_err(|e| EditError::Key(format!("profile fails to load: {e}")))?;
    Ok(values(&p)?.pointer(&pointer(key)).cloned())
}

/// Поля профиля в том виде, в каком их пишет `Profile`: `16` и `16.0` — одно значение.
fn values(p: &Profile) -> Result<Value, EditError> {
    serde_json::to_value(p).map_err(|e| EditError::Key(e.to_string()))
}

/// Поле и то, что из него выводится.
pub(crate) const DERIVED: &[(&str, &[&str])] = &[
    ("locale.languages", &["net.accept_language", "locale.ui"]),
    ("navigator.device_memory", &["navigator.js_heap_size_limit"]),
    ("media.media_source_types", &["media.media_source_refused"]),
];

/// Вывод после правки `key` в `v`: источник назван командой или изменён ею (в том числе целым разделом) — выводятся
/// поля, которых команда сама не задала. `start` — профиль до команды, `before` — до этой правки, `named` — поля, заданные ею явно; поле внутри
/// записанного раздела задано явно, если отличается от `start`: прежнее значение приехало вместе с разделом.
fn derive_after(start: &Value, before: &Value, v: &mut Value, key: &str, named: &mut BTreeSet<&'static str>, add_heap: bool) {
    let same = |a: &Value, b: &Value, path: &str| match (a.pointer(&pointer(path)), b.pointer(&pointer(path))) {
        (Some(a), Some(b)) => crate::rules::same_numbers(a, b),
        (a, b) => a == b,
    };
    for (source, targets) in DERIVED {
        for path in std::iter::once(source).chain(*targets) {
            if key == *path || (inside(path, key) && v.pointer(&pointer(path)).is_some() && !same(start, v, path)) {
                named.insert(*path);
            } else if inside(path, key) {
                named.remove(path);
            }
        }
        if !named.contains(source) && same(start, v, source) && same(before, v, source) {
            continue;
        }
        let keep: Vec<(String, Option<Value>)> = targets
            .iter()
            .filter(|t| named.contains(*t))
            .map(|t| (pointer(t), v.pointer(&pointer(t)).cloned()))
            .collect();
        match *source {
            "locale.languages" => derive_from_languages(v),
            "media.media_source_types" => derive_from_media_source(before, v),
            _ => derive_from_memory(v, add_heap || start.pointer("/navigator/js_heap_size_limit").is_some()),
        }
        for (ptr, x) in keep {
            // Раздел поля есть: команда задала это поле.
            let _ = pack::put(v, &ptr, x);
        }
    }
}

/// Отвергнутые типы — из того, что правка убрала из `media.media_source_types` профиля `before` и вернула туда.
fn derive_from_media_source(before: &Value, v: &mut Value) {
    let types = |v: &Value| short::strings(v.pointer("/media/media_source_types"));
    let (old, new) = (types(before), types(v));
    let mut refused = short::strings(v.pointer("/media/media_source_refused"));
    refused.retain(|t| old.contains(t) || !new.contains(t));
    for t in old {
        if !new.contains(&t) && !refused.contains(&t) {
            refused.push(t);
        }
    }
    if let Some(m) = v.pointer_mut("/media").and_then(Value::as_object_mut) {
        m.insert("media_source_refused".into(), refused.into());
    }
    drop_empty_refused(v);
}

/// Пустой список отвергнутых типов — то же, что его отсутствие.
fn drop_empty_refused(v: &mut Value) {
    if let Some(m) = v.pointer_mut("/media").and_then(Value::as_object_mut)
        && m.get("media_source_refused").and_then(Value::as_array).is_some_and(Vec::is_empty)
    {
        m.remove("media_source_refused");
    }
}

/// `Accept-Language` и UI-локаль — из `locale.languages`.
pub(crate) fn derive_from_languages(v: &mut Value) {
    let Some(l) = v.pointer("/locale/languages").and_then(Value::as_array) else {
        return;
    };
    let langs: Vec<String> = l
        .iter()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect();
    if let Some(al) = v.pointer_mut("/net/accept_language") {
        *al = Value::String(derive::accept_language(&langs));
    }
    if let (Some(first), Some(ui)) = (langs.first(), v.pointer_mut("/locale/ui")) {
        *ui = Value::String(crate::ui_locale::ui_locale(first));
    }
}

/// Предел кучи — из `navigator.device_memory`. Профиль без этого поля получает его, только если `add`.
pub(crate) fn derive_from_memory(v: &mut Value, add: bool) {
    let Some(n) = v.pointer_mut("/navigator").and_then(Value::as_object_mut) else { return };
    let limit = n.get("device_memory").and_then(Value::as_f64).and_then(derive::js_heap_size_limit);
    let had = n.remove("js_heap_size_limit").is_some();
    if let Some(limit) = limit.filter(|_| add || had) {
        n.insert("js_heap_size_limit".into(), limit.into());
    }
}

/// Итог смены карты.
#[derive(Debug)]
pub struct GpuChange {
    pub text: String,
    /// Снятые правки короткого файла — путь для `set` и прежнее значение.
    pub dropped: Vec<(String, Value)>,
    /// Что сказать пользователю.
    pub notes: Vec<String>,
}

/// Копии `gpu.unmasked_*` в снимках обоих контекстов WebGL; которой в профиле нет, та не появляется.
fn copy_unmasked(v: &mut Value, field: &str) {
    let Some(value) = v.pointer(&pointer(field)).cloned() else { return };
    for (copy, _) in ALIASES.iter().filter(|(_, to)| *to == field) {
        if let Some(x) = v.pointer_mut(&pointer(copy)) {
            *x = value.clone();
        }
    }
}

/// Основу SwiftShader без `gpu_class` движок узнаёт только по строке рендерера: до её замены класс записывается.
fn keep_swiftshader(v: &mut Value) -> Result<(), EditError> {
    let renderer = v.pointer("/gpu/unmasked_renderer").and_then(Value::as_str);
    if v.get("gpu_class").is_none_or(Value::is_null) && renderer.is_some_and(gpu_custom::is_swiftshader) {
        let class = serde_json::to_value(GpuClass::measured(gpu_custom::SWIFTSHADER, CanvasBackend::Cpu))
            .map_err(|e| EditError::Key(e.to_string()))?;
        pack::put(v, "/gpu_class", Some(class)).map_err(EditError::Key)?;
    }
    Ok(())
}

/// Модель GPU `id` (`gen::set_gpu` с его проверками) в тексте профиля; вид файла сохраняется.
pub fn set_gpu(text: &str, id: &str) -> Result<String, String> {
    change_gpu(text, id).map(|c| c.text)
}

/// `set_gpu` с отчётом о том, что при этом пропало.
pub fn change_gpu(text: &str, id: &str) -> Result<GpuChange, String> {
    change_card(text, id, None)
}

/// Своя карта: строки `raw` (JSON `gpu.custom`) поверх значений `based_on` или ближайшей модели того же вендора.
pub fn change_gpu_custom(text: &str, raw: &str) -> Result<GpuChange, String> {
    let custom = gpu_custom::parse(raw)?;
    let mark = custom.base()?;
    let mut change = change_card(text, &mark.based_on, Some((custom, &mark)))?;
    let mut notes = gpu_custom::notes(&mark);
    notes.append(&mut change.notes);
    change.notes = notes;
    Ok(change)
}

fn change_card(text: &str, id: &str, custom: Option<(gpu_custom::Custom, &GpuCustom)>) -> Result<GpuChange, String> {
    let mut p = crate::load(text)?;
    let mut notes = Vec::new();
    if p.meta.os.family != crate::types::OsFamily::Windows {
        notes.push("the card values were captured on Windows (Direct3D 11 renderer, codecs), the profile is not a Windows one".into());
    }
    let mut file = short::parse_file(text).transpose()?;
    let whole = match (custom, &file) {
        (Some((c, mark)), _) => c.put(&mut p, mark.clone())?,
        (None, Some(f)) => crate::r#gen::set_gpu_of(&mut p, id, f.gpu_catalog(id)?)?,
        (None, None) => crate::r#gen::set_gpu_of(&mut p, id, short::CATALOG_VERSION)?,
    };
    let mut dropped: Vec<(String, Value)> = Vec::new();
    let text = match &mut file {
        None => {
            if whole {
                notes.push(
                    "gpu, gpu_class, media.codecs and media.media_source_types are replaced as a whole with the catalog values; \
                     the previous ones are not kept, edits included"
                        .into(),
                );
            }
            crate::r#gen::to_text(&p)?
        }
        Some(file) => {
            dropped.extend(file.record_gpu(id, &p)?.into_iter().map(|(k, v)| (k.replace("~1", "/"), v)));
            // Копию строки карты запишет её действующее поле; пометки `gpu.custom` пользователь не писал.
            let all = dropped.clone();
            dropped.retain(|(k, v)| alias(k).is_none_or(|to| !all.iter().any(|(a, b)| a == to && b == v)));
            dropped.retain(|(k, _)| k != "meta.gpu_custom" && k != "meta.generator.machine_class");
            file.to_text()?
        }
    };
    match check_format(&text, None).violations.first() {
        Some(v) => Err(format!("rule {}: {}", v.rule, v.message)),
        None => Ok(GpuChange { text, dropped, notes }),
    }
}

/// Применяет `ключ=значение` к тексту профиля. Ключ — путь поля развёрнутого профиля; значение — JSON, строка как
/// есть или список через запятую (что годится полю), у `fonts.families` ещё и `+имя,-имя`. Из `locale.languages` и
/// `navigator.device_memory` выводятся `net.accept_language`, `locale.ui` и предел кучи, кроме заданных той же
/// командой (`derive_after`). Возвращает новый текст
/// (форматированный JSON), только если это профиль: полный файл остаётся полным, в коротком (ADR 138) правки
/// записываются в `edits`.
pub fn apply(text: &str, pairs: &[(String, String)]) -> Result<String, EditError> {
    let mut v: Value =
        serde_json::from_str(text).map_err(|e| EditError::Key(format!("not JSON: {e}")))?;
    let bad = |e| EditError::Key(format!("profile fails to load: {e}"));
    let mut file: Option<ShortFile> = None;
    if short::is_short(&v) {
        let f = short::from_value(text, &v).map_err(bad)?;
        v = f.expand().map_err(bad)?;
        file = Some(f);
    }
    let old = crate::load(text).map_err(bad)?;
    let root = schema_json()?;
    let (start, mut named) = (v.clone(), BTreeSet::new());
    for (key, raw) in pairs {
        let key = canonical(key);
        if let Some(why) = locked(key) {
            return Err(EditError::Key(format!("`{key}` {why}")));
        }
        // `edits.gpu` короткого файла — id модели.
        if key == "gpu" {
            return Err(EditError::Key("`gpu` is a catalog model id; for the values use gpu.<field>".into()));
        }
        let before = v.clone();
        if key == "gpu.unmasked_renderer" {
            keep_swiftshader(&mut v)?;
        }
        let at = assign(&root, &mut v, key, raw)?;
        let add_heap = file.as_ref().is_none_or(ShortFile::heap_follows_memory);
        derive_after(&start, &before, &mut v, key, &mut named, add_heap);
        if key.starts_with("gpu.unmasked_") {
            copy_unmasked(&mut v, key);
        }
        if key == "media" || inside(key, "media") {
            drop_empty_refused(&mut v);
        }
        if let Some(f) = &mut file {
            f.record(&at, &v).map_err(EditError::Key)?;
        }
    }
    let report = check_format(&v.to_string(), None);
    let new = match report.profile {
        Some(p) if report.violations.is_empty() => p,
        _ => return Err(EditError::Rules(report.violations)),
    };
    let (before, after) = (values(&old)?, values(&new)?);
    for (key, why) in LOCKED {
        if before.pointer(&pointer(key)) != after.pointer(&pointer(key)) {
            return Err(EditError::Key(format!("`{key}` {why}")));
        }
    }
    match &file {
        Some(f) => {
            if f.expand().map_err(EditError::Key)? != v {
                return Err(EditError::Key("the edits do not expand to the same values".into()));
            }
            f.to_text().map_err(EditError::Key)
        }
        None => serde_json::to_string_pretty(&v)
            .map(|s| s + "\n")
            .map_err(|e| EditError::Key(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: &str = include_str!("../examples/windows-x64-chrome157.json");

    fn pair(k: &str, v: &str) -> Vec<(String, String)> {
        vec![(k.to_string(), v.to_string())]
    }

    #[test]
    fn languages_rebuild_accept_language() {
        let out = apply(WIN, &pair("locale.languages", "de-DE,en-US")).expect("правка");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["locale"]["languages"],
            serde_json::json!(["de-DE", "en-US"])
        );
        assert_eq!(
            v["net"]["accept_language"],
            "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7"
        );
        assert_eq!(v["locale"]["ui"], "de");
    }

    /// Не меняется рукопожатие версии Chrome (и целым разделом), нет таких полей, раздел — не строка.
    #[test]
    fn keys_that_cannot_be_set_are_named() {
        let net = |field: &str| {
            let mut v = serde_json::from_str::<Value>(WIN).unwrap()["net"].take();
            v[field] = "x".into();
            v.to_string()
        };
        for (key, value, why) in [
            ("net.tls_profile", "chrome_157", "is not configurable:"),
            ("net", &net("tls_profile"), "tls-http2-version"),
            ("net.http2_profile", "x", "is not configurable:"),
            ("net.trust_anchor_ids", "[]", "is not configurable:"),
            ("net.server_padding", "16", "is not configurable:"),
            ("net.header_order", "a,b", "is not configurable yet"),
            ("net", r#"{"header_order":[]}"#, "rule schema"),
            ("gpu", "{}", "gpu.<field>"),
            ("navigator.nope", "1", "no field"),
            ("gpu.webgl.params.NOPE", "1", "no field"),
            ("screen.window", "x", "is a section"),
            ("screen", r#"{"width":1,"width":2}"#, "repeated"),
        ] {
            let e = apply(WIN, &pair(key, value)).expect_err(key).to_string();
            assert!(e.contains(why), "{key}: {e}");
        }
        for (field, x) in [("header_order", serde_json::json!(["a"])), ("trust_anchor_ids", serde_json::json!([])), ("server_padding", Value::Null)] {
            let mut v = serde_json::from_str::<Value>(WIN).unwrap()["net"].take();
            v[field] = x;
            let e = apply(WIN, &pair("net", &v.to_string())).expect_err(field).to_string();
            assert!(e.contains(&format!("`net.{field}` is not configurable")), "{e}");
        }
    }

    /// Любое поле, которое читает движок; вид значения берётся из схемы.
    #[test]
    fn any_field_is_set_with_the_type_of_the_schema() {
        let permissions = get(WIN, "features.permissions").unwrap().unwrap().to_string();
        let permissions = permissions.replace("prompt", "denied");
        for (key, raw, want) in [
            ("net.user_agent", "Mozilla/5.0 (Any)", serde_json::json!("Mozilla/5.0 (Any)")),
            ("net.client_hints.platform_version", "15.0", serde_json::json!("15.0")),
            ("net.client_hints.mobile", "true", serde_json::json!(true)),
            ("navigator.do_not_track", "1", serde_json::json!("1")),
            ("privacy.do_not_track", "null", Value::Null),
            ("navigator.global_privacy_control", "false", serde_json::json!(false)),
            ("privacy.global_privacy_control", "true", serde_json::json!(true)),
            ("navigator.max_touch_points", "10", serde_json::json!(10)),
            ("input.pointer", "coarse", "coarse".into()),
            ("features.media_queries.prefers_color_scheme", "dark", "dark".into()),
            ("features.permissions", permissions.as_str(), serde_json::from_str(&permissions).unwrap()),
            ("navigator.device_memory", "3", serde_json::json!(3.0)),
            ("navigator.hardware_concurrency", "256", serde_json::json!(256)),
            ("screen.refresh_rate", "null", Value::Null),
            ("gpu.webgl.params.MAX_TEXTURE_SIZE", "8192", serde_json::json!(8192)),
            ("gpu.webgl.params.VENDOR", "5", serde_json::json!("5")),
            ("machine.cpu_name", "Ryzen 7", serde_json::json!("Ryzen 7")),
            ("fonts.families", r#"["Arial","Menlo"]"#, serde_json::json!(["Arial", "Menlo"])),
        ] {
            let out = apply(WIN, &pair(key, raw)).unwrap_or_else(|e| panic!("{key}: {e}"));
            assert_eq!(get(&out, key).unwrap().unwrap_or(Value::Null), want, "{key}");
        }
        assert!(matches!(get(WIN, "machine.cpu_name"), Ok(None)));
        assert!(get(WIN, "machine.nope").is_err());
    }

    #[test]
    fn format_error_is_reported_and_nothing_returned() {
        let Err(EditError::Rules(v)) = apply(WIN, &pair("locale.timezone", "Mars/Olympus")) else {
            panic!("ожидалось нарушение");
        };
        assert!(v.iter().any(|x| x.rule == "timezone-iana"));
        let Err(EditError::Rules(v)) = apply(WIN, &pair("navigator.hardware_concurrency", "257")) else {
            panic!("ожидалось нарушение");
        };
        assert!(v.iter().any(|x| x.rule == "closed-sets"));
    }

    /// Настройки приватности: в файле без поля GPC её нет и после пересборки; заголовок `DNT` — только при `0` и `1`.
    #[test]
    fn privacy_settings_are_off_until_set() {
        let p = crate::load(WIN).unwrap();
        assert_eq!((p.navigator.dnt(), p.navigator.gpc()), (None, false));
        assert!(!serde_json::to_string(&p).unwrap().contains("global_privacy_control"));
        for (raw, dnt) in [("1", Some("1")), ("0", Some("0")), ("yes", None), ("null", None)] {
            let p = crate::load(&apply(WIN, &pair("privacy.do_not_track", raw)).unwrap()).unwrap();
            assert_eq!(p.navigator.dnt(), dnt, "{raw}");
        }
        for (raw, on) in [("true", true), ("false", false)] {
            let p = crate::load(&apply(WIN, &pair("privacy.global_privacy_control", raw)).unwrap()).unwrap();
            assert_eq!(p.navigator.gpc(), on, "{raw}");
        }
    }

    /// Предел кучи следует за памятью: у 16 ГБ он тот же, у 8 неизвестен — поля нет.
    #[test]
    fn heap_limit_follows_the_memory() {
        let stale = WIN.replace(r#""js_heap_size_limit": 4395630592"#, r#""js_heap_size_limit": 1"#);
        assert_ne!(stale, WIN);
        let limit = |mem: &str| {
            let out = apply(&stale, &pair("navigator.device_memory", mem)).unwrap();
            crate::load(&out).unwrap().navigator.js_heap_size_limit
        };
        assert_eq!((limit("32"), limit("16")), (Some(4_395_630_592), Some(4_395_630_592)));
        assert_eq!(derive::js_heap_size_limit(8.0), None);
        let mut v = serde_json::json!({ "navigator": { "device_memory": 8.0, "js_heap_size_limit": 1 } });
        derive_from_memory(&mut v, false);
        assert_eq!(v, serde_json::json!({ "navigator": { "device_memory": 8.0 } }));
        derive_from_memory(&mut v, false);
        assert_eq!(v, serde_json::json!({ "navigator": { "device_memory": 8.0 } }));
        v["navigator"]["device_memory"] = 32.into();
        derive_from_memory(&mut v, false);
        assert!(v["navigator"].get("js_heap_size_limit").is_none());
        derive_from_memory(&mut v, true);
        assert_eq!(v["navigator"]["js_heap_size_limit"], 4_395_630_592_u64);
    }

    #[test]
    fn fonts_remove_and_foreign_add() {
        let out = apply(WIN, &pair("fonts.families", "-Ink Free,+Menlo")).expect("правка");
        let p = crate::load(&out).unwrap();
        let has = |n: &str| p.fonts.families.iter().any(|f| f == n);
        assert!(!has("Ink Free") && has("Menlo") && has("Arial"));
        assert!(crate::lint(&p).iter().any(|v| v.rule == "fonts-os"), "чужой шрифт — совет");
        assert!(matches!(apply(WIN, &pair("fonts.families", "Arial,+Menlo")), Err(EditError::Key(_))));
    }
}
