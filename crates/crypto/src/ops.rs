//! Операции над ключами: `sign`, `verify`, `encrypt`, `decrypt`, `deriveBits`, `deriveKey`,
//! `wrapKey`/`unwrapKey` (на уровне байтов).

use crate::error::{Error, Result};
use crate::hash::{self, digest};
use crate::keys::{self, mask_tail};
use crate::types::*;
use crate::{aes, ec, okp, rsa_};

fn secret(key: &CryptoKey) -> Result<&[u8]> {
    match &key.material {
        Material::Secret(b) => Ok(b),
        _ => Err(Error::UnexpectedKeyType),
    }
}

fn want(key: &CryptoKey, family: bool, usage: Usage) -> Result<()> {
    if !family {
        return Err(Error::KeyAlgorithmMismatch);
    }
    key.require(usage)
}

/// `SubtleCrypto.sign`.
pub fn sign(params: &OpParams<'_>, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    match params {
        OpParams::Hmac => {
            want(key, matches!(key.algorithm, Algorithm::Hmac { .. }), Usage::Sign)?;
            let Algorithm::Hmac { hash, .. } = key.algorithm else { unreachable!() };
            Ok(hash::hmac(hash, secret(key)?, data))
        }
        OpParams::RsaSsaPkcs1v15 | OpParams::RsaPss { .. } => {
            let kind = if matches!(params, OpParams::RsaPss { .. }) { RsaKind::Pss } else { RsaKind::Pkcs1v15 };
            want(key, matches!(key.algorithm, Algorithm::Rsa { kind: k, .. } if k == kind), Usage::Sign)?;
            let Algorithm::Rsa { hash, .. } = key.algorithm else { unreachable!() };
            let Material::RsaPrivate(k) = &key.material else { return Err(Error::UnexpectedKeyType) };
            match params {
                OpParams::RsaPss { salt_length } => rsa_::sign_pss(k, hash, *salt_length as usize, data),
                _ => rsa_::sign_pkcs1(k, hash, data),
            }
        }
        OpParams::Ecdsa { hash } => {
            want(key, matches!(key.algorithm, Algorithm::Ec { kind: EcKind::Ecdsa, .. }), Usage::Sign)?;
            let Algorithm::Ec { curve, .. } = key.algorithm else { unreachable!() };
            let Material::EcPrivate { d, .. } = &key.material else { return Err(Error::UnexpectedKeyType) };
            ec::sign(curve, d, &digest(*hash, data)).ok_or(Error::Operation)
        }
        OpParams::Ed25519 => {
            want(key, matches!(key.algorithm, Algorithm::Ed25519), Usage::Sign)?;
            let Material::OkpPrivate { seed, .. } = &key.material else { return Err(Error::UnexpectedKeyType) };
            Ok(okp::ed_sign(seed, data))
        }
        _ => Err(Error::KeyAlgorithmMismatch),
    }
}

/// `SubtleCrypto.verify`: неверная подпись — `Ok(false)`.
pub fn verify(params: &OpParams<'_>, key: &CryptoKey, signature: &[u8], data: &[u8]) -> Result<bool> {
    match params {
        OpParams::Hmac => {
            want(key, matches!(key.algorithm, Algorithm::Hmac { .. }), Usage::Verify)?;
            let Algorithm::Hmac { hash, .. } = key.algorithm else { unreachable!() };
            Ok(hash::hmac_verify(hash, secret(key)?, data, signature))
        }
        OpParams::RsaSsaPkcs1v15 | OpParams::RsaPss { .. } => {
            let kind = if matches!(params, OpParams::RsaPss { .. }) { RsaKind::Pss } else { RsaKind::Pkcs1v15 };
            want(key, matches!(key.algorithm, Algorithm::Rsa { kind: k, .. } if k == kind), Usage::Verify)?;
            let Algorithm::Rsa { hash, .. } = key.algorithm else { unreachable!() };
            let Material::RsaPublic(k) = &key.material else { return Err(Error::UnexpectedKeyType) };
            Ok(match params {
                OpParams::RsaPss { salt_length } => {
                    rsa_::verify_pss(k, hash, *salt_length as usize, data, signature)?
                }
                _ => rsa_::verify_pkcs1(k, hash, data, signature),
            })
        }
        OpParams::Ecdsa { hash } => {
            want(key, matches!(key.algorithm, Algorithm::Ec { kind: EcKind::Ecdsa, .. }), Usage::Verify)?;
            let Algorithm::Ec { curve, .. } = key.algorithm else { unreachable!() };
            let Material::EcPublic(q) = &key.material else { return Err(Error::UnexpectedKeyType) };
            Ok(ec::verify(curve, q, &digest(*hash, data), signature))
        }
        OpParams::Ed25519 => {
            want(key, matches!(key.algorithm, Algorithm::Ed25519), Usage::Verify)?;
            let Material::OkpPublic(p) = &key.material else { return Err(Error::UnexpectedKeyType) };
            Ok(okp::ed_verify(p, data, signature))
        }
        _ => Err(Error::KeyAlgorithmMismatch),
    }
}

fn cipher(params: &OpParams<'_>, key: &CryptoKey, data: &[u8], encrypt: bool, usage: Usage) -> Result<Vec<u8>> {
    match params {
        OpParams::AesCbc { iv } => {
            want(key, matches!(key.algorithm, Algorithm::Aes { mode: AesMode::Cbc, .. }), usage)?;
            aes::cbc(secret(key)?, iv, data, encrypt)
        }
        OpParams::AesCtr { counter, length } => {
            want(key, matches!(key.algorithm, Algorithm::Aes { mode: AesMode::Ctr, .. }), usage)?;
            aes::ctr(secret(key)?, counter, *length, data)
        }
        OpParams::AesGcm { iv, additional_data, tag_length } => {
            want(key, matches!(key.algorithm, Algorithm::Aes { mode: AesMode::Gcm, .. }), usage)?;
            aes::gcm(secret(key)?, iv, additional_data.unwrap_or(&[]), tag_length.unwrap_or(128), data, encrypt)
        }
        OpParams::AesKw => {
            want(key, matches!(key.algorithm, Algorithm::Aes { mode: AesMode::Kw, .. }), usage)?;
            aes::kw(secret(key)?, data, encrypt)
        }
        OpParams::RsaOaep { label } => {
            want(key, matches!(key.algorithm, Algorithm::Rsa { kind: RsaKind::Oaep, .. }), usage)?;
            let Algorithm::Rsa { hash, .. } = key.algorithm else { unreachable!() };
            match (&key.material, encrypt) {
                (Material::RsaPublic(k), true) => rsa_::oaep_encrypt(k, hash, *label, data),
                (Material::RsaPrivate(k), false) => rsa_::oaep_decrypt(k, hash, *label, data),
                _ => Err(Error::UnexpectedKeyType),
            }
        }
        _ => Err(Error::KeyAlgorithmMismatch),
    }
}

fn not_kw(params: &OpParams<'_>) -> Result<()> {
    if matches!(params, OpParams::AesKw) { Err(Error::KeyAlgorithmMismatch) } else { Ok(()) }
}

/// `SubtleCrypto.encrypt` (AES-CBC/CTR/GCM, RSA-OAEP).
pub fn encrypt(params: &OpParams<'_>, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    not_kw(params)?;
    cipher(params, key, data, true, Usage::Encrypt)
}

/// `SubtleCrypto.decrypt`.
pub fn decrypt(params: &OpParams<'_>, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    not_kw(params)?;
    cipher(params, key, data, false, Usage::Decrypt)
}

/// Шифрование байтов экспортированного ключа для `wrapKey` (включая AES-KW). Экспорт
/// и сериализацию JWK выполняет вызывающий.
pub fn wrap_bytes(params: &OpParams<'_>, wrapping_key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    cipher(params, wrapping_key, data, true, Usage::WrapKey)
}

/// Обратная операция для `unwrapKey`.
pub fn unwrap_bytes(params: &OpParams<'_>, unwrapping_key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    cipher(params, unwrapping_key, data, false, Usage::UnwrapKey)
}

fn truncate(mut secret: Vec<u8>, length: Option<u32>) -> Result<Vec<u8>> {
    let Some(bits) = length else { return Ok(secret) };
    if bits as usize > secret.len() * 8 {
        return Err(Error::Operation);
    }
    secret.truncate(bits.div_ceil(8) as usize);
    mask_tail(&mut secret, bits);
    Ok(secret)
}

fn kdf_len(name: &'static str, length: Option<u32>) -> Result<usize> {
    match length {
        None | Some(0) => Err(Error::DeriveLengthZero(name)),
        Some(l) if l % 8 != 0 => Err(Error::DeriveLengthNotWholeByte(name)),
        Some(l) => Ok((l / 8) as usize),
    }
}

fn derive(params: &OpParams<'_>, key: &CryptoKey, length: Option<u32>, usage: Usage) -> Result<Vec<u8>> {
    match params {
        OpParams::Ecdh { public } => {
            want(key, matches!(key.algorithm, Algorithm::Ec { kind: EcKind::Ecdh, .. }), usage)?;
            let Algorithm::Ec { curve, .. } = key.algorithm else { unreachable!() };
            let Material::EcPrivate { d, .. } = &key.material else { return Err(Error::UnexpectedKeyType) };
            if public.key_type != KeyType::Public {
                return Err(Error::EcdhPublicKeyWrongType);
            }
            let Algorithm::Ec { kind: EcKind::Ecdh, curve: pc } = public.algorithm else {
                return Err(Error::EcdhAlgorithmMismatch);
            };
            if pc != curve {
                return Err(Error::EcdhCurveMismatch);
            }
            let Material::EcPublic(q) = &public.material else { return Err(Error::EcdhPublicKeyWrongType) };
            truncate(ec::ecdh(curve, d, q).ok_or(Error::Operation)?, length)
        }
        OpParams::X25519 { public } => {
            want(key, matches!(key.algorithm, Algorithm::X25519), usage)?;
            let Material::OkpPrivate { seed, .. } = &key.material else { return Err(Error::UnexpectedKeyType) };
            if public.key_type != KeyType::Public {
                return Err(Error::EcdhPublicKeyWrongType);
            }
            if !matches!(public.algorithm, Algorithm::X25519) {
                return Err(Error::EcdhAlgorithmMismatch);
            }
            let Material::OkpPublic(p) = &public.material else { return Err(Error::EcdhPublicKeyWrongType) };
            let s = okp::x_agree(seed, p).ok_or(Error::X25519SmallOrder)?;
            truncate(s.to_vec(), length)
        }
        OpParams::Hkdf { hash, salt, info } => {
            want(key, matches!(key.algorithm, Algorithm::Hkdf), usage)?;
            let len = kdf_len("HKDF", length)?;
            hash::hkdf(*hash, secret(key)?, salt, info, len)
        }
        OpParams::Pbkdf2 { hash, salt, iterations } => {
            want(key, matches!(key.algorithm, Algorithm::Pbkdf2), usage)?;
            if *iterations == 0 {
                return Err(Error::Pbkdf2Iterations);
            }
            let len = kdf_len("PBKDF2", length)?;
            Ok(hash::pbkdf2(*hash, secret(key)?, salt, *iterations, len))
        }
        _ => Err(Error::KeyAlgorithmMismatch),
    }
}

/// `SubtleCrypto.deriveBits`; `length` — биты (`None` — `null`; для ECDH/X25519 — весь секрет).
pub fn derive_bits(params: &OpParams<'_>, key: &CryptoKey, length: Option<u32>) -> Result<Vec<u8>> {
    derive(params, key, length, Usage::DeriveBits)
}

/// «Get key length» для `deriveKey`: `Ok(None)` — алгоритм не может быть целью (KDF).
pub fn key_length(alg: &Algorithm) -> Result<Option<u32>> {
    match alg {
        Algorithm::Aes { length, .. } => {
            match length {
                128 | 256 => Ok(Some(*length)),
                192 => Err(Error::Aes192Unsupported),
                _ => Err(Error::GenerateAesKeyLength),
            }
        }
        Algorithm::Hmac { hash, length } => match length {
            Some(0) => Err(Error::HmacGenerateLengthZero),
            Some(l) => Ok(Some(*l)),
            None => Ok(Some((hash.block_len() * 8) as u32)),
        },
        Algorithm::Hkdf | Algorithm::Pbkdf2 => Ok(None),
        _ => Err(Error::Unsupported),
    }
}

/// `SubtleCrypto.deriveKey`: `deriveBits` на длину ключа и импорт `raw`.
pub fn derive_key(
    params: &OpParams<'_>,
    base_key: &CryptoKey,
    derived: &Algorithm,
    extractable: bool,
    usages: &[Usage],
) -> Result<CryptoKey> {
    let length = key_length(derived)?;
    let bits = derive(params, base_key, length, Usage::DeriveKey)?;
    keys::import_key(&KeyData::Raw(bits), derived, extractable, usages)
}
