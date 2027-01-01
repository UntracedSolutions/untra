//! Коллекции и замороженные массивы окна при сборке мусора: пустая страница их не
//! создаёт, удержанные страницей — те же объекты после сборок. Идёт под
//! `serial()`: счётчик живых объектов общий на процесс.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_js::testing::live_of;
use untra_page::{LoadOptions, Page, Url};

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn live_collections_survive_gc_and_empty_page_does_not_create_them() {
    let _serial = crate::serial();
    let mut page = load();
    page.collect_garbage_precise();
    assert_eq!(live_of("PluginArray").0 + live_of("Plugin").0 + live_of("MimeType").0, 0, "пустая страница коллекций не создаёт");
    assert_eq!(live_of("DomStringList").0, 0);
    ev(
        &mut page,
        "globalThis.keep = [navigator.plugins[2], navigator.mimeTypes[1], navigator.languages, location.ancestorOrigins, navigator.plugins[3][1]]; 0",
    );
    page.collect_garbage_precise();
    page.collect_garbage_precise();
    assert_eq!(
        ev(
            &mut page,
            "keep[0] === navigator.plugins[2] && keep[1] === navigator.mimeTypes[1] && keep[2] === navigator.languages && keep[3] === location.ancestorOrigins && keep[1].enabledPlugin === navigator.plugins[0] && keep[4].enabledPlugin === navigator.plugins[3] && keep[4] !== navigator.plugins[3][1] && keep[4].type === navigator.mimeTypes[1].type"
        ),
        "true"
    );
    assert!(live_of("Plugin").0 > 0 && live_of("MimeTypeArray").0 == 1);
    // Окно держит коллекции, пока живо; выброшенные страницей обёртки пересоздаются теми же объектами.
    ev(&mut page, "keep = null; 0");
    page.collect_garbage_precise();
    assert_eq!(ev(&mut page, "navigator.plugins[0].name === navigator.plugins.item(0).name"), "true");
}
