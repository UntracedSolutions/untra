// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/, файлы под BSD):
//   core/layout/layout_theme.cc (LayoutTheme::SystemColor :632, SystemColorFromColorProvider
//     :792-878, DefaultSystemColor :644-790, PlatformSpellingMarkerUnderlineColor :412,
//     PlatformGrammarMarkerUnderlineColor :416, PlatformTextSearchHighlightColor :888,
//     PlatformTextSearchColor :904, выделение :187-202, :444-470, GetAccentColorOrDefault :973,
//     GetAccentColorText :990),
//   core/css/style_color.cc (StyleColor::IsSystemColorIncludingDeprecated :596).

//! Системные цвета (`Canvas`, `ButtonFace`, устаревшие `Menu`, `ThreeDFace`…) в цвет по
//! используемой цветовой схеме элемента: `StyleBuilderConverter` `ResolveColorValueImpl`
//! (style_builder_converter.cc:2943) зовёт `StyleColor::ColorFromKeyword` →
//! `LayoutTheme::SystemColor`, и `getComputedStyle` отдаёт цвет (`StyleColor::ToCSSValue` →
//! `CSSColor`, style_color.cc:522).
//!
//! Вне web-тестов у документа есть `ui::ColorProvider`, и `SystemColor` идёт через
//! `SystemColorFromColorProvider`: слово → цвет поставщика `kColorCssSystem*` (так `ButtonBorder`
//! и устаревшие рамки — `kColorCssSystemBtnText`, а не серый `DefaultSystemColor`); прочие слова —
//! `DefaultSystemColor`. Цвета поставщика (ui/color, в refs нет) — те же постоянные, что у
//! `DefaultSystemColor` для слова-источника; сверено с Chrome linux headless (все слова,
//! светлая и тёмная схема).
//!
//! `AccentColor` — не цвет ОС: он открыт только установленным веб-приложениям
//! (`can_expose_accent_color`), странице достаётся постоянный `kDefaultAccentColor`.
//! `SelectedItem*` и слова выделения в списках — цвета `LayoutTheme`: `RendererPreferences` меняют
//! их только в Linux и Ash (renderer_preferences.mojom:58), умолчания общие.
//!
//! `Highlight` и `HighlightText` — не здесь (`link_colors`): `LayoutThemeWin::SystemHighlightFromColorProvider`
//! берёт цвет поставщика как есть, а карты цветов светлой и тёмной схемы присылает браузер
//! (`Page::UpdateColorProviders`), и своих постоянных у движка нет.

use css::{PropertyId, Rgba, ValueId};

use crate::link_colors::ThemeColors;

fn rgb(argb: u32) -> Rgba {
    Rgba {
        r: f64::from((argb >> 16) & 0xFF),
        g: f64::from((argb >> 8) & 0xFF),
        b: f64::from(argb & 0xFF),
        a: f64::from(argb >> 24) / 255.0,
    }
}

/// Цвет поставщика `kColorCssSystem*` (`ui::ColorProvider`).
#[derive(Clone, Copy, PartialEq)]
enum Provider {
    ActiveText,
    BtnFace,
    BtnText,
    Field,
    FieldText,
    GrayText,
    LinkText,
    VisitedText,
    Window,
    WindowText,
}

impl Provider {
    /// Светлая и тёмная схема: значения `DefaultSystemColor` слова-источника (`ActiveText`,
    /// `ButtonFace`, `ButtonText`, `Field`, `FieldText`, `GrayText`, `LinkText`, `VisitedText`,
    /// `Canvas`, `CanvasText`).
    fn argb(self) -> (u32, u32) {
        match self {
            Provider::ActiveText => (0xFFFF0000, 0xFFFF0000),
            Provider::BtnFace => (0xFFEFEFEF, 0xFF6B6B6B),
            Provider::BtnText | Provider::FieldText | Provider::WindowText => {
                (0xFF000000, 0xFFFFFFFF)
            }
            Provider::Field => (0xFFFFFFFF, 0xFF3B3B3B),
            Provider::GrayText => (0xFF808080, 0xFF808080),
            Provider::LinkText => (0xFF0000EE, 0xFF9E9EFF),
            Provider::VisitedText => (0xFF551A8B, 0xFFD0ADF0),
            Provider::Window => (0xFFFFFFFF, 0xFF121212),
        }
    }
}

/// `SystemColorFromColorProvider`: слово → цвет поставщика; `None` — ветка `default`
/// (`DefaultSystemColor`). `Highlight`/`HighlightText` здесь тоже идут к поставщику, но их
/// цвет даёт документ (`None` и в `default_color`).
fn provider_of(id: ValueId) -> Option<Provider> {
    use ValueId as K;
    Some(match id {
        K::Activetext => Provider::ActiveText,
        K::Buttonface | K::Buttonhighlight | K::Buttonshadow | K::Threedface => Provider::BtnFace,
        // Устаревшие рамки — как `ButtonBorder`.
        K::Buttonborder
        | K::Buttontext
        | K::Activeborder
        | K::Inactiveborder
        | K::Threeddarkshadow
        | K::Threedhighlight
        | K::Threedlightshadow
        | K::Threedshadow
        | K::Windowframe => Provider::BtnText,
        K::Field => Provider::Field,
        K::Fieldtext => Provider::FieldText,
        K::Graytext => Provider::GrayText,
        K::Linktext => Provider::LinkText,
        K::Visitedtext => Provider::VisitedText,
        // `ActiveCaption` — как `Canvas` (признак `CSSActiveCaptionMapsToCanvas`: `stable`).
        K::Canvas
        | K::Activecaption
        | K::Appworkspace
        | K::Background
        | K::Inactivecaption
        | K::Infobackground
        | K::Menu
        | K::Scrollbar
        | K::Window => Provider::Window,
        K::Canvastext | K::Captiontext | K::Infotext | K::Menutext | K::Windowtext => {
            Provider::WindowText
        }
        _ => return None,
    })
}

/// Ветки `DefaultSystemColor`, до которых доходит `SystemColorFromColorProvider` (`default`), с
/// постоянными значениями.
fn default_color(id: ValueId, dark: bool) -> Option<Rgba> {
    use ValueId as K;
    let scheme = |light, dark_value| if dark { dark_value } else { light };
    Some(rgb(match id {
        K::Selecteditem | K::InternalActiveListBoxSelection => scheme(0xFF1967D2, 0xFF99C8FF),
        K::Selecteditemtext | K::InternalActiveListBoxSelectionText => scheme(0xFFFFFFFF, 0xFF3B3B3B),
        K::InternalInactiveListBoxSelection => scheme(0xFFC8C8C8, 0x4D3B3B3B),
        K::InternalInactiveListBoxSelectionText => 0xFF323232,
        // `InactiveCaptionText` — устаревший, как `GrayText`.
        K::Inactivecaptiontext => 0xFF808080,
        K::Accentcolor => 0xFF0075FF,
        // Порог `GetAccentColorText` (яркость <= 128) при яркости 0–1 выполнен всегда.
        K::Accentcolortext => 0xFFFFFFFF,
        K::Mark => 0xFFFFFF00,
        K::Marktext => 0xFF000000,
        K::InternalSpellingErrorColor => 0xFFFF0000,
        K::InternalGrammarErrorColor => 0xFFC0C0C0,
        // Вне режима принудительных цветов: поиск — жёлтый, текущий — оранжевый, текст — чёрный.
        K::InternalSearchColor => 0xFFFFFF00,
        K::InternalCurrentSearchColor => 0xFFFF9632,
        K::InternalSearchTextColor | K::InternalCurrentSearchTextColor => 0xFF000000,
        _ => return None,
    }))
}

/// Цвет слова `id` из темы ОС; `None` — тема его не задаёт.
pub(crate) fn theme_color(id: ValueId, theme: &ThemeColors) -> Option<Rgba> {
    Some(match provider_of(id)? {
        Provider::ActiveText => theme.active_text,
        Provider::BtnFace => theme.button_face,
        Provider::GrayText => theme.gray_text,
        Provider::LinkText => theme.link_text,
        Provider::VisitedText => theme.visited_text,
        Provider::BtnText | Provider::Field | Provider::FieldText | Provider::Window | Provider::WindowText => return None,
    })
}

/// `LayoutTheme::SystemColor` без темы ОС для слова `id` в светлой (`dark == false`) или тёмной схеме;
/// `None` — не системный цвет, `Highlight` или `HighlightText`.
pub(crate) fn system_color(id: ValueId, dark: bool) -> Option<Rgba> {
    match provider_of(id) {
        Some(p) => {
            let (light, dark_value) = p.argb();
            Some(rgb(if dark { dark_value } else { light }))
        }
        None => default_color(id, dark),
    }
}

/// Цвет системного слова без поставщика цветов, светлая схема (`LayoutTheme::DefaultSystemColor`):
/// `OffscreenCanvas` и остановки градиента холста. Рамки здесь серые, а выделение —
/// `ActiveSelectionBackgroundColor` движка, а не ОС. `None` — не системное слово
/// (`IsSystemColorIncludingDeprecated`; `AccentColor` — без `CSSAccentColorKeyword`).
pub fn default_word(id: ValueId) -> Option<Rgba> {
    match id {
        ValueId::Accentcolor | ValueId::Accentcolortext => None,
        ValueId::Highlight => Some(Rgba { a: 0.8, ..rgb(0xFF00_41C6) }),
        ValueId::Highlighttext => Some(rgb(0xFFFF_FFFF)),
        ValueId::Buttontext => system_color(id, false),
        _ if provider_of(id) == Some(Provider::BtnText) => Some(rgb(0xFF76_7676)),
        _ => system_color(id, false),
    }
}

/// Свойство со значением `<color>` (в Blink — с методом `ColorIncludingFallback`,
/// css_properties.json5) или с цветом в списке (`accent-color`, `scrollbar-color`, тени).
pub(crate) fn color_valued(p: PropertyId) -> bool {
    use PropertyId::*;
    matches!(
        p,
        Color
            | BackgroundColor
            | BorderTopColor
            | BorderRightColor
            | BorderBottomColor
            | BorderLeftColor
            | OutlineColor
            | TextDecorationColor
            | TextEmphasisColor
            | ColumnRuleColor
            | RowRuleColor
            | FloodColor
            | LightingColor
            | StopColor
            | WebkitTextFillColor
            | WebkitTextStrokeColor
            | WebkitTapHighlightColor
            | CaretColor
            | AccentColor
            | Fill
            | Stroke
            | ScrollbarColor
            | BoxShadow
            | TextShadow
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: ValueId, dark: bool) -> String {
        css::Value::Color(system_color(id, dark).unwrap()).css_text()
    }

    /// Значения Chrome linux headless (`getComputedStyle(el).color` со словом).
    #[test]
    fn system_colors() {
        assert_eq!(text(ValueId::Menu, false), "rgb(255, 255, 255)");
        assert_eq!(text(ValueId::Menu, true), "rgb(18, 18, 18)");
        assert_eq!(text(ValueId::Buttonface, false), "rgb(239, 239, 239)");
        assert_eq!(text(ValueId::Threedface, true), "rgb(107, 107, 107)");
        assert_eq!(text(ValueId::Buttonborder, false), "rgb(0, 0, 0)");
        assert_eq!(text(ValueId::Threedshadow, true), "rgb(255, 255, 255)");
        assert_eq!(text(ValueId::Activecaption, true), "rgb(18, 18, 18)");
        assert_eq!(
            text(ValueId::Inactivecaptiontext, true),
            "rgb(128, 128, 128)"
        );
        assert_eq!(text(ValueId::Mark, true), "rgb(255, 255, 0)");
        assert_eq!(text(ValueId::Field, true), "rgb(59, 59, 59)");
        assert_eq!(text(ValueId::Graytext, true), "rgb(128, 128, 128)");
        assert_eq!(text(ValueId::Visitedtext, false), "rgb(85, 26, 139)");
        assert_eq!(text(ValueId::Linktext, true), "rgb(158, 158, 255)");
        assert_eq!(text(ValueId::Accentcolor, true), "rgb(0, 117, 255)");
        assert_eq!(text(ValueId::Accentcolortext, false), "rgb(255, 255, 255)");
        assert_eq!(text(ValueId::Selecteditem, false), "rgb(25, 103, 210)");
        assert_eq!(text(ValueId::Selecteditem, true), "rgb(153, 200, 255)");
        assert_eq!(text(ValueId::Selecteditemtext, false), "rgb(255, 255, 255)");
        assert_eq!(text(ValueId::Selecteditemtext, true), "rgb(59, 59, 59)");
        assert_eq!(system_color(ValueId::Red, false), None);
    }

    /// Слова в светлой и тёмной схеме, `getComputedStyle` Chrome 157.0.8103.78: все — Linux,
    /// зависящие от `LayoutTheme` — Windows.
    #[test]
    fn words_as_chrome() {
        let linux = include_str!("../tests/style/data/system_words.tsv");
        let windows = include_str!("../tests/style/data/system_words_windows.tsv");
        let mut unknown = Vec::new();
        for line in linux.lines().chain(windows.lines()) {
            let [word, light, dark] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
            let id = ValueId::from_name(word).unwrap();
            if system_color(id, false).is_none() {
                unknown.push(word);
                continue;
            }
            assert_eq!((text(id, false).as_str(), text(id, true).as_str()), (light, dark), "{word}");
        }
        assert_eq!(unknown, ["highlight", "highlighttext"]);
    }

    /// `OffscreenCanvas` Chrome 157 (Windows): `fillStyle = слово`.
    #[test]
    fn default_words_as_chrome() {
        let text = |id| default_word(id).map(|c| css::Value::Color(c).css_text());
        for line in include_str!("../tests/style/data/offscreen_words.tsv").lines() {
            let (word, color) = line.split_once('\t').unwrap();
            let want = (color != "-").then(|| color.to_owned());
            assert_eq!(text(ValueId::from_name(word).unwrap()), want, "{word}");
        }
    }

    /// Слова-цвета без цвета перечислены поимённо: новое слово сюда не попадёт незаметно.
    #[test]
    fn unknown_words() {
        let unknown: Vec<_> = ValueId::all()
            .filter(|id| css::is_color_keyword(*id) && *id != ValueId::Currentcolor)
            .filter(|id| css::named_color(*id).is_none() && !crate::link_colors::is_document_color(*id))
            .filter(|id| system_color(*id, false).is_none() || system_color(*id, true).is_none())
            .map(ValueId::name)
            .collect();
        assert_eq!(unknown, Vec::<&str>::new());
    }
}
