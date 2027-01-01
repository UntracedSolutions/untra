//! Адрес в сообщениях (stderr, журналы): без логина и пароля.

use std::borrow::Cow;

/// Userinfo сериализованного адреса вместе с `@` (`bob:pw@` у `http://bob:pw@h/`); у `blob:` и
/// `filesystem:` — вложенного адреса.
#[must_use]
pub fn userinfo(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once(':')?;
    if matches!(scheme, "blob" | "filesystem") {
        return userinfo(rest);
    }
    let rest = rest.strip_prefix("//")?;
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    // Внутри userinfo канонизация пишет `@` как `%40`; у неразобранного адреса — до последней.
    authority.rfind('@').map(|at| &authority[..=at])
}

/// Адрес для сообщения: без логина и пароля, остальное — как есть.
#[must_use]
pub fn without_userinfo(url: &str) -> Cow<'_, str> {
    match userinfo(url) {
        Some(u) => Cow::Owned(url.replacen(&format!("//{u}"), "//", 1)),
        None => Cow::Borrowed(url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;

    #[test]
    fn userinfo_is_cut() {
        for (url, want) in [
            ("http://bob:pw@h/a?b#c", "http://h/a?b#c"),
            ("https://token@h:8443/", "https://h:8443/"),
            ("http://:pw@h/", "http://h/"),
            ("ws://bob:p@w@h/s", "ws://h/s"),
            ("ftp://bob:pw@[::1]/", "ftp://[::1]/"),
            ("foo://bob:pw@h", "foo://h"),
            ("blob:http://bob:pw@h/id", "blob:http://h/id"),
            (
                "filesystem:http://bob:pw@h/temporary/x",
                "filesystem:http://h/temporary/x",
            ),
        ] {
            assert_eq!(without_userinfo(Url::parse(url).as_str()), want, "{url}");
        }
    }

    #[test]
    fn other_urls_are_kept() {
        for url in [
            "",
            "http://h/a@b",
            "http://h/?u=x:y@z",
            "http://h/#x:y@z",
            "http://h/http://x:y@z/",
            "about:blank",
            "mailto:bob@h",
            "data:text/html,//x:y@z/",
            "file:///a@b",
            "blob:null/id",
        ] {
            assert_eq!(without_userinfo(url), url);
            assert!(matches!(without_userinfo(url), Cow::Borrowed(_)), "{url}");
        }
    }
}
