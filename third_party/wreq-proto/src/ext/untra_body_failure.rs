//! UNTRA (ADR 017, «wreq-proto»): вид обрыва тела ответа.

use std::{error::Error as StdError, fmt, io};

/// Почему тело ответа не дочитано, как это различает Chrome 157.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyFailure {
    /// Соединение закрыто раньше `Content-Length` (`ERR_CONTENT_LENGTH_MISMATCH`).
    ContentLengthMismatch,
    /// Соединение закрыто раньше последнего куска (`ERR_INCOMPLETE_CHUNKED_ENCODING`).
    IncompleteChunked,
    /// Негодный размер или конец куска (`ERR_INVALID_CHUNKED_ENCODING`).
    InvalidChunked,
    /// Ошибка потока или соединения HTTP/2 (`ERR_HTTP2_PROTOCOL_ERROR`).
    Http2Protocol,
    /// `RST_STREAM(REFUSED_STREAM)`, `GOAWAY(NO_ERROR)` раньше потока (`ERR_HTTP2_SERVER_REFUSED_STREAM`).
    Http2Refused,
    /// `HTTP_1_1_REQUIRED` (`ERR_HTTP_1_1_REQUIRED`).
    Http11Required,
    /// Ошибка сокета под HTTP/2; `BrokenPipe` — соединение закрыто сервером (`http2`, `State::recv_eof`).
    Http2Io(io::ErrorKind),
}

/// Обрыв тела HTTP/1.x внутри `io::Error`: вид и текст.
#[derive(Debug)]
pub(crate) struct BodyCut(pub(crate) BodyFailure, pub(crate) &'static str);

impl fmt::Display for BodyCut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.1)
    }
}

impl StdError for BodyCut {}

impl crate::Error {
    /// Вид обрыва тела; ошибка сокета под HTTP/1.x вида не имеет — она лежит в причине как `io::Error`.
    pub fn body_failure(&self) -> Option<BodyFailure> {
        let cause = self.source()?;
        if let Some(e) = cause.downcast_ref::<io::Error>() {
            return e.get_ref()?.downcast_ref::<BodyCut>().map(|c| c.0);
        }
        let e = cause.downcast_ref::<http2::Error>()?;
        if let Some(e) = e.get_io() {
            return Some(BodyFailure::Http2Io(e.kind()));
        }
        // `SpdySession::OnRstStream`, `OnGoAway` (spdy_session.cc:2877, 2944).
        Some(match e.reason()? {
            http2::Reason::HTTP_1_1_REQUIRED if e.is_remote() => BodyFailure::Http11Required,
            http2::Reason::REFUSED_STREAM if e.is_remote() && e.is_reset() => BodyFailure::Http2Refused,
            http2::Reason::NO_ERROR if e.is_remote() && e.is_go_away() => BodyFailure::Http2Refused,
            _ => BodyFailure::Http2Protocol,
        })
    }
}
