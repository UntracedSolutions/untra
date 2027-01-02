//! Клиентские подсказки против своего HTTPS-сервера на 127.0.0.1: значения —
//! из профиля (макет Windows x64 Chrome 157 и linux), высокоэнтропийные — только
//! по `Accept-CH`/`Critical-CH`, как в Chrome 157; порядок заголовков от ОС не
//! зависит.

use crate::common;

use std::net::SocketAddr;

use common::*;
use untra_net::{
    Client, ClientBuilder, ClientHintsPolicy, Credentials, Destination, FetchRequest, FrameDestination, HintAllowlist,
    Nested, RedirectMode, ReferrerPolicy, RequestMode, RequestSource, ResolveOverride, Subresource,
};
use untra_profile::{
    Profile, derive,
    types::{Os, OsFamily, UaBrand},
};

/// Макет профиля Windows 11 x64:
/// отличия от linux — только то, что Chrome 157 отдаёт по-другому на Windows.
fn windows() -> Profile {
    let mut p = profile();
    p.meta.os = Os {
        family: OsFamily::Windows,
        version: "10.0.26100".into(),
        arch: p.meta.os.arch,
    };
    p.net.user_agent =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36"
            .into();
    p.net.accept_language = "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7".into();
    let ch = &mut p.net.client_hints;
    ch.platform = "Windows".into();
    ch.platform_version = "19.0.0".into();
    ch.architecture = "x86".into();
    ch.bitness = "64".into();
    ch.wow64 = false;
    ch.model = String::new();
    ch.mobile = false;
    p.connection.rtt_raw_ms = 100;
    p.connection.downlink_raw_kbps = 1450;
    p
}

/// Все подсказки `WebClientHintsType` Chrome 157.
const ALL: &str = "device-memory, dpr, width, viewport-width, rtt, downlink, ect, sec-ch-ua, sec-ch-ua-arch, \
                   sec-ch-ua-platform, sec-ch-ua-model, sec-ch-ua-mobile, sec-ch-ua-full-version, \
                   sec-ch-ua-platform-version, sec-ch-prefers-color-scheme, sec-ch-ua-bitness, \
                   sec-ch-viewport-height, sec-ch-device-memory, sec-ch-dpr, sec-ch-width, sec-ch-viewport-width, \
                   sec-ch-ua-full-version-list, sec-ch-ua-wow64, save-data, sec-ch-prefers-reduced-motion, \
                   sec-ch-ua-form-factors, sec-ch-prefers-reduced-transparency";

/// Блок подсказок навигации Chrome 157 со всеми подсказками (без `save-data`:
/// в профилях он выключен).
const NAV_BLOCK: [&str; 24] = [
    "device-memory",
    "sec-ch-device-memory",
    "dpr",
    "sec-ch-dpr",
    "viewport-width",
    "sec-ch-viewport-width",
    "sec-ch-viewport-height",
    "rtt",
    "downlink",
    "ect",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-full-version",
    "sec-ch-ua-arch",
    "sec-ch-ua-platform",
    "sec-ch-ua-platform-version",
    "sec-ch-ua-model",
    "sec-ch-ua-bitness",
    "sec-ch-ua-wow64",
    "sec-ch-ua-full-version-list",
    "sec-ch-ua-form-factors",
    "sec-ch-prefers-color-scheme",
    "sec-ch-prefers-reduced-motion",
    "sec-ch-prefers-reduced-transparency",
];

const LOW: [&str; 3] = ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"];

fn resolve(host: &str, addr: SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn names(h: &[(String, String)]) -> Vec<&str> {
    h.iter().map(|(n, _)| n.as_str()).collect()
}

fn hints(h: &[(String, String)]) -> Vec<&str> {
    names(h).into_iter().filter(|n| n.starts_with("sec-ch-") || NAV_BLOCK.contains(n)).collect()
}

/// Клиент профиля `p` к серверу `addr` под именами `a.test`, `b.test`.
fn builder(p: Profile, addr: SocketAddr, ca_pem: &str) -> ClientBuilder {
    let mut b: ClientBuilder = Client::builder(p).ca_pem(ca_pem.as_bytes().to_vec()).allow_private(true);
    for h in ["a.test", "b.test"] {
        b = b.resolve(resolve(h, addr));
    }
    b
}

/// Клиент профиля `p` со своим HTTPS-сервером.
async fn client(p: Profile) -> (Client, u16) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    (builder(p, addr, &tls.ca_pem).build().unwrap(), addr.port())
}

async fn fetch(c: &Client, req: FetchRequest) -> Vec<(String, String)> {
    let r = c.fetch(req).await.unwrap();
    assert_eq!(r.status, 200, "{}", r.url);
    echoed_headers(&String::from_utf8(r.body).unwrap())
}

async fn navigate(c: &Client, url: &str) -> Vec<(String, String)> {
    fetch(c, FetchRequest::navigate(url)).await
}

/// Навигация, сохраняющая для `a.test` все подсказки.
async fn accept_all(c: &Client, port: u16) {
    navigate(c, &format!("https://a.test:{port}/accept?ach={}", enc(ALL))).await;
}

fn frame(parent: &str, ancestors: &[&str]) -> Nested {
    Nested {
        destination: FrameDestination::Iframe,
        initiator: parent.to_string(),
        referrer: None,
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        ancestors: ancestors.iter().map(|a| a.to_string()).collect(),
    }
}

fn script(doc: &str) -> Subresource {
    Subresource {
        destination: Destination::Script,
        mode: RequestMode::NoCors,
        credentials: Credentials::Include,
        initiator: doc.to_string(),
        referrer: None,
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: Vec::new(),
        redirect: RedirectMode::Follow,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

fn subresource(url: &str, doc: &str, top: Option<&str>) -> FetchRequest {
    let mut r = FetchRequest::subresource(url, script(doc));
    r.top_frame = top.map(str::to_string);
    r
}

/// Значения ОС — из профиля: UA, язык и UA-подсказки макета Windows.
#[tokio::test]
async fn windows_values_come_from_profile() {
    let p = windows();
    let major = 157;
    let brand = p.meta.browser.brand.clone();
    let (c, port) = client(p.clone()).await;
    let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
    assert_eq!(get(&h, "user-agent"), Some(p.net.user_agent.as_str()));
    assert_eq!(get(&h, "accept-language"), Some("de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7"));
    assert_eq!(get(&h, "sec-ch-ua-platform"), Some("\"Windows\""));
    assert_eq!(get(&h, "sec-ch-ua-mobile"), Some("?0"));
    assert_eq!(get(&h, "sec-ch-ua"), Some(derive::sec_ch_ua(major, brand.as_deref()).as_str()));
    // До `Accept-CH` — только посылаемые по умолчанию.
    assert_eq!(hints(&h), ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"]);

    accept_all(&c, port).await;
    let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
    let want: Vec<(&str, String)> = vec![
        ("sec-ch-ua-platform-version", "\"19.0.0\"".into()),
        ("sec-ch-ua-arch", "\"x86\"".into()),
        ("sec-ch-ua-bitness", "\"64\"".into()),
        ("sec-ch-ua-wow64", "?0".into()),
        ("sec-ch-ua-model", "\"\"".into()),
        ("sec-ch-ua-form-factors", "\"Desktop\"".into()),
        (
            "sec-ch-ua-full-version-list",
            derive::sec_ch_ua_full_version_list(major, brand.as_deref(), &p.meta.chrome_version),
        ),
        ("sec-ch-ua-full-version", format!("\"{}\"", p.meta.chrome_version)),
        ("device-memory", format!("{}", p.navigator.device_memory)),
        ("sec-ch-device-memory", format!("{}", p.navigator.device_memory)),
        ("dpr", format!("{}", p.screen.device_pixel_ratio)),
        ("viewport-width", p.screen.window.inner_width.to_string()),
        ("sec-ch-viewport-height", p.screen.window.inner_height.to_string()),
        // Профиль `linux-chrome157-draft` → соль 21; хеш «a.test» (C++ libc++) 1796668880 → множитель 1.10:
        // 100 мс → 110 → шаг 50 → 100; 1450 кбит/с → 1595 → 1600.
        ("rtt", "100".into()),
        ("downlink", "1.6".into()),
        ("ect", "4g".into()),
        ("sec-ch-prefers-reduced-transparency", "no-preference".into()),
    ];
    for (n, v) in &want {
        assert_eq!(get(&h, n), Some(v.as_str()), "{n}");
    }
    assert_eq!(get(&h, "width"), None);
    assert_eq!(get(&h, "save-data"), None);
}

/// Порядок навигации, редиректа, кадра и подресурса один у Windows и linux.
#[tokio::test]
async fn order_does_not_depend_on_os() {
    async fn run(p: Profile) -> Vec<Vec<String>> {
        let (c, port) = client(p).await;
        let a = format!("https://a.test:{port}");
        let mut out = Vec::new();
        let mut push = |h: Vec<(String, String)>| out.push(h.into_iter().map(|(n, _)| n).collect());
        push(navigate(&c, &format!("{a}/x")).await);
        accept_all(&c, port).await;
        push(navigate(&c, &format!("{a}/x")).await);
        push(navigate(&c, &format!("{a}/status/302?to=/y")).await);
        push(fetch(&c, FetchRequest::nested(format!("{a}/f"), frame(&a, &[&a]))).await);
        push(fetch(&c, subresource(&format!("{a}/s"), &a, Some(&a))).await);
        out
    }
    assert_eq!(run(windows()).await, run(profile()).await);
}

/// Первый запрос навигации: блок подсказок — на месте первой подсказки
/// `net.header_order`; после редиректа — сразу после `sec-fetch-dest`
/// (захват Chrome 157).
#[tokio::test]
async fn navigation_hint_block_places() {
    let (c, port) = client(windows()).await;
    accept_all(&c, port).await;
    let tail = [
        "upgrade-insecure-requests",
        "user-agent",
        "accept",
        "sec-fetch-site",
        "sec-fetch-mode",
        "sec-fetch-user",
        "sec-fetch-dest",
        "accept-encoding",
        "accept-language",
        "priority",
    ];
    let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
    let want: Vec<&str> = NAV_BLOCK.iter().chain(&tail).copied().collect();
    assert_eq!(names(&h), want);

    let r = c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/status/302?to=/y"))).await.unwrap();
    let h = echoed_headers(&String::from_utf8(r.body).unwrap());
    let mut want: Vec<&str> = tail.to_vec();
    let at = want.iter().position(|n| *n == "sec-fetch-dest").unwrap() + 1;
    want.splice(at..at, NAV_BLOCK);
    assert_eq!(names(&h), want);
}

/// `Accept-CH` заменяет набор происхождения целиком; пустой — снимает;
/// с `Clear-Site-Data` `"cache"` — не действует, а набор снимается
/// (clear_site_data_utils.cc:183-198); неверный — не действует; другого
/// происхождения не касается.
#[tokio::test]
async fn accept_ch_replaces_set_per_origin() {
    let (c, port) = client(windows()).await;
    let a = format!("https://a.test:{port}");
    navigate(&c, &format!("{a}/1?ach={}", enc("sec-ch-ua-arch, sec-ch-ua-bitness"))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), [LOW[0], LOW[1], "sec-ch-ua-arch", LOW[2], "sec-ch-ua-bitness"]);
    assert_eq!(hints(&navigate(&c, &format!("https://b.test:{port}/x")).await), LOW);

    navigate(&c, &format!("{a}/2?ach={}", enc("sec-ch-ua-wow64"))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), [LOW[0], LOW[1], LOW[2], "sec-ch-ua-wow64"]);

    navigate(&c, &format!("{a}/3?ach={}", enc("\"sec-ch-ua-arch\""))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), [LOW[0], LOW[1], LOW[2], "sec-ch-ua-wow64"]);

    navigate(&c, &format!("{a}/4?ach={}&csd={}", enc("sec-ch-ua-arch"), enc("\"cache\""))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), LOW);

    navigate(&c, &format!("{a}/2?ach={}", enc("sec-ch-ua-wow64"))).await;
    navigate(&c, &format!("{a}/5?ach=")).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), LOW);
}

/// `Clear-Site-Data` `"clientHints"`, `"cookies"`, `"cache"` или `"*"` снимает набор
/// происхождения ответа (clear_site_data_utils.cc:183-198), `Accept-CH` того же ответа не
/// действует; `"storage"` набор не трогает и `Accept-CH` не отменяет
/// (`PopulateParsedHeaders`, parsed_headers.cc:83-102). Подресурс первой
/// стороны чистит, третьей — нет (`IsThirdPartyContext`).
#[tokio::test]
async fn clear_site_data_client_hints_clears_store() {
    let (c, port) = client(windows()).await;
    let a = format!("https://a.test:{port}");
    let wow = [LOW[0], LOW[1], LOW[2], "sec-ch-ua-wow64"];
    for csd in ["\"clientHints\"", "\"cookies\"", "\"cache\"", "\"*\""] {
        navigate(&c, &format!("{a}/1?ach=sec-ch-ua-wow64")).await;
        navigate(&c, &format!("{a}/2?csd={}", enc(&format!("\"storage\", {csd}")))).await;
        assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), LOW, "{csd}");
    }
    navigate(&c, &format!("{a}/1?ach=sec-ch-ua-wow64")).await;
    navigate(&c, &format!("{a}/2?ach=sec-ch-ua-arch&csd={}", enc("\"cookies\""))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), LOW);
    navigate(&c, &format!("{a}/2?ach=sec-ch-ua-arch&csd={}", enc("\"storage\""))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), [LOW[0], LOW[1], "sec-ch-ua-arch", LOW[2]]);
    navigate(&c, &format!("{a}/1?ach=sec-ch-ua-wow64")).await;
    navigate(&c, &format!("{a}/2?csd={}", enc("\"storage\""))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), wow);

    // Подресурс: ответ `a.test` в документе `b.test` — третья сторона.
    let s = format!("{a}/s?csd={}", enc("\"clientHints\""));
    let b = format!("https://b.test:{port}");
    fetch(&c, subresource(&s, &b, Some(&b))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), wow);
    fetch(&c, subresource(&s, &a, Some(&a))).await;
    assert_eq!(hints(&navigate(&c, &format!("{a}/x")).await), LOW);
}

/// `Accept-CH` ответа-редиректа сохраняется для его происхождения.
#[tokio::test]
async fn accept_ch_on_redirect() {
    let (c, port) = client(windows()).await;
    let to = format!("https://b.test:{port}/y");
    let h = navigate(&c, &format!("https://a.test:{port}/status/302?to={}&ach=sec-ch-ua-arch", enc(&to))).await;
    assert_eq!(get(&h, "sec-ch-ua-arch"), None);
    let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
    assert_eq!(get(&h, "sec-ch-ua-arch"), Some("\"x86\""));
}

/// Свои User-Agent и бренды по HTTP/2: значения — профиля, порядок заголовков — прежний; `sent = false` убирает только
/// подсказки UA, прочие по `Accept-CH` остаются.
#[tokio::test]
async fn own_user_agent_and_brands_over_http2() {
    let ask = |p: Profile| async move {
        let (c, port) = client(p).await;
        accept_all(&c, port).await;
        let r = c.fetch(FetchRequest::navigate(format!("https://a.test:{port}/x"))).await.unwrap();
        let body = String::from_utf8(r.body).unwrap();
        assert!(body.starts_with("version: HTTP/2.0\n"), "{body}");
        echoed_headers(&body)
    };
    let mut own = windows();
    own.net.user_agent = "Probe/9.1 (Any; OS)".into();
    own.net.client_hints.brands = Some(vec![UaBrand { brand: "Q\"u\\o".into(), version: "1\"2".into() }]);
    let mut off = own.clone();
    off.net.client_hints.sent = Some(false);
    let (default, own, off) = (ask(windows()).await, ask(own).await, ask(off).await);
    assert_eq!(names(&own), names(&default));
    assert_eq!(get(&own, "user-agent"), Some("Probe/9.1 (Any; OS)"));
    assert_eq!(get(&own, "sec-ch-ua"), Some(r#""Q\"u\\o";v="1\"2""#));
    assert_eq!(names(&off), names(&default).into_iter().filter(|n| !n.starts_with("sec-ch-ua")).collect::<Vec<_>>());
}

/// `Critical-CH`: перезапуск с исходного URL, блок подсказок — после
/// `accept`; по происхождению — один раз; критичная вне `Accept-CH` или уже
/// посланная — без перезапуска.
#[tokio::test]
async fn critical_ch_restarts_navigation() {
    let (c, port) = client(windows()).await;
    let url = format!("https://a.test:{port}/c?ach={}&cch=sec-ch-ua-arch", enc("sec-ch-ua-arch, sec-ch-ua-bitness"));
    let r = c.fetch(FetchRequest::navigate(url.clone())).await.unwrap();
    assert!(r.redirects.is_empty());
    let h = echoed_headers(&String::from_utf8(r.body).unwrap());
    assert_eq!(
        names(&h),
        [
            "upgrade-insecure-requests",
            "user-agent",
            "accept",
            "sec-ch-ua",
            "sec-ch-ua-mobile",
            "sec-ch-ua-arch",
            "sec-ch-ua-platform",
            "sec-ch-ua-bitness",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-user",
            "sec-fetch-dest",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    // Уже сохранено — первый запрос с ними, без перезапуска.
    let h = navigate(&c, &url).await;
    assert_eq!(names(&h)[..5], ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-arch", "sec-ch-ua-platform", "sec-ch-ua-bitness"]);

    // Критичная вне `Accept-CH` — не действует.
    let (c, port) = client(windows()).await;
    let h = navigate(&c, &format!("https://a.test:{port}/c?ach=sec-ch-ua-bitness&cch=sec-ch-ua-arch")).await;
    assert_eq!(hints(&h), LOW);
    assert_eq!(get(&navigate(&c, &format!("https://a.test:{port}/x")).await, "sec-ch-ua-bitness"), Some("\"64\""));

    // Редирект с `Critical-CH`: перезапуск всей цепочки с исходного URL;
    // итоговый запрос — шаг после редиректа (блок после `sec-fetch-dest`).
    let (c, port) = client(windows()).await;
    let start = format!("https://a.test:{port}/status/302?to=/z&ach=sec-ch-ua-arch&cch=sec-ch-ua-arch");
    let r = c.fetch(FetchRequest::navigate(start.clone())).await.unwrap();
    assert_eq!(r.redirects.len(), 1);
    assert_eq!(r.redirects[0].url, start);
    let h = echoed_headers(&String::from_utf8(r.body).unwrap());
    let n = names(&h);
    let dest = n.iter().position(|x| *x == "sec-fetch-dest").unwrap();
    assert_eq!(n[dest + 1..dest + 5], ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-arch", "sec-ch-ua-platform"]);
}

/// Кадр: высокоэнтропийные — только своему происхождению верхнего уровня при
/// цепочке предков того же происхождения; прочим — посылаемые по умолчанию.
#[tokio::test]
async fn frame_hints_follow_permissions_policy() {
    let (c, port) = client(windows()).await;
    accept_all(&c, port).await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let same = fetch(&c, FetchRequest::nested(format!("{a}/f"), frame(&a, &[&a]))).await;
    assert_eq!(get(&same, "sec-ch-ua-arch"), Some("\"x86\""));
    assert_eq!(hints(&same).len(), NAV_BLOCK.len());
    let cross = fetch(&c, FetchRequest::nested(format!("{b}/f"), frame(&a, &[&a]))).await;
    assert_eq!(hints(&cross), LOW);
    let nested = fetch(&c, FetchRequest::nested(format!("{a}/f"), frame(&a, &[&a, &b, &a]))).await;
    assert_eq!(hints(&nested), LOW);
    // Верхний уровень `b.test` без `Accept-CH`.
    let other_top = fetch(&c, FetchRequest::nested(format!("{b}/f"), frame(&b, &[&b]))).await;
    assert_eq!(hints(&other_top), LOW);
}

/// Подресурс: высокоэнтропийные — ресурсу своего происхождения документа
/// верхнего уровня, в порядке обхода таблицы Blink; на редиректе к чужому —
/// снимаются; без верхнего уровня — только по умолчанию.
#[tokio::test]
async fn subresource_hints_follow_permissions_policy() {
    let (c, port) = client(windows()).await;
    accept_all(&c, port).await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let h = fetch(&c, subresource(&format!("{a}/s"), &a, Some(&a))).await;
    assert_eq!(
        names(&h),
        [
            "sec-ch-ua-full-version-list",
            "sec-ch-ua-platform",
            "viewport-width",
            "device-memory",
            "sec-ch-ua",
            "sec-ch-dpr",
            "sec-ch-ua-model",
            "sec-ch-ua-mobile",
            "sec-ch-ua-form-factors",
            "sec-ch-ua-bitness",
            "sec-ch-ua-wow64",
            "sec-ch-ua-arch",
            "sec-ch-prefers-reduced-transparency",
            "sec-ch-ua-full-version",
            "sec-ch-viewport-width",
            "downlink",
            "sec-ch-viewport-height",
            "ect",
            "sec-ch-device-memory",
            "sec-ch-prefers-reduced-motion",
            "dpr",
            "sec-ch-prefers-color-scheme",
            "user-agent",
            "rtt",
            "sec-ch-ua-platform-version",
            "accept",
            "sec-fetch-site",
            "sec-fetch-mode",
            "sec-fetch-dest",
            "accept-encoding",
            "accept-language",
            "priority",
        ]
    );
    let to_b = format!("{a}/status/302?to={}", enc(&format!("{b}/s")));
    let h = fetch(&c, subresource(&to_b, &a, Some(&a))).await;
    assert_eq!(names(&h)[..4], ["sec-ch-ua-platform", "sec-ch-ua", "sec-ch-ua-mobile", "user-agent"]);
    assert_eq!(hints(&h).len(), 3);
    assert_eq!(hints(&fetch(&c, subresource(&format!("{b}/s"), &a, Some(&a))).await), [LOW[2], LOW[0], LOW[1]]);
    assert_eq!(hints(&fetch(&c, subresource(&format!("{a}/s"), &a, None)).await), [LOW[2], LOW[0], LOW[1]]);
    // Документ другого происхождения, чем верхний уровень (кадр `b.test`).
    assert_eq!(hints(&fetch(&c, subresource(&format!("{b}/s"), &b, Some(&a))).await), [LOW[2], LOW[0], LOW[1]]);
}

/// Набор `Accept-CH` переживает сессию — рядом с cookies.
#[tokio::test]
async fn accept_ch_persists_in_session_dir() {
    let dir = tempfile::tempdir().unwrap();
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let port = addr.port();
    let c = builder(windows(), addr, &tls.ca_pem).session_dir(dir.path()).build().unwrap();
    navigate(&c, &format!("https://a.test:{port}/1?ach=sec-ch-ua-arch")).await;
    drop(c);
    let c = builder(windows(), addr, &tls.ca_pem).session_dir(dir.path()).build().unwrap();
    let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
    assert_eq!(get(&h, "sec-ch-ua-arch"), Some("\"x86\""));
    assert_eq!(get(&navigate(&c, &format!("https://b.test:{port}/x")).await, "sec-ch-ua-arch"), None);
    // Без каталога сессии — только в памяти.
    let c = builder(windows(), addr, &tls.ca_pem).build().unwrap();
    assert_eq!(get(&navigate(&c, &format!("https://a.test:{port}/x")).await, "sec-ch-ua-arch"), None);
}

/// `sec-ch-prefers-reduced-transparency` — из `features.media_queries` профиля.
#[tokio::test]
async fn reduced_transparency_comes_from_profile() {
    for (v, want) in [
        (untra_profile::types::ReducedTransparency::NoPreference, "no-preference"),
        (untra_profile::types::ReducedTransparency::Reduce, "reduce"),
    ] {
        let mut p = windows();
        p.features.media_queries.prefers_reduced_transparency = v;
        let (c, port) = client(p).await;
        accept_all(&c, port).await;
        let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
        assert_eq!(get(&h, "sec-ch-prefers-reduced-transparency"), Some(want));
    }
}

/// Шум `rtt`/`downlink` зависит от хоста и соли из зерна профиля (client_hints.cc:86-141) и ложится
/// на сырую оценку. Хеши хостов (libc++, C++) и множители посчитаны отдельно: `a.test` 1796668880,
/// `b.test` 3241088238; соль `linux-chrome157-draft` — 21, `windows-x64-chrome-157.0.8103.78` — 2.
#[tokio::test]
async fn rtt_downlink_noise_depends_on_host_and_salt() {
    for (id, host, rtt, dl) in [
        ("linux-chrome157-draft", "a.test", 1100, "5.5"), // ×1.10
        ("linux-chrome157-draft", "b.test", 950, "4.65"), // ×0.93
        ("windows-x64-chrome-157.0.8103.78", "a.test", 900, "4.55"), // ×0.91
    ] {
        let mut p = windows();
        p.meta.id = id.into();
        p.connection.rtt_raw_ms = 1000;
        p.connection.downlink_raw_kbps = 5000;
        let (c, port) = client(p).await;
        navigate(&c, &format!("https://{host}:{port}/accept?ach={}", enc(ALL))).await;
        let h = navigate(&c, &format!("https://{host}:{port}/x")).await;
        assert_eq!(get(&h, "rtt"), Some(rtt.to_string().as_str()), "{id} {host}");
        assert_eq!(get(&h, "downlink"), Some(dl), "{id} {host}");
    }
}

/// Навигация и подресурс к одному хосту шумят по разным путям Chrome: навигация — браузер
/// (client_hints.cc:72-141, CityHash libc++, соль 1..=21), подресурс — рендерер
/// (frame_fetch_context.cc:696,711 → network_state_notifier.cc:381-443, WTF `GetHash`, соль
/// 1..=20). Профиль `windows-x64-chrome-157.0.8103.78`: соль браузера 2, Blink 10 (FNV-1a
/// `meta.id`). Ожидания — `tests/data/wtf_hash_ref.c noise <хост> 10 1000 5000` (подресурс) и
/// CityHash libc++ (C++): a.test 1796668880, b.test 3241088238 (навигация, соль 2).
#[tokio::test]
async fn subresource_noise_differs_from_navigation() {
    for (host, nav, sub) in [
        // навигация ×0.91 (900, 4.55), подресурс ×1.00 (1000, 5): расхождение
        ("a.test", (900, "4.55"), (1000, "5")),
        // навигация ×0.95 (950, 4.75), подресурс ×0.90 (900, 4.5)
        ("b.test", (950, "4.75"), (900, "4.5")),
    ] {
        let mut p = windows();
        p.meta.id = "windows-x64-chrome-157.0.8103.78".into();
        p.connection.rtt_raw_ms = 1000;
        p.connection.downlink_raw_kbps = 5000;
        let (c, port) = client(p).await;
        let origin = format!("https://{host}:{port}");
        navigate(&c, &format!("{origin}/accept?ach={}", enc(ALL))).await;
        let h = navigate(&c, &format!("{origin}/x")).await;
        assert_eq!(get(&h, "rtt"), Some(nav.0.to_string().as_str()), "nav {host}");
        assert_eq!(get(&h, "downlink"), Some(nav.1), "nav {host}");
        let h = fetch(&c, subresource(&format!("{origin}/s"), &origin, Some(&origin))).await;
        assert_eq!(get(&h, "rtt"), Some(sub.0.to_string().as_str()), "sub {host}");
        assert_eq!(get(&h, "downlink"), Some(sub.1), "sub {host}");
    }
}

/// Брендированный Chrome (`brand = "Google Chrome"`): три бренда в порядке Chromium 157
/// (user_agent_utils.cc, seed 157 → перестановка {0,2,1}); тот же вывод у `userAgentData.brands`.
#[tokio::test]
async fn branded_chrome_sends_three_brands() {
    let mut p = windows();
    p.meta.browser.brand = Some("Google Chrome".into());
    let full = p.meta.chrome_version.clone();
    let (c, port) = client(p).await;
    accept_all(&c, port).await;
    let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
    assert_eq!(
        get(&h, "sec-ch-ua"),
        Some(r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#)
    );
    assert_eq!(
        get(&h, "sec-ch-ua-full-version-list"),
        Some(format!(r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="{full}", "Chromium";v="{full}""#).as_str())
    );
    assert_eq!(
        derive::user_agent_data_brands(157, Some("Google Chrome")),
        [("Not-A.Brand", "99"), ("Google Chrome", "157"), ("Chromium", "157")].map(|(b, v)| (b.to_string(), v.to_string()))
    );
}

/// Профили Windows из `examples/`: брендированный Chrome 157.0.8103.79 (три бренда) и CfT
/// 157.0.8103.78 (два бренда); заголовки навигации, строки — литералы Chromium, не из профиля.
#[tokio::test]
async fn windows_example_profiles_send_their_brands() {
    let cases = [
        (
            include_str!("../../../profile/examples/windows-x64-chrome157.json"),
            r#""Not-A.Brand";v="99", "Google Chrome";v="157", "Chromium";v="157""#,
            r#""Not-A.Brand";v="99.0.0.0", "Google Chrome";v="157.0.8103.79", "Chromium";v="157.0.8103.79""#,
            r#""157.0.8103.79""#,
        ),
        (
            include_str!("../../../profile/examples/windows-x64-cft157-ref.json"),
            r#""Chromium";v="157", "Not-A.Brand";v="99""#,
            r#""Chromium";v="157.0.8103.78", "Not-A.Brand";v="99.0.0.0""#,
            r#""157.0.8103.78""#,
        ),
    ];
    for (text, ua, list, full) in cases {
        let (c, port) = client(untra_profile::load(text).unwrap()).await;
        accept_all(&c, port).await;
        let h = navigate(&c, &format!("https://a.test:{port}/x")).await;
        assert_eq!(get(&h, "sec-ch-ua"), Some(ua));
        assert_eq!(get(&h, "sec-ch-ua-full-version-list"), Some(list));
        assert_eq!(get(&h, "sec-ch-ua-full-version"), Some(full));
    }
}

/// Политика документа (ADR 120): верхний уровень `top`, включённые сверх `Accept-CH`
/// `enabled`; посылаемым по умолчанию — `*` (`EnableForAll`), прочим — список `others`.
fn policy(top: &str, enabled: &[&str], others: &[&str]) -> ClientHintsPolicy {
    let names = ALL.split(", ").map(str::trim);
    ClientHintsPolicy {
        top: top.to_string(),
        enabled: enabled.iter().map(|e| e.to_string()).collect(),
        allow: names
            .map(|n| {
                let all = matches!(n, "sec-ch-ua" | "sec-ch-ua-mobile" | "sec-ch-ua-platform" | "save-data");
                let origins = if all { Vec::new() } else { others.iter().map(|o| o.to_string()).collect() };
                (n.to_string(), HintAllowlist { all, origins })
            })
            .collect(),
    }
}

/// Кадр чужого происхождения с `allow="ch-ua-arch"` (контейнерная политика поверх политики
/// верхнего уровня): `sec-ch-ua-arch` — при сохранённом `Accept-CH` верхнего уровня;
/// без него — только по умолчанию, хоть политика и разрешает.
#[tokio::test]
async fn frame_hints_follow_delegated_policy() {
    let (c, port) = client(windows()).await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let mut p = policy(&a, &[], &[&a]);
    p.allow.iter_mut().find(|(n, _)| n == "sec-ch-ua-arch").unwrap().1.origins = vec![b.clone()];
    let mut req = FetchRequest::nested(format!("{b}/f"), frame(&a, &[&a]));
    req.client_hints = Some(p.clone());
    assert_eq!(hints(&fetch(&c, req.clone()).await), LOW);
    accept_all(&c, port).await;
    let h = fetch(&c, req).await;
    assert_eq!(hints(&h), ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-arch", "sec-ch-ua-platform"]);
    assert_eq!(get(&h, "sec-ch-ua-arch"), Some("\"x86\""));
    // Подстановка в хосте и любой порт.
    p.allow.iter_mut().find(|(n, _)| n == "sec-ch-ua-arch").unwrap().1.origins = vec!["https://*.test:*".into()];
    let mut req = FetchRequest::nested(format!("{b}/f"), frame(&a, &[&a]));
    req.client_hints = Some(p);
    assert!(hints(&fetch(&c, req).await).contains(&"sec-ch-ua-arch"));
}

/// `delegate-ch` верхнего уровня: включённые сверх `Accept-CH` уходят разрешённому чужому
/// происхождению; список без него — не уходят.
#[tokio::test]
async fn delegate_ch_enables_without_accept_ch() {
    let (c, port) = client(windows()).await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let mut req = FetchRequest::nested(format!("{b}/f"), frame(&a, &[&a]));
    req.client_hints = Some(policy(&a, &["sec-ch-ua-bitness"], &[&a, &b]));
    assert_eq!(hints(&fetch(&c, req).await), ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform", "sec-ch-ua-bitness"]);
    let mut req = FetchRequest::nested(format!("{b}/f"), frame(&a, &[&a]));
    req.client_hints = Some(policy(&a, &["sec-ch-ua-bitness"], &[&a]));
    assert_eq!(hints(&fetch(&c, req).await), LOW);
}

/// Подресурс по политике документа: чужому разрешённому — высокоэнтропийные, на редиректе к
/// неразрешённому — снимаются; `ch-ua=()` снимает и посылаемую по умолчанию; верхний уровень
/// — из политики, не `top_frame`.
#[tokio::test]
async fn subresource_hints_follow_document_policy() {
    let (c, port) = client(windows()).await;
    accept_all(&c, port).await;
    let a = format!("https://a.test:{port}");
    let b = format!("https://b.test:{port}");
    let sub = |url: String, p: ClientHintsPolicy| {
        let mut r = subresource(&url, &a, Some(&b));
        r.client_hints = Some(p);
        r
    };
    let h = fetch(&c, sub(format!("{b}/s"), policy(&a, &[], &[&b]))).await;
    assert_eq!(hints(&h).len(), NAV_BLOCK.len());
    let to_a = format!("{b}/status/302?to={}", enc(&format!("{a}/s")));
    assert_eq!(hints(&fetch(&c, sub(to_a, policy(&a, &[], &[&b]))).await), [LOW[2], LOW[0], LOW[1]]);
    let mut p = policy(&a, &[], &[&a]);
    p.allow.retain(|(n, _)| n != "sec-ch-ua");
    let h = fetch(&c, sub(format!("{a}/s"), p)).await;
    assert!(get(&h, "sec-ch-ua").is_none());
    assert_eq!(hints(&h).len(), NAV_BLOCK.len() - 1);
}

/// Первый редирект после перезапуска по `Critical-CH` несёт и подсказки исходного адреса, следующий — только свои
/// (цепочка A→B→A с `Critical-CH` у последнего A, снята у Chrome 157).
#[tokio::test]
async fn redirect_after_restart_keeps_hints() {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let plain = http_server().await;
    let c = builder(windows(), addr, &tls.ca_pem).resolve(resolve("plain.test", plain)).build().unwrap();
    let port = addr.port();
    let own = ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-arch", "sec-ch-ua-platform", "sec-ch-ua-bitness"];
    let critical = format!("ach={}&cch=sec-ch-ua-arch", enc("sec-ch-ua-arch, sec-ch-ua-bitness"));
    // A отвечает редиректом с `Critical-CH`: перезапуск, затем B.
    for (to, want) in [(format!("https://b.test:{port}/echo"), &own[..]), (format!("http://plain.test:{}/echo", plain.port()), &own[..])] {
        let c2 = builder(windows(), addr, &tls.ca_pem).resolve(resolve("plain.test", plain)).build().unwrap();
        let h = navigate(&c2, &format!("https://a.test:{port}/status/302?to={}&{critical}", enc(&to))).await;
        assert_eq!(hints(&h), want, "{to}");
    }
    // Второй редирект после перезапуска — снова только свои.
    let last = format!("https://b.test:{port}/echo");
    let middle = format!("https://b.test:{port}/status/302?to={}", enc(&last));
    let h = navigate(&c, &format!("https://a.test:{port}/status/302?to={}&{critical}", enc(&middle))).await;
    assert_eq!(hints(&h), LOW);
    // Без перезапуска (набор A уже сохранён) — тоже.
    let h = navigate(&c, &format!("https://a.test:{port}/status/302?to={}&{critical}", enc(&last))).await;
    assert_eq!(hints(&h), LOW);
}

/// `Critical-CH` у B в цепочке A→B: после перезапуска B получает сперва подсказки, что ушли к A, затем свои новые
/// (снято у Chrome 157); без перезапуска порядок — таблицы.
#[tokio::test]
async fn redirect_after_restart_appends_new_hints() {
    let (c, port) = client(windows()).await;
    let b = format!("https://b.test:{port}/c?ach={}&cch=sec-ch-ua-arch", enc("sec-ch-ua-arch, sec-ch-ua-bitness"));
    let url = format!("https://a.test:{port}/status/302?to={}", enc(&b));
    let h = navigate(&c, &url).await;
    assert_eq!(hints(&h), ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform", "sec-ch-ua-arch", "sec-ch-ua-bitness"]);
    let n = names(&h);
    let dest = n.iter().position(|x| *x == "sec-fetch-dest").unwrap();
    assert_eq!(n[dest + 1], "sec-ch-ua", "место блока — как у редиректа");
    // Набор B уже сохранён: перезапуска нет.
    let h = navigate(&c, &url).await;
    assert_eq!(hints(&h), ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-arch", "sec-ch-ua-platform", "sec-ch-ua-bitness"]);
}
