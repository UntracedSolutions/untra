//! Форма страницы — по платформе профиля, а не хоста сборки (ADR 018 п. 5, ADR 023): один
//! бинарь отдаёт профилю windows-x64 форму Windows, профилю linux-x64 — форму Linux.
//! Места формы и признаки — из данных генератора (`FEATURE_GATES_ALL`, маски признаков
//! `untra_bindings::runtime_enabled` после полевого слоя эталонов), не из теста.

use std::collections::BTreeMap;
use std::sync::Arc;
use untra_bindings::{Platform, runtime_enabled};
use untra_page::{FEATURE_GATES_ALL, LoadOptions, Page, Url, check_profile};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const WIN: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");

/// Признак → есть ли каждое его место формы (места ворот признаков, у всех платформ одни
/// и те же; в порядке ворот): `None` — нет владельца (его выставляет другое условие).
fn places(profile: &str) -> (Platform, BTreeMap<String, Vec<Option<bool>>>) {
    let p = Arc::new(untra_profile::load(profile).expect("пример профиля"));
    let platform = check_profile(&p).expect("профиль годится странице");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(p),
        ..LoadOptions::DEFAULT
    };
    let mut page = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    let src = format!(
        "(() => {{ const out = [];
            for (const [f, g] of Object.entries(({FEATURE_GATES_ALL}).Win.features)) {{
                const owner = (o) => o === 'globalThis' ? globalThis
                    : o.split('.').reduce((v, k) => v != null && Object.hasOwn(Object(v), k) ? v[k] : undefined, globalThis);
                out.push(f + '=' + g.items.map(([o, k]) => {{
                    const v = owner(o);
                    return v == null ? '-' : Object.hasOwn(Object(v), k) ? 1 : 0;
                }}).join(''));
            }}
            return out.join('\\n'); }})()"
    );
    let out = page.evaluate(&src).expect("места ворот");
    let map = out
        .lines()
        .map(|l| {
            let (f, bits) = l.split_once('=').expect("признак=биты");
            (f.to_string(), bits.bytes().map(|b| (b != b'-').then_some(b == b'1')).collect())
        })
        .collect();
    (platform, map)
}

#[test]
fn windows_and_linux_profiles_get_own_shape() {
    let (linux_p, linux) = places(LINUX);
    let (win_p, win) = places(WIN);
    assert_eq!((linux_p, win_p), (Platform::Linux, Platform::Win));
    assert_eq!(linux.keys().collect::<Vec<_>>(), win.keys().collect::<Vec<_>>(), "ворота одни для всех платформ");
    // Признаки, состояние которых на Linux и Windows различается, и их места, владелец которых
    // есть на обеих: место обязано следовать состоянию признака своей платформы.
    let mut checked = Vec::new();
    for f in linux.keys().filter(|f| runtime_enabled(f, Platform::Linux) != runtime_enabled(f, Platform::Win)) {
        let (on_linux, on_win) = (runtime_enabled(f, Platform::Linux), runtime_enabled(f, Platform::Win));
        let both: Vec<(bool, bool)> = linux[f].iter().zip(&win[f]).filter_map(|(l, w)| Some(((*l)?, (*w)?))).collect();
        assert!(
            both.iter().all(|&(l, w)| (l, w) == (on_linux, on_win)),
            "{f}: признак Linux {on_linux}, Windows {on_win}; места {both:?}"
        );
        if !both.is_empty() {
            checked.push(f.as_str());
        }
    }
    assert!(checked.len() >= 2, "в данных генератора меньше двух признаков, различающих Linux и Windows: {checked:?}");
}
