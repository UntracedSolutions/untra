//! RSASSA-PKCS1-v1_5, RSA-PSS, RSA-OAEP (крейт `rsa`).

use crate::error::{Error, Result};
use crate::hash::with_hash;
use crate::types::Hash;
use rand_core::{OsRng, RngCore};
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};
use rsa::traits::PrivateKeyParts;
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, Pkcs1v15Sign, Pss, RsaPrivateKey, RsaPublicKey};
use sha2::Digest;
use spki::SubjectPublicKeyInfoRef;
use std::borrow::Cow;
use subtle::{Choice, ConditionallySelectable, ConstantTimeEq};
use zeroize::Zeroizing;

/// Границы модуля BoringSSL (`rsa_check_public_key`: `OPENSSL_RSA_MIN_MODULUS_BITS`, `OPENSSL_RSA_MAX_MODULUS_BITS`).
const MIN_MODULUS_BITS: usize = 512;
const MAX_MODULUS_BITS: usize = 16384;

/// `rsa_generate_key_impl`: размер — вниз до кратного 128, не меньше 512; `p > q`.
pub(crate) fn generate(bits: usize, e: u32) -> Result<RsaPrivateKey> {
    if bits > MAX_MODULUS_BITS {
        return Err(Error::Operation);
    }
    let bits = bits & !127;
    if bits < MIN_MODULUS_BITS {
        return Err(Error::Operation);
    }
    let mut k = RsaPrivateKey::new_with_exp(&mut OsRng, bits, &BigUint::from(e))
        .map_err(|_| Error::Operation)?;
    if k.primes()[0] < k.primes()[1] {
        let primes = vec![k.primes()[1].clone(), k.primes()[0].clone()];
        k = RsaPrivateKey::from_components(k.n().clone(), k.e().clone(), k.d().clone(), primes)
            .map_err(|_| Error::Operation)?;
    }
    k.precompute().map_err(|_| Error::Operation)?;
    Ok(k)
}

fn is_odd(n: &BigUint) -> bool {
    n.to_bytes_be().last().is_some_and(|b| b & 1 == 1)
}

/// `rsa_check_public_key`: модуль 512..=16384 бит и нечётный; `e` нечётный, от 2 до 33 бит.
fn public_ok(n: &BigUint, e: &BigUint) -> bool {
    let bits = n.bits();
    if !(MIN_MODULUS_BITS..=MAX_MODULUS_BITS).contains(&bits) || !is_odd(n) {
        return false;
    }
    let e_bits = e.bits();
    (2..=33).contains(&e_bits) && is_odd(e)
}

/// `RSA_check_key`: `d`, `p` и `q` меньше `n` — до умножений, чтобы их размер был ограничен модулем.
fn private_ok(n: &BigUint, parts: [&BigUint; 3]) -> bool {
    parts.iter().all(|x| *x < n)
}

/// Ключ для закрытой операции: `p > q`. Крейт `rsa` поправляет отрицательное `m1 - m2` прибавлением `p`
/// в цикле — при `p` намного меньше `q` он не кончается. Порядок в самом ключе не меняется: он виден в экспорте.
fn crt_ordered(k: &RsaPrivateKey) -> Result<Cow<'_, RsaPrivateKey>> {
    let [p, q] = k.primes() else { return Err(Error::Operation) };
    if p > q {
        return Ok(Cow::Borrowed(k));
    }
    let primes = vec![q.clone(), p.clone()];
    let mut k = RsaPrivateKey::from_components(k.n().clone(), k.e().clone(), k.d().clone(), primes)
        .map_err(|_| Error::Operation)?;
    k.precompute().map_err(|_| Error::Operation)?;
    Ok(Cow::Owned(k))
}

pub(crate) fn sign_pkcs1(key: &RsaPrivateKey, hash: Hash, data: &[u8]) -> Result<Vec<u8>> {
    // С ослеплением (RNG), как и остальные закрытые операции.
    let key = crt_ordered(key)?;
    with_hash!(hash, D => key.sign_with_rng(&mut OsRng, Pkcs1v15Sign::new::<D>(), &D::digest(data)))
        .map_err(|_| Error::Operation)
}

pub(crate) fn verify_pkcs1(key: &RsaPublicKey, hash: Hash, data: &[u8], sig: &[u8]) -> bool {
    sig_in_range(key, sig)
        && with_hash!(hash, D => key.verify(Pkcs1v15Sign::new::<D>(), &D::digest(data), sig)).is_ok()
}

/// `RSA_padding_add_PKCS1_PSS_mgf1`: соль не длиннее `emLen - hLen - 2`. Проверяется до крейта `rsa`:
/// он выделяет и заполняет соль раньше, чем сверяет её с размером ключа.
fn pss_salt_fits(key: &RsaPrivateKey, hash: Hash, salt: usize) -> bool {
    let em_len = (key.n().bits() - 1).div_ceil(8);
    em_len.checked_sub(hash.output_len() + 2).is_some_and(|max| salt <= max)
}

pub(crate) fn sign_pss(key: &RsaPrivateKey, hash: Hash, salt: usize, data: &[u8]) -> Result<Vec<u8>> {
    if !pss_salt_fits(key, hash, salt) {
        return Err(Error::Operation);
    }
    let key = crt_ordered(key)?;
    with_hash!(hash, D => key.sign_with_rng(&mut OsRng, Pss::new_with_salt::<D>(salt), &D::digest(data)))
        .map_err(|_| Error::Operation)
}

/// Соль, не помещающаяся в `int`, — ошибка (`ApplyRsaPssOptions`, rsa_sign.cc); просто слишком длинная
/// для ключа — неверная подпись.
pub(crate) fn verify_pss(key: &RsaPublicKey, hash: Hash, salt: usize, data: &[u8], sig: &[u8]) -> Result<bool> {
    if i32::try_from(salt).is_err() {
        return Err(Error::Operation);
    }
    Ok(sig_in_range(key, sig)
        && with_hash!(hash, D => key.verify(Pss::new_with_salt::<D>(salt), &D::digest(data), sig)).is_ok())
}

/// RFC 8017: подпись — ровно `k` байт и представляет число `s < n` (иначе `s + n` давало бы ту же подпись).
fn sig_in_range(key: &RsaPublicKey, sig: &[u8]) -> bool {
    sig.len() == key.size() && BigUint::from_bytes_be(sig) < *key.n()
}

/// MGF1 (RFC 8017, B.2.1): `out ^= MGF(seed)`.
fn mgf1_xor(hash: Hash, out: &mut [u8], seed: &[u8]) {
    with_hash!(hash, D => {
        for (i, chunk) in out.chunks_mut(<D as Digest>::output_size()).enumerate() {
            let mut d = D::new();
            d.update(seed);
            d.update((i as u32).to_be_bytes());
            for (o, m) in chunk.iter_mut().zip(d.finalize()) {
                *o ^= m;
            }
        }
    })
}

fn label_hash(hash: Hash, label: Option<&[u8]>) -> Vec<u8> {
    crate::hash::digest(hash, label.unwrap_or(&[]))
}

fn pad_be(n: &BigUint, k: usize) -> Result<Vec<u8>> {
    // Запись в буфер фиксированной длины `k`; промежуточное представление стирается.
    let b = Zeroizing::new(n.to_bytes_be());
    if b.len() > k {
        return Err(Error::Operation);
    }
    let mut out = vec![0u8; k];
    out[k - b.len()..].copy_from_slice(&b);
    Ok(out)
}

/// RSAES-OAEP-ENCRYPT (RFC 8017, 7.1.1) с меткой из произвольных байтов.
pub(crate) fn oaep_encrypt(key: &RsaPublicKey, hash: Hash, label: Option<&[u8]>, data: &[u8]) -> Result<Vec<u8>> {
    let k = key.size();
    let h = hash.output_len();
    if k < 2 * h + 2 || data.len() > k - 2 * h - 2 {
        return Err(Error::Operation);
    }
    let mut em = vec![0u8; k];
    let (_, rest) = em.split_at_mut(1);
    let (seed, db) = rest.split_at_mut(h);
    OsRng.fill_bytes(seed);
    db[..h].copy_from_slice(&label_hash(hash, label));
    db[db.len() - data.len() - 1] = 1;
    let off = db.len() - data.len();
    db[off..].copy_from_slice(data);
    mgf1_xor(hash, db, seed);
    mgf1_xor(hash, seed, db);
    let c = rsa::hazmat::rsa_encrypt(key, &BigUint::from_bytes_be(&em)).map_err(|_| Error::Operation)?;
    pad_be(&c, k)
}

/// RSAES-OAEP-DECRYPT (RFC 8017, 7.1.2): разбор без ветвлений по секретным байтам.
pub(crate) fn oaep_decrypt(key: &RsaPrivateKey, hash: Hash, label: Option<&[u8]>, data: &[u8]) -> Result<Vec<u8>> {
    let k = key.size();
    let h = hash.output_len();
    if data.len() != k || k < 2 * h + 2 {
        return Err(Error::Operation);
    }
    let key = crt_ordered(key)?;
    let m = rsa::hazmat::rsa_decrypt_and_check(key.as_ref(), Some(&mut OsRng), &BigUint::from_bytes_be(data))
        .map_err(|_| Error::Operation)?;
    let mut em = Zeroizing::new(pad_be(&m, k)?);
    let (y, rest) = em.split_at_mut(1);
    let (seed, db) = rest.split_at_mut(h);
    mgf1_xor(hash, seed, db);
    mgf1_xor(hash, db, seed);
    let mut ok = y[0].ct_eq(&0) & db[..h].ct_eq(&label_hash(hash, label)[..]);
    let mut looking = Choice::from(1u8);
    let mut found_any = Choice::from(0u8);
    let mut index = 0u64;
    for (i, &b) in db.iter().enumerate().skip(h) {
        let one = b.ct_eq(&1);
        let zero = b.ct_eq(&0);
        let found = looking & one;
        index.conditional_assign(&(i as u64 + 1), found);
        looking &= zero;
        found_any |= found;
    }
    ok &= found_any;
    if bool::from(ok) {
        Ok(db[index as usize..].to_vec())
    } else {
        Err(Error::Operation)
    }
}

pub(crate) fn pkcs8_decode(der: &[u8]) -> Option<RsaPrivateKey> {
    if !crate::okp::pkcs8_version_ok(der) {
        return None;
    }
    let info = rsa::pkcs8::PrivateKeyInfo::try_from(der).ok()?;
    let inner = rsa::pkcs1::RsaPrivateKey::try_from(info.private_key).ok()?;
    let to = |u: rsa::pkcs1::UintRef<'_>| BigUint::from_bytes_be(u.as_bytes());
    let (n, e) = (to(inner.modulus), to(inner.public_exponent));
    // До `from_pkcs8_der`: он уже перемножает p и q.
    if !public_ok(&n, &e) || !private_ok(&n, [&to(inner.private_exponent), &to(inner.prime1), &to(inner.prime2)]) {
        return None;
    }
    let mut k = RsaPrivateKey::from_pkcs8_der(der).ok()?;
    k.validate().ok()?;
    k.precompute().ok()?;
    // CRT-поля из RSAPrivateKey обязаны быть согласованы с (d, p, q).
    if !crt_ok(&k, &to(inner.exponent1), &to(inner.exponent2), &to(inner.coefficient)) {
        return None;
    }
    Some(k)
}
/// `dp = d mod (p-1)`, `dq = d mod (q-1)`, `qi = q^-1 mod p` (как `RSA_check_key`).
fn crt_ok(k: &RsaPrivateKey, dp: &BigUint, dq: &BigUint, qi: &BigUint) -> bool {
    let (Some(a), Some(b), Some(c)) = (k.dp(), k.dq(), k.qinv()) else { return false };
    a == dp && b == dq && c.to_biguint().as_ref() == Some(qi)
}
pub(crate) fn pkcs8_encode(k: &RsaPrivateKey) -> Option<Vec<u8>> {
    k.to_pkcs8_der().ok().map(|d| d.as_bytes().to_vec())
}
pub(crate) fn spki_decode(der: &[u8]) -> Option<RsaPublicKey> {
    // Не `from_public_key_der`: он ограничивает модуль 4096 битами.
    let info = SubjectPublicKeyInfoRef::try_from(der).ok()?;
    info.algorithm.assert_algorithm_oid(rsa::pkcs1::ALGORITHM_OID).ok()?;
    if info.algorithm.parameters_any().ok()? != spki::der::asn1::Null.into() {
        return None;
    }
    let k = rsa::pkcs1::RsaPublicKey::try_from(info.subject_public_key.as_bytes()?).ok()?;
    public_key(BigUint::from_bytes_be(k.modulus.as_bytes()), BigUint::from_bytes_be(k.public_exponent.as_bytes()))
}

/// Открытый ключ в границах BoringSSL (`RsaPublicKey::new` принимает только до 4096 бит).
fn public_key(n: BigUint, e: BigUint) -> Option<RsaPublicKey> {
    if !public_ok(&n, &e) {
        return None;
    }
    RsaPublicKey::new_with_max_size(n, e, MAX_MODULUS_BITS).ok()
}
pub(crate) fn spki_encode(k: &RsaPublicKey) -> Option<Vec<u8>> {
    k.to_public_key_der().ok().map(|d| d.as_bytes().to_vec())
}

/// Минимальная big-endian запись числа.
pub(crate) fn be(n: &BigUint) -> Vec<u8> {
    n.to_bytes_be()
}

/// Компоненты закрытого ключа для JWK: `(d, p, q, dp, dq, qi)`.
pub(crate) fn private_parts(k: &RsaPrivateKey) -> Option<[Vec<u8>; 6]> {
    let primes = k.primes();
    if primes.len() != 2 {
        return None;
    }
    Some([
        be(k.d()),
        be(&primes[0]),
        be(&primes[1]),
        be(k.dp()?),
        be(k.dq()?),
        be(&k.qinv()?.to_biguint()?),
    ])
}

/// Ключ из полей JWK. Негодный открытый ключ — `OperationError`, закрытый — `DataError`
/// (`ImportRsaPublicKey` и `ImportRsaPrivateKey`, rsa.cc).
pub(crate) fn from_components(
    n: &[u8],
    e: &[u8],
    private: Option<[&[u8]; 6]>,
) -> Result<(Option<RsaPrivateKey>, RsaPublicKey)> {
    let n = BigUint::from_bytes_be(n);
    let e = BigUint::from_bytes_be(e);
    match private {
        None => Ok((None, public_key(n, e).ok_or(Error::Operation)?)),
        Some(parts) => {
            let k = private_key(n, e, parts).ok_or(Error::InvalidKeyData)?;
            let p = k.to_public_key();
            Ok((Some(k), p))
        }
    }
}

fn private_key(n: BigUint, e: BigUint, [d, p, q, dp, dq, qi]: [&[u8]; 6]) -> Option<RsaPrivateKey> {
    if !public_ok(&n, &e) {
        return None;
    }
    let [d, p, q] = [d, p, q].map(BigUint::from_bytes_be);
    if !private_ok(&n, [&d, &p, &q]) {
        return None;
    }
    let mut k = RsaPrivateKey::from_components(n, e, d, vec![p, q]).ok()?;
    k.validate().ok()?;
    k.precompute().ok()?;
    let (dp, dq, qi) = (BigUint::from_bytes_be(dp), BigUint::from_bytes_be(dq), BigUint::from_bytes_be(qi));
    crt_ok(&k, &dp, &dq, &qi).then_some(k)
}
