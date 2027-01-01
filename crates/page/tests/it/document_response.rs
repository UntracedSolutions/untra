#![forbid(unsafe_code)]
//! `Page::document_response`: код, заголовки и ограниченное начало тела главного документа.

use std::sync::Arc;
use untra_page::{DOCUMENT_BODY_HEAD, LoadOptions, Page, Reply, Request, ResourceLoader, Response, Url};

struct Doc(u16, usize);

impl ResourceLoader for Doc {
    fn start(&self, request: Request, reply: Reply) {
        let mut body = b"<!DOCTYPE html><p>x</p>".to_vec();
        body.resize(self.1.max(body.len()), b' ');
        reply.send(Ok(Response {
            nav: None,
            status: self.0,
            headers: vec![("content-type".into(), "text/html".into()), ("Retry-After".into(), "120".into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        }))
    }
}

fn load(status: u16, size: usize) -> Page {
    let opts = LoadOptions { virtual_time: true, loader: Some(Arc::new(Doc(status, size))), ..LoadOptions::DEFAULT };
    Page::load_url(Url::parse("https://a.test/").unwrap(), opts).unwrap()
}

#[test]
fn status_headers_and_body() {
    let p = load(429, 0);
    let r = p.document_response().unwrap();
    assert_eq!(r.status, 429);
    assert!(r.headers.iter().any(|(n, v)| n == "Retry-After" && v == "120"));
    assert!(r.body_head.starts_with(b"<!DOCTYPE html>"));
}

#[test]
fn body_is_bounded() {
    let p = load(200, DOCUMENT_BODY_HEAD * 3);
    assert_eq!(p.document_response().unwrap().body_head.len(), DOCUMENT_BODY_HEAD);
}

#[test]
fn none_without_network() {
    let p = Page::load_with(b"<p>x</p>", LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT }).unwrap();
    assert!(p.document_response().is_none());
}
