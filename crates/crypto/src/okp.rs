//! Ed25519 и X25519.

use pkcs8::der::asn1::OctetStringRef;
use pkcs8::der::Decode;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use pkcs8::PrivateKeyInfo;
use rand_core::{OsRng, RngCore};
use spki::SubjectPublicKeyInfoRef;

pub(crate) const OID_ED25519: &str = "1.3.101.112";
pub(crate) const OID_X25519: &str = "1.3.101.110";

pub(crate) fn ed_generate() -> ([u8; 32], [u8; 32]) {
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    let p = ed_public(&seed);
    (seed, p)
}
pub(crate) fn ed_public(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}
pub(crate) fn ed_sign(seed: &[u8; 32], msg: &[u8]) -> Vec<u8> {
    SigningKey::from_bytes(seed).sign(msg).to_bytes().to_vec()
}
pub(crate) fn ed_verify(public: &[u8; 32], msg: &[u8], sig: &[u8]) -> bool {
    let Ok(vk) = VerifyingKey::from_bytes(public) else { return false };
    let Ok(sig) = ed25519_dalek::Signature::from_slice(sig) else { return false };
    vk.verify(msg, &sig).is_ok()
}

pub(crate) fn x_generate() -> ([u8; 32], [u8; 32]) {
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    // BoringSSL `X25519_keypair`: маска, обратная RFC 7748 (ключ никогда не «правильно» замаскирован,
    // чтобы неверные реализации ломались детерминированно); экспорт pkcs8/jwk `d` отдаёт эти байты.
    seed[0] |= !248;
    seed[31] &= !64;
    seed[31] |= !127;
    let p = x_public(&seed);
    (seed, p)
}
pub(crate) fn x_public(seed: &[u8; 32]) -> [u8; 32] {
    let s = x25519_dalek::StaticSecret::from(*seed);
    x25519_dalek::PublicKey::from(&s).to_bytes()
}
/// Общий секрет; `None` — вклад нулевой (точка малого порядка).
pub(crate) fn x_agree(seed: &[u8; 32], public: &[u8; 32]) -> Option<[u8; 32]> {
    let s = x25519_dalek::StaticSecret::from(*seed);
    let r = s.diffie_hellman(&x25519_dalek::PublicKey::from(*public));
    r.was_contributory().then(|| r.to_bytes())
}

/// PKCS#8 (RFC 8410): версия 0, без открытого ключа.
pub(crate) fn pkcs8_encode(oid_last: u8, seed: &[u8; 32]) -> Vec<u8> {
    let mut v = vec![0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, oid_last];
    v.extend_from_slice(&[0x04, 0x22, 0x04, 0x20]);
    v.extend_from_slice(seed);
    v
}
pub(crate) fn spki_encode(oid_last: u8, public: &[u8; 32]) -> Vec<u8> {
    let mut v = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, oid_last, 0x03, 0x21, 0x00];
    v.extend_from_slice(public);
    v
}
/// PKCS#8 обязан быть версии 0 (v1/OneAsymmetricKey отвергается, как в `EVP_parse_private_key`).
pub(crate) fn pkcs8_version_ok(der: &[u8]) -> bool {
    let [0x30, len, rest @ ..] = der else { return false };
    let skip = if *len < 0x80 { 0 } else { (*len & 0x7f) as usize };
    rest.get(skip..skip + 3) == Some(&[0x02, 0x01, 0x00])
}
pub(crate) fn pkcs8_decode(oid: &str, der: &[u8]) -> Option<[u8; 32]> {
    if !pkcs8_version_ok(der) {
        return None;
    }
    let info = PrivateKeyInfo::from_der(der).ok()?;
    if info.algorithm.oid.to_string() != oid || info.algorithm.parameters.is_some() {
        return None;
    }
    let inner = OctetStringRef::from_der(info.private_key).ok()?;
    inner.as_bytes().try_into().ok()
}
pub(crate) fn spki_decode(oid: &str, der: &[u8]) -> Option<[u8; 32]> {
    let info = SubjectPublicKeyInfoRef::from_der(der).ok()?;
    if info.algorithm.oid.to_string() != oid || info.algorithm.parameters.is_some() {
        return None;
    }
    info.subject_public_key.as_bytes()?.try_into().ok()
}
