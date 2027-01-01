//! Subresource Integrity для `fetch()` (SRI §3.3: «does response match metadataList»):
//! `sha256`/`sha384`/`sha512`, хеш — base64 или base64url, дополнение необязательно.

use untra_crypto::{Hash, digest};

fn b64(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// `true` — тело подходит под `metadata` (нет ни одной допустимой записи — тоже подходит).
pub(crate) fn matches(metadata: &str, body: &[u8]) -> bool {
    let entries: Vec<(u8, Hash, Vec<u8>)> = metadata
        .split([' ', '\t', '\n', '\r', '\x0c'])
        .filter_map(|t| {
            // Chromium (subresource_integrity.cc): `sha256`/`sha-256` и т. д., регистр значим.
            let (rank, h, rest) = [
                ("sha256-", 1, Hash::Sha256),
                ("sha-256-", 1, Hash::Sha256),
                ("sha384-", 2, Hash::Sha384),
                ("sha-384-", 2, Hash::Sha384),
                ("sha512-", 3, Hash::Sha512),
                ("sha-512-", 3, Hash::Sha512),
            ]
            .into_iter()
            .find_map(|(p, rank, h)| t.strip_prefix(p).map(|rest| (rank, h, rest)))?;
            let hash = rest.split('?').next()?;
            Some((rank, h, b64(hash).filter(|d| !d.is_empty())?))
        })
        .collect();
    let Some(top) = entries.iter().map(|e| e.0).max() else {
        return true;
    };
    entries
        .iter()
        .filter(|e| e.0 == top)
        .any(|(_, h, want)| digest(*h, body) == *want)
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn strongest_wins() {
        // sha256("") = 47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=
        let ok = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        assert!(matches("", b""));
        assert!(matches(ok, b""));
        assert!(!matches(ok, b"x"));
        assert!(matches("junk sha1-aa", b"x"));
        // Префиксы регистрозависимы (Chromium subresource_integrity.cc): `SHA256-` не алгоритм.
        assert!(matches("SHA256-AAAA", b"x"));
        assert!(matches("Sha512-AAAA", b"x"));
        // Дефисные имена принимаются: `sha-256-` — тот же алгоритм.
        assert!(matches("sha-256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=", b""));
        assert!(!matches("sha-256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=", b"x"));
        assert!(!matches("sha-384-AAAA sha-512-AAAA", b"x"));
        assert!(matches("SHA-256-AAAA", b"x"));
        let bad512 = format!("sha512-{}", "A".repeat(86));
        assert!(!matches(&format!("{ok} {bad512}"), b""));
        assert!(matches(
            "sha256-47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU",
            b""
        ));
    }
}
