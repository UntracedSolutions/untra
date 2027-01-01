//! Метаданные целостности атрибута `integrity` (Blink `SubresourceIntegrity::ParseIntegrityAttribute`,
//! `IntegrityMetadataSet`): только для сверки запроса с предзагрузкой (Blink
//! `Resource::MustRefetchDueToIntegrityMetadata`); проверка содержимого — долг SPEC.

/// Алгоритм метаданных (Blink `IntegrityAlgorithm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Algorithm {
    Sha256,
    Sha384,
    Sha512,
    Ed25519,
}

/// Дайджест: байты base64 или — неразборный base64 — нормализованный текст (Blink оставляет
/// результат неудачного `Base64Decode` как есть; разные неразборные значения здесь различны).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Digest {
    Bytes(Vec<u8>),
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Metadata {
    algorithm: Algorithm,
    digest: Digest,
}

/// Разобранный набор (Blink `IntegrityMetadataSet`): хеши и открытые ключи по порядку
/// атрибута, без повторов; равенство — с учётом порядка.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IntegritySet {
    hashes: Vec<Metadata>,
    public_keys: Vec<Metadata>,
}

impl IntegritySet {
    /// Разбор значения `integrity` (нет атрибута — пустой набор): лексемы через пробелы ASCII,
    /// у каждой — префикс алгоритма с `-` (с учётом регистра; неизвестный — лексема
    /// пропускается), дайджест до `?` из символов base64 и base64url (иначе пропускается).
    pub(crate) fn parse(attr: Option<&str>) -> IntegritySet {
        const PREFIXES: [(&str, Algorithm); 7] = [
            ("sha256", Algorithm::Sha256),
            ("sha-256", Algorithm::Sha256),
            ("sha384", Algorithm::Sha384),
            ("sha-384", Algorithm::Sha384),
            ("sha512", Algorithm::Sha512),
            ("sha-512", Algorithm::Sha512),
            ("ed25519", Algorithm::Ed25519),
        ];
        let mut set = IntegritySet::default();
        for token in attr.unwrap_or("").split([' ', '\t', '\n', '\x0c', '\r', '\x0b']) {
            let Some((algorithm, rest)) = PREFIXES.iter().find_map(|(p, a)| Some((*a, token.strip_prefix(p)?.strip_prefix('-')?)))
            else {
                continue;
            };
            let digest = rest.split_once('?').map_or(rest, |(d, _)| d);
            let integrity_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '=');
            if digest.is_empty() || !digest.chars().all(integrity_char) {
                continue;
            }
            let normalized = digest.replace('-', "+").replace('_', "/");
            let digest = base64_decode(&normalized).map_or(Digest::Invalid(normalized), Digest::Bytes);
            let item = Metadata { algorithm, digest };
            let list = if algorithm == Algorithm::Ed25519 { &mut set.public_keys } else { &mut set.hashes };
            if !list.contains(&item) {
                list.push(item);
            }
        }
        set
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.hashes.is_empty() && self.public_keys.is_empty()
    }

    /// Запрос с метаданными `self` не берёт ресурс с метаданными `resource` (Blink
    /// `MustRefetchDueToIntegrityMetadata`): у запроса набор непуст и не равен набору ресурса.
    pub(crate) fn must_refetch(&self, resource: &IntegritySet) -> bool {
        !self.is_empty() && self != resource
    }
}

/// Base64 (Blink `Base64Decode` с `kNoPaddingValidation`: все `=` в конце снимаются, без
/// проверки их числа); неразборное — `None`.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    if s.len() % 4 == 1 {
        return None;
    }
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.as_bytes().chunks(4) {
        let mut acc = 0u32;
        for &c in chunk {
            acc = (acc << 6) | value(c)?;
        }
        acc <<= 6 * (4 - chunk.len() as u32);
        let bytes = acc.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_compare() {
        let a = IntegritySet::parse(Some("  sha256-AAAA  sha384-x\t"));
        assert_eq!(a, IntegritySet::parse(Some("sha-256-AAAA sha-384-x sha256-AAAA")));
        assert_eq!(a, IntegritySet::parse(Some("sha256-AAAA?opt md5-zz sha384-x SHA512-AAAA")));
        assert_ne!(a, IntegritySet::parse(Some("sha384-x sha256-AAAA")));
        assert_eq!(IntegritySet::parse(Some("sha256-_-8=")), IntegritySet::parse(Some("sha256-/+8")));
        assert!(IntegritySet::parse(Some("md5-x sha256- sha256-a*b")).is_empty());
        assert!(!IntegritySet::default().must_refetch(&a));
        assert!(IntegritySet::parse(Some("sha256-AAAB")).must_refetch(&a));
        assert_eq!(base64_decode("aGk="), Some(b"hi".to_vec()));
        assert_eq!(base64_decode("aGk"), Some(b"hi".to_vec()));
        assert_eq!(base64_decode("a"), None);
    }
}
