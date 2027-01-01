//! AES-CBC, AES-CTR, AES-GCM, AES-KW.

use crate::error::{Error, Result};
use aes::cipher::{
    block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit, StreamCipher,
};
use aes::{Aes128, Aes256};

pub(crate) fn cbc(key: &[u8], iv: &[u8], data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    if iv.len() != 16 {
        return Err(Error::AesCbcIvLength);
    }
    macro_rules! go {
        ($A:ty) => {{
            if encrypt {
                let c = cbc::Encryptor::<$A>::new_from_slices(key, iv).map_err(|_| Error::Operation)?;
                Ok(c.encrypt_padded_vec_mut::<Pkcs7>(data))
            } else {
                let c = cbc::Decryptor::<$A>::new_from_slices(key, iv).map_err(|_| Error::Operation)?;
                c.decrypt_padded_vec_mut::<Pkcs7>(data).map_err(|_| Error::Operation)
            }
        }};
    }
    match key.len() {
        16 => go!(Aes128),
        32 => go!(Aes256),
        _ => Err(Error::Operation),
    }
}

fn ctr_block(key: &[u8], counter: &[u8; 16], buf: &mut [u8]) -> Result<()> {
    macro_rules! go {
        ($A:ty) => {{
            let mut c = ctr::Ctr128BE::<$A>::new_from_slices(key, counter).map_err(|_| Error::Operation)?;
            c.apply_keystream(buf);
            Ok(())
        }};
    }
    match key.len() {
        16 => go!(Aes128),
        32 => go!(Aes256),
        _ => Err(Error::Operation),
    }
}

/// AES-CTR со счётчиком в младших `length` битах блока (WebCrypto §AES-CTR): при переходе
/// через 2^length счётчик обнуляется, не затрагивая старшие биты; входа больше 2^length
/// блоков — ошибка. Шифрование и расшифрование совпадают.
pub(crate) fn ctr(key: &[u8], counter: &[u8], length: u32, data: &[u8]) -> Result<Vec<u8>> {
    if counter.len() != 16 {
        return Err(Error::AesCtrCounterLength);
    }
    if !(1..=128).contains(&length) {
        return Err(Error::AesCtrLengthRange);
    }
    let block: [u8; 16] = counter.try_into().expect("16 байт");
    let mut out = data.to_vec();
    if length == 128 {
        // Ctr128BE заворачивается по 2^128 — ровно семантика «length = 128».
        ctr_block(key, &block, &mut out)?;
        return Ok(out);
    }
    let value = u128::from_be_bytes(block);
    let mask: u128 = (1u128 << length) - 1;
    let blocks = data.len().div_ceil(16) as u128;
    if blocks > (1u128 << length) {
        return Err(Error::AesCtrInputTooLong);
    }
    // Блоков до переполнения счётчика (включая текущий).
    let room: u128 = (mask - (value & mask)) + 1;
    if blocks <= room {
        ctr_block(key, &block, &mut out)?;
        return Ok(out);
    }
    let (a, b) = out.split_at_mut((room as usize) * 16);
    ctr_block(key, &block, a)?;
    ctr_block(key, &(value & !mask).to_be_bytes(), b)?;
    Ok(out)
}

/// Общий путь AES-GCM по NIST SP 800-38D: nonce любой ненулевой длины (J0 через GHASH при
/// длине, отличной от 12 байт), тег 4..16 байт — префикс полного тега.
macro_rules! gcm_with {
    ($A:ty, $key:expr, $iv:expr, $aad:expr, $data:expr, $tag:expr, $encrypt:expr) => {{
        use aes::cipher::{BlockEncrypt, KeyInit as _, StreamCipher as _};
        use ghash::universal_hash::UniversalHash as _;
        use subtle::ConstantTimeEq as _;
        let cipher = <$A as aes::cipher::KeyInit>::new_from_slice($key).map_err(|_| Error::Operation)?;
        let mut h = aes::Block::default();
        cipher.encrypt_block(&mut h);
        let ghash_of = |parts: &[&[u8]], lens: [u64; 2]| {
            let mut g = ghash::GHash::new(&h);
            for p in parts {
                g.update_padded(p);
            }
            let mut last = [0u8; 16];
            last[..8].copy_from_slice(&lens[0].to_be_bytes());
            last[8..].copy_from_slice(&lens[1].to_be_bytes());
            g.update(&[last.into()]);
            g.finalize()
        };
        let mut j0 = [0u8; 16];
        if $iv.len() == 12 {
            j0[..12].copy_from_slice($iv);
            j0[15] = 1;
        } else {
            let mut g = ghash::GHash::new(&h);
            g.update_padded($iv);
            let mut last = [0u8; 16];
            last[8..].copy_from_slice(&(($iv.len() as u64) * 8).to_be_bytes());
            g.update(&[last.into()]);
            j0.copy_from_slice(&g.finalize());
        }
        let mut first = j0;
        let low = u32::from_be_bytes([j0[12], j0[13], j0[14], j0[15]]).wrapping_add(1);
        first[12..].copy_from_slice(&low.to_be_bytes());
        let (body, given): (&[u8], &[u8]) = if $encrypt {
            ($data, &[])
        } else {
            $data.split_at($data.len() - $tag)
        };
        let aad_bits = ($aad.len() as u64) * 8;
        let ct_bits = (body.len() as u64) * 8;
        let mut out = body.to_vec();
        let mut ctr = ctr::Ctr32BE::<$A>::new_from_slices($key, &first).map_err(|_| Error::Operation)?;
        let tag_of = |ct: &[u8]| {
            let mut t = aes::Block::from(j0);
            cipher.encrypt_block(&mut t);
            let g = ghash_of(&[$aad, ct], [aad_bits, ct_bits]);
            t.iter().zip(g.iter()).map(|(a, b)| a ^ b).collect::<Vec<u8>>()
        };
        if $encrypt {
            ctr.apply_keystream(&mut out);
            let t = tag_of(&out);
            out.extend_from_slice(&t[..$tag]);
            Ok(out)
        } else {
            let t = tag_of(body);
            if !bool::from(t[..$tag].ct_eq(given)) {
                return Err(Error::Operation);
            }
            ctr.apply_keystream(&mut out);
            Ok(out)
        }
    }};
}

/// AES-GCM; `tag_bits` — одно из 32, 64, 96, 104, 112, 120, 128. Вход расшифрования —
/// шифртекст с тегом в конце.
pub(crate) fn gcm(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    tag_bits: u32,
    data: &[u8],
    encrypt: bool,
) -> Result<Vec<u8>> {
    if !matches!(tag_bits, 32 | 64 | 96 | 104 | 112 | 120 | 128) {
        return Err(Error::AesGcmTagLength);
    }
    if iv.is_empty() {
        return Err(Error::AesGcmIvLength);
    }
    let tag = (tag_bits / 8) as usize;
    if !encrypt && data.len() < tag {
        return Err(Error::Operation);
    }
    match key.len() {
        16 => gcm_with!(Aes128, key, iv, aad, data, tag, encrypt),
        32 => gcm_with!(Aes256, key, iv, aad, data, tag, encrypt),
        _ => Err(Error::Operation),
    }
}

/// AES-KW (RFC 3394): `wrap` — true.
pub(crate) fn kw(key: &[u8], data: &[u8], wrap: bool) -> Result<Vec<u8>> {
    if wrap && (data.len() < 16 || !data.len().is_multiple_of(8)) {
        return Err(Error::AesKwDataLength);
    }
    // key_wrap.cc: при unwrap вход не короче 24 байт и кратен 8.
    if !wrap {
        if data.len() < 24 {
            return Err(Error::DataTooSmall);
        }
        if !data.len().is_multiple_of(8) {
            return Err(Error::AesKwDataLength);
        }
    }
    macro_rules! go {
        ($A:ty) => {{
            let k = aes_kw::Kek::<$A>::try_from(key).map_err(|_| Error::Operation)?;
            if wrap { k.wrap_vec(data) } else { k.unwrap_vec(data) }.map_err(|_| Error::Operation)
        }};
    }
    match key.len() {
        16 => go!(Aes128),
        32 => go!(Aes256),
        _ => Err(Error::Operation),
    }
}
