//! Операции `SubtleCrypto` над нормализованными параметрами и байтами (без V8): порядок проверок
//! Blink `subtle_crypto.cc`, вычисления — `untra_crypto`. Ключи — `untra_crypto::CryptoKey`.

use super::normalize::{Fail, Id, Normalized, Op, Params, supports};
use untra_crypto::{
    AesMode, Algorithm, CryptoKey, EcKind, Error, ErrorKind, Exported, Generated, Jwk, KeyData, KeyFormat, OpParams,
    RsaKind, Usage,
};

pub fn from_crypto<T>(e: Error) -> Fail<T> {
    match e.kind() {
        ErrorKind::TypeError => Fail::Type(e.message()),
        _ => Fail::Dom(e.name(), e.message()),
    }
}

fn crypto<X, T>(r: Result<X, Error>) -> Result<X, Fail<T>> {
    r.map_err(from_crypto)
}

/// `CryptoKey::ParseFormat`: форматы `raw-*` Chrome распознаёт, но слой алгоритмов их не знает.
pub fn parse_format<T>(s: &str) -> Result<Option<KeyFormat>, Fail<T>> {
    if let Some(f) = KeyFormat::from_name(s) {
        return Ok(Some(f));
    }
    if matches!(s, "raw-public" | "raw-private" | "raw-seed" | "raw-secret") {
        return Ok(None);
    }
    Err(Fail::Type(format!("Invalid keyFormat argument: {s}")))
}

/// Разобранные `keyUsages`: поддержанные имена и признак имён `encapsulate*`/`decapsulate*`.
pub struct Usages {
    pub list: Vec<Usage>,
    pub unsupported: bool,
}

/// `CryptoKey::ParseUsageMask`: неизвестное имя — `TypeError`; имена `encapsulate*`/`decapsulate*`
/// (ML-KEM, за флагом) Blink принимает здесь, отказ — в слое алгоритма ([`check_usages`]).
pub fn parse_usages<T>(names: &[String]) -> Result<Usages, Fail<T>> {
    let mut list = Vec::new();
    let mut unsupported = false;
    for n in names {
        match Usage::from_name(n) {
            Some(u) => list.push(u),
            None if matches!(n.as_str(), "encapsulateKey" | "encapsulateBits" | "decapsulateKey" | "decapsulateBits") => {
                unsupported = true
            }
            None => return Err(Fail::Type("Invalid keyUsages argument".into())),
        }
    }
    Ok(Usages { list, unsupported })
}

/// Слой алгоритма: ни у одного алгоритма набора нет usages `encapsulate*`/`decapsulate*` — `SyntaxError`.
/// Вызывается после нормализации и `CanBeUsedForAlgorithm`, перед созданием ключа.
pub fn check_usages<T>(u: &Usages) -> Result<(), Fail<T>> {
    if u.unsupported { Err(from_crypto(Error::CreateKeyBadUsages)) } else { Ok(()) }
}

pub fn digest(n: &Normalized, data: &[u8]) -> Vec<u8> {
    untra_crypto::digest(n.id.hash().expect("digest — только SHA"), data)
}

fn aes_mode(id: Id) -> Option<AesMode> {
    Some(match id {
        Id::AesCbc => AesMode::Cbc,
        Id::AesCtr => AesMode::Ctr,
        Id::AesGcm => AesMode::Gcm,
        Id::AesKw => AesMode::Kw,
        _ => return None,
    })
}

fn rsa_kind(id: Id) -> Option<RsaKind> {
    Some(match id {
        Id::RsaSsaPkcs1v15 => RsaKind::Pkcs1v15,
        Id::RsaPss => RsaKind::Pss,
        Id::RsaOaep => RsaKind::Oaep,
        _ => return None,
    })
}

/// Алгоритм ключа из параметров `generateKey`/`importKey`/«get key length».
pub fn key_algorithm(n: &Normalized) -> Algorithm {
    match (&n.params, n.id) {
        (Params::AesKeyGen { length }, id) => Algorithm::Aes { mode: aes_mode(id).expect("AES"), length: u32::from(*length) },
        (Params::AesDerived { length }, id) => Algorithm::Aes { mode: aes_mode(id).expect("AES"), length: u32::from(*length) },
        (Params::None, id) if aes_mode(id).is_some() => Algorithm::Aes { mode: aes_mode(id).expect("AES"), length: 0 },
        (Params::Hmac { hash, length }, _) => Algorithm::Hmac { hash: *hash, length: *length },
        (Params::RsaKeyGen { hash, modulus_length, public_exponent }, id) => Algorithm::Rsa {
            kind: rsa_kind(id).expect("RSA"),
            hash: *hash,
            modulus_length: *modulus_length,
            public_exponent: public_exponent.clone(),
        },
        (Params::RsaImport { hash }, id) => Algorithm::Rsa {
            kind: rsa_kind(id).expect("RSA"),
            hash: *hash,
            modulus_length: 0,
            public_exponent: Vec::new(),
        },
        (Params::Curve { curve }, id) => {
            Algorithm::Ec { kind: if id == Id::Ecdh { EcKind::Ecdh } else { EcKind::Ecdsa }, curve: *curve }
        }
        (_, Id::Ed25519) => Algorithm::Ed25519,
        (_, Id::X25519) => Algorithm::X25519,
        (_, Id::Hkdf) => Algorithm::Hkdf,
        (_, Id::Pbkdf2) => Algorithm::Pbkdf2,
        (p, id) => unreachable!("нет алгоритма ключа: {id:?} {p:?}"),
    }
}

/// Параметры операции над ключом.
pub fn op_params(n: &Normalized) -> OpParams<'_> {
    match (&n.params, n.id) {
        (Params::AesCbc { iv }, _) => OpParams::AesCbc { iv },
        (Params::AesCtr { counter, length }, _) => OpParams::AesCtr { counter, length: u32::from(*length) },
        (Params::Aead { iv, additional_data, tag_length }, _) => OpParams::AesGcm {
            iv,
            additional_data: additional_data.as_deref(),
            tag_length: tag_length.map(u32::from),
        },
        (Params::RsaOaep { label }, _) => OpParams::RsaOaep { label: label.as_deref() },
        (Params::RsaPss { salt_length }, _) => OpParams::RsaPss { salt_length: *salt_length },
        (Params::Ecdsa { hash }, _) => OpParams::Ecdsa { hash: *hash },
        (Params::EcdhDerive { public }, Id::X25519) => OpParams::X25519 { public },
        (Params::EcdhDerive { public }, _) => OpParams::Ecdh { public },
        (Params::Hkdf { hash, salt, info }, _) => OpParams::Hkdf { hash: *hash, salt, info },
        (Params::Pbkdf2 { hash, salt, iterations }, _) => OpParams::Pbkdf2 { hash: *hash, salt, iterations: *iterations },
        (_, Id::AesKw) => OpParams::AesKw,
        (_, Id::Hmac) => OpParams::Hmac,
        (_, Id::RsaSsaPkcs1v15) => OpParams::RsaSsaPkcs1v15,
        (_, Id::Ed25519) => OpParams::Ed25519,
        (p, id) => unreachable!("нет параметров операции: {id:?} {p:?}"),
    }
}

/// `CryptoKey::CanBeUsedForAlgorithm`.
pub fn can_be_used<T>(key: &CryptoKey, n: &Normalized, usage: Usage) -> Result<(), Fail<T>> {
    if key.algorithm().name() != n.id.name() {
        return Err(from_crypto(Error::KeyAlgorithmMismatch));
    }
    if !key.usages().contains(&usage) {
        return Err(from_crypto(Error::KeyUsageDenied));
    }
    Ok(())
}

pub fn encrypt<T>(n: &Normalized, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>, Fail<T>> {
    can_be_used(key, n, Usage::Encrypt)?;
    crypto(untra_crypto::encrypt(&op_params(n), key, data))
}

pub fn decrypt<T>(n: &Normalized, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>, Fail<T>> {
    can_be_used(key, n, Usage::Decrypt)?;
    crypto(untra_crypto::decrypt(&op_params(n), key, data))
}

pub fn sign<T>(n: &Normalized, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>, Fail<T>> {
    can_be_used(key, n, Usage::Sign)?;
    crypto(untra_crypto::sign(&op_params(n), key, data))
}

pub fn verify<T>(n: &Normalized, key: &CryptoKey, signature: &[u8], data: &[u8]) -> Result<bool, Fail<T>> {
    can_be_used(key, n, Usage::Verify)?;
    crypto(untra_crypto::verify(&op_params(n), key, signature, data))
}

pub fn generate<T>(n: &Normalized, extractable: bool, usages: &[Usage]) -> Result<Generated, Fail<T>> {
    crypto(untra_crypto::generate_key(&key_algorithm(n), extractable, usages))
}

pub fn import<T>(data: &KeyData, n: &Normalized, extractable: bool, usages: &[Usage]) -> Result<CryptoKey, Fail<T>> {
    crypto(untra_crypto::import_key(data, &key_algorithm(n), extractable, usages))
}

/// Предпроверки `exportKey`/`wrapKey`: формат определён для алгоритма, ключ извлекаемый.
pub fn check_exportable<T>(key: &CryptoKey) -> Result<(), Fail<T>> {
    let id = id_of(key);
    if !supports(id, Op::ExportKey) {
        return Err(Fail::Dom("NotSupportedError", format!("{}: Unsupported operation: exportKey", id.name())));
    }
    if !key.extractable() {
        return Err(from_crypto(Error::KeyNotExtractable));
    }
    Ok(())
}

pub fn id_of(key: &CryptoKey) -> Id {
    match key.algorithm() {
        Algorithm::Aes { mode: AesMode::Cbc, .. } => Id::AesCbc,
        Algorithm::Aes { mode: AesMode::Ctr, .. } => Id::AesCtr,
        Algorithm::Aes { mode: AesMode::Gcm, .. } => Id::AesGcm,
        Algorithm::Aes { mode: AesMode::Kw, .. } => Id::AesKw,
        Algorithm::Hmac { .. } => Id::Hmac,
        Algorithm::Rsa { kind: RsaKind::Pkcs1v15, .. } => Id::RsaSsaPkcs1v15,
        Algorithm::Rsa { kind: RsaKind::Pss, .. } => Id::RsaPss,
        Algorithm::Rsa { kind: RsaKind::Oaep, .. } => Id::RsaOaep,
        Algorithm::Ec { kind: EcKind::Ecdsa, .. } => Id::Ecdsa,
        Algorithm::Ec { kind: EcKind::Ecdh, .. } => Id::Ecdh,
        Algorithm::Ed25519 => Id::Ed25519,
        Algorithm::X25519 => Id::X25519,
        Algorithm::Hkdf => Id::Hkdf,
        Algorithm::Pbkdf2 => Id::Pbkdf2,
    }
}

/// `exportKey`: предпроверки и экспорт; `None` формат (`raw-*`) — не поддержан.
pub fn export<T>(format: Option<KeyFormat>, key: &CryptoKey) -> Result<Exported, Fail<T>> {
    check_exportable(key)?;
    let Some(format) = format else { return Err(from_crypto(Error::UnsupportedExportKeyFormat)) };
    crypto(untra_crypto::export_key(format, key))
}

pub fn derive_bits<T>(n: &Normalized, base: &CryptoKey, length: Option<u32>) -> Result<Vec<u8>, Fail<T>> {
    can_be_used(base, n, Usage::DeriveBits)?;
    crypto(untra_crypto::derive_bits(&op_params(n), base, length))
}

/// `deriveKey`: `derived` — нормализация целевого типа для `importKey`, `length_alg` — для «get key length».
pub fn derive_key<T>(
    n: &Normalized,
    base: &CryptoKey,
    derived: &Normalized,
    length_alg: &Normalized,
    extractable: bool,
    usages: &[Usage],
) -> Result<CryptoKey, Fail<T>> {
    can_be_used(base, n, Usage::DeriveKey)?;
    // Длина — из «get key length» (AES: `length`; HMAC: `length` или блок хеша), хеш и режим — из импорта.
    let target = match (&derived.params, &length_alg.params, derived.id) {
        (_, Params::AesDerived { length }, id) => {
            Algorithm::Aes { mode: aes_mode(id).expect("AES"), length: u32::from(*length) }
        }
        (Params::Hmac { hash, length }, _, _) => Algorithm::Hmac { hash: *hash, length: *length },
        _ => key_algorithm(derived),
    };
    crypto(untra_crypto::derive_key(&op_params(n), base, &target, extractable, usages))
}

/// Сериализация JWK для `wrapKey` (`base::Value::Dict`: ключи по алфавиту).
pub fn jwk_to_json(j: &Jwk) -> String {
    fn s(v: &str) -> String {
        let mut o = String::from("\"");
        for c in v.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                '\r' => o.push_str("\\r"),
                '\t' => o.push_str("\\t"),
                c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                c => o.push(c),
            }
        }
        o.push('"');
        o
    }
    let mut parts: Vec<(&str, String)> = Vec::new();
    fn put(parts: &mut Vec<(&'static str, String)>, k: &'static str, v: &Option<String>) {
        if let Some(v) = v {
            parts.push((k, s(v)));
        }
    }
    put(&mut parts, "alg", &j.alg);
    put(&mut parts, "crv", &j.crv);
    put(&mut parts, "d", &j.d);
    put(&mut parts, "dp", &j.dp);
    put(&mut parts, "dq", &j.dq);
    put(&mut parts, "e", &j.e);
    if let Some(e) = j.ext {
        parts.push(("ext", e.to_string()));
    }
    put(&mut parts, "k", &j.k);
    if let Some(ops) = &j.key_ops {
        parts.push(("key_ops", format!("[{}]", ops.iter().map(|o| s(o)).collect::<Vec<_>>().join(","))));
    }
    put(&mut parts, "kty", &j.kty);
    put(&mut parts, "n", &j.n);
    put(&mut parts, "p", &j.p);
    put(&mut parts, "q", &j.q);
    put(&mut parts, "qi", &j.qi);
    put(&mut parts, "use", &j.use_);
    put(&mut parts, "x", &j.x);
    put(&mut parts, "y", &j.y);
    format!("{{{}}}", parts.into_iter().map(|(k, v)| format!("\"{k}\":{v}")).collect::<Vec<_>>().join(","))
}

/// `wrapKey` после предпроверок: экспорт, JSON для `jwk`, шифрование.
pub fn wrap<T>(
    format: Option<KeyFormat>,
    key: &CryptoKey,
    wrapping_key: &CryptoKey,
    n: &Normalized,
) -> Result<Vec<u8>, Fail<T>> {
    can_be_used(wrapping_key, n, Usage::WrapKey)?;
    let exported = export(format, key)?;
    let bytes = match exported {
        Exported::Bytes(b) => b,
        Exported::Jwk(j) => jwk_to_json(&j).into_bytes(),
    };
    crypto(untra_crypto::wrap_bytes(&op_params(n), wrapping_key, &bytes))
}

/// Первая половина `unwrapKey`: проверка ключа и расшифрование. Байты (для `jwk` — JSON) импортирует вызывающий.
pub fn unwrap_bytes<T>(n: &Normalized, unwrapping_key: &CryptoKey, wrapped: &[u8]) -> Result<Vec<u8>, Fail<T>> {
    can_be_used(unwrapping_key, n, Usage::UnwrapKey)?;
    crypto(untra_crypto::unwrap_bytes(&op_params(n), unwrapping_key, wrapped))
}

/// Предел вложенности JSON `base::JSONReader` (`kStackMaxDepth`): контейнеров друг в друге не больше 200.
const JSON_MAX_DEPTH: usize = 200;

/// Глубина вложенности за один проход по байтам (строки и экранирование пропускаются): `false`, если
/// больше [`JSON_MAX_DEPTH`]. Идёт до разбора: у `serde_json` лимит рекурсии снят.
fn json_depth_ok(b: &[u8]) -> bool {
    let (mut depth, mut in_str, mut esc) = (0usize, false, false);
    for &c in b {
        if in_str {
            match (esc, c) {
                (true, _) => esc = false,
                (false, b'\\') => esc = true,
                (false, b'"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > JSON_MAX_DEPTH {
                    return false;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// Разбор байт `jwk` после `unwrapKey` (Chrome `webcrypto::jwk.cc`, `JwkReader`): JSON-словарь
/// разбирается без участия страницы. `kty`, `use`, `key_ops`, `alg`, `ext` проверяются всегда, остальные
/// члены — только нужные для `kty` (`oct`: `k`; `RSA`: `n e d p q dp dq qi`; `EC`/`OKP`: `crv x y d`);
/// член другого типа — `DataError`. UTF-8 BOM в начале пропускается; число, не представимое как `f64` (`1e999`), — ошибка разбора (`JSON_UNREPRESENTABLE_NUMBER`), как у `base::JSONReader`. Повтор ключа — последний (`serde_json`).
pub fn parse_jwk<T>(bytes: &[u8]) -> Result<Jwk, Fail<T>> {
    use serde_json::Value;
    let bad = || Fail::Dom("DataError", "JWK input could not be parsed".into());
    // `base::JSONParser::Parse` пропускает UTF-8 BOM в начале входа (один раз).
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if !json_depth_ok(bytes) {
        return Err(bad());
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    de.disable_recursion_limit();
    // Поток из одного значения: второй элемент (мусор после значения или второе значение) — ошибка.
    let mut values = de.into_iter::<Value>();
    let (Some(Ok(Value::Object(map))), None) = (values.next(), values.next()) else { return Err(bad()) };
    let wrong = |m: &'static str, t: &'static str| from_crypto(Error::JwkMemberWrongType(m, t));
    let string = |m: &'static str| -> Result<Option<String>, Fail<T>> {
        match map.get(m) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(wrong(m, "string")),
        }
    };
    let mut j = Jwk { kty: string("kty")?, use_: string("use")?, alg: string("alg")?, ..Jwk::default() };
    j.ext = match map.get("ext") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(wrong("ext", "boolean")),
    };
    j.key_ops = match map.get("key_ops") {
        None => None,
        Some(Value::Array(a)) => {
            let mut out = Vec::with_capacity(a.len());
            for v in a {
                match v {
                    Value::String(s) => out.push(s.clone()),
                    _ => return Err(wrong("key_ops", "array of strings")),
                }
            }
            Some(out)
        }
        Some(_) => return Err(wrong("key_ops", "array")),
    };
    match j.kty.as_deref() {
        Some("oct") => j.k = string("k")?,
        Some("RSA") => {
            j.n = string("n")?;
            j.e = string("e")?;
            j.d = string("d")?;
            j.p = string("p")?;
            j.q = string("q")?;
            j.dp = string("dp")?;
            j.dq = string("dq")?;
            j.qi = string("qi")?;
        }
        Some("EC" | "OKP") => {
            j.crv = string("crv")?;
            j.x = string("x")?;
            j.y = string("y")?;
            j.d = string("d")?;
        }
        _ => {}
    }
    Ok(j)
}
