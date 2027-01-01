// rapidhash — Very fast, high quality, platform-independent hashing algorithm.
// Copyright (C) 2024 Nicolas De Carli
//
// BSD 2-Clause License (https://www.opensource.org/licenses/bsd-license.php)
//
// Redistribution and use in source and binary forms, with or without modification, are
// permitted provided that the following conditions are met:
//
//    * Redistributions of source code must retain the above copyright notice, this list of
//      conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above copyright notice, this list
//      of conditions and the following disclaimer in the documentation and/or other
//      materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
// COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
// EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
// SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
// HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR
// TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
// SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено: `rapidhash_internal` (вариант без защиты, `RAPID_SEED`, `rapid_secret`) из
// Chromium 157.0.8103.78 `third_party/rapidhash/rapidhash.h`; проверено векторами
// `third_party/blink/renderer/platform/wtf/text/string_hasher_test.cc`.
//! Хеш строк Blink `StringImpl::GetHash` (`HashString24`/`HashWideString24`): rapidhash
//! байтов (Latin-1, если все символы в нём, иначе UTF-16LE), младшие 24 бита, ноль заменён
//! на `0x800000`. Копия переноса из `untra-style` (модуль `hash_order` там
//! закрытый); нужен порядку обхода `WTF::HashMap` с ключами-строками.

const SEED: u64 = 0xbdd8_9aa9_8270_4029;
const SECRET: [u64; 3] = [
    0x2d35_8dcc_aa6c_78a5,
    0x8bb8_4b93_962e_acc9,
    0x4b33_a62e_d433_d4a3,
];

fn mum(a: u64, b: u64) -> (u64, u64) {
    let r = u128::from(a) * u128::from(b);
    (r as u64, (r >> 64) as u64)
}

fn mix(a: u64, b: u64) -> u64 {
    let (lo, hi) = mum(a, b);
    lo ^ hi
}

fn read64(p: &[u8], at: usize) -> u64 {
    let mut b = [0; 8];
    b.copy_from_slice(&p[at..at + 8]);
    u64::from_le_bytes(b)
}

fn read32(p: &[u8], at: usize) -> u64 {
    let mut b = [0; 4];
    b.copy_from_slice(&p[at..at + 4]);
    u64::from(u32::from_le_bytes(b))
}

/// `rapidhash(key, len)` с `RAPID_SEED`.
fn rapidhash(p: &[u8]) -> u64 {
    let len = p.len();
    let mut seed = SEED ^ mix(SEED ^ SECRET[0], SECRET[1]) ^ len as u64;
    let (a, b);
    if len <= 16 {
        if len >= 4 {
            let last = len - 4;
            let delta = (len & 24) >> (len >> 3);
            a = (read32(p, 0) << 32) | read32(p, last);
            b = (read32(p, delta) << 32) | read32(p, last - delta);
        } else if len > 0 {
            a = (u64::from(p[0]) << 56) | (u64::from(p[len >> 1]) << 32) | u64::from(p[len - 1]);
            b = 0;
        } else {
            a = 0;
            b = 0;
        }
    } else {
        let mut i = len;
        let mut at = 0;
        if i > 48 {
            let (mut see1, mut see2) = (seed, seed);
            while i >= 48 {
                seed = mix(read64(p, at) ^ SECRET[0], read64(p, at + 8) ^ seed);
                see1 = mix(read64(p, at + 16) ^ SECRET[1], read64(p, at + 24) ^ see1);
                see2 = mix(read64(p, at + 32) ^ SECRET[2], read64(p, at + 40) ^ see2);
                at += 48;
                i -= 48;
            }
            seed ^= see1 ^ see2;
        }
        if i > 16 {
            seed = mix(
                read64(p, at) ^ SECRET[2],
                read64(p, at + 8) ^ seed ^ SECRET[1],
            );
            if i > 32 {
                seed = mix(read64(p, at + 16) ^ SECRET[2], read64(p, at + 24) ^ seed);
            }
        }
        a = read64(p, at + i - 16);
        b = read64(p, at + i - 8);
    }
    let (a, b) = mum(a ^ SECRET[1], b ^ seed);
    mix(a ^ SECRET[0] ^ len as u64, b ^ SECRET[1])
}

/// `StringImpl::GetHash` (`HashString24`/`HashWideString24`): 24 бита, не ноль.
pub(crate) fn string_hash(s: &str) -> u32 {
    let bytes: Vec<u8> = if s.chars().all(|c| u32::from(c) <= 0xff) {
        s.chars().map(|c| u32::from(c) as u8).collect()
    } else {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    };
    match rapidhash(&bytes) as u32 & 0x00ff_ffff {
        0 => 0x0080_0000,
        h => h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Векторы `string_hasher_test.cc` (полные 64 бита rapidhash) и длинные — как в `untra-style`.
    #[test]
    fn rapidhash_vectors() {
        assert_eq!(rapidhash(&[]), 0x5A6E_F770_74EB_C84B);
        assert_eq!(rapidhash(&[0]), 0x48DF_CE10_8249_B3F8);
        assert_eq!(rapidhash(&[0x41, 0x95, 0xFF, 0x50, 0x01]), 0xE942_2771_E0A5_DDE6);
        let buf: Vec<u8> = (0..=255u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        for (len, hash) in [(17, 0x4CF4_F880_219E_7D2C), (33, 0x410C_BCA3_9F50_DF5B), (97, 0x728E_9CB5_3CEE_2867)] {
            assert_eq!(rapidhash(&buf[..len]), hash, "длина {len}");
        }
        assert_eq!(string_hash("A\u{95}\u{FF}P\u{1}"), 0xA5_DDE6);
        assert_eq!(string_hash("A\u{95}\u{FFFF}\u{1080}\u{1}"), 0xA7_5C1E);
    }
}
