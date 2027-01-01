//! Модель поведения пользователя (ADR 015, 016): намерение -> расписание сырых событий.
//! Без зависимости от движка; весь шум — из зерна сессии.
#![forbid(unsafe_code)]

mod actor;
pub mod bounds;
mod chain;
mod click;
mod drag;
mod geom;
mod keymap;
mod math;
mod persona;
mod pointer;
mod rng;
mod schedule;
mod scroll;
mod typing;

pub use actor::{ActionError, Actor, Geometry};
pub use chain::{ChainContext, DomEvent, expected_chain};
pub use click::{ClickKind, ClickOptions, click_point, plan_click};
pub use drag::plan_drag;
pub use geom::{Point, Rect};
pub use keymap::{KeyStroke, stroke_for};
pub use persona::{Device, Environment, InputSettings, Mode, Persona, Platform};
pub use pointer::plan_move;
pub use rng::Rng;
pub use schedule::{
    Button, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, RawEvent, RawKind, Schedule, button_mask,
};
pub use scroll::plan_scroll;
pub use typing::{TypingOptions, plan_typing, typed_text, typed_text_on};
