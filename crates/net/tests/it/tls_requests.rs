//! Полевые параметры TLS из профиля: расширения trust_anchors (51764) и
//! server_padding (4832) первого ClientHello. Свой сервер на 127.0.0.1 читает
//! ClientHello и рвёт соединение. Кодирование списка — Chromium 157
//! `EncodeTlsRequestedTrustAnchorIDList` (по возрастанию байтов, перед каждым
//! идентификатором — длина), обёртка — BoringSSL
//! `ext_trust_anchors_add_clienthello` (u16-длина списка),
//! `ext_server_padding_add_clienthello` (u16).

use std::collections::HashMap;

use tokio::{io::AsyncReadExt, net::TcpListener};
use untra_net::{Client, FetchRequest};

use crate::common::profile;

/// Расширения первого ClientHello клиента с профилем `p`: тип → данные.
async fn client_hello(p: untra_profile::Profile) -> HashMap<u16, Vec<u8>> {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut tcp, _) = l.accept().await.unwrap();
        let mut head = [0u8; 5];
        tcp.read_exact(&mut head).await.unwrap();
        assert_eq!(head[0], 22, "запись handshake");
        let mut body = vec![0u8; usize::from(u16::from_be_bytes([head[3], head[4]]))];
        tcp.read_exact(&mut body).await.unwrap();
        body
    });
    let c = Client::builder(p).allow_private(true).build().unwrap();
    let fetch = tokio::spawn(async move { c.fetch(FetchRequest::navigate(format!("https://127.0.0.1:{port}/"))).await });
    let body = server.await.unwrap();
    assert!(fetch.await.unwrap().is_err(), "сервер рвёт соединение");
    extensions(&body)
}

/// Разбор сообщения ClientHello (RFC 8446 4.1.2): одна запись, одно сообщение.
pub(crate) fn extensions(b: &[u8]) -> HashMap<u16, Vec<u8>> {
    assert_eq!(b[0], 1, "ClientHello");
    let u16_at = |i: usize| usize::from(u16::from_be_bytes([b[i], b[i + 1]]));
    // тип, длина (3), версия (2), random (32)
    let mut i = 4 + 2 + 32;
    i += 1 + usize::from(b[i]); // session_id
    i += 2 + u16_at(i); // cipher_suites
    i += 1 + usize::from(b[i]); // compression_methods
    let end = i + 2 + u16_at(i);
    i += 2;
    let mut out = HashMap::new();
    while i < end {
        let (kind, len) = (u16::try_from(u16_at(i)).unwrap(), u16_at(i + 2));
        out.insert(kind, b[i + 4..i + 4 + len].to_vec());
        i += 4 + len;
    }
    assert_eq!(i, end);
    out
}

const TRUST_ANCHORS: u16 = 51764;
const SERVER_PADDING: u16 = 4832;

/// Относительный OID → base-128 (как `CBB_add_asn1_oid_component`).
fn oid(id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for arc in id.split('.') {
        let mut v: u64 = arc.parse().unwrap();
        let mut chunk = vec![u8::try_from(v & 0x7f).unwrap()];
        v >>= 7;
        while v > 0 {
            chunk.push(u8::try_from(v & 0x7f).unwrap() | 0x80);
            v >>= 7;
        }
        chunk.reverse();
        out.extend(chunk);
    }
    out
}

/// Данные расширения trust_anchors для списка в порядке провода.
fn trust_anchors(ids: &[&str]) -> Vec<u8> {
    let mut list = Vec::new();
    for id in ids {
        let e = oid(id);
        list.push(u8::try_from(e.len()).unwrap());
        list.extend(e);
    }
    let mut out = u16::try_from(list.len()).unwrap().to_be_bytes().to_vec();
    out.extend(list);
    out
}

/// Пример профиля: все 28 идентификаторов и запрос 0 байт — по возрастанию
/// закодированных байтов.
#[tokio::test]
async fn profile_values_reach_client_hello() {
    let p = profile();
    let mut ids: Vec<&str> = p.net.trust_anchor_ids.iter().map(String::as_str).collect();
    assert_eq!(ids.len(), 28);
    assert_eq!(p.net.server_padding, Some(0));
    let ext = client_hello(p.clone()).await;
    ids.sort_by_key(|id| oid(id));
    assert_eq!(ext[&TRUST_ANCHORS], trust_anchors(&ids));
    assert_eq!(ext[&SERVER_PADDING], [0, 0]);
}

/// Другие значения профиля — другой ClientHello: список сортируется по байтам
/// (44947 — `82 df 13`, 11129 — `d6 79`), запрос заполнения — u16.
#[tokio::test]
async fn other_profile_values() {
    let mut p = profile();
    p.net.trust_anchor_ids = vec!["11129.9.1".into(), "44947.2.1".into()];
    p.net.server_padding = Some(300);
    let ext = client_hello(p).await;
    assert_eq!(ext[&TRUST_ANCHORS], trust_anchors(&["44947.2.1", "11129.9.1"]));
    assert_eq!(&ext[&TRUST_ANCHORS][3..6], [0x82, 0xdf, 0x13]);
    assert_eq!(ext[&SERVER_PADDING], 300u16.to_be_bytes());
}

/// Пустой список и `null` — расширений нет (`ShouldAdvertiseTrustAnchorIDs`,
/// `server_padding_request` без значения).
#[tokio::test]
async fn empty_profile_values_omit_extensions() {
    let mut p = profile();
    p.net.trust_anchor_ids.clear();
    p.net.server_padding = None;
    let ext = client_hello(p).await;
    assert!(!ext.contains_key(&TRUST_ANCHORS));
    assert!(!ext.contains_key(&SERVER_PADDING));
}
