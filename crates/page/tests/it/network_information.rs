//! `navigator.connection` (Blink `modules/netinfo`): значения — из сырых оценок профиля с
//! шумом по хосту (`NetworkStateNotifier`), форма прототипа — как у Chrome 157 (Windows).
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};

fn profile() -> untra_profile::Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load(url: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn connection_values_from_profile() {
    let mut p = load("https://example.test/");
    assert_eq!(ev(&mut p, "'connection' in navigator"), "true");
    assert_eq!(ev(&mut p, "String(navigator.connection)"), "[object NetworkInformation]");
    assert_eq!(ev(&mut p, "navigator.connection === navigator.connection"), "true");
    let c = profile().connection;
    assert_eq!(ev(&mut p, "navigator.connection.effectiveType"), "4g");
    assert_eq!(ev(&mut p, "navigator.connection.saveData"), c.save_data.to_string());
    // 90–110 % от сырых 100 мс, шаг 50 мс.
    assert_eq!(ev(&mut p, "navigator.connection.rtt"), "100");
    // 90–110 % от сырых 1400 кбит/с, корзины по 50 кбит/с.
    let d: f64 = ev(&mut p, "navigator.connection.downlink").parse().unwrap();
    let raw = f64::from(c.downlink_raw_kbps) / 1000.0;
    assert!(d >= raw * 0.9 - 0.025 && d <= raw * 1.1 + 0.025, "{d}");
    assert!(((d * 1000.0 / 50.0) - (d * 1000.0 / 50.0).round()).abs() < 1e-6, "{d}");
}

#[test]
fn connection_prototype_shape() {
    let mut p = load("https://example.test/");
    assert_eq!(
        ev(&mut p, "Object.getOwnPropertyNames(NetworkInformation.prototype).join()"),
        "onchange,effectiveType,rtt,downlink,saveData,constructor"
    );
    assert_eq!(ev(&mut p, "Object.getPrototypeOf(NetworkInformation.prototype) === EventTarget.prototype"), "true");
    assert_eq!(ev(&mut p, "try { new NetworkInformation() } catch (e) { e.message }"), "Failed to construct 'NetworkInformation': Illegal constructor");
    assert_eq!(ev(&mut p, "navigator.connection.onchange === null"), "true");
    assert_eq!(ev(&mut p, "'type' in navigator.connection || 'downlinkMax' in navigator.connection"), "false");
}

#[test]
fn connection_without_host_has_no_noise() {
    let mut p = load("about:blank");
    assert_eq!(ev(&mut p, "navigator.connection.rtt"), "100");
    assert_eq!(ev(&mut p, "navigator.connection.downlink"), "1.4");
}
