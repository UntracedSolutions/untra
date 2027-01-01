//! Регистрируемый домен (Chrome `GetDomainAndRegistry`, `INCLUDE_PRIVATE_REGISTRIES`).

use untra_net::registrable_domain as rd;

fn of(host: &str) -> Option<String> {
    rd(host)
}

fn some(domain: &str) -> Option<String> {
    Some(domain.to_string())
}

#[test]
fn ip_literals_have_none() {
    assert_eq!(of("127.0.0.1"), None);
    assert_eq!(of("93.184.216.34"), None);
    assert_eq!(of("[::1]"), None);
    assert_eq!(of("[2001:db8::1]"), None);
    assert_eq!(of(""), None, "пустой хост (`file:`)");
}

#[test]
fn dotless_and_localhost() {
    assert_eq!(of("localhost"), None, "неизвестный суффикс без метки перед ним");
    assert_eq!(of("localhost."), None);
    assert_eq!(of("intranet"), None);
    assert_eq!(of("a.localhost"), some("a.localhost"), "неизвестный суффикс — последняя метка");
    assert_eq!(of("b.a.localhost"), some("a.localhost"));
}

#[test]
fn public_suffix_and_private_registry() {
    assert_eq!(of("com"), None);
    assert_eq!(of("github.io"), None, "частный реестр учитывается");
    assert_eq!(of("user.github.io"), some("user.github.io"));
    assert_eq!(of("www.user.github.io"), some("user.github.io"));
    assert_eq!(of("ck"), None);
    assert_eq!(of("a.ck"), None, "по правилу `*.ck`");
    assert_eq!(of("b.a.ck"), some("b.a.ck"));
    assert_eq!(of("www.ck"), some("www.ck"), "исключение `!www.ck`");
}

#[test]
fn ordinary_domains() {
    assert_eq!(of("example.com"), some("example.com"));
    assert_eq!(of("a.b.example.com"), some("example.com"));
    assert_eq!(of("www.example.co.uk"), some("example.co.uk"));
    assert_eq!(of("www.a.test"), some("a.test"));
    assert_eq!(of("www.example.com."), some("example.com."), "конечная точка сохраняется");
    assert_eq!(of("WWW.Example.COM"), some("example.com"));
}

#[test]
fn idn_in_punycode() {
    assert_eq!(of("www.xn--bcher-kva.de"), some("xn--bcher-kva.de"));
    assert_eq!(of("xn--55qx5d.cn"), None, "`公司.cn` — публичный суффикс");
    assert_eq!(of("a.b.xn--55qx5d.cn"), some("b.xn--55qx5d.cn"));
    assert_eq!(of("xn--fiqs8s"), None);
    assert_eq!(of("xn--q9jyb4c.xn--fiqs8s"), some("xn--q9jyb4c.xn--fiqs8s"));
}
