//! Разбор URL как в Chrome поверх `untra_url` (ADR 038).

use untra_url::{Url, url_utils};

fn parse(input: &str, base: Option<&str>) -> Url {
    match base {
        Some(b) => Url::join(&Url::parse(b), input),
        None => Url::parse(input),
    }
}

fn href(input: &str, base: Option<&str>) -> Option<String> {
    let u = parse(input, base);
    u.is_valid().then(|| u.as_str().to_owned())
}

fn ok(input: &str, base: Option<&str>) -> String {
    href(input, base).unwrap_or_else(|| "FAIL".into())
}

fn origin(input: &str) -> String {
    url_utils::origin(&Url::parse(input))
}

fn apply(u: &Url, f: impl FnOnce(&Url) -> Option<Url>) -> Url {
    f(u).unwrap_or_else(|| u.clone())
}

#[test]
fn relative_same_scheme_against_base() {
    assert_eq!(
        ok("http:foo.com", Some("http://example.org/foo/bar")),
        "http://example.org/foo/foo.com"
    );
    assert_eq!(ok("///test", Some("http://example.org/")), "http://test/");
}

#[test]
fn ascii_host_skips_label_validation_non_ascii_uses_uts46() {
    assert_eq!(ok("https://xn--/", None), "https://xn--/");
    assert_eq!(
        ok("http://a.b.c.xn--pokxncvks", None),
        "http://a.b.c.xn--pokxncvks/"
    );
    assert_eq!(ok("https://faß.de/", None), "https://xn--fa-hia.de/");
    assert_eq!(href("https://a\u{200d}b\u{3002}c/", None), None);
}

#[test]
fn file_hosts_and_drive_letters() {
    assert_eq!(ok("file://example.net/C:/", None), "file://example.net/C:/");
    assert_eq!(ok("file:.//p", None), "file:////p");
    assert_eq!(
        ok("/c:/foo/bar", Some("file://host/path")),
        "file://host/c:/foo/bar"
    );
}

#[test]
fn path_dot_prefix_and_empty_host() {
    assert_eq!(ok("non-spec:/.//p", None), "non-spec:/.//p");
    assert_eq!(ok("sc://test@test/", None), "sc://test@test/");
}

#[test]
fn setter_keeps_host_when_port_overflows() {
    let u = parse("http://example.net/path", None);
    let u = apply(&u, |u| url_utils::set_host(u, "example.com:65536"));
    assert_eq!(u.as_str(), "http://example.com/path");
}

#[test]
fn blob_origin_and_ipv6_ipv4() {
    assert_eq!(origin("blob:blob:https://example.org/"), "null");
    assert_eq!(origin("blob:https://example.org/x"), "https://example.org");
    assert_eq!(ok("http://[1:0::]/", None), "http://[1::]/");
    assert_eq!(ok("http://0x7f.1/", None), "http://127.0.0.1/");
}

#[test]
fn opaque_path_keeps_spaces_before_query_and_fragment() {
    assert_eq!(
        ok("non-special:opaque  ?hi", None),
        "non-special:opaque  ?hi"
    );
    assert_eq!(
        ok("non-special:opaque \t #hi", None),
        "non-special:opaque  #hi"
    );
    let u = parse("data:space  ?query#fragment", None);
    let u = apply(&u, |u| url_utils::set_search(u, ""));
    assert_eq!(u.as_str(), "data:space  #fragment");
}

#[test]
fn origin_of_blob_for_any_special_scheme_except_file() {
    for (input, expected) in [
        ("blob:ftp://host/path", "ftp://host"),
        ("blob:ws://example.org/", "ws://example.org"),
        ("blob:wss://example.org/", "wss://example.org"),
        ("blob:file:///x", "file://"),
        ("blob:foo://host/", "null"),
    ] {
        assert_eq!(origin(input), expected, "{input}");
    }
}

#[test]
fn chrome_encoding_of_quote_and_pipe() {
    assert_eq!(ok("notspecial://host/?'", None), "notspecial://host/?%27");
    assert_eq!(ok("foo://u'v:p'w@host/", None), "foo://u%27v:p%27w@host/");
    assert_eq!(ok("foo://host/a|b'c", None), "foo://host/a%7Cb'c");
    assert_eq!(
        ok("data:text/plain,a'|b#c'", None),
        "data:text/plain,a'|b#c'"
    );
}

#[test]
fn chrome_host_accepts_space_and_star() {
    assert_eq!(ok("http://a b/", None), "http://a%20b/");
    assert_eq!(ok("http://ho%20st/", None), "http://ho%20st/");
    assert_eq!(
        ok("http://192.168.0.1 hello/", None),
        "http://192.168.0.1%20hello/"
    );
    assert_eq!(ok("http://a*b/", None), "http://a%2Ab/");
    assert_eq!(ok("http://a<b/", None), "FAIL");
}

#[test]
fn chrome_standard_schemes_drop_port_zero_and_have_tuple_origin() {
    assert_eq!(ok("chrome-extension://x:0", None), "chrome-extension://x/");
    assert_eq!(origin("chrome-extension://x:0"), "chrome-extension://x");
    assert_eq!(ok("chrome-native://x:0", None), "chrome-native://x/");
    assert_eq!(origin("chrome-native://x:0"), "null");
    assert_eq!(ok("foo://x:0/", None), "foo://x:0/");
    assert_eq!(origin("foo://x/"), "null");
}

#[test]
fn data_url_keeps_tab_and_newline_others_strip() {
    assert_eq!(ok("data:a#b\tc", None), "data:a#b%09c");
    assert_eq!(ok("http://h/#b\tc", None), "http://h/#bc");
}

#[test]
fn non_special_backslash_relative() {
    assert_eq!(ok("\\a", Some("foo://foo/a")), "foo://foo/a");
    assert_eq!(ok("\\/a", Some("foo://foo/a")), "foo:/\\/a");
    assert_eq!(ok("\\\\a", Some("foo://foo/a")), "foo:/\\\\a");
}

#[test]
fn file_urls_as_in_chrome() {
    let b = Some("file:///tmp/mock/path");
    assert_eq!(
        ok("file:c:\\foo\\bar.html", b),
        "file:///tmp/mock/c:/foo/bar.html"
    );
    assert_eq!(ok("C|/foo/bar", b), "file:///tmp/mock/C%7C/foo/bar");
    assert_eq!(ok("file:/C|/", None), "file:///C%7C/");
    assert_eq!(ok("..", Some("file:///C:/")), "file:///");
    assert_eq!(ok("/", Some("file://h/C:/a/b")), "file://h/");
    assert_eq!(ok("file:////foo", None), "file:///foo");
    assert_eq!(ok("file:\\\\\\\\?fox", None), "file:///?fox");
    assert_eq!(ok("////one/two", Some("file:///")), "file:///one/two");
    assert_eq!(
        ok("//localhost//pig", Some("file://lion/")),
        "file://localhost//pig"
    );
    assert_eq!(ok("file://localhost/test", None), "file://localhost/test");
    assert_eq!(ok("file://localhost/C:/x", None), "file:///C:/x");
    assert_eq!(ok("file://C|/", None), "FAIL");
    assert_eq!(ok("file://C:/", Some("file://host/")), "FAIL");
    assert_eq!(ok("//d:", Some("file:///C:/a/b")), "FAIL");
    assert_eq!(ok("file:///w|m", None), "file:///w%7Cm");
}

#[test]
fn setters_as_in_chrome() {
    let u = parse("https://example.net?lang=en#nav", None);
    let u = apply(&u, |u| url_utils::set_search(u, "?"));
    assert_eq!(u.as_str(), "https://example.net/#nav");
    let u = apply(&u, |u| url_utils::set_search(u, "\ta'b"));
    assert_eq!(u.as_str(), "https://example.net/?a%27b#nav");
    let u = parse("https://x/", None);
    let u = apply(&u, |u| url_utils::set_protocol(u, "\thttp"));
    assert_eq!(u.as_str(), "https://x/");
    let u = parse("ssh://me@example.net", None);
    let u = apply(&u, |u| url_utils::set_protocol(u, "http"));
    assert_eq!(u.as_str(), "http://me@example.net/");
    let u = parse("http://example.net/", None);
    let u = apply(&u, |u| url_utils::set_protocol(u, "b"));
    assert_eq!(u.as_str(), "http://example.net/");
    let u = parse("file://y/", None);
    let u = apply(&u, |u| url_utils::set_host(u, "x:123"));
    assert_eq!(u.as_str(), "file://x/");
}
