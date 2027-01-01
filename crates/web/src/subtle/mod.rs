//! `SubtleCrypto` и `CryptoKey` поверх `untra-crypto` (WebCrypto; Blink `modules/crypto/`).
//!
//! - `normalize` — разбор `AlgorithmIdentifier` как `normalize_algorithm.cc` (без V8, на трейте `Dict`);
//! - `ops` — порядок проверок `subtle_crypto.cc` и вызовы `untra_crypto`;
//! - `js` — типы страницы: `SubtleCrypto`, `CryptoKey`, чтение объектов и сборка результатов.

mod js;
mod normalize;
mod ops;

pub use js::{AlgorithmIdentifier, CryptoKey, ExportedKey, GeneratedKey, KeyDataArg, SubtleCrypto};

#[cfg(test)]
mod tests;
