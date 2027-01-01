//! Привязки, развёрнутые для `Dom`: отдельный крейт, чтобы правка страницы не
//! пересобирала весь сгенерированный код.
#![forbid(unsafe_code)]

use untra_bindings::{GlobalKind, Platform};
use untra_js_core::v8;

/// `untra_bindings::glue::install` для `Dom`.
///
/// # Errors
/// Те же, что у `untra_bindings::glue::install`.
pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    platform: Platform,
    kind: GlobalKind,
) -> Result<v8::Local<'s, v8::ObjectTemplate>, String> {
    untra_bindings::glue::install::<untra_dom::Dom>(scope, platform, kind)
}
