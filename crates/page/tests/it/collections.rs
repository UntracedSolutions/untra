//! Коллекции и замороженные массивы окна (WebIDL §3.9, HTML §8.9.1): значения —
//! из профиля (`crates/profile/examples/windows-x64-cft157-ref.json`) и
//! `untra_profile::derive`, не зашитые строки; семантика коллекций для страницы,
//! идентичность объектов. Сборка мусора с живыми коллекциями — `collections_gc.rs`.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};
use untra_profile::agent::AgentOverride;
use untra_profile::{Profile, derive};

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load(url: &str, profile: Option<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Исход выражения: `String(v)` или `Имя:сообщение`.
fn out(p: &mut Page, expr: &str) -> String {
    ev(
        p,
        &format!("(() => {{ try {{ return String({expr}); }} catch (e) {{ return e.constructor.name + ':' + e.message; }} }})()"),
    )
}

/// Все расхождения разом.
fn check(p: &mut Page, cases: &[(&str, String)]) {
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(e, want)| {
            let got = out(p, e);
            (got != *want).then(|| format!("{e}\n  получено: {got}\n  ожидалось: {want}"))
        })
        .collect();
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

fn joined(v: impl IntoIterator<Item = String>) -> String {
    v.into_iter().collect::<Vec<_>>().join(",")
}

#[test]
fn languages_same_and_brands_new_frozen_arrays() {
    let p = profile();
    let mut page = load("https://example.test/", Some(p.clone()));
    let major = derive::chrome_major(&p.meta.chrome_version).expect("версия");
    let brands = derive::user_agent_data_brands(major, p.meta.browser.brand.as_deref());
    check(
        &mut page,
        &[
            ("navigator.languages.join()", joined(p.locale.languages.clone())),
            ("navigator.languages[0] === navigator.language", "true".into()),
            ("navigator.languages === navigator.languages", "true".into()),
            ("Array.isArray(navigator.languages) && Object.isFrozen(navigator.languages)", "true".into()),
            ("(navigator.languages[0] = 'x', navigator.languages[0])", p.locale.languages[0].clone()),
            ("(function () { 'use strict'; navigator.languages.push('x'); })()", format!("TypeError:Cannot add property {}, object is not extensible", p.locale.languages.len())),
            ("Object.getPrototypeOf(navigator.languages) === Array.prototype", "true".into()),
            // Без `[SameObject]`/`[CachedAttribute]` — новый массив из вектора при каждом чтении (Blink).
            ("navigator.userAgentData.brands === navigator.userAgentData.brands", "false".into()),
            ("(() => { const a = navigator.languages; navigator.language; return a === navigator.languages; })()", "true".into()),
            ("Object.isFrozen(navigator.userAgentData.brands) && !Object.isFrozen(navigator.userAgentData.brands[0])", "true".into()),
            ("navigator.userAgentData.brands.map(b => b.brand + '/' + b.version).join()",
             joined(brands.iter().map(|(b, v)| format!("{b}/{v}")))),
            ("Object.keys(navigator.userAgentData.brands[0]).join()", "brand,version".into()),
            // `toJSON()` — новый объект со своим (не замороженным) списком брендов.
            ("navigator.userAgentData.toJSON().brands !== navigator.userAgentData.brands", "true".into()),
            ("JSON.stringify(navigator.userAgentData.toJSON().brands) === JSON.stringify(navigator.userAgentData.brands)", "true".into()),
            ("Object.getOwnPropertyDescriptor(Navigator.prototype, 'languages').get.call({})", "TypeError:Illegal invocation".into()),
            // Нерасширяемый получатель: значение всё равно то же.
            ("(Object.freeze(navigator), navigator.languages === navigator.languages)", "true".into()),
        ],
    );
}

/// Язык команды `setUserAgentOverride` из одних запятых — список из локали браузера (Blink `ParseAndSanitize`,
/// `DefaultLanguage`), а не первый язык профиля; снятие команды возвращает список профиля.
#[test]
fn override_of_commas_leaves_the_ui_language() {
    let p = profile();
    assert_ne!(p.locale.ui, p.locale.languages[0]);
    let mut page = load("https://example.test/", Some(p.clone()));
    for (command, language, languages) in [
        (Some(","), p.locale.ui.clone(), p.locale.ui.clone()),
        (Some("de_DE,,fr"), "de-DE".into(), "de-DE,fr".into()),
        (None, p.locale.languages[0].clone(), joined(p.locale.languages.clone())),
    ] {
        page.set_agent_override(command.map(|l| Arc::new(AgentOverride { accept_language: l.into(), ..Default::default() })));
        check(&mut page, &[("navigator.language", language), ("navigator.languages.join()", languages)]);
    }
}

#[test]
fn plugins_and_mime_types_from_profile() {
    let p = profile();
    let n = &p.navigator;
    assert!(!n.plugins.is_empty() && !n.mime_types.is_empty(), "профиль примера — с плагинами");
    let mut page = load("https://example.test/", Some(p.clone()));
    let first = n.plugins[0].name.clone();
    let mt0 = n.mime_types[0].kind.clone();
    let names = joined(n.plugins.iter().map(|x| x.name.clone()));
    let kinds = joined(n.mime_types.iter().map(|x| x.kind.clone()));
    let indices = |k: usize| joined((0..k).map(|i| i.to_string()));
    check(
        &mut page,
        &[
            ("navigator.plugins.length", n.plugins.len().to_string()),
            ("navigator.mimeTypes.length", n.mime_types.len().to_string()),
            ("Array.from(navigator.plugins, x => x.name).join()", names.clone()),
            ("[...navigator.mimeTypes].map(x => x.type).join()", kinds.clone()),
            ("navigator.plugins[0].filename + '|' + navigator.plugins[0].description",
             format!("{}|{}", n.plugins[0].filename, n.plugins[0].description)),
            ("navigator.mimeTypes[0].suffixes + '|' + navigator.mimeTypes[0].description",
             format!("{}|{}", n.mime_types[0].suffixes, n.mime_types[0].description)),
            // Идентичность — как в Blink (`DOMPluginArray`, `DOMPlugin::item` создаёт новый
            // `DOMMimeType`, `GetFixedMimeTypeArray`, `DOMMimeType::enabledPlugin` по имени).
            ("navigator.plugins === navigator.plugins && navigator.mimeTypes === navigator.mimeTypes", "true".into()),
            ("navigator.plugins[0] === navigator.plugins[0] && navigator.plugins[0] === navigator.plugins.item(0)", "true".into()),
            (&format!("navigator.plugins[{}] === navigator.plugins[0]", js(&first)), "true".into()),
            ("navigator.mimeTypes[0] === navigator.mimeTypes[0] && navigator.mimeTypes[0] === navigator.mimeTypes.item(0)", "true".into()),
            (&format!("navigator.mimeTypes.namedItem({}) === navigator.mimeTypes[0]", js(&mt0)), "true".into()),
            ("navigator.mimeTypes[0].enabledPlugin === navigator.plugins[0]", "true".into()),
            ("navigator.plugins[0][0] === navigator.mimeTypes[0]", "false".into()),
            ("navigator.plugins[0][0] === navigator.plugins[0][0]", "false".into()),
            ("navigator.plugins[1][0] === navigator.mimeTypes[0]", "false".into()),
            (&format!("navigator.plugins[0].namedItem({}) === navigator.mimeTypes.namedItem({0})", js(&mt0)), "false".into()),
            (&format!("navigator.plugins[0].namedItem({}).type", js(&mt0)), mt0.clone()),
            (&format!("navigator.plugins[0].namedItem({}) === navigator.plugins[0].namedItem({0})", js(&mt0)), "false".into()),
            ("navigator.plugins[0][0].type === navigator.mimeTypes[0].type", "true".into()),
            // WPT html/.../the-navigator-object/plugins-and-mimetypes.html: типы плагинов
            // сравниваются по `type`, не по тождеству.
            (
                "[...navigator.plugins].every((p, i) => p === navigator.plugins.namedItem(p.name) && [...navigator.mimeTypes].every((m, j) => p.item(j).type === m.type && p.namedItem(m.type).type === m.type && m === navigator.mimeTypes.namedItem(m.type)))",
                "true".into(),
            ),
            (
                &format!("[...navigator.plugins].every(p => p[0].enabledPlugin === p && p.item({}).enabledPlugin === p)", n.mime_types.len() - 1),
                "true".into(),
            ),
            (&format!("navigator.plugins[{}][0].enabledPlugin.name", n.plugins.len() - 1), n.plugins[n.plugins.len() - 1].name.clone()),
            ("navigator.plugins[0].length", n.mime_types.len().to_string()),
            ("[navigator.plugins[0][99], navigator.plugins[0].item(99), navigator.plugins[0].namedItem('нет')].join('|')", "||".into()),
            // За границей — `undefined` и `null`; имя не затеняет прототип.
            ("[navigator.plugins[99], navigator.plugins.item(99), navigator.plugins.namedItem('нет')].join('|')", "||".into()),
            ("navigator.plugins.item === PluginArray.prototype.item && typeof navigator.plugins.refresh", "function".into()),
            ("navigator.plugins.refresh()", "undefined".into()),
            // Ключи: имена неперечислимы (`[LegacyUnenumerableNamedProperties]`).
            ("Object.keys(navigator.plugins).join()", indices(n.plugins.len())),
            ("Object.getOwnPropertyNames(navigator.mimeTypes).join()", format!("{},{kinds}", indices(n.mime_types.len()))),
            ("Object.getOwnPropertyNames(navigator.plugins).join()", format!("{},{names}", indices(n.plugins.len()))),
            ("JSON.stringify(Object.getOwnPropertyDescriptor(navigator.plugins, 0).enumerable)", "true".into()),
            (&format!("Object.getOwnPropertyDescriptor(navigator.plugins, {}).enumerable", js(&first)), "false".into()),
            ("Object.getOwnPropertyDescriptor(navigator.plugins, 0).writable", "false".into()),
            ("[0 in navigator.plugins, 99 in navigator.plugins].join()", "true,false".into()),
            (&format!("{} in navigator.mimeTypes", js(&mt0)), "true".into()),
            // Запись и удаление — отказ, в строгом режиме — `TypeError` Blink.
            ("(navigator.plugins[0] = 1, navigator.plugins[0] === navigator.plugins.item(0))", "true".into()),
            ("delete navigator.plugins[0]", "false".into()),
            ("(function () { 'use strict'; navigator.plugins[0] = 1; })()", "TypeError:Failed to set an indexed property [0] on 'PluginArray': Indexed property setter is not supported.".into()),
            ("(function () { 'use strict'; delete navigator.mimeTypes[0]; })()", "TypeError:Failed to delete an indexed property [0] from 'MimeTypeArray': Index property deleter is not supported.".into()),
            ("Object.prototype.toString.call(navigator.plugins) + Object.prototype.toString.call(navigator.mimeTypes[0])", "[object PluginArray][object MimeType]".into()),
            ("navigator.plugins instanceof PluginArray && navigator.plugins[0] instanceof Plugin", "true".into()),
            ("new PluginArray()", "TypeError:Failed to construct 'PluginArray': Illegal constructor".into()),
            // Окно без кадра (Blink `DOMMimeType::enabledPlugin`): `null`; тип и плагин остаются.
            (
                "(() => { const f = document.createElement('iframe'); document.body.appendChild(f); \
                  const w = f.contentWindow, m = w.navigator.mimeTypes[0], was = m.enabledPlugin === w.navigator.plugins[0]; \
                  f.remove(); return [was, m.enabledPlugin, m.type === w.navigator.mimeTypes[0].type].join(); })()",
                "true,,true".into(),
            ),
        ],
    );
}

/// `js_string` для выражения JS.
fn js(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[test]
fn ancestor_origins_is_an_empty_string_list() {
    let mut page = load("https://example.test/", None);
    check(
        &mut page,
        &[
            ("location.ancestorOrigins === location.ancestorOrigins", "true".into()),
            ("location.ancestorOrigins instanceof DOMStringList", "true".into()),
            ("[location.ancestorOrigins.length, location.ancestorOrigins[0], String(location.ancestorOrigins.item(0))].join('|')", "0||null".into()),
            ("location.ancestorOrigins.contains('https://example.test')", "false".into()),
            ("[...location.ancestorOrigins].length + Object.keys(location.ancestorOrigins).length", "0".into()),
            ("Object.getOwnPropertyDescriptor(location, 'ancestorOrigins').get !== undefined", "true".into()),
        ],
    );
}

#[test]
fn without_profile_collections_are_stubs() {
    let mut page = load("https://example.test/", None);
    check(
        &mut page,
        &[
            ("typeof navigator", "undefined".into()),
            ("typeof PluginArray + typeof NavigatorUAData", "functionfunction".into()),
        ],
    );
}
