//! Общие проверки JWK и base64url.

use crate::error::{Error, Result};
use crate::types::{Jwk, Usage};
use base64ct::{Base64UrlUnpadded, Encoding};

pub(crate) fn enc(bytes: &[u8]) -> String {
    Base64UrlUnpadded::encode_string(bytes)
}

/// Декодирование без дополнения `=`; иное — `DataError`.
pub(crate) fn dec(member: &'static str, s: &str) -> Result<Vec<u8>> {
    Base64UrlUnpadded::decode_vec(s).map_err(|_| Error::JwkBase64Decode(member))
}

/// Обязательный член-строка.
pub(crate) fn req<'a>(v: &'a Option<String>, member: &'static str) -> Result<&'a str> {
    v.as_deref().ok_or(Error::JwkMemberMissing(member))
}

/// Большое целое: непустое, без ведущего нуля.
pub(crate) fn big(member: &'static str, v: &Option<String>) -> Result<Vec<u8>> {
    let b = dec(member, req(v, member)?)?;
    if b.is_empty() {
        return Err(Error::JwkEmptyBigInteger(member));
    }
    if b[0] == 0 {
        return Err(Error::JwkBigIntegerHasLeadingZero(member));
    }
    Ok(b)
}

fn use_allows(use_: &str, op: Usage) -> bool {
    match use_ {
        "sig" => matches!(op, Usage::Sign | Usage::Verify),
        "enc" => !matches!(op, Usage::Sign | Usage::Verify),
        _ => false,
    }
}

/// Проверки `kty`, `use`, `key_ops`, `ext` (WebCrypto §JSON Web Key + `ParseJwkCommon`).
pub(crate) fn check_common(
    j: &Jwk,
    kty: &'static str,
    expected_use: &str,
    usages: &[Usage],
    extractable: bool,
) -> Result<()> {
    let k = req(&j.kty, "kty")?;
    if k != kty {
        return Err(Error::JwkIncorrectKeyType(kty));
    }
    if let Some(u) = &j.use_
        && !usages.is_empty()
        && u != expected_use
    {
        return Err(Error::JwkUseInconsistent);
    }
    if let Some(ops) = &j.key_ops {
        let mut seen = Vec::new();
        let mut names: Vec<&str> = Vec::new();
        for o in ops {
            if names.contains(&o.as_str()) {
                return Err(Error::JwkDuplicateKeyOps);
            }
            names.push(o);
            // Неизвестные операции пропускаются (JWK RFC 7517 §4.3, jwk.cc).
            if let Some(u) = Usage::from_name(o) {
                seen.push(u);
            }
        }
        if let Some(use_) = &j.use_
            && seen.iter().any(|u| !use_allows(use_, *u))
        {
            return Err(Error::JwkUseAndKeyOpsInconsistent);
        }
        if usages.iter().any(|u| !seen.contains(u)) {
            return Err(Error::JwkKeyOpsInconsistent);
        }
    }
    if j.ext == Some(false) && extractable {
        return Err(Error::JwkExtInconsistent);
    }
    Ok(())
}

/// `alg`, если задан, обязан совпасть с одним из допустимых.
pub(crate) fn check_alg(j: &Jwk, allowed: &[&str]) -> Result<()> {
    match &j.alg {
        Some(a) if !allowed.contains(&a.as_str()) => Err(Error::JwkAlgorithmInconsistent),
        _ => Ok(()),
    }
}

pub(crate) fn base(kty: &str, alg: Option<String>, extractable: bool, usages: &[Usage]) -> Jwk {
    Jwk {
        kty: Some(kty.into()),
        alg,
        ext: Some(extractable),
        key_ops: Some(usages.iter().map(|u| u.name().to_string()).collect()),
        ..Jwk::default()
    }
}
