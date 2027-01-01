// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/, файлы под BSD):
//   css/resolver/style_builder_converter.cc (ResolveQuirkOrLinkOrFocusRingColor :163),
//   dom/text_link_colors.{h,cc} (TextLinkColors),
//   layout/layout_theme.cc (LayoutTheme::FocusRingColor :925, SystemColorFromColorProvider :792).

//! Слова-цвета документа (`-webkit-link`, `-webkit-activelink`, `-internal-quirk-inherit`,
//! `-webkit-focus-ring-color`): в отличие от системных цветов становятся цветом при вычислении, по
//! используемой схеме самого элемента, и наследник получает готовый цвет. Так же вычисляются
//! `Highlight` и `HighlightText`: их цвет браузер присылает документу, а стадия использования видит
//! только стиль. Blink держит их словом до использования — разница лишь у наследника с другой схемой.

use css::{Rgba, Value, ValueId};

use crate::color_scheme::{Schemes, initial_color};

/// Цвета ссылок документа (`TextLinkColors`), заданные `<body link alink>`; `None` — по умолчанию.
/// Цвета `vlink` нет: посещённых ссылок у движка нет, а странице Chrome его не раскрывает.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct LinkColors {
    pub link: Option<Rgba>,
    pub active: Option<Rgba>,
}

/// Цвета слов `Highlight` и `HighlightText` в одной схеме.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SelectionColors {
    pub highlight: Rgba,
    pub text: Rgba,
}

/// Цвета темы ОС в одной схеме, которые браузер присылает документу: `ButtonFace`, `GrayText`,
/// `LinkText`, `ActiveText`, `VisitedText` и слова с тем же источником.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ThemeColors {
    pub button_face: Rgba,
    pub gray_text: Rgba,
    pub link_text: Rgba,
    pub active_text: Rgba,
    pub visited_text: Rgba,
}

/// Цвета слов документа и его цветовые схемы.
#[derive(Clone, Copy, Default)]
pub(crate) struct DocumentColors {
    pub links: LinkColors,
    /// Цвет фокусной рамки платформы (светлая и тёмная схема); `None` — неизвестен, слово остаётся.
    pub focus_ring: Option<(Rgba, Rgba)>,
    /// Выделение в светлой и тёмной схеме; `None` — неизвестно, слова остаются.
    pub selection: Option<(SelectionColors, SelectionColors)>,
    /// Тема ОС в светлой и тёмной схеме; `None` — цвета слов обычные (`system_color`).
    pub theme: Option<(ThemeColors, ThemeColors)>,
    pub schemes: Schemes,
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    Rgba { r: r as f64, g: g as f64, b: b as f64, a: 1.0 }
}

impl DocumentColors {
    /// Цвет слова `id`; `None` — слово не из этих. `body` — вычисленный `color` элемента `body`
    /// (`TextLinkColors::TextColor`), `None` — его нет.
    pub fn resolve(&self, id: ValueId, dark: bool, body: impl FnOnce() -> Option<Value>) -> Option<Value> {
        let pick = |light, night| if dark { night } else { light };
        let color = match id {
            ValueId::WebkitLink => {
                self.links.link.unwrap_or(pick(rgb(0, 0, 0xEE), rgb(0x9E, 0x9E, 0xFF)))
            }
            ValueId::WebkitActivelink => {
                self.links.active.unwrap_or(pick(rgb(0xFF, 0, 0), rgb(0xFF, 0x9E, 0x9E)))
            }
            ValueId::InternalQuirkInherit => {
                return Some(body().unwrap_or(initial_color(dark)));
            }
            ValueId::WebkitFocusRingColor => {
                let (light, night) = self.focus_ring?;
                pick(light, night)
            }
            ValueId::Highlight | ValueId::Highlighttext => {
                let (light, night) = self.selection?;
                let colors = if dark { night } else { light };
                if id == ValueId::Highlight { colors.highlight } else { colors.text }
            }
            _ => {
                let (light, night) = self.theme.as_ref()?;
                crate::system_color::theme_color(id, if dark { night } else { light })?
            }
        };
        Some(Value::Color(color))
    }
}

/// Цвет слова документа по используемой схеме (`true` — тёмная); `None` — слово не из них.
pub(crate) type ColorKeyword<'a> = &'a dyn Fn(ValueId, bool) -> Option<Value>;

/// Слово-цвет документа (зависит от используемой схемы).
pub(crate) fn is_document_color(id: ValueId) -> bool {
    matches!(
        id,
        ValueId::WebkitLink
            | ValueId::WebkitActivelink
            | ValueId::InternalQuirkInherit
            | ValueId::WebkitFocusRingColor
            | ValueId::Highlight
            | ValueId::Highlighttext
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(c: &DocumentColors, id: ValueId, dark: bool) -> Option<String> {
        c.resolve(id, dark, || None).map(|v| v.css_text())
    }

    /// Значения Chrome 157 linux headless в светлой и тёмной схеме.
    #[test]
    fn defaults_by_scheme() {
        let c = DocumentColors::default();
        let both = |id| [false, true].map(|d| text(&c, id, d).unwrap());
        assert_eq!(both(ValueId::WebkitLink), ["rgb(0, 0, 238)", "rgb(158, 158, 255)"]);
        assert_eq!(both(ValueId::WebkitActivelink), ["rgb(255, 0, 0)", "rgb(255, 158, 158)"]);
        assert_eq!(both(ValueId::InternalQuirkInherit), ["rgb(0, 0, 0)", "rgb(255, 255, 255)"]);
        assert_eq!(text(&c, ValueId::WebkitFocusRingColor, false), None);
        assert_eq!(text(&c, ValueId::Highlight, false), None);
        assert_eq!(text(&c, ValueId::Highlighttext, true), None);
        assert_eq!(text(&c, ValueId::Canvastext, false), None);
    }

    /// Цвет `<body link alink>` — один в обеих схемах.
    #[test]
    fn document_colors_ignore_scheme() {
        let c = DocumentColors {
            links: LinkColors { link: Some(rgb(1, 2, 3)), active: Some(rgb(7, 8, 9)) },
            focus_ring: Some((rgb(16, 16, 16), rgb(238, 238, 238))),
            selection: None,
            theme: None,
            schemes: Schemes::default(),
        };
        for dark in [false, true] {
            assert_eq!(text(&c, ValueId::WebkitLink, dark).unwrap(), "rgb(1, 2, 3)");
            assert_eq!(text(&c, ValueId::WebkitActivelink, dark).unwrap(), "rgb(7, 8, 9)");
        }
        assert_eq!(text(&c, ValueId::WebkitFocusRingColor, false).unwrap(), "rgb(16, 16, 16)");
        assert_eq!(text(&c, ValueId::WebkitFocusRingColor, true).unwrap(), "rgb(238, 238, 238)");
    }
}
