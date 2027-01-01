// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/, файлы под BSD):
//   html/html_body_element.cc (HTMLBodyElement::ParseAttribute :98),
//   dom/text_link_colors.cc (TextLinkColors::SetLinkColor, ResetLinkColor, SetActiveLinkColor…).

//! Цвета ссылок документа (`TextLinkColors`): атрибуты `link` и `alink` любого `body` документа,
//! в том числе не вставленного. Применяет их `style.rs` при вычислении `-webkit-link` и
//! `-webkit-activelink`.

use html5ever::{QualName, ns};
use untra_js::{Gc, Scope};
use untra_style::LinkColors;

use crate::node::{self, Node};

/// Атрибут `name` элемента `el` записан или снят: снятый возвращает цвет по умолчанию, значение
/// без цвета (пустое, `transparent`) оставляет прежний.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName) {
    if name.ns != ns!() || !matches!(&*name.local, "link" | "alink") || !el.is_html_element("body") {
        return;
    }
    let color = match el.attribute(cx, &name.local) {
        Some(v) => match crate::hints::legacy_color(&v) {
            Some((r, g, b)) => Some(untra_css::Rgba { r: r.into(), g: g.into(), b: b.into(), a: 1.0 }),
            None => return,
        },
        None => None,
    };
    let Some(doc) = node::doc_of(cx, el) else { return };
    doc.ensure_rare(cx).link_colors.with(cx, |c| {
        let c = c.get_or_insert_default();
        *(if &*name.local == "link" { &mut c.link } else { &mut c.active }) = color;
    });
}

/// Цвета ссылок документа `doc`.
pub(crate) fn of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> LinkColors {
    doc.rare(cx).and_then(|r| r.link_colors.with(cx, |c| c.as_deref().copied())).unwrap_or_default()
}

/// Цвета, заданные `body` временного документа `from` разбора фрагмента, — документу `to`: у Blink узлы
/// фрагмента сразу создаются в документе контекста.
pub(crate) fn move_from_fragment<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, to: Gc<'s, Node>) {
    let new = of(cx, from);
    if new == LinkColors::default() {
        return;
    }
    to.ensure_rare(cx).link_colors.with(cx, |c| {
        let c = c.get_or_insert_default();
        c.link = new.link.or(c.link);
        c.active = new.active.or(c.active);
    });
}
