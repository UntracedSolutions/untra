use std::fmt::{self, Write as _};

use bytes::{Bytes, BytesMut};
use http::{
    header::{self, Entry, HeaderMap, HeaderName, HeaderValue},
    Method, StatusCode, Version,
};

use super::{untra_chrome, Encode, Encoder, Http1Transaction, ParseContext, ParsedMessage};
use crate::{
    body::DecodedLength,
    error::{Header, Parse},
    ext::{OnPreserveHeader, ReasonPhrase, ResponseHeaderLines},
    proto::{headers, BodyLength, MessageHead, RequestHead, RequestLine},
    Error, Result,
};

/// totally scientific
const AVERAGE_HEADER_SIZE: usize = 30;
pub(crate) const DEFAULT_MAX_HEADERS: usize = 100;

// UNTRA: макросы разбора httparse (header_name!, header_value!, maybe_panic!)
// удалены вместе с ним.

pub(super) fn parse_headers<T>(
    bytes: &mut BytesMut,
    prev_len: Option<usize>,
    ctx: ParseContext<'_>,
) -> Result<Option<ParsedMessage<T::Incoming>>, Parse>
where
    T: Http1Transaction,
{
    // If the buffer is empty, don't bother entering the span, it's just noise.
    if bytes.is_empty() {
        return Ok(None);
    }

    trace_span!("parse_headers");

    if let Some(prev_len) = prev_len {
        if !is_complete_fast(bytes, prev_len) {
            return Ok(None);
        }
    }

    T::parse(bytes, ctx)
}

/// A fast scan for the end of a message.
/// Used when there was a partial read, to skip full parsing on a
/// a slow connection.
fn is_complete_fast(bytes: &[u8], prev_len: usize) -> bool {
    // UNTRA: конец головы и решение о HTTP/0.9 — как в Chrome (`untra_chrome`).
    super::untra_chrome::worth_parsing(bytes, prev_len)
}

pub(crate) enum Client {}

impl Http1Transaction for Client {
    type Incoming = StatusCode;

    type Outgoing = RequestLine;

    #[cfg(feature = "tracing")]
    const LOG: &'static str = "{role=client}";

    fn parse(
        buf: &mut BytesMut,
        ctx: ParseContext<'_>,
    ) -> Result<Option<ParsedMessage<Self::Incoming>>, Parse> {
        debug_assert!(!buf.is_empty(), "parse called with empty buf");

        // Loop to skip information status code headers (100 Continue, etc).
        loop {
            // UNTRA: голова ответа по правилам Chrome 157 (`untra_chrome`), а не
            // httparse: мусор до `http`, одиночные CR/LF, снисходительная строка
            // статуса, значения с управляющими байтами, NUL — ошибка.
            trace!(bytes = buf.len(), "Response.parse");
            let head = match untra_chrome::find_head(buf.as_ref(), ctx.at_eof) {
                untra_chrome::Found::Head(len) => {
                    trace!("Response.parse Complete({})", len);
                    let head = untra_chrome::parse(&buf[..len]).ok_or(Parse::Header(Header::Token))?;
                    let _ = buf.split_to(len);
                    head
                }
                untra_chrome::Found::Partial if buf.len() >= untra_chrome::MAX_HEADER_BUF_SIZE => {
                    return Err(Parse::TooLarge);
                }
                untra_chrome::Found::Partial => return Ok(None),
                untra_chrome::Found::NoStatusLine if ctx.h09_responses => {
                    trace!("Response.parse accepted HTTP/0.9 response");
                    untra_chrome::Head {
                        version: Version::HTTP_09,
                        code: 200,
                        status_text: Bytes::from_static(b"OK"),
                        headers: Vec::new(),
                        names: Vec::new(),
                        keep_alive: false,
                        chunked: false,
                        content_length: None,
                    }
                }
                untra_chrome::Found::NoStatusLine => return Err(Parse::Version),
            };

            // `http::StatusCode` — только 100–999; Chrome хранит любой код.
            let status = StatusCode::from_u16(u16::try_from(head.code).map_err(|_| Parse::Status)?)?;

            let mut headers = ctx.cached_headers.take().unwrap_or_default();
            headers.reserve(head.headers.len());
            // Значения с управляющими байтами `HeaderValue` не принимает: они
            // остаются только в `ResponseHeaderLines`.
            for (name, value) in &head.headers {
                if let Ok(value) = HeaderValue::from_maybe_shared(value.clone()) {
                    headers.append(name.clone(), value);
                }
            }

            let mut extensions = http::Extensions::default();

            // Only save the reason phrase if it isn't the canonical reason
            if Some(head.status_text.as_ref()) != status.canonical_reason().map(str::as_bytes) {
                extensions.insert(ReasonPhrase::from_bytes_unchecked(head.status_text));
            }
            if !head.headers.is_empty() {
                let lines = head.names.into_iter().zip(head.headers).map(|(n, (_, v))| (n, v));
                extensions.insert(ResponseHeaderLines::new(lines.collect()));
            }

            let msg_head = MessageHead {
                version: head.version,
                subject: status,
                headers,
                extensions,
            };

            if let Some((decode, is_upgrade)) =
                Client::decoder(&msg_head, ctx.req_method, head.chunked, head.content_length)?
            {
                // UNTRA: голова, принятая по EOF, — тело пустое без ошибки, что бы ни
                // говорили `Content-Length`/chunked: `CalculateResponseBodySize` не
                // вызывается (http_stream_parser.cc:891-899, 948-952), чтение тела даёт
                // `ERR_CONNECTION_CLOSED`, а `http_network_transaction.cc:1625` — OK.
                let decode = if ctx.at_eof { DecodedLength::ZERO } else { decode };
                return Ok(Some(ParsedMessage {
                    head: msg_head,
                    decode,
                    expect_continue: false,
                    // a client upgrade means the connection can't be used
                    // again, as it is definitely upgrading.
                    keep_alive: head.keep_alive && !is_upgrade && !ctx.at_eof,
                    wants_upgrade: is_upgrade,
                }));
            }

            if msg_head.subject.is_informational() {
                if let Some(callback) = ctx.on_informational {
                    callback.call(msg_head.into_response(()));
                }
            }

            // Parsing a 1xx response could have consumed the buffer, check if
            // it is empty now...
            if buf.is_empty() {
                return Ok(None);
            }
        }
    }

    fn encode(msg: Encode<'_, Self::Outgoing>, dst: &mut Vec<u8>) -> Result<Encoder> {
        trace!(
            "Client::encode method={:?}, body={:?}",
            msg.head.subject.0,
            msg.body
        );

        *msg.req_method = Some(msg.head.subject.0.clone());

        let body = Client::set_length(msg.head, msg.body);

        let init_cap = 30 + msg.head.headers.len() * AVERAGE_HEADER_SIZE;
        dst.reserve(init_cap);

        extend(dst, msg.head.subject.0.as_str().as_bytes());
        extend(dst, b" ");
        //TODO: add API to http::Uri to encode without std::fmt
        let _ = write!(FastWrite(dst), "{} ", msg.head.subject.1);

        match msg.head.version {
            Version::HTTP_10 => extend(dst, b"HTTP/1.0"),
            Version::HTTP_11 => extend(dst, b"HTTP/1.1"),
            Version::HTTP_2 => {
                debug!("request with HTTP2 version coerced to HTTP/1.1");
                extend(dst, b"HTTP/1.1");
            }
            other => panic!("unexpected request version: {other:?}"),
        }
        extend(dst, b"\r\n");

        if let Some(header_sort) = &msg.head.extensions.get::<OnPreserveHeader>() {
            header_sort.call_visit(&mut msg.head.headers, &mut |name, value| {
                extend(dst, name.as_ref());

                // UNTRA: `": "` for an empty value too, as Chrome does (`HttpRequestHeaders::ToString`).
                extend(dst, b": ");
                extend(dst, value);
                extend(dst, b"\r\n");
            });
        } else {
            write_headers(&msg.head.headers, dst);
        }

        extend(dst, b"\r\n");
        msg.head.headers.clear(); //TODO: remove when switching to drain()

        Ok(body)
    }

    fn on_error(_err: &Error) -> Option<MessageHead<Self::Outgoing>> {
        // we can't tell the server about any errors it creates
        None
    }
}

impl Client {
    /// Returns Some(length, wants_upgrade) if successful.
    ///
    /// Returns None if this message head should be skipped (like a 100 status).
    ///
    /// UNTRA: `chunked` и `content_length` — `IsChunkEncoded` и
    /// `GetContentLength` Chrome по всем строкам головы (`untra_chrome`).
    fn decoder(
        inc: &MessageHead<StatusCode>,
        method: &mut Option<Method>,
        chunked: bool,
        content_length: Option<u64>,
    ) -> Result<Option<(DecodedLength, bool)>, Parse> {
        // According to https://tools.ietf.org/html/rfc7230#section-3.3.3
        // 1. HEAD responses, and Status 1xx, 204, and 304 cannot have a body.
        // 2. Status 2xx to a CONNECT cannot have a body.
        // 3. Transfer-Encoding: chunked has a chunked body.
        // 4. If multiple differing Content-Length headers or invalid, close connection.
        // 5. Content-Length header has a sized body.
        // 6. (irrelevant to Response)
        // 7. Read till EOF.

        match inc.subject.as_u16() {
            101 => {
                return Ok(Some((DecodedLength::ZERO, true)));
            }
            100 | 102..=199 => {
                trace!("ignoring informational response: {}", inc.subject.as_u16());
                return Ok(None);
            }
            // UNTRA: 205 — без тела, как `CalculateResponseBodySize`.
            204 | 205 | 304 => return Ok(Some((DecodedLength::ZERO, false))),
            _ => (),
        }
        match *method {
            Some(Method::HEAD) => {
                return Ok(Some((DecodedLength::ZERO, false)));
            }
            Some(Method::CONNECT) => {
                if let 200..=299 = inc.subject.as_u16() {
                    return Ok(Some((DecodedLength::ZERO, true)));
                }
            }
            Some(_) => {}
            None => {
                trace!("Client::decoder is missing the Method");
            }
        }

        // UNTRA: как `CalculateResponseBodySize` — chunked (только с версии 1.1)
        // важнее длины; неверная длина — тело до закрытия, а не ошибка.
        if chunked {
            return Ok(Some((DecodedLength::CHUNKED, false)));
        }

        if let Some(len) = content_length {
            return Ok(Some((DecodedLength::checked_new(len)?, false)));
        }

        trace!("neither Transfer-Encoding nor Content-Length");
        Ok(Some((DecodedLength::CLOSE_DELIMITED, false)))
    }

    fn set_length(head: &mut RequestHead, body: Option<BodyLength>) -> Encoder {
        let body = if let Some(body) = body {
            body
        } else {
            head.headers.remove(header::TRANSFER_ENCODING);
            return Encoder::length(0);
        };

        // HTTP/1.0 doesn't know about chunked
        let can_chunked = head.version == Version::HTTP_11;
        let headers = &mut head.headers;

        // If the user already set specific headers, we should respect them, regardless
        // of what the Body knows about itself. They set them for a reason.

        // Because of the borrow checker, we can't check the for an existing
        // Content-Length header while holding an `Entry` for the Transfer-Encoding
        // header, so unfortunately, we must do the check here, first.

        let existing_con_len = headers::content_length_parse_all(headers);
        let mut should_remove_con_len = false;

        if !can_chunked {
            // Chunked isn't legal, so if it is set, we need to remove it.
            if headers.remove(header::TRANSFER_ENCODING).is_some() {
                trace!("removing illegal transfer-encoding header");
            }

            return if let Some(len) = existing_con_len {
                Encoder::length(len)
            } else if let BodyLength::Known(len) = body {
                set_content_length(headers, len)
            } else {
                // HTTP/1.0 client requests without a content-length
                // cannot have any body at all.
                Encoder::length(0)
            };
        }

        // If the user set a transfer-encoding, respect that. Let's just
        // make sure `chunked` is the final encoding.
        let encoder = match headers.entry(header::TRANSFER_ENCODING) {
            Entry::Occupied(te) => {
                should_remove_con_len = true;
                if headers::is_chunked(te.iter()) {
                    Some(Encoder::chunked())
                } else {
                    warn!("user provided transfer-encoding does not end in 'chunked'");

                    // There's a Transfer-Encoding, but it doesn't end in 'chunked'!
                    // An example that could trigger this:
                    //
                    //     Transfer-Encoding: gzip
                    //
                    // This can be bad, depending on if this is a request or a
                    // response.
                    //
                    // - A request is illegal if there is a `Transfer-Encoding` but it doesn't end
                    //   in `chunked`.
                    // - A response that has `Transfer-Encoding` but doesn't end in `chunked` isn't
                    //   illegal, it just forces this to be close-delimited.
                    //
                    // We can try to repair this, by adding `chunked` ourselves.

                    headers::add_chunked(te);
                    Some(Encoder::chunked())
                }
            }
            Entry::Vacant(te) => {
                if let Some(len) = existing_con_len {
                    Some(Encoder::length(len))
                } else if let BodyLength::Unknown = body {
                    // GET, HEAD, and CONNECT almost never have bodies.
                    //
                    // So instead of sending a "chunked" body with a 0-chunk,
                    // assume no body here. If you *must* send a body,
                    // set the headers explicitly.
                    match head.subject.0 {
                        Method::GET | Method::HEAD | Method::CONNECT => Some(Encoder::length(0)),
                        _ => {
                            te.insert(HeaderValue::from_static("chunked"));
                            Some(Encoder::chunked())
                        }
                    }
                } else {
                    None
                }
            }
        };

        let encoder = encoder.map(|enc| {
            if enc.is_chunked() {
                // Parse Trailer header values into HeaderNames.
                // Each Trailer header value may contain comma-separated names.
                // HeaderName normalizes to lowercase, enabling case-insensitive matching.
                let allowed_trailer_fields: Vec<HeaderName> = headers
                    .get_all(header::TRAILER)
                    .iter()
                    .filter_map(|hv| hv.to_str().ok())
                    .flat_map(|s| s.split(','))
                    .filter_map(|s| HeaderName::from_bytes(s.trim().as_bytes()).ok())
                    .collect();

                if !allowed_trailer_fields.is_empty() {
                    return enc.into_chunked_with_trailing_fields(allowed_trailer_fields);
                }
            }

            enc
        });

        // This is because we need a second mutable borrow to remove
        // content-length header.
        if let Some(encoder) = encoder {
            if should_remove_con_len && existing_con_len.is_some() {
                headers.remove(header::CONTENT_LENGTH);
            }
            return encoder;
        }

        // User didn't set transfer-encoding, AND we know body length,
        // so we can just set the Content-Length automatically.

        let len = if let BodyLength::Known(len) = body {
            len
        } else {
            unreachable!("BodyLength::Unknown would set chunked");
        };

        set_content_length(headers, len)
    }

    // UNTRA: obs_fold_line удалена — продолжения строк склеивает `untra_chrome`.
}

fn set_content_length(headers: &mut HeaderMap, len: u64) -> Encoder {
    // At this point, there should not be a valid Content-Length
    // header. However, since we'll be indexing in anyways, we can
    // warn the user if there was an existing illegal header.
    //
    // Or at least, we can in theory. It's actually a little bit slower,
    // so perhaps only do that while the user is developing/testing.

    if cfg!(debug_assertions) {
        match headers.entry(header::CONTENT_LENGTH) {
            Entry::Occupied(mut cl) => {
                // Internal sanity check, we should have already determined
                // that the header was illegal before calling this function.
                debug_assert!(headers::content_length_parse_all_values(cl.iter()).is_none());
                // Uh oh, the user set `Content-Length` headers, but set bad ones.
                // This would be an illegal message anyways, so let's try to repair
                // with our known good length.
                error!("user provided content-length header was invalid");

                cl.insert(HeaderValue::from(len));
                Encoder::length(len)
            }
            Entry::Vacant(cl) => {
                cl.insert(HeaderValue::from(len));
                Encoder::length(len)
            }
        }
    } else {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        Encoder::length(len)
    }
}

// UNTRA: HeaderIndices и record_header_indices (индексы httparse) удалены.

pub(crate) fn write_headers(headers: &HeaderMap, dst: &mut Vec<u8>) {
    for (name, value) in headers {
        extend(dst, name.as_ref());
        extend(dst, b": ");
        extend(dst, value.as_bytes());
        extend(dst, b"\r\n");
    }
}

struct FastWrite<'a>(&'a mut Vec<u8>);

impl fmt::Write for FastWrite<'_> {
    #[inline]
    fn write_str(&mut self, s: &str) -> fmt::Result {
        extend(self.0, s.as_bytes());
        Ok(())
    }

    #[inline]
    fn write_fmt(&mut self, args: fmt::Arguments<'_>) -> fmt::Result {
        fmt::write(self, args)
    }
}

#[inline]
fn extend(dst: &mut Vec<u8>, data: &[u8]) {
    dst.extend_from_slice(data);
}
