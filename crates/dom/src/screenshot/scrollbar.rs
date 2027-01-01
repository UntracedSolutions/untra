//! Полосы прокрутки: цвета темы Chrome и стрелки — по профилю.

use untra_gfx::{FontQuery, Item, Rgba, ScrollArrows, ScrollAxis, Scrollbars};
use untra_layout::{GfxText, PaintScrollbars, ScrollbarAxis};
use untra_profile::types::ColorScheme;
use untra_profile::Profile;

use super::{rect, rgba};

/// Шрифт стрелок (native_theme_fluent.cc `kFluentScrollbarFont`): есть в Windows 11, в Windows 10
/// и Linux — нет.
const ARROW_FONT: &str = "Segoe Fluent Icons";

/// Тема полос: чем рисуются стрелки, тёмная ли схема системы.
pub(crate) struct Theme<'f> {
    arrows: ScrollArrows<'f>,
    system_dark: bool,
}

impl<'f> Theme<'f> {
    /// Тема профиля.
    pub(crate) fn new(profile: &Profile, text: Option<&'f GfxText>) -> Theme<'f> {
        let arrows = if profile.fonts.families.iter().any(|f| f == ARROW_FONT) {
            let query = FontQuery { families: &[ARROW_FONT], size_px: 9.0, weight: 400, italic: false };
            ScrollArrows::Icons(text.and_then(|t| t.fonts().font(&query)))
        } else {
            ScrollArrows::Triangle
        };
        let own = profile.features.media_queries.prefers_color_scheme;
        let preferred = crate::emulation::current().media.color_scheme.unwrap_or(own);
        Theme { arrows, system_dark: own == ColorScheme::Dark && preferred == ColorScheme::Dark }
    }

    /// Команда полос; `shift` — как у остальных команд. Цвета темы — native_theme_fluent.cc
    /// (`kScrollbarTrack`, `kScrollbarThumb`), светлой и тёмной схемы.
    pub(super) fn item(&self, b: &PaintScrollbars, shift: (f32, f32)) -> Item<'f> {
        let dark = b.dark || (b.system_scheme && self.system_dark);
        let gray = |v: u8| Rgba::new(v, v, v, 255);
        let (thumb, track) = match b.colors {
            Some((thumb, track)) => (rgba(thumb), rgba(track)),
            None if dark => (gray(0x9f), gray(0x2c)),
            None => (gray(0x8b), gray(0xfc)),
        };
        let axis = |a: ScrollbarAxis| ScrollAxis { total: a.total.to_f32(), position: a.position as f32 };
        let w = b.border;
        Item::Scrollbars(Box::new(Scrollbars {
            border_box: rect(b.border_box, shift),
            border: [w.top, w.right, w.bottom, w.left].map(|v| v.to_f32()),
            left: b.left,
            horizontal: b.horizontal.map(axis),
            vertical: b.vertical.map(axis),
            thin: b.thin,
            thumb,
            track,
            arrows: self.arrows.clone(),
            resizer: b.resizer,
            corner: b.corner,
        }))
    }
}
