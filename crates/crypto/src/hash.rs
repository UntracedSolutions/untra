//! `digest`, HMAC, HKDF, PBKDF2.

use crate::error::{Error, Result};
use crate::types::Hash;
use hmac::{Hmac, Mac};
use sha2::Digest;

/// Подставляет тип хеша `$D` по значению `Hash`.
macro_rules! with_hash {
    ($h:expr, $D:ident => $body:expr) => {
        match $h {
            $crate::types::Hash::Sha1 => {
                type $D = sha1::Sha1;
                $body
            }
            $crate::types::Hash::Sha256 => {
                type $D = sha2::Sha256;
                $body
            }
            $crate::types::Hash::Sha384 => {
                type $D = sha2::Sha384;
                $body
            }
            $crate::types::Hash::Sha512 => {
                type $D = sha2::Sha512;
                $body
            }
        }
    };
}
pub(crate) use with_hash;

/// `SubtleCrypto.digest`.
pub fn digest(hash: Hash, data: &[u8]) -> Vec<u8> {
    with_hash!(hash, D => D::digest(data).to_vec())
}

pub(crate) fn hmac(hash: Hash, key: &[u8], data: &[u8]) -> Vec<u8> {
    with_hash!(hash, D => {
        let mut m = <Hmac<D> as Mac>::new_from_slice(key).expect("HMAC принимает любой ключ");
        m.update(data);
        m.finalize().into_bytes().to_vec()
    })
}

pub(crate) fn hmac_verify(hash: Hash, key: &[u8], data: &[u8], sig: &[u8]) -> bool {
    with_hash!(hash, D => {
        let mut m = <Hmac<D> as Mac>::new_from_slice(key).expect("HMAC принимает любой ключ");
        m.update(data);
        m.verify_slice(sig).is_ok()
    })
}

pub(crate) fn hkdf(hash: Hash, ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    with_hash!(hash, D => {
        // Предел RFC 5869 (`255 * hLen`) — до выделения: длину задаёт страница.
        if len > 255 * <D as Digest>::output_size() {
            return Err(Error::DeriveLengthTooLarge("HKDF"));
        }
        let h = hkdf::Hkdf::<D>::new(Some(salt), ikm);
        let mut out = vec![0u8; len];
        h.expand(info, &mut out).map_err(|_| Error::DeriveLengthTooLarge("HKDF"))?;
        Ok(out)
    })
}

pub(crate) fn pbkdf2(hash: Hash, password: &[u8], salt: &[u8], iterations: u32, len: usize) -> Vec<u8> {
    with_hash!(hash, D => {
        let mut out = vec![0u8; len];
        pbkdf2::pbkdf2_hmac::<D>(password, salt, iterations, &mut out);
        out
    })
}
