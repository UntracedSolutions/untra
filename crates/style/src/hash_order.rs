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

//! Порядок имён `--*` в `getComputedStyle` (`ComputedStyle::GetVariableNames`, Blink 157):
//! имена собираются в `HashSet<AtomicString>` и выдаются в порядке его корзин.
//!
//! Хеш строки — `HashString24`: rapidhash байтов (Latin-1, если все символы в нём, иначе
//! UTF-16LE — `HashWideString24`), младшие 24 бита, ноль заменён на `0x800000`. Таблица —
//! поведение `WTF::HashTable` (LGPL, код не перенесён, только параметры): открытая адресация,
//! начальный размер 8, удвоение, когда ключей не меньше половины корзин, зондирование
//! `i += k` (k = 1, 2, 3…) по маске размера, перенос при росте — в порядке старых корзин.
//! Удалений нет. Порядок вставки влияет только на коллизии; у Blink он задан обходом
//! `HashTrieNode` по битам адресов строк и от запуска к запуску разный — здесь вставка идёт
//! в порядке кодовых точек.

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
fn string_hash(s: &str) -> u32 {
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

const MIN_TABLE_SIZE: usize = 8;

/// Корзина для хеша `h` в таблице: первая свободная по зондированию `i += k`.
fn probe<T>(table: &[Option<T>], h: u32) -> usize {
    let mask = table.len() - 1;
    let mut i = h as usize & mask;
    let mut k = 0;
    while table[i].is_some() {
        k += 1;
        i = (i + k) & mask;
    }
    i
}

/// Имена (без повторов) в порядке обхода `HashSet<AtomicString>` после вставки по порядку.
pub(crate) fn hash_set_order<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut table: Vec<Option<(u32, &str)>> = Vec::new();
    let mut count = 0;
    for name in names {
        if table.is_empty() {
            table = vec![None; MIN_TABLE_SIZE];
        }
        let h = string_hash(name);
        let at = probe(&table, h);
        table[at] = Some((h, name));
        count += 1;
        if count * 2 >= table.len() {
            let mut grown = vec![None; table.len() * 2];
            for (h, name) in table.into_iter().flatten() {
                let at = probe(&grown, h);
                grown[at] = Some((h, name));
            }
            table = grown;
        }
    }
    table.into_iter().flatten().map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Векторы `string_hasher_test.cc` (полные 64 бита rapidhash).
    #[test]
    fn rapidhash_vectors() {
        assert_eq!(rapidhash(&[]), 0x5A6E_F770_74EB_C84B);
        assert_eq!(rapidhash(&[0]), 0x48DF_CE10_8249_B3F8);
        assert_eq!(
            rapidhash(&[0x41, 0x95, 0xFF, 0x50, 0x01]),
            0xE942_2771_E0A5_DDE6
        );
        let wide: Vec<u8> = [0x41u16, 0x95, 0xFFFF, 0x1080, 0x01]
            .iter()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        assert_eq!(rapidhash(&wide), 0x4A2D_A770_EEA7_5C1E);
    }

    /// Длины > 16 (хвост 17–48, блоки по 48): у апстрима и в `string_hasher_test.cc`
    /// векторов нет. Значения посчитаны эталонной C-реализацией `rapidhash_internal`
    /// (`PlainHashReader`; указатели, `memcpy`, `__uint128_t`), сверенной выражение за
    /// выражением с `third_party/rapidhash/rapidhash.h` Chromium 157.0.8103.78 и векторами
    /// `string_hasher_test.cc` (`clang -O1`, aarch64).
    /// Вход — байты `i * 7 + 1`.
    #[test]
    fn rapidhash_long_vectors() {
        let buf: Vec<u8> = (0..=255u8)
            .map(|i| i.wrapping_mul(7).wrapping_add(1))
            .collect();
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

    /// Latin-1 и UTF-16 с теми же символами хешируются одинаково (`ConvertTo8BitHashReader`),
    /// символ вне Latin-1 — по байтам UTF-16LE.
    #[test]
    fn string_hash_latin1_and_wide() {
        assert_eq!(string_hash("A\u{95}\u{FF}P\u{1}"), 0xA5_DDE6);
        assert_eq!(string_hash("A\u{95}\u{FFFF}\u{1080}\u{1}"), 0xA7_5C1E);
    }

    /// Порядок — по корзинам `hash & (размер - 1)`; при коллизии — следующая корзина по
    /// зондированию с переходом через конец таблицы.
    #[test]
    fn collision_wraps_around() {
        let names: Vec<String> = (0..4000).map(|i| format!("--v{i}")).collect();
        let last: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|n| string_hash(n) & 7 == 7)
            .take(2)
            .collect();
        // Второй ключ из корзины 7 уходит в корзину 0 и идёт первым.
        assert_eq!(hash_set_order([last[0], last[1]]), [last[1], last[0]]);
        let first: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|n| string_hash(n) & 7 == 0)
            .take(2)
            .collect();
        assert_eq!(hash_set_order([first[0], first[1]]), [first[0], first[1]]);
        assert_eq!(hash_set_order(["--x"]), ["--x"]);
        assert!(hash_set_order([]).is_empty());
    }

    /// Четвёртый ключ удваивает таблицу (8 → 16): порядок — по `hash & 15`.
    #[test]
    fn growth_rehashes_into_larger_table() {
        let names: Vec<String> = (0..4000).map(|i| format!("--w{i}")).collect();
        let mut picked: Vec<&str> = Vec::new();
        for n in &names {
            let b = string_hash(n) & 15;
            if picked.iter().all(|p| string_hash(p) & 15 != b) {
                picked.push(n);
            }
            if picked.len() == 5 {
                break;
            }
        }
        let mut expected = picked.clone();
        expected.sort_by_key(|n| string_hash(n) & 15);
        assert_eq!(hash_set_order(picked.iter().copied()), expected);
    }
}
