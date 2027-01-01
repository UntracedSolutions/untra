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
//
// Перенесено: `rapidhash_internal` (вариант без защиты, `RAPID_SEED`, `rapid_secret`) из
// Chromium 157.0.8103.78 `third_party/rapidhash/rapidhash.h`; проверено векторами
// `third_party/blink/renderer/platform/wtf/text/string_hasher_test.cc`.

//! Хеш строки WTF (`StringImpl::GetHash`, `HashString24`): им Blink солит шум `rtt`/`downlink`
//! подресурса (`NetworkStateNotifier::GetRandomMultiplier`, `GetHash(host)`).
//!
//! Дубль `crates/style/src/hash_order.rs` (функции `rapidhash`, `string_hash`): общего нижнего
//! крейта у `net` и `style` нет; свести в общий крейт — долг.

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

    /// Векторы `string_hasher_test.cc` (полные 64 бита rapidhash).
    #[test]
    fn rapidhash_vectors() {
        assert_eq!(rapidhash(&[]), 0x5A6E_F770_74EB_C84B);
        assert_eq!(rapidhash(&[0]), 0x48DF_CE10_8249_B3F8);
        assert_eq!(rapidhash(&[0x41, 0x95, 0xFF, 0x50, 0x01]), 0xE942_2771_E0A5_DDE6);
        let wide: Vec<u8> = [0x41u16, 0x95, 0xFFFF, 0x1080, 0x01].iter().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(rapidhash(&wide), 0x4A2D_A770_EEA7_5C1E);
    }

    /// Длины > 16, вход — байты `i * 7 + 1`; значения — `tests/data/wtf_hash_ref.c check`.
    #[test]
    fn rapidhash_long_vectors() {
        let buf: Vec<u8> = (0..=255u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
        let vectors: [(usize, u64); 13] = [
            (17, 0x4CF4_F880_219E_7D2C),
            (24, 0x84E2_4722_C3A3_AB1A),
            (32, 0x9F49_2D81_BA67_32D5),
            (33, 0x410C_BCA3_9F50_DF5B),
            (40, 0x2026_CA2D_39A8_83E1),
            (48, 0xC386_9DA3_C726_8B23),
            (49, 0x07DC_4F5E_CAB5_6807),
            (64, 0x1E3F_B5B3_51C6_73C1),
            (95, 0xB1DA_98DB_B92B_602F),
            (96, 0xF45C_96B6_6B44_F99E),
            (97, 0x728E_9CB5_3CEE_2867),
            (144, 0x7DBC_A056_5A0C_71EE),
            (200, 0x32F1_FEB1_B0E5_087B),
        ];
        for (len, hash) in vectors {
            assert_eq!(rapidhash(&buf[..len]), hash, "длина {len}");
        }
    }

    /// Latin-1 и UTF-16 с теми же символами хешируются одинаково, символ вне Latin-1 — по
    /// байтам UTF-16LE (`string_hasher_test.cc`).
    #[test]
    fn string_hash_latin1_and_wide() {
        assert_eq!(string_hash("A\u{95}\u{FF}P\u{1}"), 0xA5_DDE6);
        assert_eq!(string_hash("A\u{95}\u{FFFF}\u{1080}\u{1}"), 0xA7_5C1E);
    }

    /// Хеши хостов (24 бита) — `tests/data/wtf_hash_ref.c hash <host>` (C, не код Rust).
    #[test]
    fn host_hashes_match_c_reference() {
        for (host, want) in [("", 15_452_235), ("a", 12_645_841), ("ab", 4_248_937), ("a.test", 15_219_813), ("b.test", 16_200_440), ("example.com", 1_367_106), ("localhost", 7_430_149)] {
            assert_eq!(string_hash(host), want, "{host:?}");
        }
    }
}
