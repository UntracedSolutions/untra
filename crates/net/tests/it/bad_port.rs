//! Небезопасные порты (`net::ERR_UNSAFE_PORT`): отказ до DNS и соединения.

use crate::common;

use std::time::Duration;

use common::*;
use untra_net::{Client, FetchRequest, NetError, WebSocketRequest};

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

#[tokio::test]
async fn bad_port_is_refused_before_dns() {
    // Имя не разрешается: DNS дал бы другую ошибку, а не `UnsafePort`.
    for url in ["http://nowhere.invalid:6667/", "https://nowhere.invalid:6697/x", "http://nowhere.invalid:0/"] {
        let e = tokio::time::timeout(Duration::from_secs(5), client().fetch(FetchRequest::navigate(url))).await.unwrap().unwrap_err();
        assert!(matches!(e, NetError::UnsafePort(_)), "{url}: {e:?}");
        assert_eq!(e.chrome_error(), Some(("net::ERR_UNSAFE_PORT", -312)));
    }
}

#[tokio::test]
async fn redirect_to_bad_port_is_refused() {
    let addr = http_server().await;
    let to = "http://nowhere.invalid:6667/";
    let e = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/status/302?to={to}", addr.port()))).await.unwrap_err();
    assert_eq!(e, NetError::UnsafePort(6667));
}

#[tokio::test]
async fn allowed_port_is_not_refused() {
    let addr = http_server().await;
    let r = client().fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/echo", addr.port()))).await.unwrap();
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn websocket_to_bad_port_is_refused() {
    let req = WebSocketRequest {
        url: "ws://nowhere.invalid:6667/".into(),
        origin: "http://site.test".into(),
        top_frame: Some("http://site.test".into()),
        protocols: Vec::new(),
        opaque_top_level: None,
        extra_headers: Vec::new(),
        agent: None,
    };
    let e = client().websocket(req).await.err().unwrap();
    assert_eq!(e, NetError::UnsafePort(6667));
    assert_eq!(e.websocket_failure(), "Error in connection establishment: net::ERR_UNSAFE_PORT");
}
