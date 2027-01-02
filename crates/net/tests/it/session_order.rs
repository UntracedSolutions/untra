//! Полный порядок заголовков с заголовками сессии отладчика (`FetchRequest::extra_headers`): документ, кадр, документ после
//! редиректа и `fetch` по HTTP/1.1 и HTTP/2. Ожидания — съёмка Chrome for Testing 157.0.8103.78 (Linux, `--headless=new`,
//! `Network.setExtraHTTPHeaders`, серверы на 127.0.0.1).

use crate::common::*;
use untra_net::{
    CacheMode, Client, ClientHintsPolicy, Credentials, Destination, FetchRequest, FrameDestination, HintAllowlist, Nested, RedirectMode, ReferrerPolicy, RequestMode, RequestSource,
    Subresource,
};

/// Строки HTTP/1.1; `=значение` — у заголовка со значением сессии или cookie хранилища (`jar`).
struct Case {
    set: &'static [(&'static str, &'static str)],
    /// В хранилище есть cookie `jar=1`.
    jar: bool,
    doc: &'static str,
    /// Документ после редиректа внутри происхождения; после межоригинного `Origin` — `null` ([`crossed`]).
    red: &'static str,
    /// Пусто — Chrome такой запрос не начинает.
    fetch: &'static str,
}

const CASES: &[Case] = &[
    Case {
        set: &[],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("X-B", "b")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua sec-ch-ua-mobile X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("User-Agent", "ua/1")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent=ua/1 Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent=ua/1 sec-ch-ua sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Accept-Language", "xx")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept-Language=xx Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept-Language=xx Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua Accept-Language=xx sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding",
    },
    Case {
        set: &[("Sec-CH-UA", "v")],
        jar: false,
        doc: "Host Connection sec-ch-ua=v sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua=v sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("sec-ch-ua-platform", "p"), ("Sec-CH-UA-Mobile", "m")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile=m sec-ch-ua-platform=p Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform=p User-Agent sec-ch-ua sec-ch-ua-mobile=m Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Range", "bytes=0-1")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language Range=bytes=0-1",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language Range=bytes=0-1",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language Range=bytes=0-1",
    },
    Case {
        set: &[("Cookie", "k=v")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Cookie=k=v Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua Cookie=k=v sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Accept-Encoding", "gzip")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept-Encoding=gzip Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept-Encoding=gzip Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform Accept-Encoding=gzip User-Agent sec-ch-ua sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Language",
    },
    Case {
        set: &[("Cache-Control", "v")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Cache-Control=v Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Cache-Control=v Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform Cache-Control=v User-Agent sec-ch-ua sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Content-Type", "v/v")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Content-Type=v/v Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Content-Type=v/v Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua Content-Type=v/v sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Upgrade-Insecure-Requests", "0")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests=0 User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests=0 User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua Upgrade-Insecure-Requests=0 sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Priority", "u=5")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Priority=u=5 Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Priority=u=5 Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua sec-ch-ua-mobile Priority=u=5 Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("Origin", "http://o.example")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Origin=http://o.example Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Origin=http://o.example Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "",
    },
    Case {
        set: &[("Sec-Fetch-Mode", "v")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Sec-Fetch-Mode=v Accept Sec-Fetch-Site Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Sec-Fetch-Mode=v Accept Sec-Fetch-Site Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "",
    },
    Case {
        set: &[("Sec-Fetch-Dest", "v"), ("Sec-Fetch-Site", "v"), ("Sec-Fetch-User", "v")],
        jar: false,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Sec-Fetch-Dest Sec-Fetch-Site Sec-Fetch-User Accept Sec-Fetch-Mode Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Sec-Fetch-Dest Sec-Fetch-Site Sec-Fetch-User Accept Sec-Fetch-Mode sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language",
        fetch: "",
    },
    Case {
        set: &[("X-B", "b"), ("User-Agent", "ua/1"), ("Accept-Language", "xx"), ("X-A", "a"), ("Sec-CH-UA", "v"), ("Cookie", "k=v"), ("Range", "bytes=0-1")],
        jar: false,
        doc: "Host Connection sec-ch-ua=v sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent=ua/1 Accept-Language=xx Cookie=k=v X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Range=bytes=0-1",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept-Language=xx X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Range=bytes=0-1",
        fetch: "Host Connection sec-ch-ua-platform Accept-Language=xx sec-ch-ua=v Cookie=k=v sec-ch-ua-mobile X-A=a User-Agent=ua/1 X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Range=bytes=0-1",
    },
    Case {
        set: &[],
        jar: true,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language Cookie=jar=1",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language Cookie=jar=1",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language Cookie=jar=1",
    },
    Case {
        set: &[("Cookie", "k=v")],
        jar: true,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent Cookie=jar=1 Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language Cookie=jar=1",
        fetch: "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua Cookie=jar=1 sec-ch-ua-mobile Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
    Case {
        set: &[("X-B", "b"), ("User-Agent", "ua/1"), ("Accept-Language", "xx"), ("X-A", "a"), ("Sec-CH-UA", "v"), ("Cookie", "k=v"), ("Range", "bytes=0-1")],
        jar: true,
        doc: "Host Connection sec-ch-ua=v sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent=ua/1 Accept-Language=xx Cookie=jar=1 X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Range=bytes=0-1",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent Accept-Language=xx X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Cookie=jar=1 Range=bytes=0-1",
        fetch: "Host Connection sec-ch-ua-platform Accept-Language=xx sec-ch-ua=v Cookie=jar=1 sec-ch-ua-mobile X-A=a User-Agent=ua/1 X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Range=bytes=0-1",
    },
    Case {
        set: &[("X-B", "b"), ("X-A", "a"), ("User-Agent", "ua/1"), ("Cookie", "k=v")],
        jar: true,
        doc: "Host Connection sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Upgrade-Insecure-Requests User-Agent=ua/1 Cookie=jar=1 X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest Accept-Encoding Accept-Language",
        red: "Host Connection Upgrade-Insecure-Requests User-Agent X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-User Sec-Fetch-Dest sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform Accept-Encoding Accept-Language Cookie=jar=1",
        fetch: "Host Connection sec-ch-ua-platform User-Agent=ua/1 sec-ch-ua Cookie=jar=1 sec-ch-ua-mobile X-A=a X-B=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language",
    },
];

fn shown(h: &[(String, String)], case: &Case) -> String {
    let ours = |n: &str, v: &str| {
        (case.jar && n.eq_ignore_ascii_case("cookie") && v == "jar=1") || case.set.iter().any(|(m, w)| n.eq_ignore_ascii_case(m) && v == *w)
    };
    h.iter().map(|(n, v)| if ours(n, v) || n.eq_ignore_ascii_case("origin") { format!("{n}={v}") } else { n.clone() }).collect::<Vec<_>>().join(" ")
}

/// Кадр в съёмке — строка документа без `Sec-Fetch-User` и с `Referer` перед `Accept-Encoding` (без него — перед
/// `Accept-Language`).
fn frame(doc: &str) -> String {
    let mut v: Vec<&str> = doc.split(' ').filter(|n| *n != "Sec-Fetch-User").collect();
    let at = |v: &[&str], n: &str| v.iter().position(|m| *m == n);
    let i = at(&v, "Accept-Encoding").or_else(|| at(&v, "Accept-Language")).unwrap();
    v.insert(i, "Referer");
    v.join(" ")
}

/// Документ после редиректа к другому происхождению (302 и 307): в съёмке отличается только значением `Origin`.
fn crossed(red: &str) -> String {
    red.split(' ').map(|n| if n.starts_with("Origin=") { "Origin=null" } else { n }).collect::<Vec<_>>().join(" ")
}

/// HTTP/2 в съёмке — строка HTTP/1.1 без `Host` и `Connection`, имена строчные, `priority` последним, если его не задала
/// сессия.
fn h2(line: &str) -> String {
    let mut v: Vec<String> = line
        .split(' ')
        .filter(|n| !matches!(*n, "Host" | "Connection"))
        .map(|t| match t.split_once('=') {
            Some((n, v)) => format!("{}={v}", n.to_ascii_lowercase()),
            None => t.to_ascii_lowercase(),
        })
        .collect();
    if !v.iter().any(|n| n.starts_with("priority=")) {
        v.push("priority".into());
    }
    v.join(" ")
}

/// Заголовки, дошедшие до сервера: строки `raw_server` либо `/echo`.
async fn sent(c: &Client, req: FetchRequest, raw: bool) -> Vec<(String, String)> {
    let body = String::from_utf8(c.fetch(req).await.unwrap().body).unwrap();
    if raw {
        return body.lines().skip(1).filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.into(), v.into())).collect();
    }
    assert!(body.starts_with("version: HTTP/2.0"), "{body}");
    echoed_headers(&body)
}

/// `fetch()` документа `origin/base` к своему происхождению.
fn fetch_from(origin: &str) -> Subresource {
    Subresource {
        destination: Destination::Empty,
        mode: RequestMode::Cors,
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

/// Сверка всех случаев у сервера `origin`; `redirects` — происхождения, чей `/status/302?to=` ведёт к нему.
async fn check(c: &Client, origin: &str, raw: bool, redirects: &[&str]) {
    let wire = |line: &str| if raw { line.to_string() } else { h2(line) };
    let doc = format!("{origin}/base");
    let mut wrong = Vec::new();
    for jar in [false, true] {
        if jar {
            c.cookies().set_cookie("jar=1", &untra_url::Url::parse(&doc));
        }
        for (i, case) in CASES.iter().enumerate().filter(|(_, x)| x.jar == jar) {
            let url = |kind: &str| format!("{origin}/echo?{kind}{i}");
            let nested = Nested {
                destination: FrameDestination::Iframe,
                initiator: origin.into(),
                referrer: Some(doc.clone()),
                referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
                ancestors: vec![origin.into()],
            };
            let mut runs = vec![
                ("doc", FetchRequest::navigate(url("doc")), case.doc.to_string()),
                ("frame", FetchRequest::nested(url("frame"), nested), frame(case.doc)),
                ("fetch", FetchRequest::subresource(url("fetch"), fetch_from(origin)), case.fetch.to_string()),
            ];
            for from in redirects {
                let want = if *from == origin { case.red.to_string() } else { crossed(case.red) };
                runs.push(("red", FetchRequest::navigate(hop(from, 302, &url("red"))), want));
            }
            for (kind, req, want) in runs {
                if want.is_empty() {
                    continue;
                }
                let extra_headers = case.set.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
                let got = shown(&sent(c, FetchRequest { extra_headers, ..req }, raw).await, case);
                if got != wire(&want) {
                    wrong.push(format!("{:?} jar={jar} [{kind}]\n  ждали {}\n  дошло {got}", case.set, wire(&want)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

#[tokio::test]
async fn http1_order() {
    let (raw, from) = (raw_server().await, http_server().await);
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    check(&c, &format!("http://{raw}"), true, &[&format!("http://{from}")]).await;
}

#[tokio::test]
async fn http2_order() {
    let (c, origin, other) = h2_client().await;
    check(&c, &origin, false, &[&origin, &other]).await;
}

/// Главный скрипт воркера (`same-origin`) запрашивает браузер: заголовки сессии — сразу за `Accept`. Зависимости графа
/// модулей (то же назначение, `cors`) запрашивает Blink: порядок и написание — обычного скрипта.
#[tokio::test]
async fn worker_main_script_differs_from_module_graph() {
    let raw = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let origin = format!("http://{raw}");
    let (c, origin) = (&c, &origin);
    let names = |destination, mode| async move {
        let sub = Subresource { destination, mode, ..fetch_from(origin) };
        let extra_headers = vec![("user-agent".to_string(), "ua/1".to_string()), ("X-B".to_string(), "b".to_string())];
        let req = FetchRequest { extra_headers, ..FetchRequest::subresource(format!("{origin}/echo"), sub) };
        sent(c, req, true).await.into_iter().map(|(n, _)| n).collect::<Vec<_>>()
    };
    let script = names(Destination::Script, RequestMode::Cors).await;
    assert!(script.contains(&"User-Agent".to_string()), "{script:?}");
    for d in [Destination::Worker, Destination::SharedWorker] {
        assert_eq!(names(d, RequestMode::Cors).await, script, "{d:?}");
        let main = names(d, RequestMode::SameOrigin).await;
        assert!(main.windows(3).any(|w| w == ["Accept", "X-B", "user-agent"]), "{d:?}: {main:?}");
    }
}

/// Запросы воркера без заголовков сессии, полный порядок (съёмка Chrome for Testing 157.0.8103.78, Linux и Windows,
/// HTTP/1.1 и HTTP/2 — одинаковы). Главный скрипт обычного и общего воркера строит браузер: `User-Agent` ставит сеть после
/// `Referer`; остальное запрашивает Blink. `Save-Data` главного скрипта — по исходнику (`worker_script_fetcher.cc:109-129`:
/// сразу за `Accept`), съёмкой не сверен.
#[tokio::test]
async fn worker_requests_order() {
    const MAIN: &str = "Host Connection Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer User-Agent Accept-Encoding Accept-Language";
    const SAVED: &str = "Host Connection Accept Save-Data Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer User-Agent Accept-Encoding Accept-Language";
    const MODULE: &str = "Host Connection User-Agent Origin Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language";
    /// `importScripts`, `fetch()` и XHR своего происхождения.
    const PLAIN: &str = "Host Connection User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language";
    /// `fetch()` из воркера `blob:`.
    const BLOB: &str = "Host Connection User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Accept-Encoding Accept-Language";
    const CROSS: &str = "Host Connection User-Agent Accept Origin Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language";
    const POST: &str = "Host Connection Content-Length User-Agent Content-Type Accept Origin Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language";
    const EVENTS: &str = "Host Connection Pragma Cache-Control User-Agent Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language";
    let mut wrong = Vec::new();
    for save in [false, true] {
        let mut p = profile();
        p.connection.save_data = save;
        let raw = format!("http://{}", raw_server().await);
        let plain = Client::builder(p.clone()).allow_private(true).build().unwrap();
        let (secure, origin, other) = h2_client_of(p).await;
        for (c, origin, other, http1) in [(&plain, &raw, "http://other.test", true), (&secure, &origin, other.as_str(), false)] {
            let of = |destination, mode| FetchRequest::subresource(format!("{origin}/echo?acao=*"), Subresource { destination, mode, ..fetch_from(origin) });
            let fetch = |sub| FetchRequest::subresource(format!("{origin}/echo?acao=*"), sub);
            let main = if save { SAVED } else { MAIN };
            let mut runs = vec![
                ("Worker", of(Destination::Worker, RequestMode::SameOrigin), main),
                ("SharedWorker", of(Destination::SharedWorker, RequestMode::SameOrigin), main),
            ];
            if !save {
                // Имена ставит Blink: `Content-Type` по телу-строке (съёмка `ncx/fhc`, `post-body`), `Accept` — `event_source.cc:153`.
                let typed = vec![("Content-Type".to_string(), "text/plain;charset=UTF-8".to_string())];
                let post = fetch(Subresource { headers: typed, ..fetch_from(origin) });
                let stream = vec![("Accept".to_string(), "text/event-stream".to_string())];
                let events = fetch(Subresource { headers: stream, ..fetch_from(origin) });
                runs.extend([
                    ("import Worker", of(Destination::Worker, RequestMode::Cors), MODULE),
                    ("import SharedWorker", of(Destination::SharedWorker, RequestMode::Cors), MODULE),
                    ("import()", of(Destination::Script, RequestMode::Cors), MODULE),
                    ("importScripts", of(Destination::Script, RequestMode::NoCors), PLAIN),
                    ("fetch", of(Destination::Empty, RequestMode::Cors), PLAIN),
                    ("XHR", fetch(Subresource { source: RequestSource::Xhr, ..fetch_from(origin) }), PLAIN),
                    ("fetch blob", fetch(Subresource { referrer: None, ..fetch_from(origin) }), BLOB),
                    ("fetch cross", fetch(Subresource { credentials: Credentials::Omit, ..fetch_from(other) }), CROSS),
                    ("fetch POST", FetchRequest { method: "POST".into(), body: Some(b"x".to_vec()), ..post }, POST),
                    ("EventSource", FetchRequest { cache: CacheMode::NoStore, ..events }, EVENTS),
                ]);
            }
            for (kind, req, want) in runs {
                let allow = vec![("save-data".to_string(), HintAllowlist { all: true, origins: Vec::new() })];
                let client_hints = Some(ClientHintsPolicy { top: origin.clone(), enabled: Vec::new(), allow });
                let got = sent(c, FetchRequest { client_hints, ..req }, http1).await.into_iter().map(|(n, _)| n).collect::<Vec<_>>().join(" ");
                let want = if http1 { want.to_string() } else { h2(want) };
                if got != want {
                    wrong.push(format!("{kind} http1={http1} save={save}\n  ждали {want}\n  дошло {got}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// Имя задали и страница, и сессия: значение сессии, написание и место — страницы (съёмка `h1-afetch-lu`, `-ul`, `-uu`,
/// `h1-axhr-*`).
#[tokio::test]
async fn page_spelling_kept() {
    let raw = raw_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let origin = format!("http://{raw}");
    let mut wrong = Vec::new();
    for source in [RequestSource::Fetch, RequestSource::Xhr] {
        for (page, session) in [("x-b", "X-B"), ("X-B", "x-b"), ("X-B", "X-B")] {
            let set = &[("X-B", "b")];
            let case = Case { set, jar: false, doc: "", red: "", fetch: "" };
            let sub = Subresource { headers: vec![(page.into(), "page".into())], source, ..fetch_from(&origin) };
            let extra_headers = vec![(session.to_string(), "b".to_string())];
            let req = FetchRequest { extra_headers, ..FetchRequest::subresource(format!("{origin}/echo"), sub) };
            let got = shown(&sent(&c, req, true).await, &case);
            let want = format!(
                "Host Connection sec-ch-ua-platform User-Agent sec-ch-ua sec-ch-ua-mobile {page}=b Accept Sec-Fetch-Site Sec-Fetch-Mode Sec-Fetch-Dest Referer Accept-Encoding Accept-Language"
            );
            if got != want {
                wrong.push(format!("{source:?}: страница {page}, сессия {session}\n  ждали {want}\n  дошло {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// Форма с `Origin` и `Content-Type` сессии после редиректа: 307 сохраняет метод и оба заголовка, `Origin` у другого
/// происхождения — `null`; 302 делает GET и снимает оба.
#[tokio::test]
async fn post_redirect_order() {
    let (c, origin, other) = h2_client().await;
    let set = &[("Origin", "http://o.example"), ("Content-Type", "v/v"), ("X-B", "b")];
    let case = Case { set, jar: false, doc: "", red: "", fetch: "" };
    for (from, status, want) in [
        (&origin, 307, "upgrade-insecure-requests content-type=v/v user-agent origin=http://o.example x-b=b accept "),
        (&other, 307, "upgrade-insecure-requests content-type=v/v user-agent origin=null x-b=b accept "),
        (&origin, 302, "upgrade-insecure-requests user-agent x-b=b accept "),
        (&other, 302, "upgrade-insecure-requests user-agent x-b=b accept "),
    ] {
        let mut req = FetchRequest::navigate(hop(from, status, &format!("{origin}/echo?post")));
        req.method = "POST".into();
        req.body = Some(b"a=1".to_vec());
        req.navigation_initiator = Some(from.clone());
        req.navigation_content_type = Some("application/x-www-form-urlencoded".into());
        req.extra_headers = set.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
        let got = shown(&sent(&c, req, false).await, &case);
        assert!(got.contains(want), "{status} {from}\n  ждали {want}\n  дошло {got}");
    }
}

/// Команда `setUserAgentOverride` (съёмка Chrome 157, `h1.{ua,ua-min,lang,all,extra-both}`): порядок с её `User-Agent` и
/// `Accept-Language`, подсказки `Sec-CH-UA*` — её метаданных, без них сняты; заголовки сессии слабее у документа и
/// главного скрипта воркера, сильнее у `fetch()`.
#[tokio::test]
async fn agent_override_order() {
    use untra_profile::{agent::AgentOverride, derive::UaData};
    const HINTS: &str = "sec-ch-ua=\"P\";v=\"9\" sec-ch-ua-mobile=?1 sec-ch-ua-platform=\"Android\"";
    let origin = format!("http://{}", raw_server().await);
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    let meta = UaData { brands: vec![("P".into(), "9".into())], platform: "Android".into(), mobile: true, ..Default::default() };
    let of = |ua: &str, lang: &str, metadata| AgentOverride { user_agent: ua.into(), accept_language: lang.into(), platform: String::new(), metadata };
    let extra = &[("Accept-Language", "it"), ("User-Agent", "e")][..];
    let hinted = |tail: &str| format!("{HINTS} Upgrade-Insecure-Requests {tail}");
    let cases = [
        (of("U", "", None), &[][..], "Upgrade-Insecure-Requests User-Agent=U Accept ".to_string(), "Connection User-Agent=U Accept Sec-Fetch-Site", "Accept User-Agent=U Sec-Fetch-Site"),
        (of("U", "", Some(meta.clone())), &[], hinted("User-Agent=U Accept "), "sec-ch-ua-platform=\"Android\" User-Agent=U sec-ch-ua=\"P\";v=\"9\" sec-ch-ua-mobile=?1 Accept", "Accept User-Agent=U Sec-Fetch-Site"),
        (of("U", "de,fr", Some(meta)), &[], hinted("User-Agent=U Accept-Language=de,fr;q=0.9 Accept "), "sec-ch-ua-platform=\"Android\" User-Agent=U sec-ch-ua=\"P\";v=\"9\" Accept-Language=de,fr;q=0.9 sec-ch-ua-mobile=?1 Accept", "Accept User-Agent=U Accept-Language=de,fr;q=0.9 Sec-Fetch-Site"),
        (of("U", "de", None), extra, "Upgrade-Insecure-Requests User-Agent=U Accept-Language=de Accept ".into(), "Connection User-Agent=e Accept-Language=it Accept", "Accept Accept-Language=de User-Agent=U Sec-Fetch-Site"),
    ];
    for (agent, extra, doc, fetch, worker) in cases {
        let main = Subresource { destination: Destination::Worker, mode: RequestMode::SameOrigin, ..fetch_from(&origin) };
        for (req, want) in [
            (FetchRequest::navigate(format!("{origin}/echo")), doc.as_str()),
            (FetchRequest::subresource(format!("{origin}/echo"), fetch_from(&origin)), fetch),
            (FetchRequest::subresource(format!("{origin}/echo"), main), worker),
        ] {
            let extra_headers = extra.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
            let got = sent(&c, FetchRequest { extra_headers, agent: Some(Box::new(agent.clone())), ..req }, true).await;
            let ours = |n: &str| matches!(n.to_ascii_lowercase().as_str(), "user-agent" | "accept-language") || n.starts_with("sec-ch-ua");
            let got = got.iter().map(|(n, v)| if ours(n) { format!("{n}={v}") } else { n.clone() }).collect::<Vec<_>>().join(" ");
            assert!(got.contains(want), "{agent:?}\n  ждали {want}\n  дошло {got}");
            assert_eq!(got.contains("sec-ch-ua"), want.contains("sec-ch-ua"), "{got}");
        }
    }
    // Редирект навигации снимает `User-Agent` сессии, но не команды.
    let to = hop(&format!("http://{}", http_server().await), 302, &format!("{origin}/echo"));
    for (agent, kept) in [(Some(Box::new(of("U", "de", None))), true), (None, false)] {
        let extra_headers = vec![("User-Agent".to_string(), "e".to_string())];
        let got = sent(&c, FetchRequest { extra_headers, agent, ..FetchRequest::navigate(&to) }, true).await;
        let has = |n: &str, v: &str| got.iter().any(|(m, w)| m == n && w == v);
        assert_eq!((has("User-Agent", "U"), has("Accept-Language", "de"), has("User-Agent", "e")), (kept, kept, false), "{got:?}");
    }
}

/// Клиент и два происхождения одного сервера HTTP/2.
async fn h2_client() -> (Client, String, String) {
    h2_client_of(profile()).await
}

async fn h2_client_of(p: untra_profile::Profile) -> (Client, String, String) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let at = |host: &str| format!("{host}:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    let c = Client::builder(p).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    let c = c.resolve(at("a.test")).resolve(at("b.test")).build().unwrap();
    (c, format!("https://a.test:{}", addr.port()), format!("https://b.test:{}", addr.port()))
}

/// Адрес у `from`, отвечающий `status` на `to`.
fn hop(from: &str, status: u16, to: &str) -> String {
    let to: String = url::form_urlencoded::byte_serialize(to.as_bytes()).collect();
    format!("{from}/status/{status}?to={to}")
}
