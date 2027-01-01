//! Общие типы: хеши, кривые, назначения, алгоритмы, ключ, JWK.

use crate::error::{Error, Result};
use zeroize::Zeroize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    /// Имя по WebCrypto (`SHA-256`).
    pub fn name(self) -> &'static str {
        match self {
            Hash::Sha1 => "SHA-1",
            Hash::Sha256 => "SHA-256",
            Hash::Sha384 => "SHA-384",
            Hash::Sha512 => "SHA-512",
        }
    }
    /// Разбор имени без учёта регистра (как нормализация алгоритмов Blink).
    pub fn from_name(s: &str) -> Option<Hash> {
        [Hash::Sha1, Hash::Sha256, Hash::Sha384, Hash::Sha512]
            .into_iter()
            .find(|h| h.name().eq_ignore_ascii_case(s))
    }
    pub fn output_len(self) -> usize {
        match self {
            Hash::Sha1 => 20,
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }
    /// Размер блока, байт (длина ключа HMAC по умолчанию).
    pub fn block_len(self) -> usize {
        match self {
            Hash::Sha1 | Hash::Sha256 => 64,
            Hash::Sha384 | Hash::Sha512 => 128,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
    P521,
}

impl Curve {
    pub fn name(self) -> &'static str {
        match self {
            Curve::P256 => "P-256",
            Curve::P384 => "P-384",
            Curve::P521 => "P-521",
        }
    }
    pub fn from_name(s: &str) -> Option<Curve> {
        [Curve::P256, Curve::P384, Curve::P521].into_iter().find(|c| c.name() == s)
    }
    /// Размер координаты и скаляра, байт.
    pub fn field_len(self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
            Curve::P521 => 66,
        }
    }
}

/// Назначение ключа; порядок — порядок `CryptoKey.usages` в Chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Usage {
    Encrypt,
    Decrypt,
    Sign,
    Verify,
    DeriveKey,
    DeriveBits,
    WrapKey,
    UnwrapKey,
}

impl Usage {
    pub fn name(self) -> &'static str {
        match self {
            Usage::Encrypt => "encrypt",
            Usage::Decrypt => "decrypt",
            Usage::Sign => "sign",
            Usage::Verify => "verify",
            Usage::DeriveKey => "deriveKey",
            Usage::DeriveBits => "deriveBits",
            Usage::WrapKey => "wrapKey",
            Usage::UnwrapKey => "unwrapKey",
        }
    }
    pub fn from_name(s: &str) -> Option<Usage> {
        use Usage::*;
        [Encrypt, Decrypt, Sign, Verify, DeriveKey, DeriveBits, WrapKey, UnwrapKey]
            .into_iter()
            .find(|u| u.name() == s)
    }
}

/// Упорядочивает и убирает повторы (порядок Chrome).
pub(crate) fn normalize_usages(usages: &[Usage]) -> Vec<Usage> {
    let mut v = usages.to_vec();
    v.sort();
    v.dedup();
    v
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyType {
    Public,
    Private,
    Secret,
}

impl KeyType {
    pub fn name(self) -> &'static str {
        match self {
            KeyType::Public => "public",
            KeyType::Private => "private",
            KeyType::Secret => "secret",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFormat {
    Raw,
    Pkcs8,
    Spki,
    Jwk,
}

impl KeyFormat {
    pub fn from_name(s: &str) -> Option<KeyFormat> {
        match s {
            "raw" => Some(KeyFormat::Raw),
            "pkcs8" => Some(KeyFormat::Pkcs8),
            "spki" => Some(KeyFormat::Spki),
            "jwk" => Some(KeyFormat::Jwk),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AesMode {
    Cbc,
    Ctr,
    Gcm,
    Kw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsaKind {
    /// RSASSA-PKCS1-v1_5
    Pkcs1v15,
    /// RSA-PSS
    Pss,
    /// RSA-OAEP
    Oaep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EcKind {
    Ecdsa,
    Ecdh,
}

/// Нормализованный алгоритм: параметры `importKey`/`generateKey` и `CryptoKey.algorithm`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Algorithm {
    /// `length` — биты ключа; при импорте игнорируется (берётся из данных).
    Aes { mode: AesMode, length: u32 },
    /// `length` — биты; `None` — по умолчанию (генерация) или длина данных (импорт).
    Hmac { hash: Hash, length: Option<u32> },
    /// `modulus_length` и `public_exponent` (big-endian) нужны только при генерации.
    Rsa { kind: RsaKind, hash: Hash, modulus_length: u32, public_exponent: Vec<u8> },
    Ec { kind: EcKind, curve: Curve },
    Ed25519,
    X25519,
    Hkdf,
    Pbkdf2,
}

impl Algorithm {
    /// Имя алгоритма по WebCrypto.
    pub fn name(&self) -> &'static str {
        match self {
            Algorithm::Aes { mode: AesMode::Cbc, .. } => "AES-CBC",
            Algorithm::Aes { mode: AesMode::Ctr, .. } => "AES-CTR",
            Algorithm::Aes { mode: AesMode::Gcm, .. } => "AES-GCM",
            Algorithm::Aes { mode: AesMode::Kw, .. } => "AES-KW",
            Algorithm::Hmac { .. } => "HMAC",
            Algorithm::Rsa { kind: RsaKind::Pkcs1v15, .. } => "RSASSA-PKCS1-v1_5",
            Algorithm::Rsa { kind: RsaKind::Pss, .. } => "RSA-PSS",
            Algorithm::Rsa { kind: RsaKind::Oaep, .. } => "RSA-OAEP",
            Algorithm::Ec { kind: EcKind::Ecdsa, .. } => "ECDSA",
            Algorithm::Ec { kind: EcKind::Ecdh, .. } => "ECDH",
            Algorithm::Ed25519 => "Ed25519",
            Algorithm::X25519 => "X25519",
            Algorithm::Hkdf => "HKDF",
            Algorithm::Pbkdf2 => "PBKDF2",
        }
    }
}

/// Материал ключа; секреты обнуляются при удалении.
#[derive(Clone)]
pub(crate) enum Material {
    Secret(Vec<u8>),
    RsaPrivate(Box<rsa::RsaPrivateKey>),
    RsaPublic(rsa::RsaPublicKey),
    EcPrivate { d: Vec<u8>, q: Vec<u8> },
    /// SEC1 несжатая точка.
    EcPublic(Vec<u8>),
    OkpPrivate { seed: [u8; 32], public: [u8; 32] },
    OkpPublic([u8; 32]),
}

impl Drop for Material {
    fn drop(&mut self) {
        match self {
            Material::Secret(v) => v.zeroize(),
            Material::EcPrivate { d, .. } => d.zeroize(),
            Material::OkpPrivate { seed, .. } => seed.zeroize(),
            _ => {}
        }
    }
}

/// `CryptoKey` без привязки к DOM.
#[derive(Clone)]
pub struct CryptoKey {
    pub(crate) algorithm: Algorithm,
    pub(crate) key_type: KeyType,
    pub(crate) extractable: bool,
    pub(crate) usages: Vec<Usage>,
    pub(crate) material: Material,
}

impl CryptoKey {
    pub fn algorithm(&self) -> &Algorithm {
        &self.algorithm
    }
    pub fn key_type(&self) -> KeyType {
        self.key_type
    }
    pub fn extractable(&self) -> bool {
        self.extractable
    }
    /// Назначения в порядке Chrome.
    pub fn usages(&self) -> &[Usage] {
        &self.usages
    }
    pub(crate) fn require(&self, usage: Usage) -> Result<()> {
        if self.usages.contains(&usage) { Ok(()) } else { Err(Error::KeyUsageDenied) }
    }
}

impl std::fmt::Debug for CryptoKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CryptoKey")
            .field("algorithm", &self.algorithm)
            .field("type", &self.key_type)
            .field("extractable", &self.extractable)
            .field("usages", &self.usages)
            .finish_non_exhaustive()
    }
}

/// `JsonWebKey`. Значения `k`, `x`, `n` … — base64url без дополнения, как в словаре.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Jwk {
    pub kty: Option<String>,
    pub use_: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub alg: Option<String>,
    pub ext: Option<bool>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub y: Option<String>,
    pub d: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
    pub p: Option<String>,
    pub q: Option<String>,
    pub dp: Option<String>,
    pub dq: Option<String>,
    pub qi: Option<String>,
    pub k: Option<String>,
}

/// Данные для `importKey`; формат определяется вариантом.
#[derive(Clone, Debug)]
pub enum KeyData {
    Raw(Vec<u8>),
    Pkcs8(Vec<u8>),
    Spki(Vec<u8>),
    Jwk(Box<Jwk>),
}

impl KeyData {
    pub fn format(&self) -> KeyFormat {
        match self {
            KeyData::Raw(_) => KeyFormat::Raw,
            KeyData::Pkcs8(_) => KeyFormat::Pkcs8,
            KeyData::Spki(_) => KeyFormat::Spki,
            KeyData::Jwk(_) => KeyFormat::Jwk,
        }
    }
}

/// Результат `exportKey`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exported {
    Bytes(Vec<u8>),
    Jwk(Box<Jwk>),
}

/// Результат `generateKey`.
#[derive(Debug)]
pub enum Generated {
    Key(Box<CryptoKey>),
    Pair { public_key: Box<CryptoKey>, private_key: Box<CryptoKey> },
}

/// Параметры операций `sign`/`verify`/`encrypt`/`decrypt`/`deriveBits`/`wrapKey`.
pub enum OpParams<'a> {
    AesCbc { iv: &'a [u8] },
    AesCtr { counter: &'a [u8], length: u32 },
    /// `tag_length` — биты, по умолчанию 128.
    AesGcm { iv: &'a [u8], additional_data: Option<&'a [u8]>, tag_length: Option<u32> },
    AesKw,
    Hmac,
    RsaSsaPkcs1v15,
    RsaPss { salt_length: u32 },
    RsaOaep { label: Option<&'a [u8]> },
    Ecdsa { hash: Hash },
    Ed25519,
    Ecdh { public: &'a CryptoKey },
    X25519 { public: &'a CryptoKey },
    Hkdf { hash: Hash, salt: &'a [u8], info: &'a [u8] },
    Pbkdf2 { hash: Hash, salt: &'a [u8], iterations: u32 },
}
