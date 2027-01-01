//! Таблица стилей агента пользователя (ADR 040 п. 1): `html.css` Chromium читается с диска при
//! запуске, не встраивается и не переводится в код.

use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::rules::{Origin, StyleSheet};

/// Читает файлы `paths` (Chromium 157: `html.css`, затем `ExtraDefaultStyleSheet` темы ОС),
/// склеивает их в одну таблицу, как `CSSDefaultStyleSheets` (общий `@namespace`), и разбирает
/// как таблицу источника `Origin::UserAgent` (режим UA-таблицы `css`, строгий режим документа).
/// `enabled` — признак `runtime_enabled_features.json5` на платформе профиля (для
/// `@supports blink-feature()`); решает вызывающий (`bindings::runtime_enabled`).
pub fn load_user_agent_sheet(
    paths: &[&Path],
    enabled: &dyn Fn(&str) -> bool,
) -> io::Result<StyleSheet> {
    let mut text = String::new();
    for path in paths {
        text.push_str(&std::fs::read_to_string(path)?);
    }
    let ctx = css::Context {
        enabled,
        ua_sheet: true,
        quirks: false,
    };
    Ok(StyleSheet::new(
        Origin::UserAgent,
        Arc::new(css::parse_stylesheet(&text, &ctx)),
    ))
}
