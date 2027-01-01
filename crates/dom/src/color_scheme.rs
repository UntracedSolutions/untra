// Copyright 2018 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/, файлы под BSD):
//   css/style_engine.cc (UpdateColorSchemeMetaTag — page_flags, UpdateColorScheme — preferred,
//   UpdateColorSchemeBackground :4691, AdjustAboutBlankColorScheme :4785, SetOwnerColorScheme),
//   html/html_frame_owner_element.cc (DidRecalcStyle, SetColorScheme).

//! Цветовая схема документа: `<meta name=color-scheme>`, предпочтение (`prefers-color-scheme`) —
//! у вложенного кадра по схеме владельца — и цвет под холстом. Схему элемента по ним считает `style`.
//!
//! Предпочтение кадра — состояние, а не вычисление ([`frame_view::View`]): его ставит раскладка
//! документа владельца ([`embed`]) и чтение стиля в кадре того же процесса ([`from_owner`]).

use untra_css::{Context, PropertyId};
use untra_gfx::Rgba;
use untra_js::{Gc, Scope, event_loop};
use untra_profile::types::ColorScheme;
use untra_style::ColorSchemeFlags;

use crate::frame_view::{self, Schemes};
use crate::node::{self, Node};
use crate::window::Window;
use crate::{document, emulation, frame_geometry, style};

/// Схемы страницы: первый `<meta name=color-scheme>` внутри корня, чей `content` разбирается как
/// значение `color-scheme`. Слово CSS (`inherit`…) разбирается, схем не называет и поиск заканчивает.
pub(crate) fn page_flags<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, ctx: &Context) -> ColorSchemeFlags {
    let Some(root) = document::document_element(cx, doc) else { return ColorSchemeFlags::default() };
    let mut at = node::next_in_tree(cx, root, root);
    while let Some(n) = at {
        if n.is_html_element("meta") && n.attribute(cx, "name").is_some_and(|v| v.eq_ignore_ascii_case("color-scheme")) {
            let content = n.attribute(cx, "content").unwrap_or_default();
            let content = content.trim_matches(crate::hints::is_html_space);
            if let Some(v) = untra_css::parse_single(PropertyId::ColorScheme, content, ctx) {
                return ColorSchemeFlags::of(&v);
            }
        }
        at = node::next_in_tree(cx, n, root);
    }
    ColorSchemeFlags::default()
}

/// Предпочтение документа окна `w`: переопределение DevTools (и печать), у кадра — по схеме
/// владельца, у верхнего окна — профиль.
pub(crate) fn preferred<'s>(cx: &Scope<'s, '_>, w: Gc<'s, Window>) -> ColorScheme {
    if let Some(s) = emulation::current().media.color_scheme {
        return s;
    }
    if frame_geometry::owner(cx, w).is_some() {
        return if frame_view::schemes(cx, w).prefers_dark { ColorScheme::Dark } else { ColorScheme::Light };
    }
    w.profile().map_or(ColorScheme::Light, |p| p.features.media_queries.prefers_color_scheme)
}

/// Стили документа окна `parent` обновлены: схемы владельцев — их кадрам. Владелец без готового
/// стиля или внутри `display: none` кадр не трогает (Blink: `DidRecalcStyle` не зовётся).
pub(crate) fn embed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>) {
    // Лист печати светлый у всех документов, а после него всё возвращается: кадрам это не видно.
    if emulation::print_env() {
        return;
    }
    let mut i = 0;
    while let Some(c) = parent.child_frame(cx, i) {
        i += 1;
        if let Some(owner) = frame_geometry::owner(cx, c)
            && let Some(s) = style::ready_scheme(cx, owner)
        {
            set_owner(cx, parent, c, s);
        }
    }
}

/// Чтение стиля в кадре `w`: стиль владельца в том же процессе обновляется раньше
/// (`UpdateStyleAndLayoutTreeForElement` документа владельца).
pub(crate) fn from_owner<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if emulation::print_env() || !frame_view::active(cx, w) || !frame_view::in_process(cx, w) {
        return;
    }
    if let (Some(owner), Some(parent)) = (frame_geometry::owner(cx, w), w.parent_window(cx))
        && let Some(s) = style::fresh_scheme(cx, owner)
    {
        set_owner(cx, parent, w, s);
    }
}

/// `StyleEngine::SetOwnerColorScheme`: `(dark, normal)` — флаги стиля владельца. Без своих схем у
/// него предпочтение кадра — предпочтение документа владельца (`ResolveColorSchemeForEmbedding`).
fn set_owner<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, w: Gc<'s, Window>, (dark, normal): (bool, bool)) {
    let prefers_dark = if normal { preferred(cx, parent) == ColorScheme::Dark } else { dark };
    let was = frame_view::schemes(cx, w);
    let now = Schemes { owner_dark: dark, prefers_dark };
    if was == now {
        return;
    }
    let media = was.prefers_dark != prefers_dark;
    frame_view::set_schemes(cx, w, now, media);
    emulation::bump();
    let _p = frame_view::passive();
    let doc = w.document(cx);
    if media {
        crate::match_media::color_scheme_changed(cx, w);
        style::animation_unsettle(cx, doc);
    }
    crate::rendering::order(cx, doc);
    if event_loop::frames_available(cx) {
        event_loop::request_frame(cx);
    } else if media {
        frame_view::update_images(cx, w);
    }
}

/// `color_scheme_background_`: цвет под холстом корня со схемой `dark`.
fn background(dark: bool) -> Rgba {
    if dark { Rgba::new(0x12, 0x12, 0x12, 255) } else { Rgba::new(255, 255, 255, 255) }
}

/// Верхний `about:blank` в тёмном окне тёмный при любой схеме корня. Окон, открытых страницей, `dom` не
/// создаёт: такой документ открыл пользователь.
pub(crate) fn dark_blank<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let doc = w.document(cx);
    preferred(cx, w) == ColorScheme::Dark
        && crate::frames::is_about_blank(&w.kurl(cx))
        && document::document_element(cx, doc).is_some()
}

/// Цвет под холстом главного кадра: `base` — базовый цвет окна, прозрачный остаётся
/// (`UseColorAdjustBackground::kIfBaseNotTransparent`); `dark` — схема корня.
pub(crate) fn window_ground(base: Rgba, dark: bool) -> Rgba {
    if dark && base != Rgba::new(0, 0, 0, 0) { background(true) } else { base }
}

/// Цвет под холстом вложенного кадра со схемой корня `dark`; `owner` — [`owner_dark`]. `None` —
/// кадр прозрачный.
pub(crate) fn frame_ground(owner: Option<bool>, dark: bool) -> Option<Rgba> {
    owner.filter(|&o| o != dark).map(|_| background(dark))
}

/// Схема владельца кадра `w` для [`frame_ground`]; `None` — начальный пустой документ, он прозрачен всегда.
pub(crate) fn owner_dark<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<bool> {
    let f = w.frames_state(cx)?;
    (!f.initial.get(cx)).then(|| frame_view::schemes(cx, w).owner_dark)
}
