//! ECDSA и ECDH на P-256/P-384/P-521 (RustCrypto). Ключи — байты: скаляр `d`
//! (big-endian, длина поля) и несжатая точка SEC1 `q`.

use crate::types::Curve;
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use elliptic_curve::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey};
use elliptic_curve::sec1::ToEncodedPoint;
use elliptic_curve::{PublicKey, SecretKey};
use rand_core::OsRng;

macro_rules! curve_mod {
    ($m:ident, $c:ty, $field:expr, $ecdsa:ident) => {
        mod $m {
            use super::*;
            type C = $c;

            fn point(pk: &PublicKey<C>) -> Vec<u8> {
                pk.to_encoded_point(false).as_bytes().to_vec()
            }
            pub fn generate() -> (Vec<u8>, Vec<u8>) {
                let sk = SecretKey::<C>::random(&mut OsRng);
                (sk.to_bytes().to_vec(), point(&sk.public_key()))
            }
            pub fn normalize_public(q: &[u8]) -> Option<Vec<u8>> {
                PublicKey::<C>::from_sec1_bytes(q).ok().map(|p| point(&p))
            }
            pub fn public_of(d: &[u8]) -> Option<Vec<u8>> {
                if d.len() != $field {
                    return None;
                }
                SecretKey::<C>::from_slice(d).ok().map(|s| point(&s.public_key()))
            }
            pub fn sign(d: &[u8], digest: &[u8]) -> Option<Vec<u8>> {
                let sk = $ecdsa::SigningKey::from_slice(d).ok()?;
                let sig: $ecdsa::Signature = sk.sign_prehash(digest).ok()?;
                Some(sig.to_bytes().to_vec())
            }
            pub fn verify(q: &[u8], digest: &[u8], sig: &[u8]) -> bool {
                let Ok(vk) = $ecdsa::VerifyingKey::from_sec1_bytes(q) else { return false };
                let Ok(sig) = $ecdsa::Signature::from_slice(sig) else { return false };
                vk.verify_prehash(digest, &sig).is_ok()
            }
            pub fn ecdh(d: &[u8], q: &[u8]) -> Option<Vec<u8>> {
                let sk = SecretKey::<C>::from_slice(d).ok()?;
                let pk = PublicKey::<C>::from_sec1_bytes(q).ok()?;
                let s = elliptic_curve::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
                Some(s.raw_secret_bytes().to_vec())
            }
            pub fn pkcs8_encode(d: &[u8]) -> Option<Vec<u8>> {
                let sk = SecretKey::<C>::from_slice(d).ok()?;
                sk.to_pkcs8_der().ok().map(|x| x.as_bytes().to_vec())
            }
            pub fn pkcs8_decode(der: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
                if !crate::okp::pkcs8_version_ok(der) {
                    return None;
                }
                let sk = SecretKey::<C>::from_pkcs8_der(der).ok()?;
                Some((sk.to_bytes().to_vec(), point(&sk.public_key())))
            }
            pub fn spki_encode(q: &[u8]) -> Option<Vec<u8>> {
                let pk = PublicKey::<C>::from_sec1_bytes(q).ok()?;
                pk.to_public_key_der().ok().map(|x| x.as_bytes().to_vec())
            }
            pub fn spki_decode(der: &[u8]) -> Option<Vec<u8>> {
                PublicKey::<C>::from_public_key_der(der).ok().map(|p| point(&p))
            }
        }
    };
}

mod p256_ecdsa {
    pub use p256::ecdsa::*;
}
mod p384_ecdsa {
    pub use p384::ecdsa::*;
}
mod p521_ecdsa {
    pub use p521::ecdsa::*;
}
curve_mod!(p256m, p256::NistP256, 32, p256_ecdsa);
curve_mod!(p384m, p384::NistP384, 48, p384_ecdsa);
curve_mod!(p521m, p521::NistP521, 66, p521_ecdsa);

macro_rules! dispatch {
    ($curve:expr, $f:ident($($a:expr),*)) => {
        match $curve {
            Curve::P256 => p256m::$f($($a),*),
            Curve::P384 => p384m::$f($($a),*),
            Curve::P521 => p521m::$f($($a),*),
        }
    };
}

/// `(d, q)` нового ключа.
pub(crate) fn generate(c: Curve) -> (Vec<u8>, Vec<u8>) {
    dispatch!(c, generate())
}
pub(crate) fn normalize_public(c: Curve, q: &[u8]) -> Option<Vec<u8>> {
    dispatch!(c, normalize_public(q))
}
pub(crate) fn public_of(c: Curve, d: &[u8]) -> Option<Vec<u8>> {
    dispatch!(c, public_of(d))
}
/// Подпись `r || s` над готовым дайджестом. Дайджест короче поля дополняется нулями
/// слева (то же целое число), как у `ECDSA_sign` BoringSSL.
pub(crate) fn sign(c: Curve, d: &[u8], digest: &[u8]) -> Option<Vec<u8>> {
    let digest = pad(c, digest);
    dispatch!(c, sign(d, &digest))
}
pub(crate) fn verify(c: Curve, q: &[u8], digest: &[u8], sig: &[u8]) -> bool {
    let digest = pad(c, digest);
    dispatch!(c, verify(q, &digest, sig))
}
fn pad(c: Curve, digest: &[u8]) -> Vec<u8> {
    let f = c.field_len();
    if digest.len() >= f {
        return digest.to_vec();
    }
    let mut v = vec![0u8; f - digest.len()];
    v.extend_from_slice(digest);
    v
}
pub(crate) fn ecdh(c: Curve, d: &[u8], q: &[u8]) -> Option<Vec<u8>> {
    dispatch!(c, ecdh(d, q))
}
pub(crate) fn pkcs8_encode(c: Curve, d: &[u8]) -> Option<Vec<u8>> {
    dispatch!(c, pkcs8_encode(d))
}
pub(crate) fn pkcs8_decode(c: Curve, der: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    dispatch!(c, pkcs8_decode(der))
}
pub(crate) fn spki_encode(c: Curve, q: &[u8]) -> Option<Vec<u8>> {
    dispatch!(c, spki_encode(q))
}
pub(crate) fn spki_decode(c: Curve, der: &[u8]) -> Option<Vec<u8>> {
    dispatch!(c, spki_decode(der))
}
