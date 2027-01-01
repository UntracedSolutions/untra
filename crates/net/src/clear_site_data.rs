//! `Clear-Site-Data`: какие виды данных называет заголовок ответа
//! (`net/url_request/clear_site_data.cc`). Регистр и кавычки значимы; `"*"` —
//! `cookies`, `storage`, `cache` и `clientHints`.

use http::HeaderMap;

pub(crate) const COOKIES: &str = "\"cookies\"";
pub(crate) const CLIENT_HINTS: &str = "\"clientHints\"";
pub(crate) const CACHE: &str = "\"cache\"";
const WILDCARD: &str = "\"*\"";

/// Назван ли вид `kind` среди значений заголовка: элементы через запятую без пробелов
/// по краям.
pub(crate) fn names<'a>(values: impl IntoIterator<Item = &'a [u8]>, kind: &str) -> bool {
    values
        .into_iter()
        .flat_map(|v| v.split(|&b| b == b','))
        .map(<[u8]>::trim_ascii)
        .any(|t| t == kind.as_bytes() || t == WILDCARD.as_bytes())
}

/// Что ответ велит сделать с cookies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cookies {
    Keep,
    /// Вид назван: `Set-Cookie` этого ответа не сохраняется
    /// (`ClearSiteDataHeaderContainsCookiesOrWildcard`), но удаления нет — в
    /// заголовке не только ASCII (`ClearSiteDataHandler::ParseHeader`).
    Block,
    /// И не сохраняется, и удаляется стоящее.
    Clear,
}

pub(crate) fn cookies(headers: &HeaderMap) -> Cookies {
    let values = || headers.get_all("clear-site-data").iter().map(http::HeaderValue::as_bytes);
    if !names(values(), COOKIES) {
        Cookies::Keep
    } else if values().all(<[u8]>::is_ascii) {
        Cookies::Clear
    } else {
        Cookies::Block
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn cookies_need_an_exact_token() {
        let of = |values: &[&str]| {
            let mut h = HeaderMap::new();
            for v in values {
                h.append("clear-site-data", HeaderValue::from_bytes(v.as_bytes()).unwrap());
            }
            cookies(&h)
        };
        for yes in [&["\"cookies\""][..], &["\"cache\" ,\t\"cookies\" "], &["\"cache\"", "\"*\""], &["x,\"*\""]] {
            assert_eq!(of(yes), Cookies::Clear, "{yes:?}");
        }
        for no in [&[][..], &[""], &["cookies"], &["*"], &["\"Cookies\""], &["\"cookies\"; a"], &["\"storage\", \"cache\""]] {
            assert_eq!(of(no), Cookies::Keep, "{no:?}");
        }
        assert_eq!(of(&["\"cookies\"", "é"]), Cookies::Block);
    }
}
