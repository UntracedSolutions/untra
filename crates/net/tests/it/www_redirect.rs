//! Соседнее имя `www` при отказе сертификата по имени: случаи съёмки Chrome 157
//! на локальном сервере со своим CA.

use crate::common;

use std::time::{Duration, Instant};

use common::{*, www::{HOSTS, Leaf, Server, serve}};
use untra_net::{CertificateName, Client, FetchRequest, NetError};

fn client(s: &Server) -> Client {
    let mut b = Client::builder(profile()).allow_private(true).ca_pem(s.ca_pem.clone().into_bytes());
    for h in HOSTS {
        b = b.resolve(format!("{h}:{}:127.0.0.1", s.port).parse().unwrap());
    }
    b.build().unwrap()
}

/// Навигация на `host` отвергнута по имени.
async fn mismatch(c: &Client, s: &Server, host: &str, path: &str) -> CertificateName {
    let e = c.fetch(FetchRequest::navigate(format!("https://{host}:{}{path}", s.port))).await.unwrap_err();
    assert_eq!(e.chrome_error(), Some(("net::ERR_CERT_COMMON_NAME_INVALID", -200)), "{e:?}");
    let NetError::CertificateName(m) = e else { panic!("{e:?}") };
    assert!(s.seen.lock().unwrap().iter().all(|(_, h, ..)| h != host), "запрос ушёл на отвергнутое имя");
    m
}

#[tokio::test]
async fn probe_answers_200_both_ways() {
    for (name, open) in [(HOSTS[1], HOSTS[0]), (HOSTS[0], HOSTS[1])] {
        let s = serve(&[name], Leaf::Good, 200, &[("set-cookie", "p=1; Path=/")], Duration::ZERO).await;
        let c = client(&s);
        c.set_document_cookie(&url::Url::parse(&format!("https://{name}:{}/", s.port)).unwrap(), "sid=1; Path=/").unwrap();
        let m = mismatch(&c, &s, open, "/path/x?q=1&r=%20#frag").await;
        assert!(m.only_error, "{m:?}");
        assert_eq!(m.dns_names, [name]);
        let to = c.www_redirect(&m).await.expect("переход");
        assert_eq!(to, format!("https://{name}:{}/path/x?q=1&r=%20#frag", s.port));
        let seen = s.seen.lock().unwrap().clone();
        let [(method, host, path, headers)] = &seen[..] else { panic!("{seen:?}") };
        assert_eq!((method.as_str(), host.as_str(), path.as_str()), ("HEAD", name, "/path/x?q=1&r=%20"));
        let p = profile();
        let order: Vec<&str> = headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            order,
            ["sec-fetch-site", "sec-fetch-mode", "sec-fetch-dest", "user-agent", "accept-encoding", "accept-language", "priority"]
        );
        let value = |n: &str| headers.iter().find(|(h, _)| h == n).map(|(_, v)| v.as_str()).unwrap();
        assert_eq!(value("sec-fetch-site"), "none");
        assert_eq!(value("sec-fetch-mode"), "no-cors");
        assert_eq!(value("sec-fetch-dest"), "empty");
        assert_eq!(value("user-agent"), p.net.user_agent);
        assert_eq!(value("accept-encoding"), "gzip, deflate, br, zstd");
        assert_eq!(value("priority"), "u=4, i");
        // Cookie пробы не сохраняется, прежняя на месте.
        c.fetch(FetchRequest::navigate(to)).await.unwrap();
        let get = s.seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(get.0, "GET");
        assert_eq!(get.3.iter().filter(|(n, _)| n == "cookie").map(|(_, v)| v.as_str()).collect::<Vec<_>>(), ["sid=1"]);
    }
}

#[tokio::test]
async fn other_statuses_do_not_redirect() {
    for (status, headers) in [(301, &[("location", "/moved")][..]), (404, &[]), (204, &[])] {
        let s = serve(&[HOSTS[1]], Leaf::Good, status, headers, Duration::ZERO).await;
        let c = client(&s);
        let m = mismatch(&c, &s, HOSTS[0], "/").await;
        assert_eq!(c.www_redirect(&m).await, None, "{status}");
        assert_eq!(s.seen.lock().unwrap().len(), 1, "{status}: редирект пробы не исполняется");
    }
}

#[tokio::test]
async fn slow_probe() {
    let s = serve(&[HOSTS[1]], Leaf::Good, 200, &[], Duration::from_secs(2)).await;
    let c = client(&s);
    let m = mismatch(&c, &s, HOSTS[0], "/").await;
    assert!(c.www_redirect(&m).await.is_some());
    let s = serve(&[HOSTS[1]], Leaf::Good, 200, &[], Duration::from_secs(6)).await;
    let c = client(&s);
    let m = mismatch(&c, &s, HOSTS[0], "/").await;
    let start = Instant::now();
    assert_eq!(c.www_redirect(&m).await, None);
    let t = start.elapsed();
    assert!(t >= Duration::from_millis(3000) && t < Duration::from_millis(5000), "{t:?}");
}

#[tokio::test]
async fn no_probe_without_exact_pair_or_with_other_errors() {
    for (names, leaf, only_error) in [
        (&["*.untra-probe.com"][..], Leaf::Good, true),
        (&["other-untra-probe.com"][..], Leaf::Good, true),
        (&[HOSTS[1]][..], Leaf::Expired, false),
    ] {
        let s = serve(names, leaf, 200, &[], Duration::ZERO).await;
        let c = client(&s);
        let m = mismatch(&c, &s, HOSTS[0], "/").await;
        assert_eq!(m.only_error, only_error, "{names:?}");
        assert_eq!(c.www_redirect(&m).await, None, "{names:?}");
        assert!(s.seen.lock().unwrap().is_empty(), "{names:?}: пробы быть не должно");
    }
}

/// Недоверенная цепочка — прежняя ошибка, а не несовпадение имени.
#[tokio::test]
async fn untrusted_chain_is_not_a_name_error() {
    let s = serve(&[HOSTS[1]], Leaf::Good, 200, &[], Duration::ZERO).await;
    let mut b = Client::builder(profile()).allow_private(true);
    b = b.resolve(format!("{}:{}:127.0.0.1", HOSTS[0], s.port).parse().unwrap());
    let c = b.build().unwrap();
    let e = c.fetch(FetchRequest::navigate(format!("https://{}:{}/", HOSTS[0], s.port))).await.unwrap_err();
    assert!(matches!(e, NetError::Connect(_)), "{e:?}");
}

/// Самоподписанный лист и лист не для сервера с точным соседним именем: не ошибка одного имени, пробы нет.
#[tokio::test]
async fn self_signed_and_client_only_leaves_are_not_redirected() {
    for leaf in [Leaf::SelfSigned, Leaf::ClientOnly] {
        let s = serve(&[HOSTS[1]], leaf, 200, &[], Duration::ZERO).await;
        let c = client(&s);
        match c.fetch(FetchRequest::navigate(format!("https://{}:{}/", HOSTS[0], s.port))).await.unwrap_err() {
            NetError::CertificateName(m) => {
                assert!(!m.only_error, "{m:?}");
                assert_eq!(c.www_redirect(&m).await, None);
            }
            e => assert!(matches!(e, NetError::Connect(_)), "{e:?}"),
        }
        assert!(s.seen.lock().unwrap().is_empty(), "пробы быть не должно");
    }
}

/// Хост под HSTS (запись от ответа с годным сертификатом): ошибку не обойти.
#[tokio::test]
async fn hsts_host_is_not_redirected() {
    let good = serve(&HOSTS, Leaf::Good, 200, &[("strict-transport-security", "max-age=1000")], Duration::ZERO).await;
    let c = client(&good);
    let m = |only_error| CertificateName {
        url: format!("https://{}:{}/", HOSTS[0], good.port),
        only_error,
        dns_names: vec![HOSTS[1].into()],
        text: String::new(),
    };
    assert_eq!(c.www_redirect(&m(false)).await, None);
    assert!(c.www_redirect(&m(true)).await.is_some());
    // Проба по `www` записала HSTS только для него.
    let back = CertificateName {
        url: format!("https://{}:{}/", HOSTS[1], good.port),
        dns_names: vec![HOSTS[0].into()],
        ..m(true)
    };
    assert_eq!(c.www_redirect(&back).await, None);
}
