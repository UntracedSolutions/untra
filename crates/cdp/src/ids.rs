//! Случайные идентификаторы целей и браузера: из ОС, не из зерна сессии и не подряд (ADR 055).
//! Чужая страница, видящая `127.0.0.1:<порт>`, не должна угадать адрес `/json/close/<id>`.

fn bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| format!("random id: {e}"))?;
    Ok(b)
}

/// Идентификатор цели, как у Chrome (`base::UnguessableToken::ToString`): 32 шестнадцатеричных знака в верхнем регистре.
pub fn random_target_id() -> Result<String, String> {
    Ok(bytes::<16>()?.iter().map(|x| format!("{x:02X}")).collect())
}

/// Идентификатор браузера в пути `/devtools/browser/<id>`, как у Chrome (`base::Uuid::GenerateRandomV4().AsLowercaseString()`):
/// `8-4-4-4-12` строчных шестнадцатеричных знаков, версия 4, вариант 1.
pub fn random_browser_id() -> Result<String, String> {
    let mut b = bytes::<16>()?;
    b[6] = b[6] & 0x0F | 0x40;
    b[8] = b[8] & 0x3F | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_id_shape_and_variety() {
        let (a, b) = (random_target_id().unwrap(), random_target_id().unwrap());
        assert_ne!(a, b);
        for id in [&a, &b] {
            assert!(id.len() == 32 && id.bytes().all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c)), "{id}");
        }
    }

    #[test]
    fn browser_id_is_lowercase_v4_guid() {
        let id = random_browser_id().unwrap();
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12], "{id}");
        assert!(id.bytes().all(|c| c == b'-' || c.is_ascii_digit() || (b'a'..=b'f').contains(&c)), "{id}");
        assert!(parts[2].starts_with('4') && "89ab".contains(&parts[3][..1]), "{id}");
        assert_ne!(id, random_browser_id().unwrap());
    }
}
