//! Атрибуты без реализации с типом интерфейса `[Global]` (`Window`): прежде
//! заглушка отдавала «пустой экземпляр» из шаблона экземпляра `Window` — обычный
//! объект с геттерами `[CachedAccessor]` (`window`, `self`, `frames`, `document`)
//! без значения кэша, и чтение такого свойства роняло процесс `CHECK` V8
//! (`LookupIterator::LookupCachedProperty`; open.spotify.com:
//! `window.documentPictureInPicture?.window?.document`). В Chrome 157 без окна
//! Picture-in-Picture `documentPictureInPicture.window` — `null`
//! (`DocumentPictureInPicture::window`), так что такой код идёт по запасной ветке.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body><p class=v>x</p>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

/// Исход выражения: `String(v)` или `Имя: сообщение`.
fn out(p: &mut Page, expr: &str) -> String {
    let src = format!("(() => {{ try {{ return String({expr}); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()");
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// `documentPictureInPicture.window` без окна PiP: пусто (`== null`, как `null`
/// Chrome), цепочка `?.` идёт по запасной ветке, процесс жив.
#[test]
fn picture_in_picture_window_is_empty() {
    let mut p = load();
    assert_eq!(out(&mut p, "documentPictureInPicture.window == null"), "true");
    assert_eq!(out(&mut p, "documentPictureInPicture.window === window"), "false");
    assert_eq!(out(&mut p, "typeof documentPictureInPicture.window?.document"), "undefined");
    assert_eq!(
        out(
            &mut p,
            "(window.documentPictureInPicture?.window?.document.querySelector('.v') || document.querySelector('.v')).isConnected"
        ),
        "true"
    );
    // Сам атрибут на месте: геттер на прототипе, сеттера нет.
    assert_eq!(
        out(&mut p, "(d => typeof d.get + ',' + typeof d.set)(Object.getOwnPropertyDescriptor(DocumentPictureInPicture.prototype, 'window'))"),
        "function,undefined"
    );
    // Прочие атрибуты-заглушки с не-nullable интерфейсом — по-прежнему объект
    // своего интерфейса, один и тот же.
    assert_eq!(
        out(&mut p, "documentPictureInPicture instanceof DocumentPictureInPicture && documentPictureInPicture === window.documentPictureInPicture"),
        "true"
    );
}

/// `DocumentPictureInPictureEvent.window`: чтение самого атрибута и `window`, `self`,
/// `frames`, `document` его значения не роняет процесс. В Chrome `e.window === window`
/// (`document_picture_in_picture_event.cc:22`); интерфейс здесь — заглушка, значение
/// атрибута не закрепляется.
#[test]
fn picture_in_picture_event_window_keeps_process_alive() {
    let mut p = load();
    assert_eq!(
        out(
            &mut p,
            "(e => { ['window', 'self', 'frames', 'document'].forEach(k => String(e.window?.[k])); return e instanceof DocumentPictureInPictureEvent; })(new DocumentPictureInPictureEvent('enter', { window }))"
        ),
        "true"
    );
    assert_eq!(out(&mut p, "6 * 7"), "42");
}

/// Настоящие окна не затронуты: кэш `[CachedAccessor]` глобального объекта и окна
/// кадра отдаёт прокси и документ.
#[test]
fn global_cached_accessors_still_work() {
    let mut p = load();
    assert_eq!(out(&mut p, "[window === self, frames === window, globalThis.window === window, window.document === document].join()"), "true,true,true,true");
    assert_eq!(
        out(
            &mut p,
            "(f => (document.body.append(f), [f.contentWindow.window === f.contentWindow, f.contentWindow.self === f.contentWindow, f.contentWindow.document === f.contentDocument].join()))(document.createElement('iframe'))"
        ),
        "true,true,true"
    );
}
