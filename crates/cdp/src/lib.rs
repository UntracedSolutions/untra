//! Сервер CDP (ADR 055): HTTP `/json/*`, WebSocket `/devtools/browser/<id>`, диспетчер Browser/Target.
#![forbid(unsafe_code)]

mod dispatch;
mod handoff;
mod held;
mod http;
mod ids;
mod human;
mod hub;
#[rustfmt::skip]
#[allow(clippy::all, dead_code)]
pub mod protocol;
mod server;
mod types;
mod ws;

pub use dispatch::Connection;
pub use handoff::Handoff;
pub use human::HumanInput;
pub use ids::{random_browser_id, random_target_id};
pub use hub::{Events, Hub, QUEUE, QUEUE_BYTES, TargetEvent};
pub use server::Server;
pub use types::{Backend, CdpError, Config, PageReply, TargetInfo};
