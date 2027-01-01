//! Каскад и вычисленные значения (ADR 040): `ComputedStyle` из групп полей Blink, начальный
//! стиль, наследование, каскад CSS Cascade 5 по таблицам `css` (`@media`, `@import`, слои,
//! вложенность), сериализация `getComputedStyle`.
//! Цепочка стилей: `page` → `dom` → `layout` → `style` → `css`.
#![forbid(unsafe_code)]

extern crate untra_css as css;

mod calc;
mod cascade;
mod color;
mod color_scheme;
mod color_value;
mod computed;
mod container;
mod diff;
mod font;
mod font_faces;
mod grid;
mod groups;
mod hash_order;
mod interpolate;
mod invalidation;
mod link_colors;
mod logical;
pub mod matrix;
mod pseudo;
mod registered;
mod rules;
mod scope;
mod selector_filter;
mod shared;
mod shorthands;
mod state;
mod svg;
mod system_color;
mod theme;
mod ua;
mod values;
mod vars;

pub use cascade::{Change, StyleTree, Styles, recalc_count_for_testing, shared_count_for_testing};
pub use container::container_axes;
pub use color_scheme::ColorSchemeFlags;
pub use color_value::{paint_color, part_color, page_word, used_color};
pub use system_color::default_word;
pub use computed::{
    ComputedStyle, computed_custom_text, computed_text, computed_text_with, initial_value,
};
pub use diff::StyleDifference;
pub use font_faces::FontFaceEntry;
pub use interpolate::{
    AnimatedDecl, AnimatedProp, AnimationOrigin, Composite, animate, animation_affecting, interpolable,
};
pub use invalidation::{DomState, Reach};
pub use link_colors::{LinkColors, SelectionColors, ThemeColors};
pub use logical::is_logical;
pub use pseudo::{Pseudo, ScrollbarPart, ScrollbarPseudo, ScrollbarState};
pub use registered::Registration;
pub use rules::{Imported, Origin, StyleSheet};
pub use state::UserState;
pub use ua::load_user_agent_sheet;
pub use values::{FontMetricsFn, FontSettings, FontUnitMetrics, Media, SystemFont, initial_font_sizes};
