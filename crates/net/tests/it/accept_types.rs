//! `Accept` и `sec-fetch-dest` модулей JSON/text, WebBundle, XSLT (Chromium 157):
//! - `third_party/blink/common/loader/network_utils.cc:20-23,58-94` — значения и `SetHeader`
//!   (перезапись автора) для style/json/text/webbundle/xslt, `SetHeaderIfMissing` для прочих;
//! - `services/network/public/cpp/request_destination.cc:31,42,44,50` — имена назначений.

use crate::common;

use common::*;
use untra_net::{
    Client, ClientBuilder, Credentials, Destination, FetchRequest, RedirectMode, ReferrerPolicy, RequestMode,
    RequestSource, Subresource,
};

fn get<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn request(doc: &str, destination: Destination, author: Vec<(String, String)>) -> Subresource {
    let d = url::Url::parse(doc).unwrap();
    Subresource {
        destination,
        mode: RequestMode::Cors,
        credentials: Credentials::SameOrigin,
        initiator: d.origin().ascii_serialization(),
        referrer: Some(doc.to_string()),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        async_or_defer: false,
        synchronous: false,
        headers: author,
        redirect: RedirectMode::Follow,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
    }
}

async fn h2() -> (Client, u16) {
    let tls = tls();
    let addr = https_server(tls.acceptor).await;
    let mut b: ClientBuilder = Client::builder(profile()).ca_pem(tls.ca_pem.into_bytes()).allow_private(true);
    b = b.resolve(format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap());
    (b.build().unwrap(), addr.port())
}

async fn echo(c: &Client, port: u16, s: Subresource) -> Vec<(String, String)> {
    let r = c.fetch(FetchRequest::subresource(format!("https://a.test:{port}/echo"), s)).await.unwrap();
    echoed_headers(&String::from_utf8(r.body).unwrap())
}

const CASES: [(Destination, &str, &str); 4] = [
    (Destination::Json, "json", "application/json,*/*;q=0.5"),
    (Destination::Text, "text", "text/plain,*/*;q=0.5"),
    (Destination::WebBundle, "webbundle", "application/webbundle;v=b2"),
    (Destination::Xslt, "xslt", "text/css,*/*;q=0.1"),
];

#[tokio::test]
async fn accept_and_dest_for_module_bundle_xslt() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    for (d, dest, accept) in CASES {
        let h = echo(&c, port, request(&doc, d, Vec::new())).await;
        assert_eq!(get(&h, "sec-fetch-dest"), Some(dest), "{d:?}");
        assert_eq!(get(&h, "accept"), Some(accept), "{d:?}");
        assert_eq!(get(&h, "sec-fetch-mode"), Some("cors"), "{d:?}");
    }
}

/// `SetHeader`: автор не перекрывает `Accept` у style/json/text/webbundle/xslt, а у script — перекрывает.
#[tokio::test]
async fn author_accept_does_not_override_forced_types() {
    let (c, port) = h2().await;
    let doc = format!("https://a.test:{port}/doc");
    let author = || vec![("accept".to_string(), "x/y".to_string())];
    for (d, _, accept) in CASES {
        let h = echo(&c, port, request(&doc, d, author())).await;
        assert_eq!(get(&h, "accept"), Some(accept), "{d:?}");
        assert_eq!(h.iter().filter(|(n, _)| n == "accept").count(), 1, "{d:?}");
    }
    let h = echo(&c, port, request(&doc, Destination::Style, author())).await;
    assert_eq!(get(&h, "accept"), Some("text/css,*/*;q=0.1"));
    for d in [Destination::Script, Destination::Empty, Destination::Image] {
        let h = echo(&c, port, request(&doc, d, author())).await;
        assert_eq!(get(&h, "accept"), Some("x/y"), "{d:?}");
    }
}
