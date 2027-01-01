//! Middleware for decoding

use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use http::{
    HeaderMap, HeaderValue, Request, Response, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_ENCODING, Entry, LOCATION},
};
use http_body::{Body, Frame, SizeHint};
use pin_project_lite::pin_project;
use tokio::task::coop::poll_proceed;
use tower::{Layer, Service};

use crate::{config::RequestConfig, conn_info::BodyDecoded, error::BoxError};

/// Configuration for supported content-encoding algorithms.
///
/// `AcceptEncoding` controls which compression formats are enabled for decoding
/// response bodies. Each field corresponds to a specific algorithm and is only
/// available if the corresponding feature is enabled.
#[derive(Clone)]
pub(crate) struct AcceptEncoding {
    #[cfg(feature = "gzip")]
    pub(crate) gzip: bool,
    #[cfg(feature = "brotli")]
    pub(crate) brotli: bool,
    #[cfg(feature = "zstd")]
    pub(crate) zstd: bool,
    #[cfg(feature = "deflate")]
    pub(crate) deflate: bool,
}

/// Layer that adds response body decompression to a service.
#[derive(Clone)]
pub struct DecompressionLayer {
    accept: AcceptEncoding,
}

/// Service that decompresses response bodies based on the [`AcceptEncoding`] configuration.
///
/// Заголовки ответа остаются как с провода: распаковка в Chromium
/// (`URLRequestHttpJob::SetUpSourceStream`) их не меняет, их видят страница и CDP.
#[derive(Clone)]
pub struct Decompression<S> {
    inner: S,
    accept: AcceptEncoding,
}

const DECODING_FAILED: &str = "net::ERR_CONTENT_DECODING_FAILED";

/// Кодировки, которые знает `FilterSourceStream::ParseEncodingType` (filter_source_stream.cc:91); пустая — `kNone`.
const KNOWN: [&[u8]; 6] = [b"", b"gzip", b"x-gzip", b"deflate", b"br", b"zstd"];

/// `kMaxNestedSourceStreamDepth` (url_request_http_job.cc:124).
const MAX_ENCODINGS: usize = 10;

/// `SourceStreamType` кодировок, которые снимаются с тела.
#[derive(Clone, Copy)]
enum Encoding {
    #[cfg(feature = "gzip")]
    Gzip,
    #[cfg(feature = "deflate")]
    Deflate,
    #[cfg(feature = "brotli")]
    Brotli,
    #[cfg(feature = "zstd")]
    Zstd,
}

type Nested = Pin<Box<dyn Body<Data = Bytes, Error = BoxError> + Send + Sync>>;

pin_project! {
    /// Тело ответа: с провода или со снятыми кодировками `Content-Encoding`.
    #[project = EncodedProj]
    pub enum Encoded<B> {
        /// Как с провода.
        Wire { #[pin] body: B },
        /// Кодировки сняты.
        Nested { body: Nested },
    }
}

pin_project! {
    /// Тело без одной кодировки (`FilterSourceStream`, filter_source_stream.cc).
    struct Decoded<B> {
        #[pin]
        body: B,
        filter: Box<dyn Filter>,
        input: Bytes,
        output: Box<[u8]>,
        // Прошлый вызов фильтра дал вывод: остаток может быть у него внутри.
        more: bool,
        end: bool,
    }
}

pin_project! {
    /// [`Decompression`] response future
    pub struct ResponseFuture<F> {
        #[pin]
        fut: F,
        accept: AcceptEncoding,
        sent: Option<HeaderValue>,
    }
}

// ===== AcceptEncoding =====

impl Default for AcceptEncoding {
    fn default() -> AcceptEncoding {
        AcceptEncoding {
            #[cfg(feature = "gzip")]
            gzip: true,
            #[cfg(feature = "brotli")]
            brotli: true,
            #[cfg(feature = "zstd")]
            zstd: true,
            #[cfg(feature = "deflate")]
            deflate: true,
        }
    }
}

impl_request_config_value!(AcceptEncoding);

impl AcceptEncoding {
    /// `Accept-Encoding` запроса, в котором его нет.
    fn header_value(&self) -> Option<HeaderValue> {
        let names = [
            #[cfg(feature = "zstd")]
            (self.zstd, "zstd"),
            #[cfg(feature = "gzip")]
            (self.gzip, "gzip"),
            #[cfg(feature = "deflate")]
            (self.deflate, "deflate"),
            #[cfg(feature = "brotli")]
            (self.brotli, "br"),
        ];
        let names: Vec<&str> = names.into_iter().filter_map(|(on, name)| on.then_some(name)).collect();
        (!names.is_empty())
            .then(|| HeaderValue::from_str(&names.join(",")).expect("encoding names are valid"))
    }

    /// `FilterSourceStream::ParseEncodingType` (filter_source_stream.cc:84); `None` — неизвестная,
    /// пустая или выключенная.
    fn parse(&self, encoding: &[u8]) -> Option<Encoding> {
        match encoding.to_ascii_lowercase().as_slice() {
            #[cfg(feature = "gzip")]
            b"gzip" | b"x-gzip" if self.gzip => Some(Encoding::Gzip),
            #[cfg(feature = "deflate")]
            b"deflate" if self.deflate => Some(Encoding::Deflate),
            #[cfg(feature = "brotli")]
            b"br" if self.brotli => Some(Encoding::Brotli),
            #[cfg(feature = "zstd")]
            b"zstd" if self.zstd => Some(Encoding::Zstd),
            _ => None,
        }
    }

    /// `FilterSourceStream::GetContentEncodingTypes` (filter_source_stream.cc:110): кодировки всех
    /// строк заголовка в порядке наложения. Хоть одна неизвестная или пустая — список пуст, тело
    /// отдаётся как есть.
    fn encodings(&self, headers: &HeaderMap) -> Vec<Encoding> {
        headers
            .get_all(CONTENT_ENCODING)
            .iter()
            .flat_map(|line| line.as_bytes().split(|b| *b == b','))
            .map(|value| self.parse(value.trim_ascii()))
            .collect::<Option<_>>()
            .unwrap_or_default()
    }
}

/// `HttpNetworkTransaction::ContentEncodingsValid` (http_network_transaction.cc:2539): известная кодировка ответа
/// должна быть в `Accept-Encoding` запроса (`sent`), неизвестная допустима. Пустой элемент между запятыми (у строк
/// заголовка — вместе с пробелом склейки) — кодировка, которой в запросе нет; целиком пустой `StringTokenizer` пропускает.
fn encodings_valid(sent: Option<&HeaderValue>, headers: &HeaderMap, redirect: bool) -> bool {
    let lines: Vec<&[u8]> = headers
        .get_all(CONTENT_ENCODING)
        .iter()
        .map(|line| line.as_bytes().trim_ascii())
        .collect();
    let used = lines.join(&b", "[..]).to_ascii_lowercase();
    if used.iter().any(|b| b"\"=;*".contains(b)) {
        return false;
    }
    let used: Vec<&[u8]> = used
        .split(|b| *b == b',')
        .filter(|token| !token.is_empty())
        .map(<[u8]>::trim_ascii)
        .collect();
    if used.iter().any(|e| e.iter().any(|b| b" \t".contains(b))) {
        return false;
    }
    let sent = sent.map(|v| v.as_bytes().to_ascii_lowercase()).unwrap_or_default();
    let allowed: Vec<&[u8]> = sent
        .split(|b| *b == b',')
        .filter_map(allowed_encoding)
        .collect();
    // Без предпочтений в запросе допустимо всё.
    if redirect || allowed.is_empty() || allowed.contains(&&b"*"[..]) {
        return true;
    }
    used.iter().all(|e| {
        let same: &[u8] = match *e {
            b"gzip" => b"x-gzip",
            b"x-gzip" => b"gzip",
            e => e,
        };
        !KNOWN.contains(e) || allowed.contains(e) || allowed.contains(&same)
    })
}

/// Имя кодировки из элемента `Accept-Encoding`; с нулевым `q` — нет (`HttpUtil::ParseAcceptEncoding`).
fn allowed_encoding(entry: &[u8]) -> Option<&[u8]> {
    let mut parts = entry.splitn(2, |b| *b == b';');
    let name = parts.next()?.trim_ascii();
    let zero = parts.next().is_some_and(|q| !q.iter().any(|b| (b'1'..=b'9').contains(b)));
    (!name.is_empty() && !zero).then_some(name)
}

/// `HttpResponseHeaders::IsRedirect`: тело редиректа Chromium не читает и потока распаковки ему не строит.
fn is_redirect(status: StatusCode, headers: &HeaderMap) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
        && headers.get_all(LOCATION).iter().any(|l| !l.is_empty())
}

// ===== impl Encoded =====

impl<B> Body for Encoded<B>
where
    B: Body<Data = Bytes>,
    B::Error: Into<BoxError>,
{
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        match self.project() {
            EncodedProj::Wire { body } => body.poll_frame(cx).map_err(Into::into),
            EncodedProj::Nested { body } => body.as_mut().poll_frame(cx),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Encoded::Wire { body } => body.size_hint(),
            Encoded::Nested { body } => body.size_hint(),
        }
    }
}

// ===== impl Decoded =====

impl<B> Decoded<B> {
    fn new(body: B, encoding: Encoding) -> Self {
        Decoded {
            body,
            filter: encoding.filter(),
            input: Bytes::new(),
            output: vec![0; 32 * 1024].into(),
            more: false,
            end: false,
        }
    }
}

impl<B> Body for Decoded<B>
where
    B: Body<Data = Bytes>,
    B::Error: Into<BoxError>,
{
    type Data = Bytes;
    type Error = BoxError;

    /// Конец тела посреди сжатого потока — не ошибка: отдано то, что успело распаковаться.
    /// После конца сжатого потока тело дочитывается до своего конца.
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let mut this = self.project();
        while !*this.end {
            // Вход без вывода (пустые кадры, нули после конца потока) не держит поток исполнения.
            let coop = ready!(poll_proceed(cx));
            if *this.more || !this.input.is_empty() {
                coop.made_progress();
                match this.filter.filter(this.input, this.output) {
                    Ok(0) => {
                        *this.more = false;
                        this.input.clear();
                    }
                    Ok(n) => {
                        *this.more = true;
                        let data = Bytes::copy_from_slice(&this.output[..n]);
                        return Poll::Ready(Some(Ok(Frame::data(data))));
                    }
                    Err(name) => {
                        *this.end = true;
                        return Poll::Ready(Some(Err(name.into())));
                    }
                }
                continue;
            }
            let frame = ready!(this.body.as_mut().poll_frame(cx));
            coop.made_progress();
            match frame {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => *this.input = data,
                    Err(trailers) => return Poll::Ready(Some(Ok(trailers))),
                },
                Some(Err(e)) => {
                    *this.end = true;
                    return Poll::Ready(Some(Err(e.into())));
                }
                None => *this.end = true,
            }
        }
        Poll::Ready(None)
    }
}

// ===== Filter =====

/// `FilterSourceStream::FilterData`: снимает прочитанное с начала `input`, возвращает длину вывода;
/// ноль — вход прочитан весь. Ошибка — имя ошибки Chromium, вывод этого вызова теряется.
trait Filter: Send + Sync {
    fn filter(&mut self, input: &mut Bytes, output: &mut [u8]) -> Result<usize, &'static str>;
}

impl Encoding {
    fn filter(self) -> Box<dyn Filter> {
        match self {
            #[cfg(feature = "gzip")]
            Encoding::Gzip => Box::new(inflate::Inflate::gzip()),
            #[cfg(feature = "deflate")]
            Encoding::Deflate => Box::new(inflate::Inflate::deflate()),
            #[cfg(feature = "brotli")]
            Encoding::Brotli => Box::new(brotli::Brotli::new()),
            #[cfg(feature = "zstd")]
            Encoding::Zstd => Box::new(zstd::Zstd::new()),
        }
    }
}

/// `GzipSourceStream` (gzip_source_stream.cc): gzip и deflate.
#[cfg(any(feature = "gzip", feature = "deflate"))]
mod inflate {
    use bytes::{Buf, Bytes, BytesMut};
    use zlib_rs::{InflateFlush, Status};

    use super::{DECODING_FAILED, Filter};

    /// `kMaxZlibHeaderSniffBytes`.
    const MAX_SNIFF: usize = 1000;

    /// `MAX_WBITS`.
    const WINDOW_BITS: u8 = 15;

    pub(super) struct Inflate {
        zlib: zlib_rs::Inflate,
        state: State,
        /// Вход, прочитанный до решения, есть ли у deflate заголовок zlib.
        replay: BytesMut,
    }

    enum State {
        Header(GzipHeader),
        Sniff,
        Replay,
        Body,
        /// Подвал gzip (CRC и длина) Chromium не сверяет, остальное за концом потока отбрасывает.
        End,
    }

    impl Inflate {
        #[cfg(feature = "gzip")]
        pub(super) fn gzip() -> Self {
            Inflate {
                zlib: zlib_rs::Inflate::new(false, WINDOW_BITS),
                state: State::Header(GzipHeader::default()),
                replay: BytesMut::new(),
            }
        }

        #[cfg(feature = "deflate")]
        pub(super) fn deflate() -> Self {
            Inflate {
                zlib: zlib_rs::Inflate::new(true, WINDOW_BITS),
                state: State::Sniff,
                replay: BytesMut::new(),
            }
        }

        /// `inflate(Z_NO_FLUSH)`: сколько прочитано, сколько выдано, конец ли потока.
        fn inflate(&mut self, input: &[u8], output: &mut [u8]) -> Result<(usize, usize, bool), &'static str> {
            let (read, written) = (self.zlib.total_in(), self.zlib.total_out());
            let status = self
                .zlib
                .decompress(input, output, InflateFlush::NoFlush)
                .map_err(|_| DECODING_FAILED)?;
            let read = (self.zlib.total_in() - read) as usize;
            let written = (self.zlib.total_out() - written) as usize;
            let end = matches!(status, Status::StreamEnd);
            // Z_BUF_ERROR; без входа так кончается выдача остатка.
            if read == 0 && written == 0 && !end && !input.is_empty() {
                return Err(DECODING_FAILED);
            }
            Ok((read, written, end))
        }

        /// `InsertZlibHeader`: deflate без заголовка zlib.
        fn insert_zlib_header(&mut self) -> Result<(), &'static str> {
            self.zlib.reset(true);
            self.inflate(&[0x78, 0x01], &mut [0; 4]).map(drop)
        }
    }

    impl Filter for Inflate {
        fn filter(&mut self, input: &mut Bytes, output: &mut [u8]) -> Result<usize, &'static str> {
            loop {
                match &mut self.state {
                    State::Header(header) => {
                        if !header.read(input)? {
                            return Ok(0);
                        }
                        self.state = State::Body;
                    }
                    State::Sniff => match self.inflate(input, output) {
                        Ok((read, written, end)) => {
                            if end {
                                self.state = State::End;
                            } else if written > 0 || self.replay.len() + read >= MAX_SNIFF {
                                self.state = State::Body;
                            } else {
                                self.replay.extend_from_slice(&input[..read]);
                            }
                            input.advance(read);
                            if written > 0 {
                                return Ok(written);
                            }
                        }
                        Err(_) => {
                            self.insert_zlib_header()?;
                            self.state = State::Replay;
                        }
                    },
                    State::Replay => {
                        let mut replay = std::mem::take(&mut self.replay);
                        if replay.is_empty() {
                            self.state = State::Body;
                            continue;
                        }
                        let (read, written, end) = self.inflate(&replay, output)?;
                        if end {
                            self.state = State::End;
                        } else {
                            replay.advance(read);
                            self.replay = replay;
                        }
                        if written > 0 {
                            return Ok(written);
                        }
                    }
                    State::Body => {
                        let (read, written, end) = self.inflate(input, output)?;
                        input.advance(read);
                        if end {
                            self.state = State::End;
                        }
                        if written > 0 {
                            return Ok(written);
                        }
                    }
                    State::End => input.clear(),
                }
                // Вход из `replay` дочитывается и без нового.
                if input.is_empty() && !matches!(self.state, State::Replay) {
                    return Ok(0);
                }
            }
        }
    }

    /// `GZipHeader` (gzip_header.cc).
    #[derive(Default)]
    struct GzipHeader {
        field: Field,
        /// Прочитано байт поля постоянной длины.
        read: u32,
        flags: u8,
        extra: usize,
    }

    #[derive(Clone, Copy, Default)]
    enum Field {
        #[default]
        Fixed,
        ExtraLen,
        Extra,
        Name,
        Comment,
        Crc,
        Done,
    }

    impl GzipHeader {
        /// `ReadMore`; `true` — заголовок прочитан.
        fn read(&mut self, input: &mut Bytes) -> Result<bool, &'static str> {
            loop {
                let (present, next) = match self.field {
                    Field::Fixed => (true, Field::ExtraLen),
                    Field::ExtraLen => (self.flags & 0x04 != 0, Field::Extra),
                    Field::Extra => (self.extra > 0, Field::Name),
                    Field::Name => (self.flags & 0x08 != 0, Field::Comment),
                    Field::Comment => (self.flags & 0x10 != 0, Field::Crc),
                    Field::Crc => (self.flags & 0x02 != 0, Field::Done),
                    Field::Done => return Ok(true),
                };
                if present {
                    if input.is_empty() {
                        return Ok(false);
                    }
                    if !self.read_field(input)? {
                        continue;
                    }
                }
                self.read = 0;
                self.field = next;
            }
        }

        /// Читает из непустого `input`; `true` — поле кончилось.
        fn read_field(&mut self, input: &mut Bytes) -> Result<bool, &'static str> {
            match self.field {
                Field::Extra => {
                    let n = self.extra.min(input.len());
                    input.advance(n);
                    self.extra -= n;
                    return Ok(self.extra == 0);
                }
                Field::Name | Field::Comment => {
                    let zero = input.iter().position(|b| *b == 0);
                    input.advance(zero.map_or(input.len(), |i| i + 1));
                    return Ok(zero.is_some());
                }
                _ => {}
            }
            let (byte, at) = (input.get_u8(), self.read);
            self.read += 1;
            if let Field::Fixed = self.field {
                match at {
                    0 if byte != 0x1f => return Err(DECODING_FAILED),
                    1 if byte != 0x8b => return Err(DECODING_FAILED),
                    2 if byte != 8 => return Err(DECODING_FAILED),
                    3 => self.flags = byte,
                    _ => {}
                }
                return Ok(self.read == 10);
            }
            if let Field::ExtraLen = self.field {
                self.extra |= usize::from(byte) << (8 * at);
            }
            Ok(self.read == 2)
        }
    }
}

/// `BrotliSourceStream` (brotli_source_stream.cc).
#[cfg(feature = "brotli")]
mod brotli {
    use brotli_decompressor::{BrotliDecompressStream, BrotliResult, BrotliState, StandardAlloc};
    use bytes::{Buf, Bytes};

    use super::{DECODING_FAILED, Filter};

    pub(super) struct Brotli {
        state: BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>,
        done: bool,
    }

    impl Brotli {
        pub(super) fn new() -> Self {
            let alloc = StandardAlloc::default;
            Brotli {
                // Без окон больше 24 бит, как `BrotliDecoderCreateInstance`.
                state: BrotliState::new_strict(alloc(), alloc(), alloc()),
                done: false,
            }
        }
    }

    impl Filter for Brotli {
        fn filter(&mut self, input: &mut Bytes, output: &mut [u8]) -> Result<usize, &'static str> {
            if self.done {
                input.clear();
                return Ok(0);
            }
            let (mut left, mut read) = (input.len(), 0);
            let (mut space, mut written, mut total) = (output.len(), 0, 0);
            let result = BrotliDecompressStream(
                &mut left,
                &mut read,
                input,
                &mut space,
                &mut written,
                output,
                &mut total,
                &mut self.state,
            );
            match result {
                BrotliResult::NeedsMoreOutput => input.advance(read),
                BrotliResult::NeedsMoreInput => input.clear(),
                BrotliResult::ResultSuccess => {
                    self.done = true;
                    input.clear();
                }
                BrotliResult::ResultFailure => return Err(DECODING_FAILED),
            }
            Ok(written)
        }
    }
}

/// `ZstdSourceStream` (zstd_source_stream.cc).
#[cfg(feature = "zstd")]
mod zstd {
    use bytes::{Buf, Bytes};
    use zstd_safe::{DCtx, DParameter, InBuffer, OutBuffer, zstd_sys::ZSTD_ErrorCode};

    use super::{DECODING_FAILED, Filter};

    /// Окно до 8 МБ (RFC 9659).
    const WINDOW_LOG_MAX: u32 = 23;

    pub(super) struct Zstd(DCtx<'static>);

    impl Zstd {
        pub(super) fn new() -> Self {
            let mut context = DCtx::create();
            context
                .set_parameter(DParameter::WindowLogMax(WINDOW_LOG_MAX))
                .expect("the window limit is within zstd bounds");
            Zstd(context)
        }
    }

    impl Filter for Zstd {
        fn filter(&mut self, input: &mut Bytes, output: &mut [u8]) -> Result<usize, &'static str> {
            let mut from = InBuffer::around(input);
            let mut to = OutBuffer::around(output);
            loop {
                let before = from.pos();
                if let Err(code) = self.0.decompress_stream(&mut to, &mut from) {
                    // `ZSTD_getErrorCode`: код ошибки — отрицательное `size_t`.
                    let too_big = ZSTD_ErrorCode::ZSTD_error_frameParameter_windowTooLarge as usize;
                    return Err(if code.wrapping_neg() == too_big {
                        "net::ERR_ZSTD_WINDOW_SIZE_TOO_BIG"
                    } else {
                        DECODING_FAILED
                    });
                }
                if to.pos() > 0 || from.pos() == input.len() {
                    break;
                }
                if from.pos() == before {
                    return Err(DECODING_FAILED);
                }
            }
            let (read, written) = (from.pos(), to.pos());
            input.advance(read);
            Ok(written)
        }
    }
}

// ===== impl DecompressionLayer =====

impl DecompressionLayer {
    /// Creates a new [`DecompressionLayer`] with the specified [`AcceptEncoding`].
    #[inline(always)]
    pub fn new(accept: AcceptEncoding) -> Self {
        Self { accept }
    }
}

impl<S> Layer<S> for DecompressionLayer {
    type Service = Decompression<S>;

    #[inline(always)]
    fn layer(&self, service: S) -> Self::Service {
        Decompression {
            inner: service,
            accept: self.accept.clone(),
        }
    }
}

// ===== impl Decompression =====

impl<S, ReqBody, ResBody> Service<Request<ReqBody>> for Decompression<S>
where
    S: Service<Request<ReqBody>, Response = Response<ResBody>, Error = BoxError>,
    ResBody: Body<Data = Bytes> + Send + Sync + 'static,
    ResBody::Error: Into<BoxError>,
{
    type Response = Response<Encoded<ResBody>>;
    type Error = BoxError;
    type Future = ResponseFuture<S::Future>;

    #[inline(always)]
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<ReqBody>) -> Self::Future {
        if let Some(accept) = RequestConfig::<AcceptEncoding>::get(req.extensions()) {
            self.accept = accept.clone();
        }
        if let Entry::Vacant(entry) = req.headers_mut().entry(ACCEPT_ENCODING) {
            if let Some(value) = self.accept.header_value() {
                entry.insert(value);
            }
        }
        ResponseFuture {
            sent: req.headers().get(ACCEPT_ENCODING).cloned(),
            fut: self.inner.call(req),
            accept: self.accept.clone(),
        }
    }
}

impl<F, B> Future for ResponseFuture<F>
where
    F: Future<Output = Result<Response<B>, BoxError>>,
    B: Body<Data = Bytes> + Send + Sync + 'static,
    B::Error: Into<BoxError>,
{
    type Output = Result<Response<Encoded<B>>, BoxError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let (mut parts, body) = ready!(this.fut.poll(cx))?.into_parts();
        let mut body = Encoded::Wire { body };
        if parts.headers.contains_key(CONTENT_ENCODING) {
            let redirect = is_redirect(parts.status, &parts.headers);
            if !encodings_valid(this.sent.as_ref(), &parts.headers, redirect) {
                return Poll::Ready(Err(DECODING_FAILED.into()));
            }
            let mut encodings = this.accept.encodings(&parts.headers);
            if encodings.len() > MAX_ENCODINGS {
                if !redirect {
                    // Chrome 157 показывает отказ `SetUpSourceStream` как ERR_ABORTED,
                    // а не ERR_CONTENT_DECODING_INIT_FAILED (съёмка).
                    return Poll::Ready(Err("net::ERR_ABORTED".into()));
                }
                encodings.clear();
            }
            if !encodings.is_empty() {
                parts.extensions.insert(BodyDecoded);
            }
            // Последняя кодировка наложена последней — снимается первой
            // (`CreateDecodingSourceStream`, filter_source_stream.cc:139).
            for encoding in encodings.into_iter().rev() {
                body = Encoded::Nested {
                    body: Box::pin(Decoded::new(body, encoding)),
                };
            }
        }
        Poll::Ready(Ok(Response::from_parts(parts, body)))
    }
}
