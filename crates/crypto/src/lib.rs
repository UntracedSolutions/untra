//! Слой алгоритмов SubtleCrypto без привязки к DOM (Chrome 157). Описание — `SPEC.md`.
#![forbid(unsafe_code)]

mod aes;
mod ec;
pub mod error;
mod hash;
mod jwk;
mod keys;
mod okp;
mod ops;
mod rsa_;
mod types;

pub use error::{Error, ErrorKind, Result};
pub use hash::digest;
pub use keys::{export_key, generate_key, import_key};
pub use ops::{
    decrypt, derive_bits, derive_key, encrypt, key_length, sign, unwrap_bytes, verify, wrap_bytes,
};
pub use types::*;
