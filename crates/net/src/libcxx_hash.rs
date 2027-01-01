// Перенос `__murmur2_or_cityhash<size_t, 64>` из libc++ (LLVM project),
// libcxx/include/__functional/hash.h.
//
// Part of the LLVM Project, under the Apache License v2.0 with LLVM Exceptions.
// See https://llvm.org/LICENSE.txt for license information.
// SPDX-License-Identifier: Apache-2.0 WITH LLVM-exception
//
// Изменения: код переведён на Rust; оставлена только 64-битная ветка с
// `_LIBCPP_ABI_FIX_CITYHASH_IMPLEMENTATION` (Chromium собирает libc++ с
// `_LIBCPP_ABI_VERSION 2`). Текст лицензии и NOTICE — `third_party/libcxx-hash/`.

//! `std::hash<std::string>` Chromium на всех 64-битных десктопах: Chromium везде собирает
//! свой libc++ (`use_custom_libcxx`), а `hash<string>` в нём — CityHash64 по байтам строки.

const K0: u64 = 0xc3a5_c85c_97cb_3127;
const K1: u64 = 0xb492_b66f_be98_f273;
const K2: u64 = 0x9ae1_6a3b_2f90_404f;
const K3: u64 = 0xc949_d7c7_509e_6557;

fn load(s: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(s[at..at + 8].try_into().expect("8 байт"))
}

fn load32(s: &[u8], at: usize) -> u64 {
    u64::from(u32::from_le_bytes(s[at..at + 4].try_into().expect("4 байта")))
}

fn rotate(v: u64, shift: u32) -> u64 {
    v.rotate_right(shift)
}

fn shift_mix(v: u64) -> u64 {
    v ^ (v >> 47)
}

fn hash_len_16(u: u64, v: u64) -> u64 {
    const MUL: u64 = 0x9ddf_ea08_eb38_2d69;
    let mut a = (u ^ v).wrapping_mul(MUL);
    a ^= a >> 47;
    let mut b = (v ^ a).wrapping_mul(MUL);
    b ^= b >> 47;
    b.wrapping_mul(MUL)
}

fn hash_len_0_to_16(s: &[u8]) -> u64 {
    let len = s.len();
    if len > 8 {
        let a = load(s, 0);
        let b = load(s, len - 8);
        return hash_len_16(a, rotate(b.wrapping_add(len as u64), len as u32)) ^ b;
    }
    if len >= 4 {
        let a = load32(s, 0);
        let b = load32(s, len - 4);
        return hash_len_16((len as u64).wrapping_add(a << 3), b);
    }
    if len > 0 {
        let a = u32::from(s[0]);
        let b = u32::from(s[len >> 1]);
        let c = u32::from(s[len - 1]);
        let y = a.wrapping_add(b << 8);
        let z = (len as u32).wrapping_add(c << 2);
        return shift_mix(u64::from(y).wrapping_mul(K2) ^ u64::from(z).wrapping_mul(K3)).wrapping_mul(K2);
    }
    K2
}

fn hash_len_17_to_32(s: &[u8]) -> u64 {
    let len = s.len() as u64;
    let a = load(s, 0).wrapping_mul(K1);
    let b = load(s, 8);
    let c = load(s, s.len() - 8).wrapping_mul(K2);
    let d = load(s, s.len() - 16).wrapping_mul(K0);
    hash_len_16(
        rotate(a.wrapping_sub(b), 43).wrapping_add(rotate(c, 30)).wrapping_add(d),
        a.wrapping_add(rotate(b ^ K3, 20)).wrapping_sub(c).wrapping_add(len),
    )
}

fn weak_hash_len_32_with_seeds_6(w: u64, x: u64, y: u64, z: u64, mut a: u64, mut b: u64) -> (u64, u64) {
    a = a.wrapping_add(w);
    b = rotate(b.wrapping_add(a).wrapping_add(z), 21);
    let c = a;
    a = a.wrapping_add(x).wrapping_add(y);
    b = b.wrapping_add(rotate(a, 44));
    (a.wrapping_add(z), b.wrapping_add(c))
}

fn weak_hash_len_32_with_seeds(s: &[u8], at: usize, a: u64, b: u64) -> (u64, u64) {
    weak_hash_len_32_with_seeds_6(load(s, at), load(s, at + 8), load(s, at + 16), load(s, at + 24), a, b)
}

fn hash_len_33_to_64(s: &[u8]) -> u64 {
    let len = s.len();
    let mut z = load(s, 24);
    let mut a = load(s, 0).wrapping_add((len as u64).wrapping_add(load(s, len - 16)).wrapping_mul(K0));
    let mut b = rotate(a.wrapping_add(z), 52);
    let mut c = rotate(a, 37);
    a = a.wrapping_add(load(s, 8));
    c = c.wrapping_add(rotate(a, 7));
    a = a.wrapping_add(load(s, 16));
    let vf = a.wrapping_add(z);
    let vs = b.wrapping_add(rotate(a, 31)).wrapping_add(c);
    a = load(s, 16).wrapping_add(load(s, len - 32));
    z = z.wrapping_add(load(s, len - 8));
    b = rotate(a.wrapping_add(z), 52);
    c = rotate(a, 37);
    a = a.wrapping_add(load(s, len - 24));
    c = c.wrapping_add(rotate(a, 7));
    a = a.wrapping_add(load(s, len - 16));
    let wf = a.wrapping_add(z);
    let ws = b.wrapping_add(rotate(a, 31)).wrapping_add(c);
    let r = shift_mix(vf.wrapping_add(ws).wrapping_mul(K2).wrapping_add(wf.wrapping_add(vs).wrapping_mul(K0)));
    shift_mix(r.wrapping_mul(K0).wrapping_add(vs)).wrapping_mul(K2)
}

/// `std::hash<std::string>{}(s)` libc++ на 64-битной платформе.
pub(crate) fn hash_string(s: &str) -> u64 {
    let s = s.as_bytes();
    let len = s.len();
    if len <= 32 {
        return if len <= 16 { hash_len_0_to_16(s) } else { hash_len_17_to_32(s) };
    }
    if len <= 64 {
        return hash_len_33_to_64(s);
    }
    let mut x = load(s, len - 40);
    let mut y = load(s, len - 16).wrapping_add(load(s, len - 56));
    let mut z = hash_len_16(load(s, len - 48).wrapping_add(len as u64), load(s, len - 24));
    let mut v = weak_hash_len_32_with_seeds(s, len - 64, len as u64, z);
    let mut w = weak_hash_len_32_with_seeds(s, len - 32, y.wrapping_add(K1), x);
    x = x.wrapping_mul(K1).wrapping_add(load(s, 0));
    let mut rest = (len - 1) & !63usize;
    let mut at = 0;
    loop {
        x = rotate(x.wrapping_add(y).wrapping_add(v.0).wrapping_add(load(s, at + 8)), 37).wrapping_mul(K1);
        y = rotate(y.wrapping_add(v.1).wrapping_add(load(s, at + 48)), 42).wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(load(s, at + 40));
        z = rotate(z.wrapping_add(w.0), 33).wrapping_mul(K1);
        v = weak_hash_len_32_with_seeds(s, at, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak_hash_len_32_with_seeds(s, at + 32, z.wrapping_add(w.1), y.wrapping_add(load(s, at + 16)));
        std::mem::swap(&mut z, &mut x);
        at += 64;
        rest -= 64;
        if rest == 0 {
            break;
        }
    }
    hash_len_16(
        hash_len_16(v.0, w.0).wrapping_add(shift_mix(y).wrapping_mul(K1)).wrapping_add(z),
        hash_len_16(v.1, w.1).wrapping_add(x),
    )
}

#[cfg(test)]
mod tests {
    /// Значения посчитаны скомпилированным C++ (`clang++`) из того же участка `hash.h`
    /// с `_LIBCPP_ABI_FIX_CITYHASH_IMPLEMENTATION`: длины 0, 1-3, 4-8, 9-16, 17-32, 33-64, больше 64.
    #[test]
    fn matches_libcxx_cityhash64() {
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        let l144 = format!("{long}{long}{long}{long}");
        let cases: [(&str, u64); 17] = [
            ("", 0x9ae16a3b2f90404f),
            ("a", 0x2420662cd003acfa),
            ("ab", 0x17f0a30ff3cc3f3e),
            ("abc", 0x3a912f483a4ece31),
            ("abcd", 0xf75a3b8a1499428d),
            ("abcdefg", 0x81f8e4ba09bd76fa),
            ("abcdefgh", 0x4382a8d0fe8edb17),
            ("example.com", 0xa8c4cb367b97bacd),
            ("www.example.com", 0x161a238e82ab632e),
            ("abcdefghi", 0x66c7fa4eb3fab8d1),
            ("abcdefghijklmnop", 0xb7c60922803552c1),
            ("abcdefghijklmnopq", 0x034bb4fe133a33e6),
            ("abcdefghijklmnopqrstuvwxyz012345", 0x3eca44918b3b7a1a),
            ("abcdefghijklmnopqrstuvwxyz0123456", 0xa0af67b25a0aa17d),
            ("abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz01", 0xb3c0b08eda636edc),
            ("abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz012", 0xd5ac6bb8bfd60202),
            (l144.as_str(), 0x302407107815b121),
        ];
        for (s, want) in cases {
            assert_eq!(super::hash_string(s), want, "{} байт: {s}", s.len());
        }
    }
}
