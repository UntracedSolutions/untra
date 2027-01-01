//! UNTRA (ADR 017, «wreq-proto»): все строки заголовков ответа HTTP/1.x.

use bytes::Bytes;

/// Заголовки ответа HTTP/1.x в порядке провода, как их хранит Chrome
/// (`HttpResponseHeaders`): имена — в регистре провода, повторы — на своих
/// местах, значения — вместе с управляющими байтами (0x01–0x1F кроме
/// табуляции, 0x7F): `http::HeaderValue` их не принимает, и в `HeaderMap`
/// ответа таких строк нет. Лежит в расширениях каждого ответа HTTP/1.x.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseHeaderLines(Vec<(Bytes, Bytes)>);

impl ResponseHeaderLines {
    pub(crate) fn new(lines: Vec<(Bytes, Bytes)>) -> Self {
        Self(lines)
    }

    /// Имя и значение каждой строки в порядке провода.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.0.iter().map(|(n, v)| (n.as_ref(), v.as_ref()))
    }
}
