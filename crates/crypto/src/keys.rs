//! `generateKey`, `importKey`, `exportKey`.

use crate::error::{Error, Result};
use crate::jwk::{self, big, check_alg, check_common, dec, enc, req};
use crate::types::*;
use crate::{ec, okp, rsa_};
use rand_core::{OsRng, RngCore};
use rsa::traits::PublicKeyParts;

/// Допустимые назначения: `(для открытого или секретного, для закрытого)`.
fn allowed(alg: &Algorithm) -> (&'static [Usage], &'static [Usage]) {
    use Usage::*;
    match alg {
        Algorithm::Aes { mode: AesMode::Kw, .. } => (&[WrapKey, UnwrapKey], &[]),
        Algorithm::Aes { .. } => (&[Encrypt, Decrypt, WrapKey, UnwrapKey], &[]),
        Algorithm::Hmac { .. } => (&[Sign, Verify], &[]),
        Algorithm::Rsa { kind: RsaKind::Oaep, .. } => (&[Encrypt, WrapKey], &[Decrypt, UnwrapKey]),
        Algorithm::Rsa { .. } => (&[Verify], &[Sign]),
        Algorithm::Ec { kind: EcKind::Ecdsa, .. } | Algorithm::Ed25519 => (&[Verify], &[Sign]),
        Algorithm::Ec { kind: EcKind::Ecdh, .. } | Algorithm::X25519 => {
            (&[], &[DeriveKey, DeriveBits])
        }
        Algorithm::Hkdf | Algorithm::Pbkdf2 => (&[DeriveKey, DeriveBits], &[]),
    }
}

fn is_secret(alg: &Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::Aes { .. } | Algorithm::Hmac { .. } | Algorithm::Hkdf | Algorithm::Pbkdf2
    )
}

fn only(usages: &[Usage], set: &[Usage]) -> Result<()> {
    if usages.iter().all(|u| set.contains(u)) { Ok(()) } else { Err(Error::CreateKeyBadUsages) }
}

fn subset(usages: &[Usage], set: &[Usage]) -> Vec<Usage> {
    usages.iter().copied().filter(|u| set.contains(u)).collect()
}

fn mk(alg: &Algorithm, key_type: KeyType, extractable: bool, usages: &[Usage], material: Material) -> CryptoKey {
    CryptoKey {
        algorithm: alg.clone(),
        key_type,
        extractable,
        usages: usages.to_vec(),
        material,
    }
}

/// Обнуляет биты после `bits` в последнем байте.
pub(crate) fn mask_tail(bytes: &mut [u8], bits: u32) {
    let rem = bits % 8;
    if rem != 0
        && let Some(last) = bytes.last_mut()
    {
        *last &= 0xffu8 << (8 - rem);
    }
}

fn minimal(bytes: &[u8]) -> Vec<u8> {
    let i = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    bytes[i..].to_vec()
}

// ---------- generateKey ----------

pub fn generate_key(alg: &Algorithm, extractable: bool, usages: &[Usage]) -> Result<Generated> {
    let usages = normalize_usages(usages);
    let (pub_set, priv_set) = allowed(alg);
    match alg {
        Algorithm::Hkdf | Algorithm::Pbkdf2 => return Err(Error::Unsupported),
        _ if is_secret(alg) => only(&usages, pub_set)?,
        _ => only(&usages, &[pub_set, priv_set].concat())?,
    }
    if is_secret(alg) {
        if usages.is_empty() {
            return Err(Error::EmptyUsages);
        }
        let (alg_out, bytes) = match alg {
            Algorithm::Aes { mode, length } => {
                // Chrome не поддерживает AES-192 (crbug 533699).
                if *length == 192 {
                    return Err(Error::Aes192Unsupported);
                }
                if !matches!(length, 128 | 256) {
                    return Err(Error::GenerateAesKeyLength);
                }
                let mut b = vec![0u8; (*length / 8) as usize];
                OsRng.fill_bytes(&mut b);
                (Algorithm::Aes { mode: *mode, length: *length }, b)
            }
            Algorithm::Hmac { hash, length } => {
                let bits = match length {
                    Some(0) => return Err(Error::HmacGenerateLengthZero),
                    Some(l) => *l,
                    None => (hash.block_len() * 8) as u32,
                };
                let mut b = vec![0u8; bits.div_ceil(8) as usize];
                OsRng.fill_bytes(&mut b);
                mask_tail(&mut b, bits);
                (Algorithm::Hmac { hash: *hash, length: Some(bits) }, b)
            }
            _ => unreachable!(),
        };
        return Ok(Generated::Key(Box::new(mk(&alg_out, KeyType::Secret, extractable, &usages, Material::Secret(bytes)))));
    }
    let priv_usages = subset(&usages, priv_set);
    if priv_usages.is_empty() {
        return Err(Error::EmptyUsages);
    }
    let pub_usages = subset(&usages, pub_set);
    let (alg_out, private, public) = match alg {
        Algorithm::Rsa { kind, hash, modulus_length, public_exponent } => {
            let bits = *modulus_length;
            // `isValidModulus` (rsa.cc); 256..=504 проходит её, но отвергается в BoringSSL (`OperationError`).
            if !(256..=8192).contains(&bits) || bits % 8 != 0 {
                return Err(Error::RsaModulusLength);
            }
            let e = minimal(public_exponent);
            let e = match e.as_slice() {
                [3] => 3u32,
                [1, 0, 1] => 65537,
                _ => return Err(Error::RsaPublicExponent),
            };
            let k = rsa_::generate(bits as usize, e)?;
            let a = Algorithm::Rsa {
                kind: *kind,
                hash: *hash,
                modulus_length: k.n().bits() as u32,
                public_exponent: minimal(&e.to_be_bytes()),
            };
            let p = k.to_public_key();
            (a, Material::RsaPrivate(Box::new(k)), Material::RsaPublic(p))
        }
        Algorithm::Ec { curve, .. } => {
            let (d, q) = ec::generate(*curve);
            (alg.clone(), Material::EcPrivate { d, q: q.clone() }, Material::EcPublic(q))
        }
        Algorithm::Ed25519 => {
            let (seed, public) = okp::ed_generate();
            (alg.clone(), Material::OkpPrivate { seed, public }, Material::OkpPublic(public))
        }
        Algorithm::X25519 => {
            let (seed, public) = okp::x_generate();
            (alg.clone(), Material::OkpPrivate { seed, public }, Material::OkpPublic(public))
        }
        _ => unreachable!(),
    };
    Ok(Generated::Pair {
        public_key: Box::new(mk(&alg_out, KeyType::Public, true, &pub_usages, public)),
        private_key: Box::new(mk(&alg_out, KeyType::Private, extractable, &priv_usages, private)),
    })
}

// ---------- importKey ----------

fn rsa_alg_names(kind: RsaKind, hash: Hash) -> [&'static str; 1] {
    [rsa_jwk_alg(kind, hash)]
}

fn rsa_jwk_alg(kind: RsaKind, hash: Hash) -> &'static str {
    match (kind, hash) {
        (RsaKind::Pkcs1v15, Hash::Sha1) => "RS1",
        (RsaKind::Pkcs1v15, Hash::Sha256) => "RS256",
        (RsaKind::Pkcs1v15, Hash::Sha384) => "RS384",
        (RsaKind::Pkcs1v15, Hash::Sha512) => "RS512",
        (RsaKind::Pss, Hash::Sha1) => "PS1",
        (RsaKind::Pss, Hash::Sha256) => "PS256",
        (RsaKind::Pss, Hash::Sha384) => "PS384",
        (RsaKind::Pss, Hash::Sha512) => "PS512",
        (RsaKind::Oaep, Hash::Sha1) => "RSA-OAEP",
        (RsaKind::Oaep, Hash::Sha256) => "RSA-OAEP-256",
        (RsaKind::Oaep, Hash::Sha384) => "RSA-OAEP-384",
        (RsaKind::Oaep, Hash::Sha512) => "RSA-OAEP-512",
    }
}

fn hmac_jwk_alg(hash: Hash) -> &'static str {
    match hash {
        Hash::Sha1 => "HS1",
        Hash::Sha256 => "HS256",
        Hash::Sha384 => "HS384",
        Hash::Sha512 => "HS512",
    }
}

fn aes_jwk_alg(mode: AesMode, bits: u32) -> Option<&'static str> {
    Some(match (mode, bits) {
        (AesMode::Cbc, 128) => "A128CBC",
        (AesMode::Cbc, 192) => "A192CBC",
        (AesMode::Cbc, 256) => "A256CBC",
        (AesMode::Ctr, 128) => "A128CTR",
        (AesMode::Ctr, 192) => "A192CTR",
        (AesMode::Ctr, 256) => "A256CTR",
        (AesMode::Gcm, 128) => "A128GCM",
        (AesMode::Gcm, 192) => "A192GCM",
        (AesMode::Gcm, 256) => "A256GCM",
        (AesMode::Kw, 128) => "A128KW",
        (AesMode::Kw, 192) => "A192KW",
        (AesMode::Kw, 256) => "A256KW",
        _ => return None,
    })
}

pub fn import_key(
    data: &KeyData,
    alg: &Algorithm,
    extractable: bool,
    usages: &[Usage],
) -> Result<CryptoKey> {
    let usages = normalize_usages(usages);
    if is_secret(alg) {
        import_secret(data, alg, extractable, &usages)
    } else {
        match alg {
            Algorithm::Rsa { .. } => import_rsa(data, alg, extractable, &usages),
            Algorithm::Ec { .. } => import_ec(data, alg, extractable, &usages),
            _ => import_okp(data, alg, extractable, &usages),
        }
    }
}

fn import_secret(data: &KeyData, alg: &Algorithm, extractable: bool, usages: &[Usage]) -> Result<CryptoKey> {
    let (set, _) = allowed(alg);
    let kdf = matches!(alg, Algorithm::Hkdf | Algorithm::Pbkdf2);
    if kdf {
        if !matches!(data, KeyData::Raw(_)) {
            return Err(Error::UnsupportedImportKeyFormat);
        }
        if extractable {
            return Err(Error::KdfImportExtractable);
        }
    }
    only(usages, set)?;
    let bytes = match data {
        KeyData::Raw(b) => b.clone(),
        KeyData::Jwk(j) => {
            let (use_, algs): (&str, Vec<&str>) = match alg {
                Algorithm::Aes { mode, .. } => (
                    "enc",
                    [128, 256].iter().filter_map(|b| aes_jwk_alg(*mode, *b)).collect(),
                ),
                Algorithm::Hmac { hash, .. } => ("sig", vec![hmac_jwk_alg(*hash)]),
                _ => unreachable!(),
            };
            check_common(j, "oct", use_, usages, extractable)?;
            let k = dec("k", req(&j.k, "k")?)?;
            if let Algorithm::Aes { mode, .. } = alg {
                // alg должен соответствовать длине ключа.
                if let Some(a) = &j.alg {
                    let expect = aes_jwk_alg(*mode, (k.len() * 8) as u32);
                    if expect != Some(a.as_str()) {
                        return Err(Error::JwkAlgorithmInconsistent);
                    }
                }
            } else {
                check_alg(j, &algs)?;
            }
            k
        }
        _ => return Err(Error::UnsupportedImportKeyFormat),
    };
    if usages.is_empty() {
        return Err(Error::EmptyUsages);
    }
    let out = match alg {
        Algorithm::Aes { mode, .. } => {
            if bytes.len() == 24 {
                return Err(Error::Aes192Unsupported);
            }
            if !matches!(bytes.len(), 16 | 32) {
                return Err(Error::ImportAesKeyLength);
            }
            Algorithm::Aes { mode: *mode, length: (bytes.len() * 8) as u32 }
        }
        Algorithm::Hmac { hash, length } => {
            if bytes.is_empty() {
                return Err(Error::HmacEmptyKey);
            }
            let have = (bytes.len() * 8) as u32;
            let bits = match length {
                None => have,
                Some(l) if *l <= have && *l > have - 8 => *l,
                _ => return Err(Error::HmacImportBadLength),
            };
            let mut b = bytes;
            mask_tail(&mut b, bits);
            return Ok(mk(
                &Algorithm::Hmac { hash: *hash, length: Some(bits) },
                KeyType::Secret,
                extractable,
                usages,
                Material::Secret(b),
            ));
        }
        other => other.clone(),
    };
    Ok(mk(&out, KeyType::Secret, extractable, usages, Material::Secret(bytes)))
}

fn import_rsa(data: &KeyData, alg: &Algorithm, extractable: bool, usages: &[Usage]) -> Result<CryptoKey> {
    let Algorithm::Rsa { kind, hash, .. } = alg else { unreachable!() };
    let (pub_set, priv_set) = allowed(alg);
    let (private, public) = match data {
        KeyData::Pkcs8(d) => {
            only(usages, priv_set)?;
            let k = rsa_::pkcs8_decode(d).ok_or(Error::InvalidKeyData)?;
            let p = k.to_public_key();
            (Some(k), p)
        }
        KeyData::Spki(d) => {
            only(usages, pub_set)?;
            (None, rsa_::spki_decode(d).ok_or(Error::InvalidKeyData)?)
        }
        KeyData::Jwk(j) => {
            let is_private = j.d.is_some();
            only(usages, if is_private { priv_set } else { pub_set })?;
            let use_ = if *kind == RsaKind::Oaep { "enc" } else { "sig" };
            check_common(j, "RSA", use_, usages, extractable)?;
            check_alg(j, &rsa_alg_names(*kind, *hash))?;
            let n = big("n", &j.n)?;
            let e = big("e", &j.e)?;
            let priv_parts = if is_private {
                let d = big("d", &j.d)?;
                let p = big("p", &j.p)?;
                let q = big("q", &j.q)?;
                let dp = big("dp", &j.dp)?;
                let dq = big("dq", &j.dq)?;
                let qi = big("qi", &j.qi)?;
                Some((d, p, q, dp, dq, qi))
            } else {
                None
            };
            let (k, p) = rsa_::from_components(
                &n,
                &e,
                priv_parts.as_ref().map(|(d, p, q, dp, dq, qi)| {
                    [d.as_slice(), p.as_slice(), q.as_slice(), dp.as_slice(), dq.as_slice(), qi.as_slice()]
                }),
            )?;
            (k, p)
        }
        _ => return Err(Error::UnsupportedImportKeyFormat),
    };
    let is_private = private.is_some();
    if is_private && usages.is_empty() {
        return Err(Error::EmptyUsages);
    }
    let out = Algorithm::Rsa {
        kind: *kind,
        hash: *hash,
        modulus_length: public.n().bits() as u32,
        public_exponent: public.e().to_bytes_be(),
    };
    Ok(match private {
        Some(k) => mk(&out, KeyType::Private, extractable, usages, Material::RsaPrivate(Box::new(k))),
        None => mk(&out, KeyType::Public, extractable, usages, Material::RsaPublic(public)),
    })
}

fn import_ec(data: &KeyData, alg: &Algorithm, extractable: bool, usages: &[Usage]) -> Result<CryptoKey> {
    let Algorithm::Ec { kind, curve } = alg else { unreachable!() };
    let curve = *curve;
    let (pub_set, priv_set) = allowed(alg);
    let (private, q): (Option<Vec<u8>>, Vec<u8>) = match data {
        KeyData::Raw(b) => {
            only(usages, pub_set)?;
            (None, ec::normalize_public(curve, b).ok_or(Error::InvalidKeyData)?)
        }
        KeyData::Spki(b) => {
            only(usages, pub_set)?;
            (None, ec::spki_decode(curve, b).ok_or(Error::InvalidKeyData)?)
        }
        KeyData::Pkcs8(b) => {
            only(usages, priv_set)?;
            let (d, q) = ec::pkcs8_decode(curve, b).ok_or(Error::InvalidKeyData)?;
            (Some(d), q)
        }
        KeyData::Jwk(j) => {
            let is_private = j.d.is_some();
            only(usages, if is_private { priv_set } else { pub_set })?;
            let use_ = if *kind == EcKind::Ecdsa { "sig" } else { "enc" };
            check_common(j, "EC", use_, usages, extractable)?;
            if req(&j.crv, "crv")? != curve.name() {
                return Err(Error::JwkIncorrectCrv(curve.name()));
            }
            let f = curve.field_len();
            let x = dec("x", req(&j.x, "x")?)?;
            let y = dec("y", req(&j.y, "y")?)?;
            if x.len() != f || y.len() != f {
                return Err(Error::InvalidKeyData);
            }
            let mut sec1 = vec![4u8];
            sec1.extend_from_slice(&x);
            sec1.extend_from_slice(&y);
            let q = ec::normalize_public(curve, &sec1).ok_or(Error::InvalidKeyData)?;
            let d = match &j.d {
                Some(d) => {
                    let d = dec("d", d)?;
                    if ec::public_of(curve, &d).as_deref() != Some(q.as_slice()) {
                        return Err(Error::InvalidKeyData);
                    }
                    Some(d)
                }
                None => None,
            };
            (d, q)
        }
    };
    if private.is_some() && usages.is_empty() {
        return Err(Error::EmptyUsages);
    }
    Ok(match private {
        Some(d) => mk(alg, KeyType::Private, extractable, usages, Material::EcPrivate { d, q }),
        None => mk(alg, KeyType::Public, extractable, usages, Material::EcPublic(q)),
    })
}

fn import_okp(data: &KeyData, alg: &Algorithm, extractable: bool, usages: &[Usage]) -> Result<CryptoKey> {
    let ed = matches!(alg, Algorithm::Ed25519);
    let oid = if ed { okp::OID_ED25519 } else { okp::OID_X25519 };
    let (pub_set, priv_set) = allowed(alg);
    let arr = |b: &[u8]| -> Result<[u8; 32]> { b.try_into().map_err(|_| Error::ImportKeyLength) };
    let (seed, public): (Option<[u8; 32]>, [u8; 32]) = match data {
        KeyData::Raw(b) => {
            only(usages, pub_set)?;
            // Chrome проверяет только длину (ed25519.cc); точка проверяется при verify.
            (None, arr(b)?)
        }
        KeyData::Spki(b) => {
            only(usages, pub_set)?;
            (None, okp::spki_decode(oid, b).ok_or(Error::InvalidKeyData)?)
        }
        KeyData::Pkcs8(b) => {
            only(usages, priv_set)?;
            let s = okp::pkcs8_decode(oid, b).ok_or(Error::InvalidKeyData)?;
            let p = if ed { okp::ed_public(&s) } else { okp::x_public(&s) };
            (Some(s), p)
        }
        KeyData::Jwk(j) => {
            let is_private = j.d.is_some();
            only(usages, if is_private { priv_set } else { pub_set })?;
            check_common(j, "OKP", if ed { "sig" } else { "enc" }, usages, extractable)?;
            let crv = if ed { "Ed25519" } else { "X25519" };
            if req(&j.crv, "crv")? != crv {
                return Err(Error::JwkIncorrectCrv(crv));
            }
            if ed {
                check_alg(j, &["Ed25519", "EdDSA"])?;
            }
            let x = arr(&dec("x", req(&j.x, "x")?)?)?;
            let seed = match &j.d {
                Some(d) => {
                    let s = arr(&dec("d", d)?)?;
                    let p = if ed { okp::ed_public(&s) } else { okp::x_public(&s) };
                    if p != x {
                        return Err(Error::InvalidKeyData);
                    }
                    Some(s)
                }
                None => None,
            };
            (seed, x)
        }
    };
    if seed.is_some() && usages.is_empty() {
        return Err(Error::EmptyUsages);
    }
    Ok(match seed {
        Some(seed) => mk(alg, KeyType::Private, extractable, usages, Material::OkpPrivate { seed, public }),
        None => mk(alg, KeyType::Public, extractable, usages, Material::OkpPublic(public)),
    })
}

// ---------- exportKey ----------

pub fn export_key(format: KeyFormat, key: &CryptoKey) -> Result<Exported> {
    if !key.extractable {
        return Err(Error::KeyNotExtractable);
    }
    let usages = &key.usages;
    let ext = key.extractable;
    match (&key.material, format) {
        (Material::Secret(b), KeyFormat::Raw) => match key.algorithm {
            Algorithm::Hkdf | Algorithm::Pbkdf2 => Err(Error::Unsupported),
            _ => Ok(Exported::Bytes(b.clone())),
        },
        (Material::Secret(b), KeyFormat::Jwk) => {
            let alg = match &key.algorithm {
                Algorithm::Aes { mode, length } => aes_jwk_alg(*mode, *length),
                Algorithm::Hmac { hash, .. } => Some(hmac_jwk_alg(*hash)),
                _ => return Err(Error::Unsupported),
            };
            let mut j = jwk::base("oct", alg.map(String::from), ext, usages);
            j.k = Some(enc(b));
            Ok(Exported::Jwk(Box::new(j)))
        }
        (Material::Secret(_), _) => Err(Error::UnsupportedExportKeyFormat),

        (Material::RsaPublic(p), KeyFormat::Spki) => {
            Ok(Exported::Bytes(rsa_::spki_encode(p).ok_or(Error::Operation)?))
        }
        (Material::RsaPrivate(k), KeyFormat::Pkcs8) => {
            Ok(Exported::Bytes(rsa_::pkcs8_encode(k).ok_or(Error::Operation)?))
        }
        (Material::RsaPublic(_) | Material::RsaPrivate(_), KeyFormat::Jwk) => {
            let Algorithm::Rsa { kind, hash, .. } = key.algorithm else { unreachable!() };
            let mut j = jwk::base("RSA", Some(rsa_jwk_alg(kind, hash).into()), ext, usages);
            let (n, e);
            match &key.material {
                Material::RsaPrivate(k) => {
                    n = k.n().to_bytes_be();
                    e = k.e().to_bytes_be();
                    let [d, p, q, dp, dq, qi] = rsa_::private_parts(k).ok_or(Error::Operation)?;
                    j.d = Some(enc(&d));
                    j.p = Some(enc(&p));
                    j.q = Some(enc(&q));
                    j.dp = Some(enc(&dp));
                    j.dq = Some(enc(&dq));
                    j.qi = Some(enc(&qi));
                }
                Material::RsaPublic(p) => {
                    n = p.n().to_bytes_be();
                    e = p.e().to_bytes_be();
                }
                _ => unreachable!(),
            }
            j.n = Some(enc(&n));
            j.e = Some(enc(&e));
            Ok(Exported::Jwk(Box::new(j)))
        }
        (Material::RsaPublic(_) | Material::RsaPrivate(_), KeyFormat::Raw) => {
            Err(Error::UnsupportedExportKeyFormat)
        }
        (Material::RsaPublic(_), KeyFormat::Pkcs8) | (Material::RsaPrivate(_), KeyFormat::Spki) => {
            Err(Error::UnexpectedKeyType)
        }

        (Material::EcPublic(q), fmt) => {
            let Algorithm::Ec { curve, .. } = key.algorithm else { unreachable!() };
            match fmt {
                KeyFormat::Raw => Ok(Exported::Bytes(q.clone())),
                KeyFormat::Spki => Ok(Exported::Bytes(ec::spki_encode(curve, q).ok_or(Error::Operation)?)),
                KeyFormat::Jwk => Ok(Exported::Jwk(Box::new(ec_jwk(curve, q, None, ext, usages)))),
                KeyFormat::Pkcs8 => Err(Error::UnexpectedKeyType),
            }
        }
        (Material::EcPrivate { d, q }, fmt) => {
            let Algorithm::Ec { curve, .. } = key.algorithm else { unreachable!() };
            match fmt {
                KeyFormat::Pkcs8 => Ok(Exported::Bytes(ec::pkcs8_encode(curve, d).ok_or(Error::Operation)?)),
                KeyFormat::Jwk => Ok(Exported::Jwk(Box::new(ec_jwk(curve, q, Some(d), ext, usages)))),
                KeyFormat::Raw | KeyFormat::Spki => Err(Error::UnexpectedKeyType),
            }
        }

        (Material::OkpPublic(p), fmt) => {
            let (ed, last) = okp_kind(&key.algorithm);
            match fmt {
                KeyFormat::Raw => Ok(Exported::Bytes(p.to_vec())),
                KeyFormat::Spki => Ok(Exported::Bytes(okp::spki_encode(last, p))),
                KeyFormat::Jwk => Ok(Exported::Jwk(Box::new(okp_jwk(ed, p, None, ext, usages)))),
                KeyFormat::Pkcs8 => Err(Error::UnexpectedKeyType),
            }
        }
        (Material::OkpPrivate { seed, public }, fmt) => {
            let (ed, last) = okp_kind(&key.algorithm);
            match fmt {
                KeyFormat::Pkcs8 => Ok(Exported::Bytes(okp::pkcs8_encode(last, seed))),
                KeyFormat::Jwk => Ok(Exported::Jwk(Box::new(okp_jwk(ed, public, Some(seed), ext, usages)))),
                KeyFormat::Raw | KeyFormat::Spki => Err(Error::UnexpectedKeyType),
            }
        }
    }
}

fn okp_kind(a: &Algorithm) -> (bool, u8) {
    if matches!(a, Algorithm::Ed25519) { (true, 0x70) } else { (false, 0x6e) }
}

fn ec_jwk(curve: Curve, q: &[u8], d: Option<&[u8]>, ext: bool, usages: &[Usage]) -> Jwk {
    let f = curve.field_len();
    let mut j = jwk::base("EC", None, ext, usages);
    j.crv = Some(curve.name().into());
    j.x = Some(enc(&q[1..1 + f]));
    j.y = Some(enc(&q[1 + f..]));
    j.d = d.map(enc);
    j
}

fn okp_jwk(ed: bool, x: &[u8; 32], d: Option<&[u8; 32]>, ext: bool, usages: &[Usage]) -> Jwk {
    let mut j = jwk::base("OKP", None, ext, usages);
    j.crv = Some(if ed { "Ed25519" } else { "X25519" }.into());
    j.x = Some(enc(x));
    j.d = d.map(|d| enc(d));
    j
}
