//! `DNT` и `Sec-GPC` на проводе по полям профиля `navigator.do_not_track` и
//! `navigator.global_privacy_control`. Порядок — по исходникам Chrome 157
//! (`navigation_request.cc`, `frame_fetch_context.cc`, `worker_script_fetcher.cc`), съёмкой не сверен.

use crate::common;

use common::*;
use untra_net::{
    CacheMode, Client, ClientHintsPolicy, Credentials, Destination, FetchRequest, FrameDestination, HintAllowlist, Nested, RedirectMode, ReferrerPolicy,
    RequestMode, RequestSource, ResolveOverride, Subresource,
};
use untra_profile::{agent::AgentOverride, derive};

/// Команда `setUserAgentOverride` с подсказками профиля.
fn command() -> Option<Box<AgentOverride>> {
    Some(Box::new(AgentOverride { user_agent: "U/1".into(), metadata: derive::ua_data(&profile()), ..Default::default() }))
}

fn resolve(host: &str, addr: std::net::SocketAddr) -> ResolveOverride {
    format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap()
}

async fn echo(c: &Client, req: FetchRequest) -> Vec<(String, String)> {
    let r = c.fetch(req).await.unwrap();
    echoed_headers(&String::from_utf8_lossy(&r.body)).into_iter().map(|(n, v)| (n.to_ascii_lowercase(), v)).collect()
}

/// Поле профиля, которое видит страница, уходит и на провод.
#[tokio::test]
async fn do_not_track_of_the_profile_is_sent() {
    for (value, sent) in [(None, None), (Some("1"), Some("1")), (Some("0"), Some("0"))] {
        let mut p = profile();
        p.navigator.do_not_track = value.map(String::from);
        let tls = tls();
        let addr = https_server(tls.acceptor).await;
        let c = Client::builder(p)
            .ca_pem(tls.ca_pem.into_bytes())
            .allow_private(true)
            .resolve(resolve("a.test", addr))
            .build()
            .unwrap();
        let h = echo(&c, FetchRequest::navigate(format!("https://a.test:{}/echo", addr.port()))).await;
        let got = h.iter().find(|(n, _)| n == "dnt").map(|(_, v)| v.as_str());
        assert_eq!(got, sent, "{value:?}: {h:?}");
    }
}

/// Настройки `(do_not_track, global_privacy_control)`, при которых ждётся свой порядок.
const SETTINGS: [(Option<&str>, Option<bool>); 3] = [(Some("1"), Some(true)), (Some("1"), None), (None, Some(true))];

fn client(dnt: Option<&str>, gpc: Option<bool>, ca: Option<(String, std::net::SocketAddr)>) -> Client {
    let mut p = profile();
    p.navigator.do_not_track = dnt.map(String::from);
    p.navigator.global_privacy_control = gpc;
    let mut b = Client::builder(p).allow_private(true);
    if let Some((pem, addr)) = ca {
        b = b.ca_pem(pem.into_bytes()).resolve(resolve("a.test", addr)).resolve(resolve("b.test", addr));
    }
    b.build().unwrap()
}

async fn h2(dnt: Option<&str>, gpc: Option<bool>) -> (Client, String, String) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let c = client(dnt, gpc, Some((tls.ca_pem, addr)));
    (c, format!("https://a.test:{}", addr.port()), format!("https://b.test:{}", addr.port()))
}

fn sub(origin: &str, destination: Destination, mode: RequestMode) -> Subresource {
    Subresource {
        destination,
        mode,
        credentials: Credentials::SameOrigin,
        initiator: origin.into(),
        referrer: Some(format!("{origin}/base")),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: Vec::new(),
        redirect: RedirectMode::Follow,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

/// Навигация, начатая страницей `origin`.
fn link(origin: &str) -> FetchRequest {
    FetchRequest { navigation_initiator: Some(origin.into()), ..FetchRequest::navigate(format!("{origin}/echo")) }
}

/// Отправка формы страницы `origin`; `history` — повтор её из записи истории.
fn form(origin: &str, history: bool) -> FetchRequest {
    FetchRequest {
        method: "POST".into(),
        body: Some(b"a=1".to_vec()),
        navigation_content_type: Some("application/x-www-form-urlencoded".into()),
        navigation_content_type_from_history: history,
        ..link(origin)
    }
}

/// Места `DNT` и `Sec-GPC` среди заголовков, которые ставят Blink и браузер: оба, только `DNT`, только `Sec-GPC`.
/// Команда `setUserAgentOverride` меняет `User-Agent` на его месте, остальное — то же; скрипту service worker она не достаётся.
#[tokio::test]
async fn order_by_request_kind() {
    const SHOWN: [&str; 9] = [
        "dnt",
        "sec-gpc",
        "upgrade-insecure-requests",
        "content-type",
        "user-agent",
        "accept",
        "sec-ch-ua",
        "sec-ch-ua-mobile",
        "sec-ch-ua-platform",
    ];
    const HINTS: &str = "sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform";
    let mut wrong = Vec::new();
    for (i, (dnt, gpc)) in SETTINGS.into_iter().enumerate() {
        let (c, a, _) = h2(dnt, gpc).await;
        let echo_url = format!("{a}/echo");
        let nested = Nested {
            destination: FrameDestination::Iframe,
            initiator: a.clone(),
            referrer: Some(format!("{a}/base")),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            ancestors: vec![a.clone()],
        };
        let of = |s: Subresource| FetchRequest::subresource(echo_url.clone(), s);
        let mut posted = sub(&a, Destination::Empty, RequestMode::Cors);
        posted.headers = vec![("Content-Type".into(), "text/plain".into())];
        let mut sw = sub(&a, Destination::ServiceWorker, RequestMode::SameOrigin);
        sw.redirect = RedirectMode::Error;
        let nav = |rest: [&str; 3]| rest.map(|r| format!("{HINTS} {r} user-agent accept"));
        let own = |want: [&str; 3]| want.map(String::from);
        let renderer = nav([
            "dnt upgrade-insecure-requests sec-gpc",
            "dnt upgrade-insecure-requests",
            "sec-gpc upgrade-insecure-requests",
        ]);
        let blink = own([
            "sec-gpc sec-ch-ua-platform user-agent sec-ch-ua dnt sec-ch-ua-mobile accept",
            "sec-ch-ua-platform user-agent sec-ch-ua dnt sec-ch-ua-mobile accept",
            "sec-gpc sec-ch-ua-platform user-agent sec-ch-ua sec-ch-ua-mobile accept",
        ]);
        let cases = [
            (
                "адресная строка",
                FetchRequest::navigate(echo_url.clone()),
                nav([
                    "dnt sec-gpc upgrade-insecure-requests",
                    "dnt upgrade-insecure-requests",
                    "sec-gpc upgrade-insecure-requests",
                ]),
            ),
            ("ссылка", link(&a), renderer.clone()),
            ("кадр", FetchRequest::nested(echo_url.clone(), nested), renderer),
            (
                "location.reload",
                FetchRequest { cache: CacheMode::NoCache, ..link(&a) },
                nav([
                    "upgrade-insecure-requests dnt sec-gpc",
                    "upgrade-insecure-requests dnt",
                    "upgrade-insecure-requests sec-gpc",
                ]),
            ),
            (
                "форма",
                form(&a, false),
                nav([
                    "sec-gpc dnt upgrade-insecure-requests content-type",
                    "dnt upgrade-insecure-requests content-type",
                    "sec-gpc upgrade-insecure-requests content-type",
                ]),
            ),
            (
                "форма из истории",
                form(&a, true),
                own([
                    "dnt sec-gpc upgrade-insecure-requests user-agent content-type accept",
                    "dnt upgrade-insecure-requests user-agent content-type accept",
                    "sec-gpc upgrade-insecure-requests user-agent content-type accept",
                ])
                .map(|w| format!("{HINTS} {w}")),
            ),
            ("fetch", of(sub(&a, Destination::Empty, RequestMode::Cors)), blink.clone()),
            ("скрипт", of(sub(&a, Destination::Script, RequestMode::NoCors)), blink.clone()),
            ("картинка", of(sub(&a, Destination::Image, RequestMode::NoCors)), blink),
            (
                "fetch POST",
                FetchRequest { method: "POST".into(), body: Some(b"a".to_vec()), ..of(posted) },
                own([
                    "sec-gpc sec-ch-ua-platform user-agent sec-ch-ua dnt content-type sec-ch-ua-mobile accept",
                    "sec-ch-ua-platform user-agent sec-ch-ua dnt content-type sec-ch-ua-mobile accept",
                    "sec-gpc sec-ch-ua-platform user-agent sec-ch-ua content-type sec-ch-ua-mobile accept",
                ]),
            ),
            (
                "скрипт воркера",
                of(sub(&a, Destination::Worker, RequestMode::SameOrigin)),
                own(["accept dnt sec-gpc user-agent", "accept dnt user-agent", "accept sec-gpc user-agent"]),
            ),
            (
                "скрипт service worker",
                of(sw),
                own(["dnt sec-gpc accept user-agent", "dnt accept user-agent", "sec-gpc accept user-agent"]),
            ),
        ];
        let runs = cases.iter().flat_map(|(name, req, want)| [None, command()].map(|agent| (*name, FetchRequest { agent, ..req.clone() }, want)));
        for (name, req, want) in runs {
            let commanded = req.agent.is_some();
            let h = echo(&c, req).await;
            let ours = h.iter().any(|(n, v)| n == "user-agent" && v == "U/1");
            assert_eq!(ours, commanded && name != "скрипт service worker", "{name}: {h:?}");
            let got: Vec<&str> = h.iter().map(|(n, _)| n.as_str()).filter(|n| SHOWN.contains(n)).collect();
            if got.join(" ") != want[i] {
                wrong.push(format!("{name} {dnt:?} {gpc:?} команда={commanded}\n  ждали {}\n  дошло {}", want[i], got.join(" ")));
            }
            for (n, v) in h.iter().filter(|(n, _)| n == "dnt" || n == "sec-gpc") {
                assert_eq!(v, "1", "{name}: {n}");
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// HTTP/1.1: написание имён; порядок у `fetch` — тот же, что по HTTP/2 (`http://127.0.0.1` надёжен, подсказки уходят).
#[tokio::test]
async fn http1_case_and_place() {
    let origin = format!("http://{}", raw_server().await);
    let c = client(Some("1"), Some(true), None);
    for (req, want) in [
        (FetchRequest::navigate(format!("{origin}/raw")), &["DNT", "Sec-GPC", "Upgrade-Insecure-Requests", "User-Agent"][..]),
        (
            FetchRequest::subresource(format!("{origin}/raw"), sub(&origin, Destination::Empty, RequestMode::Cors)),
            &["Sec-GPC", "sec-ch-ua-platform", "User-Agent", "sec-ch-ua", "DNT", "sec-ch-ua-mobile", "Accept"][..],
        ),
    ] {
        let body = String::from_utf8(c.fetch(req).await.unwrap().body).unwrap();
        let names: Vec<&str> = body.lines().filter_map(|l| l.split_once(": ")).map(|(n, _)| n).collect();
        assert!(names.windows(want.len()).any(|w| w == want), "{want:?}: {names:?}");
    }
}

/// Выключенные настройки: `false` и отсутствие поля — те же заголовки в том же порядке, что у профиля как есть.
#[tokio::test]
async fn switched_off_settings_send_nothing() {
    for gpc in [None, Some(false)] {
        let (c, a, _) = h2(None, gpc).await;
        for req in [
            FetchRequest::navigate(format!("{a}/echo")),
            link(&a),
            form(&a, false),
            FetchRequest::subresource(format!("{a}/echo"), sub(&a, Destination::Empty, RequestMode::Cors)),
            FetchRequest::subresource(format!("{a}/echo"), sub(&a, Destination::Worker, RequestMode::SameOrigin)),
        ] {
            let h = echo(&c, req).await;
            assert!(!h.iter().any(|(n, _)| n == "dnt" || n == "sec-gpc"), "{gpc:?}: {h:?}");
        }
    }
}

/// Предварительный запрос CORS настроек не несёт (`CreatePreflightRequest` собирает свои заголовки), основной — несёт.
#[tokio::test]
async fn preflight_has_no_privacy_headers() {
    let (c, a, b) = h2(Some("1"), Some(true)).await;
    let mut s = sub(&a, Destination::Empty, RequestMode::Cors);
    s.headers = vec![("x-untra".into(), "1".into())];
    let h = echo(&c, FetchRequest::subresource(format!("{b}/echo?id=privacy&acao=*&pacao=*&acah=x-untra"), s)).await;
    assert_eq!(h.iter().filter(|(n, _)| n == "dnt" || n == "sec-gpc").count(), 2, "{h:?}");
    let p = preflights("privacy");
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(!p[0].contains("dnt") && !p[0].contains("gpc"), "{}", p[0]);
}

/// Перенаправление не снимает ни настроек, ни `User-Agent` команды, и ничего не удваивает.
#[tokio::test]
async fn redirect_keeps_privacy_and_the_agent() {
    let (c, a, _) = h2(Some("1"), Some(true)).await;
    let to: String = url::form_urlencoded::byte_serialize(format!("{a}/echo").as_bytes()).collect();
    let from = format!("{a}/status/302?to={to}");
    for req in [
        FetchRequest::navigate(&from),
        FetchRequest::subresource(&from, sub(&a, Destination::Empty, RequestMode::Cors)),
        FetchRequest::subresource(&from, sub(&a, Destination::Worker, RequestMode::SameOrigin)),
    ] {
        let kind = format!("{:?}", req.kind);
        let h = echo(&c, FetchRequest { agent: command(), ..req }).await;
        let mut got: Vec<(&str, &str)> =
            h.iter().map(|(n, v)| (n.as_str(), v.as_str())).filter(|(n, _)| ["dnt", "sec-gpc", "user-agent"].contains(n)).collect();
        got.sort_unstable();
        assert_eq!(got, [("dnt", "1"), ("sec-gpc", "1"), ("user-agent", "U/1")], "{kind}: {h:?}");
    }
}

/// Заголовки сессии отладчика у скрипта воркера — после настроек и `Save-Data`, которые браузер ставит раньше
/// (`worker_script_fetcher.cc:413-423`); тёзка настройки меняет только значение (`HttpRequestHeaders::SetHeaderInternal`),
/// а без настройки `Save-Data` сессии стоит среди её заголовков. В `fetch()` он тоже сильнее профиля.
#[tokio::test]
async fn worker_script_session_headers_follow_the_settings() {
    let origin = format!("http://{}", raw_server().await);
    let runs: [(bool, Option<&str>, &[&str]); 4] = [
        (true, None, &["DNT: 0", "Sec-GPC: 1", "Save-Data: on", "X-B: b", "User-Agent: U/1"]),
        (true, Some("off"), &["DNT: 0", "Sec-GPC: 1", "Save-Data: off", "X-B: b", "User-Agent: U/1"]),
        (false, None, &["DNT: 0", "Sec-GPC: 1", "X-B: b", "User-Agent: U/1"]),
        (false, Some("off"), &["DNT: 0", "Sec-GPC: 1", "X-B: b", "save-data: off", "User-Agent: U/1"]),
    ];
    for (save_data, own, want) in runs {
        let mut p = profile();
        p.navigator.do_not_track = Some("1".into());
        p.navigator.global_privacy_control = Some(true);
        p.connection.save_data = save_data;
        let c = Client::builder(p).allow_private(true).build().unwrap();
        let allow = vec![("save-data".to_string(), HintAllowlist { all: true, origins: Vec::new() })];
        let mut extra_headers: Vec<(String, String)> = vec![("X-B".into(), "b".into()), ("dnt".into(), "0".into())];
        extra_headers.extend(own.map(|v| ("save-data".into(), v.into())));
        let req = |destination, mode| FetchRequest {
            extra_headers: extra_headers.clone(),
            agent: command(),
            client_hints: Some(ClientHintsPolicy { top: origin.clone(), enabled: Vec::new(), allow: allow.clone() }),
            ..FetchRequest::subresource(format!("{origin}/raw"), sub(&origin, destination, mode))
        };
        let body = String::from_utf8(c.fetch(req(Destination::Worker, RequestMode::SameOrigin)).await.unwrap().body).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        assert!(lines.windows(want.len()).any(|w| w == want), "{want:?}: {lines:?}");
        let body = String::from_utf8(c.fetch(req(Destination::Empty, RequestMode::Cors)).await.unwrap().body).unwrap();
        let sent: Vec<&str> =
            body.lines().filter_map(|l| l.split_once(": ")).filter(|(n, _)| n.eq_ignore_ascii_case("save-data")).map(|(_, v)| v).collect();
        assert_eq!(sent, Vec::from_iter(own.or(save_data.then_some("on"))), "{body}");
    }
}
