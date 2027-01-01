//! Единый разборщик URL с поведением Chrome 157: перенос `//url`
//! (разбор, канонизация, относительные ссылки, хост) и слоя Blink
//! (`KURL`, `URLUtils`, `SecurityOrigin`). Ошибки Chrome воспроизводятся.

#![forbid(unsafe_code)]

mod canon;
mod host;
mod kurl;
mod message;
mod origin;
mod parse;
mod relative;
pub mod url_utils;
mod util;

pub use kurl::Url;
pub use message::{userinfo, without_userinfo};
pub use origin::Origin;
pub use util::{SchemeType, default_port_for_scheme, is_standard, standard_scheme_type};
