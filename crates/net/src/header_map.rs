//! Порядок обхода `HTTPHeaderMap` Blink (Chromium тега 157).
//!
//! Заголовки, которые подресурс получает в рендерере, — автора (`fetch`/XHR),
//! `User-Agent` и клиентские подсказки — Blink держит в
//! `HashMap<AtomicString, AtomicString, DeprecatedCaseFoldingHashTraits>` и
//! переносит в сетевой запрос обходом таблицы. Поэтому на проводе они идут в
//! порядке ячеек хэш-таблицы WTF, а не добавления. Здесь — та же таблица:
//! хэш `DeprecatedCaseFoldingHash` (`rapidhash` по UTF-16 со свёрткой регистра,
//! младшие 24 бита — `HashString24`), открытая адресация с треугольным
//! пробированием, наименьший размер 8, удвоение после вставки при заполнении
//! от половины (`HashTable::insert`, `RehashTo` — перевставка по ячейкам с 0).
//!
//! Предусловие: из карты ничего не удаляли (удалённые ячейки, `Shrink` и
//! перехеширование на месте не моделируются). На пути `fetch()`/XHR Blink
//! заголовки автора только добавляет или меняет на месте.

use std::collections::HashSet;

use crate::RequestSource;

/// `third_party/rapidhash`: `RAPID_SEED`, `rapid_secret`.
const RAPID_SEED: u64 = 0xbdd8_9aa9_8270_4029;
const SECRET: [u64; 3] = [0x2d35_8dcc_aa6c_78a5, 0x8bb8_4b93_962e_acc9, 0x4b33_a62e_d433_d4a3];

/// WTF `HashTraits::kMinimumTableSize`.
const MIN_TABLE: usize = 8;

fn mul128(a: u64, b: u64) -> (u64, u64) {
    let r = u128::from(a) * u128::from(b);
    (r as u64, (r >> 64) as u64)
}

fn mix(a: u64, b: u64) -> u64 {
    let (lo, hi) = mul128(a, b);
    lo ^ hi
}

/// Chromium `rapidhash_internal` с читателем `CaseFoldingHashReader<LChar>`:
/// `chars` — уже свёрнутые символы, каждый читается как 16 бит (длина в
/// байтах — вдвое больше числа символов).
fn rapidhash_utf16(chars: &[u16]) -> u64 {
    let len = chars.len() * 2;
    // Смещения алгоритма — в байтах UTF-16, всегда чётные.
    let r32 = |o: usize| u64::from(chars[o / 2]) | (u64::from(chars[o / 2 + 1]) << 16);
    let r64 = |o: usize| r32(o) | (r32(o + 4) << 32);
    let mut seed = RAPID_SEED;
    seed ^= mix(seed ^ SECRET[0], SECRET[1]) ^ len as u64;
    let (a, b);
    if len <= 16 {
        if len >= 4 {
            let last = len - 4;
            let delta = (len & 24) >> (len >> 3);
            a = (r32(0) << 32) | r32(last);
            b = (r32(delta) << 32) | r32(last - delta);
        } else if len > 0 {
            // `ReadSmall(p, 2)`: один символ.
            a = u64::from(chars[0]);
            b = 0;
        } else {
            a = 0;
            b = 0;
        }
    } else {
        let mut p = 0;
        let mut i = len;
        if i > 48 {
            let (mut see1, mut see2) = (seed, seed);
            while i >= 48 {
                seed = mix(r64(p) ^ SECRET[0], r64(p + 8) ^ seed);
                see1 = mix(r64(p + 16) ^ SECRET[1], r64(p + 24) ^ see1);
                see2 = mix(r64(p + 32) ^ SECRET[2], r64(p + 40) ^ see2);
                p += 48;
                i -= 48;
            }
            seed ^= see1 ^ see2;
        }
        if i > 16 {
            seed = mix(r64(p) ^ SECRET[2], r64(p + 8) ^ seed ^ SECRET[1]);
            if i > 32 {
                seed = mix(r64(p + 16) ^ SECRET[2], r64(p + 24) ^ seed);
            }
        }
        a = r64(p + i - 16);
        b = r64(p + i - 8);
    }
    let (a, b) = mul128(a ^ SECRET[1], b ^ seed);
    mix(a ^ SECRET[0] ^ len as u64, b ^ SECRET[1])
}

/// WTF `MaskTop8Bits`: 24 младших бита, ноль заменён.
fn mask24(h: u64) -> u32 {
    match (h & 0x00ff_ffff) as u32 {
        0 => 0x0080_0000,
        h => h,
    }
}

/// `DeprecatedCaseFoldingHash::GetHash` для имени заголовка (токен HTTP —
/// ASCII, у которого `kLatin1CaseFoldTable` — перевод в строчные).
fn case_folding_hash(name: &str) -> u32 {
    let chars: Vec<u16> = name.bytes().map(|b| u16::from(b.to_ascii_lowercase())).collect();
    mask24(rapidhash_utf16(&chars))
}

/// Номер ячейки для `hash` в таблице `table` (свободной или того же имени).
fn probe(table: &[Option<(u32, usize)>], hash: u32) -> usize {
    let mask = table.len() - 1;
    let mut i = hash as usize & mask;
    let mut step = 0;
    while table[i].is_some() {
        step += 1;
        i = (i + step) & mask;
    }
    i
}

/// Порядок вставки имён автора `names` (строчные, без повторов) в
/// `HTTPHeaderMap` запроса Blink: у `fetch()` — по алфавиту
/// (`FetchLoaderBase::PerformHTTPFetch` обходит `FetchHeaderList` —
/// `std::multimap` с `ByteCaseInsensitiveCompare`), у XHR — обход его
/// собственной `HTTPHeaderMap` (`AddHTTPHeaderFields(request_headers_)`).
pub(crate) fn author_insertion<'a>(names: &[&'a str], source: RequestSource) -> Vec<&'a str> {
    match source {
        RequestSource::Fetch | RequestSource::Beacon => {
            let mut sorted = names.to_vec();
            sorted.sort_unstable();
            sorted
        }
        RequestSource::Xhr => iteration_order(names).into_iter().map(|i| names[i]).collect(),
    }
}

/// Порядок обхода таблицы после вставки `names` по очереди: индексы в
/// `names`; повтор имени (без учёта регистра) значение не добавляет.
pub(crate) fn iteration_order(names: &[&str]) -> Vec<usize> {
    let mut table: Vec<Option<(u32, usize)>> = vec![None; MIN_TABLE];
    let mut count = 0;
    let mut seen = HashSet::new();
    for (idx, name) in names.iter().enumerate() {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let hash = case_folding_hash(name);
        let i = probe(&table, hash);
        table[i] = Some((hash, idx));
        count += 1;
        // `ShouldExpand`: (ключи + удалённые) * kMaxLoad >= размер.
        if count * 2 >= table.len() {
            let grown = vec![None; table.len() * 2];
            let old = std::mem::replace(&mut table, grown);
            for (hash, idx) in old.into_iter().flatten() {
                let i = probe(&table, hash);
                table[i] = Some((hash, idx));
            }
        }
    }
    table.into_iter().flatten().map(|(_, idx)| idx).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(bytes: &[u8]) -> u64 {
        // Байты как готовый UTF-16LE (чётная длина) — читатель без свёртки.
        let chars: Vec<u16> = bytes.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        rapidhash_utf16(&chars)
    }

    /// Векторы Chromium `string_hasher_test.cc` (тег 157): `kEmptyStringHash`,
    /// `kTestBHash` (UTF-16 `{0x41, 0x95, 0xFFFF, 0x1080, 0x01}`).
    #[test]
    fn rapidhash_matches_chromium_vectors() {
        assert_eq!(plain(&[]), 0x5A6E_F770_74EB_C84B);
        let b: Vec<u8> = [0x41u16, 0x95, 0xFFFF, 0x1080, 0x01].iter().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(plain(&b), 0x4A2D_A770_EEA7_5C1E);
    }

    #[test]
    fn hash_folds_case() {
        assert_eq!(case_folding_hash("Content-Type"), case_folding_hash("content-type"));
        assert_ne!(case_folding_hash("foo"), case_folding_hash("bar"));
    }

    /// Эталон Chrome 157 (`cors_put`): заголовки автора, затем подсказки и
    /// `User-Agent` — на проводе в порядке ячеек таблицы.
    #[test]
    fn order_matches_reference_put() {
        let names = ["content-type", "x-untra", "sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform", "user-agent"];
        let got: Vec<&str> = iteration_order(&names).into_iter().map(|i| names[i]).collect();
        assert_eq!(
            got,
            ["sec-ch-ua-platform", "user-agent", "sec-ch-ua", "content-type", "sec-ch-ua-mobile", "x-untra"]
        );
    }

    /// Подсказки и `User-Agent`, которые Blink добавляет после заголовков
    /// автора (`UpgradeResourceRequestForLoader`: подсказки, затем
    /// `PrepareRequest`).
    const BLINK: [&str; 4] = [
        "sec-ch-ua",
        "sec-ch-ua-mobile",
        "sec-ch-ua-platform",
        "user-agent",
    ];

    /// Заголовки автора в порядке `fetch()`/`setRequestHeader` (сняты с
    /// Chrome 157 через `./x chrome` и эхо-сервер на 127.0.0.1): 14 имён в
    /// карте — рост таблицы до 32, имя из 39 символов — ветка хэша длиннее
    /// 48 байт, из 21 — длиннее 32. Условных (`If-*`) нет: с ними Chrome
    /// меняет режим кэша и карту (SPEC, «Не сделано»).
    const MANY: [&str; 10] = [
        "x-request-id",
        "x-client-version",
        "pragma",
        "x-very-long-custom-header-name-for-hash",
        "x-twenty-one-chars-hd",
        "authorization",
        "x-csrf-token",
        "cache-control",
        "x-requested-with",
        "content-type",
    ];

    /// Обход таблицы после вставки `first`, затем `BLINK`.
    fn walk(first: &[&str]) -> Vec<String> {
        let names: Vec<&str> = first.iter().copied().chain(BLINK).collect();
        iteration_order(&names)
            .into_iter()
            .map(|i| names[i].to_string())
            .collect()
    }

    /// `fetch()`: `FetchHeaderList` — `std::multimap`, имена вставляются по алфавиту.
    fn fetch(author: &[&str]) -> Vec<String> {
        walk(&author_insertion(author, RequestSource::Fetch))
    }

    /// XHR: вставка — обход собственной `HTTPHeaderMap` XHR.
    fn xhr(author: &[&str]) -> Vec<String> {
        walk(&author_insertion(author, RequestSource::Xhr))
    }

    #[test]
    fn order_matches_chrome_many_names() {
        assert_eq!(
            fetch(&MANY),
            [
                "x-request-id",
                "authorization",
                "cache-control",
                "sec-ch-ua-platform",
                "x-csrf-token",
                "pragma",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "x-requested-with",
                "x-very-long-custom-header-name-for-hash",
                "x-client-version",
                "content-type",
                "x-twenty-one-chars-hd",
                "user-agent",
            ]
        );
        assert_eq!(
            xhr(&MANY),
            [
                "x-request-id",
                "authorization",
                "x-csrf-token",
                "cache-control",
                "pragma",
                "sec-ch-ua",
                "sec-ch-ua-mobile",
                "sec-ch-ua-platform",
                "x-very-long-custom-header-name-for-hash",
                "x-requested-with",
                "x-client-version",
                "content-type",
                "x-twenty-one-chars-hd",
                "user-agent",
            ]
        );
    }

    /// Пара с общей ячейкой: у `fetch()` порядок не зависит от добавления, у XHR —
    /// первым добавленный (Chrome 157).
    #[test]
    fn colliding_pair_matches_chrome() {
        let auth_first = [
            "sec-ch-ua-platform",
            "authorization",
            "x-csrf-token",
            "user-agent",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
        ];
        let csrf_first = [
            "sec-ch-ua-platform",
            "x-csrf-token",
            "authorization",
            "user-agent",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
        ];
        assert_eq!(fetch(&["x-csrf-token", "authorization"]), auth_first);
        assert_eq!(fetch(&["authorization", "x-csrf-token"]), auth_first);
        assert_eq!(xhr(&["x-csrf-token", "authorization"]), csrf_first);
        assert_eq!(xhr(&["authorization", "x-csrf-token"]), auth_first);
    }

    /// Каждое имя — один раз, повтор в другом регистре не добавляется.
    #[test]
    fn order_is_permutation_without_duplicates() {
        let names = ["a", "B", "b", "x-1", "x-2", "x-3", "x-4", "x-5", "x-6", "x-7", "x-8", "x-9"];
        let mut got = iteration_order(&names);
        assert_eq!(got.len(), names.len() - 1);
        got.sort_unstable();
        assert_eq!(got, [0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    }
}
