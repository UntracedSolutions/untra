//! Карты импорта (HTML «import map», Blink `ImportMap`, `ParsedSpecifier`,
//! `DocumentModulatorImpl`): разбор текста `<script type=importmap>`, разрешение
//! спецификатора по карте, слияние нескольких карт и «resolved module set».
//!
//! Карта — данные Rust в состоянии карты модулей realm (`ModuleMap`): ссылок на
//! кучу нет. Порядок обхода ключей — упорядоченный (`BTreeMap`): предупреждения
//! консоли не зависят от хеширования процесса.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

use v8::{Local, PinScope};

use crate::module::{Kind, ModuleLoader};

/// Ключ → адрес; `None` — правило, которое блокирует ключ (неверный адрес).
type SpecifierMap = BTreeMap<String, Option<String>>;

/// HTML «import map» realm и его «resolved module set».
#[derive(Default)]
pub(crate) struct ImportMap {
    imports: SpecifierMap,
    /// Области по убыванию префикса (Blink `InitializeScopesVector`, сравнение
    /// кодовых единиц): более длинный из вложенных префиксов — раньше.
    scopes: Vec<(String, SpecifierMap)>,
    /// URL модуля → метаданные целостности (для слияния карт; проверка SRI
    /// модулей — долг SPEC).
    integrity: BTreeMap<String, String>,
    /// Разрешённые ключи и их префиксы до `/` (Blink `toplevel_resolved_module_set_`).
    toplevel: HashSet<String>,
    /// Префикс URL ссылающегося скрипта (и сам URL) → разрешённые из-под него ключи
    /// с префиксами (Blink `scoped_resolved_module_map_`).
    scoped: HashMap<String, HashSet<String>>,
}

/// Blink `ParsedSpecifier`: абсолютный URL или «голый» спецификатор (ключ карты —
/// сериализованный URL или сама строка).
pub(crate) enum Specifier {
    Url(String),
    Bare(String),
}

impl Specifier {
    /// Blink `ParsedSpecifier::Create`: абсолютный URL; иначе `/`, `./`, `../` —
    /// относительно `base`; иначе непустой — «голый»; пустой или неразборный — `None`.
    pub(crate) fn parse(l: &dyn ModuleLoader, spec: &str, base: &str) -> Option<Specifier> {
        if let Some(u) = l.parse_url(spec, None) {
            return Some(Specifier::Url(u));
        }
        if !(spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../")) {
            return (!spec.is_empty()).then(|| Specifier::Bare(spec.to_owned()));
        }
        l.parse_url(spec, Some(base)).map(Specifier::Url)
    }

    /// Blink `GetImportMapKeyString`.
    pub(crate) fn key(&self) -> &str {
        match self {
            Specifier::Url(u) | Specifier::Bare(u) => u,
        }
    }
}

/// Blink `SchemeRegistry::IsSpecialScheme` по сериализованному URL.
fn special(url: &str) -> bool {
    let scheme = url.split_once(':').map_or("", |(s, _)| s);
    matches!(scheme, "ftp" | "file" | "http" | "https" | "ws" | "wss")
}

/// Префиксы `s` до каждого `/` включительно (Blink `FindUrlPrefixes`).
fn prefixes(s: &str) -> impl Iterator<Item = &str> {
    s.match_indices('/').map(move |(i, _)| &s[..=i])
}

impl ImportMap {
    /// Blink `ImportMap::Resolve`: `None` — карта ключ не отображает; `Some(Err)` —
    /// отображает, но адрес заблокирован (текст — отладочное сообщение Blink).
    pub(crate) fn resolve(&self, l: &dyn ModuleLoader, spec: &Specifier, base: &str) -> Option<Result<String, String>> {
        for (scope, map) in &self.scopes {
            if (scope == base || scope.ends_with('/') && base.starts_with(scope.as_str()))
                && let Some(r) = resolve_imports_match(l, spec, map)
            {
                return Some(r);
            }
        }
        resolve_imports_match(l, spec, &self.imports)
    }

    /// HTML «add module to resolved module set» (Blink
    /// `DocumentModulatorImpl::AddModuleToResolvedModuleSet`).
    pub(crate) fn add_resolved(&mut self, referrer: &str, key: &str) {
        self.toplevel.insert(key.to_owned());
        for p in prefixes(key) {
            self.toplevel.insert(p.to_owned());
        }
        if referrer.is_empty() {
            return;
        }
        for r in prefixes(referrer).chain(std::iter::once(referrer)) {
            let set = self.scoped.entry(r.to_owned()).or_default();
            set.insert(key.to_owned());
            for p in prefixes(key) {
                set.insert(p.to_owned());
            }
        }
    }

    /// HTML «merge existing and new import maps» (Blink
    /// `ImportMap::MergeExistingAndNewImportMaps`): правила новой карты, которые
    /// конфликтуют с уже разрешёнными ключами или с прежними правилами, отбрасываются
    /// с предупреждением в `warn`.
    pub(crate) fn merge(&mut self, new: ImportMap, warn: &mut Vec<String>) {
        let ImportMap { mut imports, scopes, integrity, .. } = new;
        for (scope, mut map) in scopes {
            if let Some(set) = self.scoped.get(&scope) {
                let gone: Vec<String> = map.keys().filter(|k| set.contains(*k)).cloned().collect();
                for spec in gone {
                    push_unique(
                        warn,
                        format!(
                            "An import map scope rule for specifier '{spec}' was removed, as it conflicted with already resolved module specifiers."
                        ),
                    );
                    map.remove(&spec);
                }
            }
            match self.scopes.iter_mut().find(|(p, _)| *p == scope) {
                Some((_, old)) => merge_maps(old, map, warn),
                None => self.scopes.push((scope, map)),
            }
        }
        for (url, value) in integrity {
            match self.integrity.entry(url) {
                Entry::Occupied(e) => push_unique(
                    warn,
                    format!(
                        "An import map integrity rule for url '{}' was removed, as it conflicted with already defined integrity rules.",
                        e.key()
                    ),
                ),
                Entry::Vacant(e) => {
                    e.insert(value);
                }
            }
        }
        let gone: Vec<String> = imports.keys().filter(|k| self.toplevel.contains(*k)).cloned().collect();
        for spec in gone {
            push_unique(
                warn,
                format!("An import map rule for specifier '{spec}' was removed, as it conflicted with already resolved module specifiers."),
            );
            imports.remove(&spec);
        }
        merge_maps(&mut self.imports, imports, warn);
        sort_scopes(&mut self.scopes);
    }
}

/// Консоль Blink отбрасывает повторы этих предупреждений (`discard_duplicates`).
fn push_unique(warn: &mut Vec<String>, m: String) {
    if !warn.contains(&m) {
        warn.push(m);
    }
}

/// Blink `MergeModuleSpecifierMaps`: прежнее правило остаётся.
fn merge_maps(old: &mut SpecifierMap, new: SpecifierMap, warn: &mut Vec<String>) {
    for (k, v) in new {
        match old.entry(k) {
            Entry::Occupied(e) => push_unique(
                warn,
                format!("An import map rule for specifier '{}' was removed, as it conflicted with an existing rule.", e.key()),
            ),
            Entry::Vacant(e) => {
                e.insert(v);
            }
        }
    }
}

fn sort_scopes(scopes: &mut [(String, SpecifierMap)]) {
    scopes.sort_by(|a, b| b.0.cmp(&a.0));
}

/// Blink `ImportMap::ResolveImportsMatch`: точное совпадение ключа, иначе (кроме URL
/// неспециальной схемы) самый длинный ключ-префикс с `/` на конце.
fn resolve_imports_match(l: &dyn ModuleLoader, spec: &Specifier, map: &SpecifierMap) -> Option<Result<String, String>> {
    let key = spec.key();
    if let Some(v) = map.get(key) {
        return Some(matched(l, key, key, v.as_deref()));
    }
    if let Specifier::Url(u) = spec
        && !special(u)
    {
        return None;
    }
    let (k, v) = map
        .iter()
        .filter(|(k, _)| k.ends_with('/') && key.starts_with(k.as_str()))
        .max_by_key(|(k, _)| k.len())?;
    Some(matched(l, key, k, v.as_deref()))
}

/// Blink `ResolveImportsMatchInternal`.
fn matched(l: &dyn ModuleLoader, key: &str, prefix: &str, value: Option<&str>) -> Result<String, String> {
    let Some(value) = value else {
        return Err(format!("Import Map: \"{key}\" matches with \"{prefix}\" but is blocked by a null value"));
    };
    let after = &key[prefix.len()..];
    let url = if after.is_empty() { Some(value.to_owned()) } else { l.parse_url(after, Some(value)) };
    let Some(url) = url else {
        return Err(format!("Import Map: \"{key}\" matches with \"{prefix}\" but is blocked due to relative URL parse failure"));
    };
    if !url.starts_with(value) {
        return Err(format!("Import Map: \"{key}\" matches with \"{prefix}\" but is blocked due to backtracking"));
    }
    Ok(url)
}

/// JSON-объект (не массив).
fn object<'s>(v: Local<'s, v8::Value>) -> Option<Local<'s, v8::Object>> {
    (v.is_object() && !v.is_array()).then(|| v.try_into().ok()).flatten()
}

/// Собственные ключи объекта JSON и значения по порядку V8.
fn entries<'s>(s: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Vec<(String, Local<'s, v8::Value>)> {
    let Some(names) = crate::glue::own_property_names(s, o) else { return Vec::new() };
    let mut out = Vec::with_capacity(names.length() as usize);
    for i in 0..names.length() {
        let Some(k) = names.get_index(s, i) else { continue };
        let Some(v) = o.get(s, k) else { continue };
        out.push((k.to_rust_string_lossy(s), v));
    }
    out
}

/// Значение ключа `name` объекта JSON; нет ключа — `None`.
fn field<'s>(s: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>, name: &str) -> Option<Local<'s, v8::Value>> {
    let k = v8::String::new(s, name)?;
    if !o.has_own_property(s, k.into())? {
        return None;
    }
    o.get(s, k.into())
}

fn ignored_value(warn: &mut Vec<String>, key: &str, reason: &str) {
    warn.push(format!("Ignored an import map value of \"{key}\": {reason}"));
}

/// Blink `SortAndNormalizeSpecifierMap` (с `NormalizeSpecifierKey` и `NormalizeValue`).
fn specifier_map<'s>(
    s: &mut PinScope<'s, '_>,
    l: &dyn ModuleLoader,
    o: Local<'s, v8::Object>,
    base: &str,
    warn: &mut Vec<String>,
) -> SpecifierMap {
    let mut out = SpecifierMap::new();
    for (k, v) in entries(s, o) {
        if k.is_empty() {
            warn.push("Ignored an import map key \"\": specifier keys cannot be the empty string.".into());
            continue;
        }
        let key = match Specifier::parse(l, &k, base) {
            Some(Specifier::Url(u)) => u,
            _ => k.clone(),
        };
        let value = if v.is_string() {
            let value = v.to_rust_string_lossy(s);
            match Specifier::parse(l, &value, base) {
                None => {
                    ignored_value(warn, &k, &format!("Invalid URL: {value}"));
                    None
                }
                Some(Specifier::Bare(_)) => {
                    ignored_value(warn, &k, &format!("Bare specifier: {value}"));
                    None
                }
                Some(Specifier::Url(u)) if k.ends_with('/') && !u.ends_with('/') => {
                    ignored_value(warn, &k, &format!("Since specifierKey ended in a slash, so must the address: {value}"));
                    None
                }
                Some(Specifier::Url(u)) => Some(u),
            }
        } else {
            ignored_value(warn, &k, "Invalid value type.");
            None
        };
        out.insert(key, value);
    }
    out
}

/// HTML «parse an import map string» (Blink `ImportMap::Parse`): карта и
/// предупреждения консоли в `warn`; ошибка — «error to rethrow» (вид и текст Blink).
pub(crate) fn parse<'s>(
    s: &mut PinScope<'s, '_>,
    l: &dyn ModuleLoader,
    text: &str,
    base: &str,
    warn: &mut Vec<String>,
) -> Result<ImportMap, (Kind, String)> {
    let parsed = {
        v8::tc_scope!(let tc, s);
        v8::String::new(tc, text).and_then(|t| v8::json::parse(tc, t))
    };
    let Some(parsed) = parsed else {
        return Err((Kind::Syntax, "Failed to parse import map: invalid JSON".into()));
    };
    let Some(root) = object(parsed) else {
        return Err((Kind::Type, "Failed to parse import map: not an object".into()));
    };
    let top = |what: &str| (Kind::Type, format!("Failed to parse import map: \"{what}\" top-level key must be a JSON object."));
    let mut map = ImportMap::default();
    if let Some(v) = field(s, root, "imports") {
        let o = object(v).ok_or_else(|| top("imports"))?;
        map.imports = specifier_map(s, l, o, base, warn);
    }
    if let Some(v) = field(s, root, "scopes") {
        let o = object(v).ok_or_else(|| top("scopes"))?;
        for (k, v) in entries(s, o) {
            let Some(o) = object(v) else {
                return Err((
                    Kind::Type,
                    format!("Failed to parse import map: the value of the scope with prefix \"{k}\" must be a JSON object."),
                ));
            };
            let Some(prefix) = l.parse_url(&k, Some(base)) else {
                warn.push(format!("Ignored scope \"{k}\": not parsable as a URL."));
                continue;
            };
            let m = specifier_map(s, l, o, base, warn);
            map.scopes.retain(|(p, _)| *p != prefix);
            map.scopes.push((prefix, m));
        }
        sort_scopes(&mut map.scopes);
    }
    if let Some(v) = field(s, root, "integrity") {
        let o = object(v).ok_or_else(|| top("integrity"))?;
        for (k, v) in entries(s, o) {
            let Some(Specifier::Url(url)) = Specifier::parse(l, &k, base) else {
                ignored_value(
                    warn,
                    &k,
                    "Integrity key is not a valid absolute URL or relative URL starting with '/', './', or '../'",
                );
                continue;
            };
            if !v.is_string() {
                ignored_value(warn, &k, "Integrity value is not a string.");
                continue;
            }
            map.integrity.insert(url, v.to_rust_string_lossy(s));
        }
    }
    Ok(map)
}
