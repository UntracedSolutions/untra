//! Нормализация `AlgorithmIdentifier` (WebCrypto §18.4; Blink `modules/crypto/normalize_algorithm.cc`):
//! имя без учёта регистра ASCII, таблица «алгоритм × операция → тип параметров», разбор параметров
//! в порядке Blink и тексты ошибок с путём (`ErrorContext`). Объект страницы читается через [`Dict`]:
//! разбор не знает V8 и проверяется на подставном словаре.

use untra_crypto::{CryptoKey, Curve, Hash};

/// Ошибка нормализации: `TypeError`, `DOMException` или исключение чтения свойства.
#[derive(Debug, PartialEq)]
pub enum Fail<T> {
    Type(String),
    Dom(&'static str, String),
    Thrown(T),
}

/// Свойства словаря параметров. `None` — свойства нет (`undefined`, как `Dictionary::Get` Blink).
pub trait Dict<C>: Sized {
    type Thrown;
    /// `Some(Some(байты))` — `ArrayBuffer` или представление; `Some(None)` — иное значение.
    /// Недопустимая память буфера — `Fail::Type` без пути `ErrorContext`.
    fn bytes(&self, cx: &mut C, name: &str) -> Result<Option<Option<Vec<u8>>>, Fail<Self::Thrown>>;
    /// Значение — `Uint8Array` (иначе `None`, как «нет»); недопустимая память — как у `bytes`.
    fn uint8_array(&self, cx: &mut C, name: &str) -> Result<Option<Vec<u8>>, Fail<Self::Thrown>>;
    /// `NumberValue`: NaN, если преобразование не удалось.
    fn number(&self, cx: &mut C, name: &str) -> Result<Option<f64>, Self::Thrown>;
    /// `Get<IDLString>`: `ToString` любого значения.
    fn string(&self, cx: &mut C, name: &str) -> Result<Option<String>, Self::Thrown>;
    /// Значение — объект (`Dictionary::IsObject`).
    fn object(&self, cx: &mut C, name: &str) -> Result<Option<Self>, Self::Thrown>;
    /// `Some(Some(ключ))` — `CryptoKey`; `Some(None)` — иное значение.
    fn key(&self, cx: &mut C, name: &str) -> Result<Option<Option<CryptoKey>>, Self::Thrown>;
}

/// `AlgorithmIdentifier`: строка или объект со свойством `name`.
pub enum Identifier<D> {
    Name(String),
    Object(D),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Encrypt,
    Decrypt,
    Sign,
    Verify,
    Digest,
    GenerateKey,
    ImportKey,
    ExportKey,
    GetKeyLength,
    DeriveBits,
    WrapKey,
    UnwrapKey,
}

impl Op {
    fn name(self) -> &'static str {
        match self {
            Op::Encrypt => "encrypt",
            Op::Decrypt => "decrypt",
            Op::Sign => "sign",
            Op::Verify => "verify",
            Op::Digest => "digest",
            Op::GenerateKey => "generateKey",
            Op::ImportKey => "importKey",
            Op::ExportKey => "exportKey",
            Op::GetKeyLength => "get key length",
            Op::DeriveBits => "deriveBits",
            Op::WrapKey => "wrapKey",
            Op::UnwrapKey => "unwrapKey",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Id {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    Hmac,
    AesCbc,
    AesCtr,
    AesGcm,
    AesKw,
    RsaSsaPkcs1v15,
    RsaPss,
    RsaOaep,
    Ecdsa,
    Ecdh,
    Ed25519,
    X25519,
    Hkdf,
    Pbkdf2,
}

impl Id {
    /// Имя алгоритма в `WebCryptoAlgorithmInfo` (то, что видит страница в `key.algorithm.name`).
    pub fn name(self) -> &'static str {
        match self {
            Id::Sha1 => "SHA-1",
            Id::Sha256 => "SHA-256",
            Id::Sha384 => "SHA-384",
            Id::Sha512 => "SHA-512",
            Id::Hmac => "HMAC",
            Id::AesCbc => "AES-CBC",
            Id::AesCtr => "AES-CTR",
            Id::AesGcm => "AES-GCM",
            Id::AesKw => "AES-KW",
            Id::RsaSsaPkcs1v15 => "RSASSA-PKCS1-v1_5",
            Id::RsaPss => "RSA-PSS",
            Id::RsaOaep => "RSA-OAEP",
            Id::Ecdsa => "ECDSA",
            Id::Ecdh => "ECDH",
            Id::Ed25519 => "Ed25519",
            Id::X25519 => "X25519",
            Id::Hkdf => "HKDF",
            Id::Pbkdf2 => "PBKDF2",
        }
    }

    fn lookup(name: &str) -> Option<Id> {
        use Id::*;
        [
            Sha1, Sha256, Sha384, Sha512, Hmac, AesCbc, AesCtr, AesGcm, AesKw, RsaSsaPkcs1v15, RsaPss, RsaOaep, Ecdsa,
            Ecdh, Ed25519, X25519, Hkdf, Pbkdf2,
        ]
        .into_iter()
        .find(|id| id.name().eq_ignore_ascii_case(name))
    }

    pub fn hash(self) -> Option<Hash> {
        match self {
            Id::Sha1 => Some(Hash::Sha1),
            Id::Sha256 => Some(Hash::Sha256),
            Id::Sha384 => Some(Hash::Sha384),
            Id::Sha512 => Some(Hash::Sha512),
            _ => None,
        }
    }
}

/// Тип параметров (`WebCryptoAlgorithmParamsType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    None,
    AesCbc,
    AesKeyGen,
    HmacImport,
    HmacKeyGen,
    RsaKeyGen,
    RsaImport,
    AesCtr,
    Aead,
    RsaOaep,
    RsaPss,
    Ecdsa,
    EcKeyGen,
    EcImport,
    EcdhDerive,
    AesDerived,
    Hkdf,
    Pbkdf2,
}

/// Таблица `operation_to_params_type` (`None` в ответе — операция не определена).
fn kind(id: Id, op: Op) -> Option<Kind> {
    use Id::*;
    use Op::*;
    let k = match (id, op) {
        (Sha1 | Sha256 | Sha384 | Sha512, Digest) => Kind::None,
        (Hmac, Sign | Verify | ExportKey) => Kind::None,
        (Hmac, GenerateKey) => Kind::HmacKeyGen,
        (Hmac, ImportKey | GetKeyLength) => Kind::HmacImport,
        (AesCbc | AesCtr | AesGcm, Encrypt | Decrypt | WrapKey | UnwrapKey) => match id {
            AesCbc => Kind::AesCbc,
            AesCtr => Kind::AesCtr,
            _ => Kind::Aead,
        },
        (AesKw, WrapKey | UnwrapKey) => Kind::None,
        (AesCbc | AesCtr | AesGcm | AesKw, GenerateKey) => Kind::AesKeyGen,
        (AesCbc | AesCtr | AesGcm | AesKw, ImportKey | ExportKey) => Kind::None,
        (AesCbc | AesCtr | AesGcm | AesKw, GetKeyLength) => Kind::AesDerived,
        (RsaSsaPkcs1v15, Sign | Verify | ExportKey) => Kind::None,
        (RsaPss, Sign | Verify) => Kind::RsaPss,
        (RsaPss, ExportKey) => Kind::None,
        (RsaOaep, Encrypt | Decrypt | WrapKey | UnwrapKey) => Kind::RsaOaep,
        (RsaOaep, ExportKey) => Kind::None,
        (RsaSsaPkcs1v15 | RsaPss | RsaOaep, GenerateKey) => Kind::RsaKeyGen,
        (RsaSsaPkcs1v15 | RsaPss | RsaOaep, ImportKey) => Kind::RsaImport,
        (Ecdsa, Sign | Verify) => Kind::Ecdsa,
        (Ecdsa | Ecdh, GenerateKey) => Kind::EcKeyGen,
        (Ecdsa | Ecdh, ImportKey) => Kind::EcImport,
        (Ecdsa | Ecdh, ExportKey) => Kind::None,
        (Ecdh | X25519, DeriveBits) => Kind::EcdhDerive,
        (Ed25519, Sign | Verify | GenerateKey | ImportKey | ExportKey) => Kind::None,
        (X25519, GenerateKey | ImportKey | ExportKey) => Kind::None,
        (Hkdf, DeriveBits) => Kind::Hkdf,
        (Pbkdf2, DeriveBits) => Kind::Pbkdf2,
        (Hkdf | Pbkdf2, ImportKey | GetKeyLength) => Kind::None,
        _ => return None,
    };
    Some(k)
}

/// Нормализованные параметры (`WebCryptoAlgorithmParams`).
#[derive(Clone, Debug)]
pub enum Params {
    None,
    AesCbc { iv: Vec<u8> },
    AesKeyGen { length: u16 },
    Hmac { hash: Hash, length: Option<u32> },
    RsaKeyGen { hash: Hash, modulus_length: u32, public_exponent: Vec<u8> },
    RsaImport { hash: Hash },
    AesCtr { counter: Vec<u8>, length: u8 },
    Aead { iv: Vec<u8>, additional_data: Option<Vec<u8>>, tag_length: Option<u8> },
    RsaOaep { label: Option<Vec<u8>> },
    RsaPss { salt_length: u32 },
    Ecdsa { hash: Hash },
    Curve { curve: Curve },
    EcdhDerive { public: CryptoKey },
    AesDerived { length: u16 },
    Hkdf { hash: Hash, salt: Vec<u8>, info: Vec<u8> },
    Pbkdf2 { hash: Hash, salt: Vec<u8>, iterations: u32 },
}

#[derive(Clone, Debug)]
pub struct Normalized {
    pub id: Id,
    pub params: Params,
}

/// Путь ошибки (`ErrorContext`).
#[derive(Clone, Default)]
struct Ctx(Vec<&'static str>);

impl Ctx {
    fn with(&self, a: &'static str) -> Ctx {
        let mut v = self.clone();
        v.0.push(a);
        v
    }
    fn msg(&self, tail: &[&str]) -> String {
        let mut parts: Vec<&str> = self.0.clone();
        parts.extend_from_slice(tail);
        parts.join(": ")
    }
}

type R<X, T> = Result<X, Fail<T>>;

fn type_error<X, T>(ctx: &Ctx, tail: &[&str]) -> R<X, T> {
    Err(Fail::Type(ctx.msg(tail)))
}

fn thrown<X, T>(r: Result<X, T>) -> R<X, T> {
    r.map_err(Fail::Thrown)
}

/// `GetOptionalBufferSource`.
fn opt_bytes<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, ctx: &Ctx, p: &'static str) -> R<Option<Vec<u8>>, D::Thrown> {
    let Some(d) = d else { return Ok(None) };
    match d.bytes(cx, p)? {
        None => Ok(None),
        Some(Some(b)) => Ok(Some(b)),
        Some(None) => type_error(ctx, &[p, "Not a BufferSource"]),
    }
}

fn req_bytes<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, ctx: &Ctx, p: &'static str) -> R<Vec<u8>, D::Thrown> {
    match opt_bytes(d, cx, ctx, p)? {
        Some(b) => Ok(b),
        None => type_error(ctx, &[p, "Missing required property"]),
    }
}

/// `GetBigInteger`: `Uint8Array`, пустой — один нулевой байт.
fn big_integer<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, ctx: &Ctx, p: &'static str) -> R<Vec<u8>, D::Thrown> {
    let v = match d {
        Some(d) => d.uint8_array(cx, p)?,
        None => None,
    };
    match v {
        None => type_error(ctx, &[p, "Missing or not a Uint8Array"]),
        Some(b) if b.is_empty() => Ok(vec![0]),
        Some(b) => Ok(b),
    }
}

/// `GetOptionalInteger`: после `trunc` — в `[min, max]`.
fn opt_int<D: Dict<C>, C>(
    d: Option<&D>,
    cx: &mut C,
    ctx: &Ctx,
    p: &'static str,
    max: f64,
) -> R<Option<f64>, D::Thrown> {
    let Some(d) = d else { return Ok(None) };
    let Some(n) = thrown(d.number(cx, p))? else { return Ok(None) };
    if n.is_nan() {
        return type_error(ctx, &[p, "Is not a number"]);
    }
    let n = n.trunc();
    if n.is_infinite() || n < 0.0 || n > max {
        return type_error(ctx, &[p, "Outside of numeric range"]);
    }
    Ok(Some(n))
}

fn req_int<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, ctx: &Ctx, p: &'static str, max: f64) -> R<f64, D::Thrown> {
    match opt_int(d, cx, ctx, p, max)? {
        Some(n) => Ok(n),
        None => type_error(ctx, &[p, "Missing required property"]),
    }
}

const U32: f64 = 4294967295.0;

fn parse_hash<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, ctx: &Ctx) -> R<Hash, D::Thrown> {
    // `GetAlgorithmIdentifier`: объект, иначе строка (`Get` дважды, как в Blink).
    let ident = match d {
        None => None,
        Some(d) => match thrown(d.object(cx, "hash"))? {
            Some(o) => Some(Identifier::Object(o)),
            None => thrown(d.string(cx, "hash"))?.map(Identifier::Name),
        },
    };
    let Some(ident) = ident else { return type_error(ctx, &["hash", "Missing or not an AlgorithmIdentifier"]) };
    let n = parse_identifier(cx, &ident, Op::Digest, ctx.with("hash"))?;
    Ok(n.id.hash().expect("digest — только SHA"))
}

fn parse_curve<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, ctx: &Ctx) -> R<Curve, D::Thrown> {
    let s = match d {
        Some(d) => thrown(d.string(cx, "namedCurve"))?,
        None => None,
    };
    let Some(s) = s else { return type_error(ctx, &["namedCurve", "Missing or not a string"]) };
    match Curve::from_name(&s) {
        Some(c) => Ok(c),
        None => Err(Fail::Dom("NotSupportedError", ctx.msg(&["Unrecognized namedCurve"]))),
    }
}

fn parse_params<D: Dict<C>, C>(d: Option<&D>, cx: &mut C, k: Kind, ctx: &Ctx) -> R<Params, D::Thrown> {
    Ok(match k {
        Kind::None => Params::None,
        Kind::AesCbc => {
            let ctx = ctx.with("AesCbcParams");
            Params::AesCbc { iv: req_bytes(d, cx, &ctx, "iv")? }
        }
        Kind::AesKeyGen => {
            let ctx = ctx.with("AesKeyGenParams");
            Params::AesKeyGen { length: req_int(d, cx, &ctx, "length", 65535.0)? as u16 }
        }
        Kind::HmacImport | Kind::HmacKeyGen => {
            let ctx = ctx.with(if k == Kind::HmacImport { "HmacImportParams" } else { "HmacKeyGenParams" });
            let hash = parse_hash(d, cx, &ctx)?;
            let length = opt_int(d, cx, &ctx, "length", U32)?.map(|n| n as u32);
            Params::Hmac { hash, length }
        }
        Kind::RsaKeyGen => {
            let ctx = ctx.with("RsaHashedKeyGenParams");
            let modulus_length = req_int(d, cx, &ctx, "modulusLength", U32)? as u32;
            let public_exponent = big_integer(d, cx, &ctx, "publicExponent")?;
            let hash = parse_hash(d, cx, &ctx)?;
            Params::RsaKeyGen { hash, modulus_length, public_exponent }
        }
        Kind::RsaImport => {
            let ctx = ctx.with("RsaHashedImportParams");
            Params::RsaImport { hash: parse_hash(d, cx, &ctx)? }
        }
        Kind::AesCtr => {
            let ctx = ctx.with("AesCtrParams");
            let counter = req_bytes(d, cx, &ctx, "counter")?;
            let length = req_int(d, cx, &ctx, "length", 255.0)? as u8;
            Params::AesCtr { counter, length }
        }
        Kind::Aead => {
            let ctx = ctx.with("AeadParams");
            let iv = req_bytes(d, cx, &ctx, "iv")?;
            let additional_data = opt_bytes(d, cx, &ctx, "additionalData")?;
            let tag_length = opt_int(d, cx, &ctx, "tagLength", 255.0)?.map(|n| n as u8);
            Params::Aead { iv, additional_data, tag_length }
        }
        Kind::RsaOaep => {
            let ctx = ctx.with("RsaOaepParams");
            Params::RsaOaep { label: opt_bytes(d, cx, &ctx, "label")? }
        }
        Kind::RsaPss => {
            let ctx = ctx.with("RsaPssParams");
            Params::RsaPss { salt_length: req_int(d, cx, &ctx, "saltLength", U32)? as u32 }
        }
        Kind::Ecdsa => {
            let ctx = ctx.with("EcdsaParams");
            Params::Ecdsa { hash: parse_hash(d, cx, &ctx)? }
        }
        Kind::EcKeyGen | Kind::EcImport => {
            let ctx = ctx.with(if k == Kind::EcKeyGen { "EcKeyGenParams" } else { "EcKeyImportParams" });
            Params::Curve { curve: parse_curve(d, cx, &ctx)? }
        }
        Kind::EcdhDerive => {
            let ctx = ctx.with("EcdhKeyDeriveParams");
            let v = match d {
                Some(d) => thrown(d.key(cx, "public"))?,
                None => None,
            };
            match v {
                None => return type_error(&ctx, &["public", "Missing required property"]),
                Some(None) => return type_error(&ctx, &["public", "Must be a CryptoKey"]),
                Some(Some(public)) => Params::EcdhDerive { public },
            }
        }
        Kind::AesDerived => {
            let ctx = ctx.with("AesDerivedKeyParams");
            Params::AesDerived { length: req_int(d, cx, &ctx, "length", 65535.0)? as u16 }
        }
        Kind::Hkdf => {
            let ctx = ctx.with("HkdfParams");
            let hash = parse_hash(d, cx, &ctx)?;
            let salt = req_bytes(d, cx, &ctx, "salt")?;
            let info = req_bytes(d, cx, &ctx, "info")?;
            Params::Hkdf { hash, salt, info }
        }
        Kind::Pbkdf2 => {
            let ctx = ctx.with("Pbkdf2Params");
            let salt = req_bytes(d, cx, &ctx, "salt")?;
            let iterations = req_int(d, cx, &ctx, "iterations", U32)? as u32;
            let hash = parse_hash(d, cx, &ctx)?;
            Params::Pbkdf2 { hash, salt, iterations }
        }
    })
}

/// `ParseAlgorithmIdentifier` + `ParseAlgorithmDictionary`.
fn parse_identifier<D: Dict<C>, C>(cx: &mut C, ident: &Identifier<D>, op: Op, ctx: Ctx) -> R<Normalized, D::Thrown> {
    let ctx = ctx.with("Algorithm");
    let (name, dict) = match ident {
        Identifier::Name(s) => (s.clone(), None),
        Identifier::Object(o) => {
            let Some(n) = thrown(o.string(cx, "name"))? else {
                return type_error(&ctx, &["name", "Missing or not a string"]);
            };
            (n, Some(o))
        }
    };
    let Some(id) = Id::lookup(&name) else {
        return Err(Fail::Dom("NotSupportedError", ctx.msg(&["Unrecognized name"])));
    };
    // Имя `Algorithm` снимается: дальше путь — без него.
    let mut ctx = ctx;
    ctx.0.pop();
    let Some(k) = kind(id, op) else {
        let ctx = ctx.with(id.name());
        return Err(Fail::Dom("NotSupportedError", ctx.msg(&["Unsupported operation", op.name()])));
    };
    let params = parse_params(dict, cx, k, &ctx)?;
    Ok(Normalized { id, params })
}

/// `NormalizeAlgorithm`.
pub fn normalize<D: Dict<C>, C>(cx: &mut C, ident: &Identifier<D>, op: Op) -> Result<Normalized, Fail<D::Thrown>> {
    parse_identifier(cx, ident, op, Ctx::default())
}

/// Проверка «операция определена» без разбора параметров (`exportKey`: `Unsupported operation: exportKey`).
pub fn supports(id: Id, op: Op) -> bool {
    kind(id, op).is_some()
}
