// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// net/websockets/websocket_basic_handshake_stream.cc,
// net/websockets/websocket_handshake_stream_base.cc,
// net/websockets/websocket_extension_parser.cc,
// net/websockets/websocket_deflate_parameters.cc,
// net/websockets/websocket_deflater.cc,
// net/websockets/websocket_inflater.cc,
// net/websockets/websocket_deflate_stream.cc,
// net/websockets/websocket_frame.cc,
// net/websockets/websocket_frame_parser.cc,
// net/websockets/websocket_chunk_assembler.cc,
// net/websockets/websocket_channel.cc,
// net/websockets/websocket_stream.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright 2012 The Chromium Authors (websocket_frame.cc, websocket_frame_parser.cc)
// Copyright 2013 The Chromium Authors (websocket_basic_handshake_stream.cc,
//   websocket_extension_parser.cc, websocket_deflater.cc, websocket_inflater.cc,
//   websocket_deflate_stream.cc, websocket_channel.cc, websocket_stream.cc)
// Copyright 2015 The Chromium Authors (websocket_deflate_parameters.cc)
// Copyright 2018 The Chromium Authors (websocket_handshake_stream_base.cc)
// Copyright 2024 The Chromium Authors (websocket_chunk_assembler.cc)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! WebSocket (RFC 6455) поверх клиента сессии: тот же пул, прокси и
//! TLS-профиль. Рукопожатие — только HTTP/1.1, заголовки — таблица
//! `websocket` сетевого профиля; проверка ответа, кадры, `permessage-deflate`
//! и закрытие — как в `net/websockets` Chrome 157.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf},
    net::TcpStream,
    sync::{Notify, mpsc},
};
use untra_profile::Profile;
use untra_url::Url;
use wreq::header::{HeaderMap, HeaderName, HeaderValue};

use crate::{
    Client, NetError,
    chrome::{self, Navigation, Subresources},
    cookies::PartitionNonce,
    headers::{Wire, WireOrder, device_value},
    subresource::{is_localhost, parse_url},
};

/// GUID рукопожатия (RFC 6455 п. 1.3, `websockets::kWebSocketGuid`).
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// `kHandshakeTimeoutIntervalInSeconds` (websocket_stream.cc).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(240);
/// `kClosingHandshakeTimeoutSeconds` (websocket_channel.cc).
const CLOSING_TIMEOUT: Duration = Duration::from_secs(60);
/// `kUnderlyingConnectionCloseTimeoutSeconds` (websocket_channel.cc).
const UNDERLYING_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Предел заголовков ответа (`HttpStreamParser::kMaxHeaderBufSize`).
const MAX_HEADER_BYTES: usize = 256 * 1024;
/// Предел управляющего кадра (`kMaxControlFramePayload`).
const MAX_CONTROL_PAYLOAD: u64 = 125;
/// Ёмкость канала данных к странице (`kReceiveDataPipeCapacity`, services/network/websocket.cc:70-71, не Android):
/// пока столько не забрано, сокет не читается.
const RECEIVE_CAPACITY: usize = 131_000;
/// Ёмкость канала данных от страницы (те же настройки, websocket.cc:363-384).
const SEND_CAPACITY: usize = RECEIVE_CAPACITY;
/// Выход распаковки за один шаг (`2 * kChunkSize`, websocket_deflate_stream.h:47, .cc:371-385).
const INFLATE_STEP: usize = 64 * 1024;
/// Предел двоичного сообщения: `wtf_size_t` (websocket_channel_impl.h:405).
const MAX_BINARY_MESSAGE: usize = u32::MAX as usize;
/// Предел текста в байтах UTF-8: `v8::String::kMaxLength` × 3 (websocket_channel_impl.cc:1114-1122).
const MAX_TEXT_MESSAGE: usize = ((1 << 29) - 24) * 3;
/// Предел буфера сообщения. `malloc` процесса — PartitionAlloc из V8: запрос больше `MaxAllocationSize()` = 2 ГиБ − 2 МиБ
/// роняет процесс, а не возвращает ошибку (partition_alloc_public_constants.h:235, partition_bucket.cc:203-226).
/// Страница памяти сверху — на служебные поля выделения (`extras_size`).
pub const MAX_BUFFER: usize = (1 << 31) - (1 << 21) - 4096;

const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BINARY: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

const CLOSE_GOING_AWAY: u16 = 1001;
const CLOSE_NO_STATUS: u16 = 1005;
const CLOSE_ABNORMAL: u16 = 1006;
const CLOSE_TLS: u16 = 1015;
const CLOSE_PROTOCOL_ERROR: u16 = 1002;
const CLOSE_INTERNAL_ERROR: u16 = 1011;
/// `kMaximumCloseReasonLength`.
const MAX_CLOSE_REASON: usize = 123;

/// Запрос соединения WebSocket документа.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSocketRequest {
    /// `ws://` или `wss://` (уже проверенный Blink: без фрагмента).
    pub url: String,
    /// Происхождение документа (`Origin`; `null` — непрозрачное).
    pub origin: String,
    /// Происхождение верхнего уровня: контекст SameSite и раздел cookies.
    #[serde(default)]
    pub top_frame: Option<String>,
    /// Подпротоколы в порядке аргумента конструктора.
    #[serde(default)]
    pub protocols: Vec<String>,
    /// Непрозрачный сайт верхнего уровня (см. `FetchRequest::opaque_top_level`).
    #[serde(skip)]
    pub opaque_top_level: Option<PartitionNonce>,
    /// Заголовки сессии отладчика (`Network.setExtraHTTPHeaders`) в запросе рукопожатия: одноимённый
    /// заголовок заменяется, прочие идут после `User-Agent` (по съёмке Chrome 157). Заголовки самого
    /// рукопожатия (`Host`, `Connection`, `Upgrade`, `Sec-WebSocket-*`) не заменяются. Пусто — запрос прежний.
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
    /// Команда `setUserAgentOverride` (ADR 161): `User-Agent` и `Accept-Language` рукопожатия, сильнее [`Self::extra_headers`].
    #[serde(default)]
    pub agent: Option<Box<untra_profile::agent::AgentOverride>>,
}

/// Команда странице → сети.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WsCommand {
    Text(String),
    Binary(Vec<u8>),
    /// `WebSocket.close()`: код `None` — Close без тела (`1005`).
    Close { code: Option<u16>, reason: String },
}

/// Событие сети → странице. `Fail` и `Drop` — последние.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WsEvent {
    Text(String),
    Binary(Vec<u8>),
    /// Сообщение ушло в сеть: столько байт снимается с `bufferedAmount`.
    Sent(u64),
    /// Сервер начал закрытие, ответ послан (`OnClosingHandshake`).
    ClosingHandshake,
    /// Канал сорван (`OnFailChannel`): текст — в консоль.
    Fail(String),
    /// Соединение закрыто (`OnDropChannel`).
    Drop { was_clean: bool, code: u16, reason: String },
}

/// Открытое соединение: ввод-вывод ведёт фоновая задача. Закрытый канал
/// команд — обрыв соединения.
#[derive(Debug)]
pub struct WsConnection {
    /// Выбранный подпротокол (`""` — нет).
    pub protocol: String,
    /// Принятые расширения (`Sec-WebSocket-Extensions` ответа).
    pub extensions: String,
    /// Заголовки запроса рукопожатия, как ушли (с `Host` и `Cookie`), имена в написании Chrome.
    pub request_headers: Vec<(String, String)>,
    /// Статус ответа рукопожатия (`101`).
    pub response_status: u16,
    /// Фраза статуса, как пришла (у HTTP/2 её нет).
    pub response_status_text: String,
    /// Заголовки ответа рукопожатия.
    pub response_headers: Vec<(String, String)>,
    pub commands: mpsc::UnboundedSender<WsCommand>,
    /// Незабранные события держат сокет: см. [`WsEvents`].
    pub events: WsEvents,
}

/// События соединения. Пока незабранных сообщений на [`RECEIVE_CAPACITY`] байт и больше, сокет не читается, и
/// сервер упирается в окно TCP — как у Chrome с полным каналом данных (`WebSocket::SendPendingDataFrames`).
#[derive(Debug)]
pub struct WsEvents {
    rx: mpsc::UnboundedReceiver<WsEvent>,
    queued: Arc<Queued>,
}

impl WsEvents {
    /// Следующее событие; `None` — соединение кончилось.
    pub async fn recv(&mut self) -> Option<WsEvent> {
        std::future::poll_fn(|cx| self.poll_recv(cx)).await
    }

    pub fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<WsEvent>> {
        self.poll_held(cx).map(|e| e.map(|(e, _)| e))
    }

    /// Событие вместе с его местом в очереди: место освобождает сброс [`WsHeld`], а не само чтение.
    pub fn poll_held(&mut self, cx: &mut Context<'_>) -> Poll<Option<(WsEvent, WsHeld)>> {
        self.rx.poll_recv(cx).map(|e| {
            e.map(|e| {
                let held = WsHeld { queued: self.queued.clone(), cost: cost(&e) };
                (e, held)
            })
        })
    }
}

/// Место события, которое страница ещё не разобрала (данные в канале, пока их не прочёл Blink).
#[derive(Debug)]
pub struct WsHeld {
    queued: Arc<Queued>,
    cost: usize,
}

impl Drop for WsHeld {
    fn drop(&mut self) {
        self.queued.take(self.cost);
    }
}

/// Счёт незабранных байт сообщений.
#[derive(Debug, Default)]
struct Queued {
    bytes: AtomicUsize,
    freed: Notify,
}

impl Queued {
    fn has_room(&self) -> bool {
        self.bytes.load(Ordering::Acquire) < RECEIVE_CAPACITY
    }

    fn take(&self, n: usize) {
        if n > 0 {
            self.bytes.fetch_sub(n, Ordering::AcqRel);
            self.freed.notify_one();
        }
    }

    async fn room(&self) {
        while !self.has_room() {
            self.freed.notified().await;
        }
    }
}

/// Место события в очереди: байты сообщения, пустое — один байт (иначе поток пустых сообщений ничем не ограничен).
fn cost(e: &WsEvent) -> usize {
    match e {
        WsEvent::Text(t) => t.len().max(1),
        WsEvent::Binary(b) => b.len().max(1),
        _ => 0,
    }
}

/// Запрос и ответ рукопожатия, закончившегося отказом.
#[derive(Debug, Clone)]
pub struct WsSent {
    pub request_headers: Vec<(String, String)>,
    pub response_status: u16,
    pub response_status_text: String,
    pub response_headers: Vec<(String, String)>,
}

/// Поток соединения после рукопожатия.
pub(crate) trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
pub(crate) type Stream = Box<dyn Io>;

/// Ответ на рукопожатие; поток — только у `101`.
pub(crate) struct Handshake {
    pub(crate) status: u16,
    /// Фраза статуса, как пришла.
    pub(crate) status_text: String,
    pub(crate) headers: HeaderMap,
    pub(crate) io: Option<Stream>,
    /// Заголовки ответа как пришли с провода (имена в написании сервера, порядок строк); пусто — слой не отдаёт.
    pub(crate) raw: Vec<(String, String)>,
}

/// Заголовки рукопожатия сессии: таблица профиля и значения устройства.
pub(crate) struct WsHeaders {
    table: &'static chrome::WebSocket,
    user_agent: Option<HeaderValue>,
    accept_language: Option<HeaderValue>,
    accept_encoding_secure: &'static str,
    accept_encoding_plain: &'static str,
    order: Arc<WireOrder>,
    /// Написание имён HTTP/1.1 (нижний регистр → на проводе).
    case: HashMap<String, &'static str>,
}

impl WsHeaders {
    pub(crate) fn new(
        profile: &Profile,
        nav: &Navigation,
        sub: &Subresources,
        table: &'static chrome::WebSocket,
    ) -> Result<WsHeaders, NetError> {
        let value = |name: &str| -> Result<Option<HeaderValue>, NetError> {
            match device_value(profile, name).filter(|v| !v.is_empty()) {
                Some(v) => HeaderValue::from_str(&v)
                    .map(Some)
                    .map_err(|_| NetError::Profile(format!("{name} is not a valid header value"))),
                None => Ok(None),
            }
        };
        // Место `User-Agent` — общее с заголовками сессии отладчика ([`session_order`]).
        let order = WireOrder::new(table.order.iter().copied(), nav, table.http1_case, &["user-agent"])?;
        let case = nav
            .http1_case
            .iter()
            .chain(table.http1_case)
            .map(|c| (c.to_ascii_lowercase(), *c))
            .collect();
        Ok(WsHeaders {
            table,
            user_agent: value("user-agent")?,
            accept_language: value("accept-language")?,
            accept_encoding_secure: sub.accept_encoding_secure,
            accept_encoding_plain: sub.accept_encoding_plain,
            order: Arc::new(order),
            case,
        })
    }

    /// Порядок на проводе для `wreq`; `extra` — заголовки сессии отладчика.
    pub(crate) fn wire(&self, extra: &[(String, String)]) -> Wire {
        let session = session_order(extra);
        Wire {
            order: self.order.clone(),
            http2_extra: Arc::default(),
            stream: None,
            priority: None,
            map: Arc::new(session.iter().enumerate().map(|(i, (n, _))| (n.clone(), i)).collect()),
            page: Arc::default(),
            raw: Arc::default(),
            names: session_names(extra),
            own_auth: false,
            observer: None,
        }
    }

    /// Заголовки запроса без `Host` и `Cookie` (`url` — `http(s)`).
    fn request(
        &self,
        url: &Url,
        origin: &str,
        key: &str,
        protocols: &[String],
        extra: &[(String, String)],
    ) -> Result<HeaderMap, NetError> {
        let bad = |what: &str| NetError::WebSocket(format!("{what} is not a valid header value"));
        let mut h = HeaderMap::new();
        for (n, v) in self.table.fixed {
            h.insert(HeaderName::from_static(n), HeaderValue::from_static(v));
        }
        if let Some(ua) = &self.user_agent {
            h.insert(wreq::header::USER_AGENT, ua.clone());
        }
        h.insert(wreq::header::ORIGIN, HeaderValue::from_str(origin).map_err(|_| bad("Origin"))?);
        // `URLRequestHttpJob`: `br` и `zstd` — только у криптографической
        // схемы и localhost.
        let encoding = if url.protocol_is("https") || is_localhost(url) {
            self.accept_encoding_secure
        } else {
            self.accept_encoding_plain
        };
        h.insert(wreq::header::ACCEPT_ENCODING, HeaderValue::from_static(encoding));
        if let Some(lang) = &self.accept_language {
            h.insert(wreq::header::ACCEPT_LANGUAGE, lang.clone());
        }
        h.insert(HeaderName::from_static("sec-websocket-key"), HeaderValue::from_str(key).map_err(|_| bad("key"))?);
        h.insert(HeaderName::from_static("sec-websocket-extensions"), HeaderValue::from_static(self.table.extensions));
        // `AddVectorHeaderIfNonEmpty`: значения через `", "`.
        if !protocols.is_empty() {
            let v = HeaderValue::from_str(&protocols.join(", ")).map_err(|_| bad("subprotocol"))?;
            h.insert(HeaderName::from_static("sec-websocket-protocol"), v);
        }
        for (n, v) in extra.iter().filter(|(n, v)| session_allowed(n, v)) {
            if let Some((name, value)) = crate::headers::extra_header(n, v) {
                h.insert(name, value);
            }
        }
        Ok(h)
    }

    /// Имя заголовка в написании Chrome: заголовок сессии — как задан, прочие — по таблице, иначе заглавные
    /// буквы частей (`Sec-WebSocket-Accept`).
    fn display_name(&self, name: &str, extra: &[(String, String)]) -> String {
        if let Some((_, n)) = session_names(extra).iter().find(|(n, _)| n == name) {
            return n.clone();
        }
        if let Some(c) = self.case.get(name) {
            return (*c).to_string();
        }
        name.split('-')
            .map(|p| match p {
                "websocket" => "WebSocket".to_string(),
                p => {
                    let mut c = p.chars();
                    c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
                }
            })
            .collect::<Vec<_>>()
            .join("-")
    }

    /// Список `(имя, значение)` для отладчика: `Host` и заголовки запроса.
    fn listing(&self, url: &Url, headers: &HeaderMap, extra: &[(String, String)]) -> Vec<(String, String)> {
        let mut out = vec![("Host".to_string(), host_port(url))];
        for n in self.wire_names(headers, extra) {
            let shown = self.display_name(&n, extra);
            out.extend(headers.get_all(&n).iter().map(|v| (shown.clone(), String::from_utf8_lossy(v.as_bytes()).into_owned())));
        }
        out
    }

    /// Имена заголовков запроса в порядке провода: `Connection`, затем таблица; заголовки сессии `extra` — на месте
    /// `User-Agent` ([`session_order`]).
    fn wire_names(&self, headers: &HeaderMap, extra: &[(String, String)]) -> Vec<String> {
        let session = session_order(extra);
        let listed = |n: &str| session.iter().any(|(m, _)| m == n);
        let mut names = vec!["connection"];
        for n in self.table.order.iter().copied() {
            if n == "user-agent" {
                names.extend(session.iter().map(|(m, _)| m.as_str()));
            }
            if !listed(n) {
                names.push(n);
            }
        }
        names.extend(headers.keys().map(HeaderName::as_str).filter(|n| *n != "connection" && !self.table.order.contains(n) && !listed(n)));
        names.into_iter().filter(|n| headers.contains_key(*n)).map(str::to_string).collect()
    }

    /// Заголовки ответа для отладчика: как пришли с провода; если слой имён не отдаёт — имена `HeaderMap`.
    fn listing_response(&self, headers: &HeaderMap, raw: &[(String, String)]) -> Vec<(String, String)> {
        if !raw.is_empty() {
            return raw.to_vec();
        }
        headers.iter().map(|(n, v)| (n.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect()
    }

    /// Запрос HTTP/1.1 байтами: `Host`, `Connection`, затем порядок таблицы; заголовки сессии `extra` — на месте
    /// `User-Agent` ([`session_order`]).
    fn raw_request(&self, url: &Url, headers: &HeaderMap, extra: &[(String, String)]) -> Vec<u8> {
        let spelled = session_names(extra);
        let mut out = format!("GET {}{} HTTP/1.1\r\n", url.path(), url.query_with_leading_question_mark()).into_bytes();
        let mut line = |name: &str, value: &[u8]| {
            let given = spelled.iter().find(|(n, _)| n == name).map(|(_, c)| c.as_str());
            let cased = given.or_else(|| self.case.get(name).copied()).unwrap_or(name);
            out.extend_from_slice(cased.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(value);
            out.extend_from_slice(b"\r\n");
        };
        line("host", host_port(url).as_bytes());
        for name in self.wire_names(headers, extra) {
            for v in headers.get_all(&name) {
                line(&name, v.as_bytes());
            }
        }
        out.extend_from_slice(b"\r\n");
        out
    }
}

/// Заголовок сессии отладчика, который рукопожатие берёт (`services/network/websocket.cc:778-790`): допустимый по
/// `net::HttpUtil::IsSafeHeader` (тот же список, что запреты Fetch) либо `User-Agent`, `Cookie`, `Cookie2`. Прочие
/// отброшены молча, соединение открывается.
fn session_allowed(name: &str, value: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "user-agent" | "cookie" | "cookie2") || !crate::subresource::author_headers(&[(lower, value.to_string())]).is_empty()
}

/// Принятые рукопожатием заголовки сессии в порядке `agent::browser`, в заданном написании. `Pragma` и `Cache-Control` сюда не входят:
/// значение сессии заменяет их на месте сетевого стека.
fn session_names(extra: &[(String, String)]) -> Arc<Vec<(HeaderName, String)>> {
    let taken: Vec<(String, String)> = extra
        .iter()
        .filter(|(n, v)| session_allowed(n, v) && !n.eq_ignore_ascii_case("pragma") && !n.eq_ignore_ascii_case("cache-control"))
        .cloned()
        .collect();
    crate::headers::extra_names(&taken)
}

/// Имена заголовков сессии и `User-Agent` в порядке рукопожатия (съёмка Chrome 157): `User-Agent` браузера первым, затем
/// заголовки сессии; заданный сессией `User-Agent` — среди них. Без заголовков сессии — пусто.
fn session_order(extra: &[(String, String)]) -> Vec<(HeaderName, String)> {
    let mut out = session_names(extra).to_vec();
    if !out.is_empty() && !out.iter().any(|(n, _)| *n == wreq::header::USER_AGENT) {
        out.insert(0, (wreq::header::USER_AGENT, "User-Agent".into()));
    }
    out
}

/// `host[:port]` без порта по умолчанию (`GetHostAndOptionalPort`).
fn host_port(url: &Url) -> String {
    if url.has_port() {
        format!("{}:{}", url.host(), url.port())
    } else {
        url.host().to_string()
    }
}

impl NetError {
    /// Текст сбоя WebSocket в консоли (`WebSocketStream::ReportFailure`):
    /// отказ рукопожатия — как есть; сеть — «Error in connection
    /// establishment: » с именем ошибки Chrome, туннель — особый текст.
    pub fn websocket_failure(&self) -> String {
        match self {
            NetError::WebSocket(m) => m.clone(),
            NetError::Timeout => "WebSocket opening handshake timed out".into(),
            NetError::TunnelConnectionFailed(_) | NetError::ProxyAuthRequired(_) => {
                "Establishing a tunnel via proxy server failed.".into()
            }
            e => match e.chrome_error() {
                Some((name, _)) => format!("Error in connection establishment: {name}"),
                None => format!("Error in connection establishment: {e}"),
            },
        }
    }
}

impl Client {
    /// Соединение WebSocket документа (`WebSocketStream::CreateAndConnectStream`):
    /// рукопожатие (до 240 с), проверка ответа, затем кадры в фоновой задаче
    /// `tokio`. Ошибка — сбой до открытия; текст для консоли —
    /// [`NetError::websocket_failure`].
    pub async fn websocket(&self, req: WebSocketRequest) -> Result<WsConnection, NetError> {
        self.websocket_traced(req, &mut None).await
    }

    /// [`Client::websocket`], а при отказе после отправки запроса (проверка ответа не прошла) `sent` получает
    /// заголовки запроса и ответа: отладчик показывает запрос рукопожатия и у отказа.
    pub async fn websocket_traced(&self, mut req: WebSocketRequest, sent_out: &mut Option<WsSent>) -> Result<WsConnection, NetError> {
        let ws_url = parse_url(&req.url).ok_or_else(|| NetError::InvalidUrl(req.url.clone()))?;
        let url = http_url(&ws_url)?;
        crate::port_util::check_url(&url)?;
        let key = challenge()?;
        req.extra_headers = crate::agent::browser(std::mem::take(&mut req.extra_headers), req.agent.as_deref());
        let headers = self.websocket.request(&url, &req.origin, &key, &req.protocols, &req.extra_headers)?;
        let shaken = tokio::time::timeout(HANDSHAKE_TIMEOUT, self.websocket_handshake(&req, &url, headers)).await;
        // `Set-Cookie` рукопожатия — на диск сразу, как после запроса; отказ диска соединение не рвёт.
        self.save_dirty_cookies();
        let (shake, sent) = shaken.map_err(|_| NetError::Timeout)??;
        let accepted = match validate(&shake, &accept_of(&key), &req.protocols) {
            Ok(a) => a,
            Err(m) => {
                *sent_out = Some(WsSent {
                    request_headers: self.websocket.listing(&url, &sent, &req.extra_headers),
                    response_status: shake.status,
                    response_status_text: shake.status_text.clone(),
                    response_headers: self.websocket.listing_response(&shake.headers, &shake.raw),
                });
                return Err(NetError::WebSocket(m));
            }
        };
        let io = shake.io.ok_or_else(|| NetError::WebSocket("Error during WebSocket handshake: net::ERR_FAILED".into()))?;
        let deflate = accepted.deflate.map(|p| Deflate::new(&p));
        let (commands, cmd_rx) = mpsc::unbounded_channel();
        let (channel, events) = Channel::new(io, deflate);
        tokio::spawn(channel.run(cmd_rx));
        Ok(WsConnection {
            protocol: accepted.protocol,
            extensions: accepted.extensions,
            request_headers: self.websocket.listing(&url, &sent, &req.extra_headers),
            response_status: shake.status,
            response_status_text: shake.status_text,
            response_headers: self.websocket.listing_response(&shake.headers, &shake.raw),
            commands,
            events,
        })
    }
}

/// `ws` → `http`, `wss` → `https` (схема запроса сетевого стека).
fn http_url(ws: &Url) -> Result<Url, NetError> {
    let s = ws.as_str();
    let http = match ws.protocol() {
        "ws" => format!("http{}", &s[2..]),
        "wss" => format!("https{}", &s[3..]),
        other => return Err(NetError::UnsupportedScheme(other.to_string())),
    };
    parse_url(&http).ok_or_else(|| NetError::InvalidUrl(s.to_string()))
}

/// `GenerateHandshakeChallenge`: 16 случайных байт в base64.
fn challenge() -> Result<String, NetError> {
    let mut raw = [0u8; 16];
    getrandom::getrandom(&mut raw).map_err(|e| NetError::WebSocket(format!("handshake key: {e}")))?;
    Ok(base64(&raw))
}

/// `ComputeSecWebSocketAccept`.
fn accept_of(key: &str) -> String {
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(GUID.as_bytes());
    base64(&h.finalize())
}

fn base64(raw: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(raw.len().div_ceil(3) * 4);
    for c in raw.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ===== Туннель и рукопожатие без `wreq` =====

/// Туннель CONNECT к цели `target` через HTTP-прокси `proxy` (`ws://`: Chrome
/// туннелирует WebSocket всегда). Запрос — как у туннеля `wreq`
/// (`HttpProxyClientSocket`): `Host`, `Proxy-Connection`, `User-Agent`,
/// `Proxy-Authorization` — когда прокси уже принял учётные данные; 407 с
/// `Basic` без них — повтор на новом соединении.
pub(crate) async fn tunnel(
    proxy: &Url,
    state: &wreq::Proxy,
    basic: Option<&HeaderValue>,
    connect_timeout: Option<Duration>,
    h: &WsHeaders,
    target: &Url,
) -> Result<Stream, NetError> {
    if !proxy.protocol_is("http") {
        return Err(NetError::ProxyConnectionFailed("ws:// through an https:// proxy is not supported".into()));
    }
    let host = proxy.host().trim_start_matches('[').trim_end_matches(']').to_string();
    let port = if proxy.has_port() { proxy.port() } else { 80 };
    let authority = format!("{}:{}", target.host(), if target.has_port() { target.port() } else { 80 });
    let mut sent = basic.filter(|_| state.auth_cached()).cloned();
    loop {
        let connect = TcpStream::connect((host.as_str(), port));
        let conn = match connect_timeout {
            Some(d) => tokio::time::timeout(d, connect).await.map_err(|_| NetError::Timeout)?,
            None => connect.await,
        };
        let mut conn = conn.map_err(|e| NetError::ProxyConnectionFailed(e.to_string()))?;
        let mut head = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: keep-alive\r\n").into_bytes();
        if let Some(ua) = &h.user_agent {
            head.extend_from_slice(b"User-Agent: ");
            head.extend_from_slice(ua.as_bytes());
            head.extend_from_slice(b"\r\n");
        }
        if let Some(v) = &sent {
            head.extend_from_slice(b"Proxy-Authorization: ");
            head.extend_from_slice(v.as_bytes());
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"\r\n");
        conn.write_all(&head).await.map_err(|e| NetError::TunnelConnectionFailed(e.to_string()))?;
        let (status, headers, rest) = read_head(&mut conn)
            .await
            .map_err(|e| NetError::TunnelConnectionFailed(e.unwrap_or_else(|| "no response to CONNECT".into())))?;
        match status {
            // Данные сверх ответа на CONNECT — ошибка туннеля
            // (`HttpProxyClientSocket::DoReadHeadersComplete`).
            200 if rest.is_empty() => return Ok(Box::new(conn)),
            200 => return Err(NetError::TunnelConnectionFailed("data after the CONNECT response".into())),
            407 if crate::client::proxy_basic_challenge(&headers) => {
                if sent.is_some() {
                    state.set_auth_cached(false);
                    return Err(NetError::ProxyAuthRequired(crate::client::redact_proxy(proxy.as_str())));
                }
                let Some(b) = basic else {
                    return Err(NetError::ProxyAuthRequired(crate::client::redact_proxy(proxy.as_str())));
                };
                state.set_auth_cached(true);
                sent = Some(b.clone());
            }
            407 => return Err(NetError::ProxyAuthUnsupported(crate::client::redact_proxy(proxy.as_str()))),
            s => return Err(NetError::TunnelConnectionFailed(format!("status {s}"))),
        }
    }
}

/// Рукопожатие байтами поверх туннеля.
pub(crate) async fn raw_handshake(mut io: Stream, h: &WsHeaders, url: &Url, headers: HeaderMap, extra: &[(String, String)]) -> Result<Handshake, NetError> {
    io.write_all(&h.raw_request(url, &headers, extra)).await.map_err(|e| NetError::Connect(e.to_string()))?;
    let RawHead { status, status_text, headers, rest, raw } = read_head_raw(&mut io).await.map_err(|e| {
        NetError::WebSocket(match e {
            None => "Connection closed before receiving a handshake response".into(),
            Some(_) => "Error during WebSocket handshake: Invalid status line".into(),
        })
    })?;
    let io: Option<Stream> = (status == 101).then(|| Box::new(Prefixed { head: rest, pos: 0, io }) as Stream);
    Ok(Handshake { status, status_text, headers, io, raw })
}

/// Голова ответа HTTP/1.x: статус, заголовки и байты после неё. Ошибка
/// `None` — соединение закрыто до первого байта.
async fn read_head<S: AsyncRead + Unpin>(io: &mut S) -> Result<(u16, HeaderMap, Vec<u8>), Option<String>> {
    read_head_raw(io).await.map(|h| (h.status, h.headers, h.rest))
}

/// Голова ответа, как пришла.
struct RawHead {
    status: u16,
    /// Фраза строки статуса; пустая, если сервер её не прислал.
    status_text: String,
    headers: HeaderMap,
    /// Байты после головы.
    rest: Vec<u8>,
    /// Строки заголовков (имя в написании сервера).
    raw: Vec<(String, String)>,
}

/// [`read_head`] с фразой статуса и строками заголовков, как пришли.
async fn read_head_raw<S: AsyncRead + Unpin>(io: &mut S) -> Result<RawHead, Option<String>> {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(Some("response headers are too large".into()));
        }
        let mut chunk = [0u8; 4096];
        let n = io.read(&mut chunk).await.map_err(|e| Some(e.to_string()))?;
        if n == 0 {
            return Err(if buf.is_empty() { None } else { Some("response is truncated".into()) });
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let text = &buf[..end - 4];
    let mut lines = text.split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let status_line = lines.next().unwrap_or_default();
    let word = |s: &[u8]| s.iter().position(|b| *b == b' ').unwrap_or(s.len());
    let (version, after) = status_line.trim_ascii_start().split_at(word(status_line.trim_ascii_start()));
    let (code, text) = after.trim_ascii_start().split_at(word(after.trim_ascii_start()));
    let status_text = String::from_utf8_lossy(text.trim_ascii()).into_owned();
    let status = Some(code)
        .and_then(|s| std::str::from_utf8(s).ok())
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|_| version.starts_with(b"HTTP/"))
        .ok_or_else(|| Some("invalid status line".to_string()))?;
    let mut headers = HeaderMap::new();
    let mut raw = Vec::new();
    for l in lines {
        let Some(colon) = l.iter().position(|b| *b == b':') else { continue };
        let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(l[..colon].trim_ascii()),
            HeaderValue::from_bytes(l[colon + 1..].trim_ascii()),
        ) else {
            continue;
        };
        raw.push((
            String::from_utf8_lossy(l[..colon].trim_ascii()).into_owned(),
            String::from_utf8_lossy(v.as_bytes()).into_owned(),
        ));
        headers.append(n, v);
    }
    Ok(RawHead { status, status_text, headers, rest: buf[end..].to_vec(), raw })
}

/// Поток с уже прочитанными байтами впереди.
struct Prefixed {
    head: Vec<u8>,
    pos: usize,
    io: Stream,
}

impl AsyncRead for Prefixed {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.pos < self.head.len() {
            let n = buf.remaining().min(self.head.len() - self.pos);
            let pos = self.pos;
            buf.put_slice(&self.head[pos..pos + n]);
            self.pos += n;
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Prefixed {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

// ===== Проверка ответа =====

struct Accepted {
    protocol: String,
    extensions: String,
    deflate: Option<DeflateParams>,
}

/// Значения заголовка, как их перечисляет `HttpResponseHeaders::EnumerateHeader`:
/// строки заголовка, разбитые по запятым вне кавычек, без LWS и пустых.
fn values(h: &HeaderMap, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for v in h.get_all(name) {
        let s = String::from_utf8_lossy(v.as_bytes());
        let (mut start, mut quoted, mut escaped) = (0, false, false);
        let bytes = s.as_bytes();
        let mut push = |a: usize, b: usize| {
            let piece = s[a..b].trim_matches([' ', '\t']);
            if !piece.is_empty() {
                out.push(piece.to_string());
            }
        };
        for (i, c) in bytes.iter().enumerate() {
            match c {
                _ if escaped => escaped = false,
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                b',' if !quoted => {
                    push(start, i);
                    start = i + 1;
                }
                _ => {}
            }
        }
        push(start, bytes.len());
    }
    out
}

/// `ValidateUpgradeResponse` и проверка статуса (`ValidateResponse`).
fn validate(shake: &Handshake, accept: &str, protocols: &[String]) -> Result<Accepted, String> {
    let fail = |m: String| format!("Error during WebSocket handshake: {m}");
    if shake.status != 101 {
        return Err(fail(format!("Unexpected response code: {}", shake.status)));
    }
    let h = &shake.headers;
    let single = |name: &str| -> Result<String, String> {
        let v = values(h, name);
        match v.len() {
            0 => Err(fail(format!("'{name}' header is missing"))),
            1 => Ok(v.into_iter().next().unwrap_or_default()),
            _ => Err(fail(format!("'{name}' header must not appear more than once in a response"))),
        }
    };
    let upgrade = single("Upgrade")?;
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return Err(fail(format!("'Upgrade' header value is not 'WebSocket': {upgrade}")));
    }
    if single("Sec-WebSocket-Accept")? != accept {
        return Err(fail("Incorrect 'Sec-WebSocket-Accept' header value".into()));
    }
    let connection = values(h, "Connection");
    if connection.is_empty() {
        return Err(fail("'Connection' header is missing".into()));
    }
    if !connection.iter().any(|v| v.eq_ignore_ascii_case("Upgrade")) {
        return Err(fail("'Connection' header value must contain 'Upgrade'".into()));
    }
    let protocol = sub_protocol(h, protocols).map_err(fail)?;
    let (extensions, deflate) = extensions(h).map_err(fail)?;
    Ok(Accepted { protocol, extensions, deflate })
}

/// `ValidateSubProtocol`.
fn sub_protocol(h: &HeaderMap, requested: &[String]) -> Result<String, String> {
    let mut value: Option<String> = None;
    for v in values(h, "Sec-WebSocket-Protocol") {
        if value.is_some() {
            return Err("'Sec-WebSocket-Protocol' header must not appear more than once in a response".into());
        }
        if requested.is_empty() {
            return Err(format!("Response must not include 'Sec-WebSocket-Protocol' header if not present in request: {v}"));
        }
        if !requested.contains(&v) {
            return Err(format!("'Sec-WebSocket-Protocol' header value '{v}' in response does not match any of sent values"));
        }
        value = Some(v);
    }
    if !requested.is_empty() && value.is_none() {
        return Err("Sent non-empty 'Sec-WebSocket-Protocol' header but no response was received".into());
    }
    Ok(value.unwrap_or_default())
}

/// `ValidateExtensions`: только `permessage-deflate`, один раз.
fn extensions(h: &HeaderMap) -> Result<(String, Option<DeflateParams>), String> {
    let mut accepted = Vec::new();
    let mut deflate = None;
    for value in values(h, "Sec-WebSocket-Extensions") {
        let Some(list) = parse_extensions(&value) else {
            return Err(format!("'Sec-WebSocket-Extensions' header value is rejected by the parser: {value}"));
        };
        for ext in list {
            if ext.name != "permessage-deflate" {
                return Err(format!("Found an unsupported extension '{}' in 'Sec-WebSocket-Extensions' header", ext.name));
            }
            if deflate.is_some() {
                return Err("Received duplicate permessage-deflate response".into());
            }
            deflate = Some(DeflateParams::response(&ext).map_err(|m| format!("Error in permessage-deflate: {m}"))?);
            accepted.push(value.clone());
        }
    }
    Ok((accepted.join(", "), deflate))
}

struct Extension {
    name: String,
    /// Имя и значение (`None` — без `=`).
    params: Vec<(String, Option<String>)>,
}

/// `HttpUtil::IsTokenChar`.
fn is_token(c: u8) -> bool {
    c.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&c)
}

/// `ParseWebSocketExtensions`: `None` — значение отвергнуто.
fn parse_extensions(data: &str) -> Option<Vec<Extension>> {
    struct P<'a>(&'a [u8]);
    impl P<'_> {
        fn spaces(&mut self) {
            while let [b' ' | b'\t', rest @ ..] = self.0 {
                self.0 = rest;
            }
        }
        fn consume(&mut self, c: u8) -> bool {
            self.spaces();
            match self.0 {
                [f, rest @ ..] if *f == c => {
                    self.0 = rest;
                    true
                }
                _ => false,
            }
        }
        fn if_match(&mut self, c: u8) -> bool {
            let saved = self.0;
            let ok = self.consume(c);
            if !ok {
                self.0 = saved;
            }
            ok
        }
        fn token(&mut self) -> Option<String> {
            self.spaces();
            let n = self.0.iter().take_while(|c| is_token(**c)).count();
            if n == 0 {
                return None;
            }
            let t = String::from_utf8_lossy(&self.0[..n]).into_owned();
            self.0 = &self.0[n..];
            Some(t)
        }
        fn quoted(&mut self) -> Option<String> {
            if !self.consume(b'"') {
                return None;
            }
            let mut t = String::new();
            loop {
                match self.0 {
                    [] => return None,
                    [b'"', rest @ ..] => {
                        self.0 = rest;
                        return (!t.is_empty()).then_some(t);
                    }
                    [b'\\', rest @ ..] => {
                        let [c, rest @ ..] = rest else { return None };
                        if !is_token(*c) {
                            return None;
                        }
                        t.push(*c as char);
                        self.0 = rest;
                    }
                    [c, rest @ ..] => {
                        if !is_token(*c) {
                            return None;
                        }
                        t.push(*c as char);
                        self.0 = rest;
                    }
                }
            }
        }
        fn lookahead(&mut self, c: u8) -> bool {
            let saved = self.0;
            let ok = self.consume(c);
            self.0 = saved;
            ok
        }
        fn extension(&mut self) -> Option<Extension> {
            let name = self.token()?;
            let mut params = Vec::new();
            while self.if_match(b';') {
                let n = self.token()?;
                if !self.if_match(b'=') {
                    params.push((n, None));
                    continue;
                }
                let v = if self.lookahead(b'"') { self.quoted()? } else { self.token()? };
                params.push((n, Some(v)));
            }
            Some(Extension { name, params })
        }
    }
    let mut p = P(data.as_bytes());
    let mut out = Vec::new();
    loop {
        out.push(p.extension()?);
        p.spaces();
        if !p.if_match(b',') {
            break;
        }
    }
    p.0.is_empty().then_some(out)
}

/// Принятые параметры `permessage-deflate` (`WebSocketDeflateParameters`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeflateParams {
    client_no_context_takeover: bool,
    /// `client_max_window_bits` ответа (умолчание — 15).
    client_max_window_bits: u8,
}

impl DeflateParams {
    /// `Initialize` и `IsValidAsResponse`.
    fn response(ext: &Extension) -> Result<DeflateParams, String> {
        let dup = |n: &str| format!("Received duplicate permessage-deflate extension parameter {n}");
        let invalid = |n: &str| format!("Received invalid {n} parameter");
        // `GetWindowBits` и `IsValidWindowBits`.
        let bits = |v: &Option<String>| -> Option<u8> {
            let v = v.as_deref().unwrap_or("");
            if v.is_empty() || v.starts_with('0') || !v.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            v.parse::<u8>().ok().filter(|b| (8..=15).contains(b))
        };
        let (mut server_nct, mut client_nct) = (false, false);
        let (mut server_bits, mut client_bits): (Option<u8>, Option<Option<u8>>) = (None, None);
        for (n, v) in &ext.params {
            match n.as_str() {
                "server_no_context_takeover" => {
                    if server_nct {
                        return Err(dup(n));
                    }
                    if v.is_some() {
                        return Err(invalid(n));
                    }
                    server_nct = true;
                }
                "client_no_context_takeover" => {
                    if client_nct {
                        return Err(dup(n));
                    }
                    if v.is_some() {
                        return Err(invalid(n));
                    }
                    client_nct = true;
                }
                "server_max_window_bits" => {
                    if server_bits.is_some() {
                        return Err(dup(n));
                    }
                    server_bits = Some(bits(v).ok_or_else(|| invalid(n))?);
                }
                "client_max_window_bits" => {
                    if client_bits.is_some() {
                        return Err(dup(n));
                    }
                    client_bits = Some(match v.as_deref() {
                        None | Some("") => None,
                        Some(_) => Some(bits(v).ok_or_else(|| invalid(n))?),
                    });
                }
                _ => return Err("Received an unexpected permessage-deflate extension parameter".into()),
            }
        }
        let client_max_window_bits = match client_bits {
            Some(None) => return Err("client_max_window_bits must have value".into()),
            Some(Some(b)) => b,
            None => 15,
        };
        Ok(DeflateParams { client_no_context_takeover: client_nct, client_max_window_bits })
    }
}

// ===== permessage-deflate =====

/// Сжатие исходящих и распаковка входящих сообщений (`WebSocketDeflater`,
/// `WebSocketInflater`): сырой DEFLATE, сброс по `Z_SYNC_FLUSH`, хвост
/// `00 00 ff ff` срезается; уровень `Z_DEFAULT_COMPRESSION`. Окно сжатия
/// меньше 32 КиБ бэкенд не задаёт — тогда блоки без сжатия (верны при любом
/// окне). Распаковка — окно 32 КиБ (принимает любое окно сервера).
struct Deflate {
    compress: Compress,
    decompress: Decompress,
    reset_compress: bool,
    /// Выход одного шага распаковки.
    window: Box<[u8]>,
}

impl Deflate {
    fn new(p: &DeflateParams) -> Deflate {
        let level = if p.client_max_window_bits < 15 { Compression::none() } else { Compression::default() };
        Deflate {
            compress: Compress::new(level, false),
            decompress: Decompress::new(false),
            reset_compress: p.client_no_context_takeover,
            window: vec![0; INFLATE_STEP].into_boxed_slice(),
        }
    }

    /// `AddBytes` + `Finish`: пустое сообщение — один байт `00`.
    fn deflate(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() {
            if self.reset_compress {
                self.compress.reset();
            }
            return Some(vec![0]);
        }
        let mut out = Vec::with_capacity(data.len() / 2 + 64);
        let start = self.compress.total_in();
        loop {
            let used = usize::try_from(self.compress.total_in() - start).ok()?;
            if out.capacity() - out.len() < 64 {
                out.reserve(out.capacity().max(64));
            }
            self.compress.compress_vec(&data[used..], &mut out, FlushCompress::Sync).ok()?;
            let used = usize::try_from(self.compress.total_in() - start).ok()?;
            if used == data.len() && out.len() < out.capacity() {
                break;
            }
        }
        if self.reset_compress {
            self.compress.reset();
        }
        out.strip_suffix(&[0, 0, 0xff, 0xff]).map(<[u8]>::to_vec)
    }

    /// Шаг распаковки `input`, не больше [`INFLATE_STEP`] байт: сколько входа взято и сам выход; полный шаг — выход мог
    /// остаться (`WebSocketInflater::InflateWithFlush`). Конечный блок (BFINAL) начинает поток заново.
    fn inflate(&mut self, input: &[u8]) -> Option<(usize, &[u8])> {
        let (start_in, start_out) = (self.decompress.total_in(), self.decompress.total_out());
        let status = self.decompress.decompress(input, &mut self.window, FlushDecompress::Sync);
        let used = usize::try_from(self.decompress.total_in() - start_in).ok()?;
        let made = usize::try_from(self.decompress.total_out() - start_out).ok()?;
        let ended = status.ok()? == Status::StreamEnd;
        if ended {
            self.decompress.reset(false);
        }
        // Без продвижения при непустом входе дальше идти некуда.
        if used == 0 && made == 0 && !ended && !input.is_empty() {
            return None;
        }
        Some((used, &self.window[..made]))
    }
}

// ===== Кадры =====

struct Header {
    fin: bool,
    rsv: [bool; 3],
    opcode: u8,
    mask: Option<[u8; 4]>,
    len: u64,
}

enum FrameError {
    /// `kWebSocketErrorProtocolError` → `ERR_WS_PROTOCOL_ERROR`.
    Protocol,
    /// `kWebSocketErrorMessageTooBig` → `ERR_MSG_TOO_BIG`.
    TooBig,
}

fn is_control(op: u8) -> bool {
    op & 0x8 != 0
}

/// Часть кадра в сокет: `Some` — сколько байт ушло, `None` — кадр ушёл весь и сброшен.
async fn write_some(io: &mut WriteHalf<Stream>, frame: Option<&Outgoing>) -> std::io::Result<Option<usize>> {
    match frame {
        Some(f) if f.pos < f.bytes.len() => io.write(&f.bytes[f.pos..]).await.map(Some),
        _ => io.flush().await.map(|()| None),
    }
}

/// `WebSocketFrameParser::DecodeFrameHeader` и проверки
/// `WebSocketChunkAssembler`: `None` — мало байт.
fn parse_header(b: &[u8]) -> Result<Option<(Header, usize)>, FrameError> {
    let [first, second, ..] = *b else { return Ok(None) };
    let mut at = 2;
    let mut len = u64::from(second & 0x7f);
    if len == 126 {
        let Some(x) = b.get(2..4) else { return Ok(None) };
        len = u64::from(u16::from_be_bytes([x[0], x[1]]));
        at = 4;
        if len <= 125 {
            return Err(FrameError::Protocol);
        }
    } else if len == 127 {
        let Some(x) = b.get(2..10) else { return Ok(None) };
        len = u64::from_be_bytes(x.try_into().map_err(|_| FrameError::Protocol)?);
        at = 10;
        if len <= u64::from(u16::MAX) || len > i64::MAX as u64 {
            return Err(FrameError::Protocol);
        }
        if len > i32::MAX as u64 {
            return Err(FrameError::TooBig);
        }
    }
    let mask = if second & 0x80 != 0 {
        let Some(x) = b.get(at..at + 4) else { return Ok(None) };
        at += 4;
        Some([x[0], x[1], x[2], x[3]])
    } else {
        None
    };
    let opcode = first & 0x0f;
    let fin = first & 0x80 != 0;
    if is_control(opcode) && (!fin || len > MAX_CONTROL_PAYLOAD) {
        return Err(FrameError::Protocol);
    }
    let rsv = [first & 0x40 != 0, first & 0x20 != 0, first & 0x10 != 0];
    Ok(Some((Header { fin, rsv, opcode, mask, len }, at)))
}

/// Кадр клиента: маска — случайная на каждый кадр (`GenerateWebSocketMaskingKey`),
/// длина — кратчайшей записью.
fn encode_frame(opcode: u8, rsv1: bool, payload: &[u8]) -> Option<Vec<u8>> {
    let mut mask = [0u8; 4];
    getrandom::getrandom(&mut mask).ok()?;
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | if rsv1 { 0x40 } else { 0 } | opcode);
    let len = payload.len();
    if len <= 125 {
        out.push(0x80 | len as u8);
    } else if let Ok(l) = u16::try_from(len) {
        out.push(0x80 | 126);
        out.extend_from_slice(&l.to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    Some(out)
}

/// Тело Close (`SendClose`): `1005` — без тела.
fn close_payload(code: u16, reason: &str) -> Vec<u8> {
    if code == CLOSE_NO_STATUS {
        return Vec::new();
    }
    let mut p = code.to_be_bytes().to_vec();
    p.extend_from_slice(reason.as_bytes());
    p
}

/// `ParseCloseFrame`: код, причина и текст ошибки.
fn parse_close(p: &[u8]) -> Result<(u16, String), (String, String)> {
    let err = |m: &str, reason: &str| (m.to_string(), reason.to_string());
    match p.len() {
        0 => return Ok((CLOSE_NO_STATUS, String::new())),
        1 => return Err(err("Received a broken close frame with an invalid size of 1 byte.", "")),
        _ => {}
    }
    let code = u16::from_be_bytes([p[0], p[1]]);
    if matches!(code, CLOSE_NO_STATUS | CLOSE_ABNORMAL | CLOSE_TLS) {
        return Err(err("Received a broken close frame containing a reserved status code.", ""));
    }
    match std::str::from_utf8(&p[2..]) {
        Ok(r) => Ok((code, r.to_string())),
        Err(_) => Err(err("Received a broken close frame containing invalid UTF-8.", "Invalid UTF-8 in Close frame")),
    }
}

/// `IsStrictlyValidCloseStatusCode`.
fn strictly_valid_close(code: u16) -> bool {
    matches!(code, 1000..=1005 | 1007..=1013 | 3000..=4999)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Connected,
    SendClosed,
    CloseWait,
}

/// Исход обработки: продолжать или канал закончен.
enum Flow {
    Alive,
    Done,
}

/// Чем кончился разбор прочитанного ([`Channel::parse`]).
enum Step {
    /// Нужны байты сокета.
    Read,
    /// Очередь событий полна: ждать, пока страница заберёт.
    Full,
    /// Ответы на Ping не уходят: ждать записи.
    Pongs,
    /// Обработан [`INFLATE_STEP`]: уступить поток сети и продолжить.
    Again,
    Done,
}

/// Кадр в очереди записи.
struct Outgoing {
    bytes: Vec<u8>,
    pos: usize,
    /// Байты сообщения для [`WsEvent::Sent`].
    sent: Option<u64>,
}

/// Входящее сообщение.
struct Message {
    opcode: u8,
    compressed: bool,
    data: Vec<u8>,
}

impl Message {
    /// Дописать `more`; `false` — сообщение не помещается в буфер на `limit` байт или распределитель отказал. Буфер растёт
    /// удвоением, но больше `limit` не просит: удвоение 1 ГиБ уже сверх [`MAX_BUFFER`].
    fn append(&mut self, more: &[u8], limit: usize) -> bool {
        let need = self.data.len() + more.len();
        if need > limit {
            return false;
        }
        if need > self.data.capacity() {
            let capacity = (2 * self.data.capacity()).clamp(need, limit);
            if !self.grow(capacity) {
                return false;
            }
        }
        self.data.extend_from_slice(more);
        true
    }

    /// Место под `capacity` байт; `false` — распределитель отказал, данные целы.
    fn grow(&mut self, capacity: usize) -> bool {
        self.data.try_reserve_exact(capacity - self.data.len()).is_ok()
    }
}

/// Тело кадра данных, заголовок которого уже разобран.
struct Body {
    left: usize,
    fin: bool,
    /// Сколько байт [`SYNC_TAIL`] отдано распаковке.
    tail: usize,
}

/// `Z_SYNC_FLUSH` без хвоста восстанавливается в конце сообщения (`WebSocketInflater::Finish`).
const SYNC_TAIL: [u8; 4] = [0, 0, 0xff, 0xff];

/// `WebSocketChannel` после рукопожатия.
struct Channel {
    rd: ReadHalf<Stream>,
    wr: WriteHalf<Stream>,
    out: VecDeque<Outgoing>,
    /// Байты кадров Pong в `out`.
    pongs: usize,
    /// Команда, до которой очередь ещё не дошла ([`Channel::takes`]).
    next: Option<WsCommand>,
    /// Сообщение отдано каналу, `out` с тех пор не пустела (`blocked_on_websocket_channel_`).
    blocked: bool,
    /// Сколько байт ждавших сообщений берётся разом после освобождения `out`.
    window: usize,
    deflate: Option<Deflate>,
    events: mpsc::UnboundedSender<WsEvent>,
    queued: Arc<Queued>,
    state: State,
    rbuf: Vec<u8>,
    body: Option<Body>,
    message: Option<Message>,
    /// Пределы сообщения: текст и двоичное.
    max_message: (usize, usize),
    /// Предел буфера сообщения ([`MAX_BUFFER`]).
    max_buffer: usize,
    /// Байты текста, уже проверенные как UTF-8.
    utf8_checked: usize,
    received_close: Option<(u16, String)>,
    deadline: Option<tokio::time::Instant>,
}

impl Channel {
    fn new(io: Stream, deflate: Option<Deflate>) -> (Channel, WsEvents) {
        let (events, rx) = mpsc::unbounded_channel();
        let queued = Arc::new(Queued::default());
        let (rd, wr) = tokio::io::split(io);
        let channel = Channel {
            rd,
            wr,
            out: VecDeque::new(),
            pongs: 0,
            next: None,
            blocked: false,
            window: 0,
            deflate,
            events,
            queued: queued.clone(),
            state: State::Connected,
            rbuf: Vec::new(),
            body: None,
            message: None,
            max_message: (MAX_TEXT_MESSAGE, MAX_BINARY_MESSAGE),
            max_buffer: MAX_BUFFER,
            utf8_checked: 0,
            received_close: None,
            deadline: None,
        };
        (channel, WsEvents { rx, queued })
    }

    /// Чтение и запись независимы: сервер, который сам ждёт нашего чтения, не держит наши сообщения, и наоборот.
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<WsCommand>) {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            if let Flow::Done = self.take_commands(&mut commands) {
                break;
            }
            let step = self.parse();
            if let Step::Done = step {
                break;
            }
            let deadline = self.deadline;
            let sleep = async move {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            let flow = tokio::select! {
                r = self.rd.read(&mut chunk), if matches!(step, Step::Read) => match r {
                    Ok(0) => self.dropped(true),
                    Ok(n) => {
                        self.rbuf.extend_from_slice(&chunk[..n]);
                        Flow::Alive
                    }
                    Err(_) => self.dropped(false),
                },
                () = self.queued.room(), if matches!(step, Step::Full) => Flow::Alive,
                () = tokio::task::yield_now(), if matches!(step, Step::Again) => Flow::Alive,
                r = write_some(&mut self.wr, self.out.front()), if !self.out.is_empty() => self.written(r),
                c = commands.recv(), if self.next.is_none() => match c {
                    Some(c) => {
                        self.next = Some(c);
                        Flow::Alive
                    }
                    None => self.gone(&mut commands),
                },
                () = self.events.closed() => self.gone(&mut commands),
                () = sleep => self.timeout(),
            };
            if let Flow::Done = flow {
                break;
            }
        }
        let _ = tokio::time::timeout(UNDERLYING_CLOSE_TIMEOUT, self.finish()).await;
    }

    /// Остаток очереди записи и закрытие соединения.
    async fn finish(&mut self) {
        while let Some(f) = self.out.pop_front() {
            if self.wr.write_all(&f.bytes[f.pos..]).await.is_err() {
                break;
            }
        }
        let _ = self.wr.flush().await;
        let _ = self.wr.shutdown().await;
    }

    /// Страница ушла (`network::WebSocket::~WebSocket`): уже отданное ею, Close `1001` без причины, затем соединение
    /// закрывается.
    fn gone(&mut self, commands: &mut mpsc::UnboundedReceiver<WsCommand>) -> Flow {
        while let Some(c) = self.next.take().or_else(|| commands.try_recv().ok()) {
            if let Flow::Done = self.command(c) {
                return Flow::Done;
            }
        }
        if self.state == State::Connected {
            self.send(OP_CLOSE, &close_payload(CLOSE_GOING_AWAY, ""), false, None);
        }
        Flow::Done
    }

    fn emit(&self, e: WsEvent) {
        self.queued.bytes.fetch_add(cost(&e), Ordering::AcqRel);
        let _ = self.events.send(e);
    }

    /// Последнее событие: недописанное уже некому.
    fn drop_channel(&mut self, was_clean: bool, code: u16, reason: String) -> Flow {
        self.out.clear();
        self.emit(WsEvent::Drop { was_clean, code, reason });
        Flow::Done
    }

    /// Закрытие потока (`OnReadDone` с ошибкой): чистое — только EOF после
    /// Close.
    fn dropped(&mut self, eof: bool) -> Flow {
        match self.received_close.take() {
            Some((code, reason)) => self.drop_channel(eof, code, reason),
            None => self.drop_channel(false, CLOSE_ABNORMAL, String::new()),
        }
    }

    /// `CloseTimeout`.
    fn timeout(&mut self) -> Flow {
        match self.received_close.take() {
            Some((code, reason)) => self.drop_channel(true, code, reason),
            None => self.drop_channel(false, CLOSE_ABNORMAL, String::new()),
        }
    }

    /// Кадр в очередь записи; `false` — кадр не собран.
    fn send(&mut self, opcode: u8, payload: &[u8], rsv1: bool, sent: Option<u64>) -> bool {
        let Some(bytes) = encode_frame(opcode, rsv1, payload) else { return false };
        if opcode == OP_PONG {
            self.pongs += bytes.len();
        }
        self.out.push_back(Outgoing { bytes, pos: 0, sent });
        true
    }

    /// Итог [`write_some`] для первого кадра очереди.
    fn written(&mut self, r: std::io::Result<Option<usize>>) -> Flow {
        match r {
            Ok(Some(n)) if n > 0 => {
                if let Some(f) = self.out.front_mut() {
                    f.pos += n;
                }
            }
            Ok(None) => {
                let Some(f) = self.out.pop_front() else { return Flow::Alive };
                if f.bytes[0] & 0x0f == OP_PONG {
                    self.pongs -= f.bytes.len();
                }
                if let Some(n) = f.sent {
                    self.emit(WsEvent::Sent(n));
                }
                // `OnSendDataFrameDone`: ждавшее берётся разом, сколько вмещает канал данных.
                if self.out.is_empty() && self.blocked {
                    self.blocked = false;
                    self.window = SEND_CAPACITY;
                }
            }
            _ => return self.write_failed(),
        }
        Flow::Alive
    }

    /// Сбой записи (`OnWriteDone`): обрыв без чистого закрытия.
    fn write_failed(&mut self) -> Flow {
        self.drop_channel(false, CLOSE_ABNORMAL, String::new())
    }

    /// Команды страницы, до которых дошла очередь.
    fn take_commands(&mut self, commands: &mut mpsc::UnboundedReceiver<WsCommand>) -> Flow {
        loop {
            let Some(c) = self.next.take().or_else(|| commands.try_recv().ok()) else {
                self.window = 0;
                return Flow::Alive;
            };
            if !self.takes(&c) {
                self.next = Some(c);
                return Flow::Alive;
            }
            if let Flow::Done = self.command(c) {
                return Flow::Done;
            }
        }
    }

    /// Дошла ли очередь до команды. Сообщение ждёт, пока уйдут прежние (`WebSocket::SendMessage`,
    /// `blocked_on_websocket_channel_`); закрытие — только пока прежние не отданы каналу целиком
    /// (`WebSocket::StartClosingHandshake`, `pending_send_data_frames_`): застрявшее в сокете его срок не держит.
    fn takes(&self, c: &WsCommand) -> bool {
        let len = match c {
            WsCommand::Text(t) => t.len(),
            WsCommand::Binary(b) => b.len(),
            WsCommand::Close { .. } => {
                return self.out.iter().all(|f| {
                    f.sent.is_none_or(|n| n <= SEND_CAPACITY as u64) || f.bytes.len() - f.pos <= SEND_CAPACITY
                });
            }
        };
        self.state != State::Connected || !self.blocked || len <= self.window
    }

    fn command(&mut self, c: WsCommand) -> Flow {
        match c {
            WsCommand::Text(t) => self.send_message(OP_TEXT, t.into_bytes()),
            WsCommand::Binary(b) => self.send_message(OP_BINARY, b),
            WsCommand::Close { code, reason } => {
                // `StartClosingHandshake`: только в CONNECTED.
                if self.state != State::Connected {
                    return Flow::Alive;
                }
                self.deadline = Some(tokio::time::Instant::now() + CLOSING_TIMEOUT);
                let code = code.unwrap_or(CLOSE_NO_STATUS);
                let payload = if !strictly_valid_close(code) || reason.len() > MAX_CLOSE_REASON {
                    close_payload(CLOSE_INTERNAL_ERROR, "")
                } else {
                    close_payload(code, &reason)
                };
                if !self.send(OP_CLOSE, &payload, false, None) {
                    return self.write_failed();
                }
                self.state = State::SendClosed;
                Flow::Alive
            }
        }
    }

    /// Сообщение одним кадром (сжатое — с RSV1).
    fn send_message(&mut self, opcode: u8, data: Vec<u8>) -> Flow {
        if self.state != State::Connected {
            return Flow::Alive;
        }
        let len = data.len() as u64;
        let (payload, rsv1) = match &mut self.deflate {
            Some(d) => match d.deflate(&data) {
                Some(p) => (p, true),
                None => return self.fail("Invalid frame header", CLOSE_PROTOCOL_ERROR, "WebSocket Protocol Error"),
            },
            None => (data, false),
        };
        if !self.send(opcode, &payload, rsv1, Some(len)) {
            return self.write_failed();
        }
        self.blocked = true;
        self.window = self.window.saturating_sub(usize::try_from(len).unwrap_or(usize::MAX));
        Flow::Alive
    }

    /// `FailChannel`: в CONNECTED — Close с кодом, затем поток закрывается.
    fn fail(&mut self, message: &str, code: u16, reason: &str) -> Flow {
        if self.state == State::Connected {
            self.send(OP_CLOSE, &close_payload(code, reason), false, None);
        }
        self.emit(WsEvent::Fail(message.to_string()));
        Flow::Done
    }

    /// Прочитанное: кадры по одному, тело кадра данных — по мере прихода. Останавливается на полной очереди страницы
    /// (`WebSocket::SendPendingDataFrames`: `ReadFrames` не зовётся, пока канал данных занят).
    fn parse(&mut self) -> Step {
        let mut made = 0;
        loop {
            if !self.queued.has_room() {
                return Step::Full;
            }
            // Chrome ответы на Ping копит без предела; здесь — та же мера, что у входящих данных.
            if self.pongs >= RECEIVE_CAPACITY {
                return Step::Pongs;
            }
            if made >= INFLATE_STEP {
                return Step::Again;
            }
            let flow = if self.body.is_some() { self.data(&mut made) } else { self.frame() };
            match flow {
                None => return Step::Read,
                Some(Flow::Done) => return Step::Done,
                Some(Flow::Alive) => {}
            }
        }
    }

    /// Следующий кадр: слой сжатия (`WebSocketDeflateStream::ReadFrames`), затем `HandleFrame`; `None` — мало байт.
    /// Управляющий — целиком, у кадра данных — только заголовок.
    fn frame(&mut self) -> Option<Flow> {
        let (mut h, at) = match parse_header(&self.rbuf) {
            Ok(x) => x?,
            Err(FrameError::Protocol) => {
                return Some(self.fail("Invalid frame header", CLOSE_PROTOCOL_ERROR, "WebSocket Protocol Error"));
            }
            Err(FrameError::TooBig) => return Some(self.dropped(false)),
        };
        let Ok(len) = usize::try_from(h.len) else { return Some(self.dropped(false)) };
        let control = is_control(h.opcode);
        if control && self.rbuf.len() < at + len {
            return None;
        }
        let payload: Vec<u8> = self.rbuf.drain(..at + if control { len } else { 0 }).skip(at).collect();
        let mut compressed = false;
        if self.deflate.is_some() && !control {
            match &self.message {
                None => compressed = h.rsv[0],
                Some(m) if !h.rsv[0] => compressed = m.compressed,
                Some(_) => {
                    return Some(self.fail("Invalid frame header", CLOSE_PROTOCOL_ERROR, "WebSocket Protocol Error"));
                }
            }
            h.rsv[0] = false;
        }
        if h.mask.is_some() {
            return Some(self.fail(
                "A server must not mask any frames that it sends to the client.",
                CLOSE_PROTOCOL_ERROR,
                "Masked frame from server",
            ));
        }
        if h.rsv.iter().any(|b| *b) {
            let m = format!(
                "One or more reserved bits are on: reserved1 = {}, reserved2 = {}, reserved3 = {}",
                u8::from(h.rsv[0]),
                u8::from(h.rsv[1]),
                u8::from(h.rsv[2])
            );
            return Some(self.fail(&m, CLOSE_PROTOCOL_ERROR, "Invalid reserved bit"));
        }
        if self.state == State::CloseWait {
            let name = match h.opcode {
                OP_TEXT | OP_BINARY | OP_CONTINUATION => "Data frame",
                OP_PING => "Ping",
                OP_PONG => "Pong",
                OP_CLOSE => "Close",
                _ => "Unknown frame type",
            };
            return Some(self.fail(&format!("{name} received after close"), CLOSE_PROTOCOL_ERROR, ""));
        }
        Some(match h.opcode {
            OP_TEXT | OP_BINARY | OP_CONTINUATION => self.data_frame(h.opcode, h.fin, compressed, len),
            OP_PING => {
                if self.state == State::Connected && !self.send(OP_PONG, &payload, false, None) {
                    return Some(self.write_failed());
                }
                Flow::Alive
            }
            OP_PONG => Flow::Alive,
            OP_CLOSE => match parse_close(&payload) {
                Ok((code, reason)) => self.close_frame(code, reason),
                Err((m, reason)) => self.fail(&m, CLOSE_PROTOCOL_ERROR, &reason),
            },
            op => self.fail(&format!("Unrecognized frame opcode: {op}"), CLOSE_PROTOCOL_ERROR, "Unknown opcode"),
        })
    }

    /// Данные больше не нужны: закрытие начато.
    fn closing(&self) -> bool {
        self.state != State::Connected || self.received_close.is_some()
    }

    /// `HandleDataFrame`: порядок кадров сообщения.
    fn data_frame(&mut self, opcode: u8, fin: bool, compressed: bool, len: usize) -> Flow {
        if !self.closing() {
            let continuation = opcode == OP_CONTINUATION;
            if continuation != self.message.is_some() {
                let (m, reason) = if continuation {
                    ("Received unexpected continuation frame.", "Unexpected continuation")
                } else {
                    ("Received start of new message but previous message is unfinished.", "Previous data frame unfinished")
                };
                return self.fail(m, CLOSE_PROTOCOL_ERROR, reason);
            }
            if !continuation {
                self.message = Some(Message { opcode, compressed, data: Vec::new() });
            }
        }
        self.body = Some(Body { left: len, fin, tail: 0 });
        Flow::Alive
    }

    /// Прочитанная часть тела кадра данных; `None` — мало байт, `made` — сколько байт сообщения прибавилось.
    fn data(&mut self, made: &mut usize) -> Option<Flow> {
        let closing = self.closing();
        let body = self.body.as_mut()?;
        let n = body.left.min(self.rbuf.len());
        if n == 0 && body.left > 0 {
            return None;
        }
        let message = self.message.as_mut().filter(|_| !closing);
        let Some(m) = message else {
            self.rbuf.drain(..n);
            body.left -= n;
            if body.left == 0 {
                self.body = None;
            }
            return Some(Flow::Alive);
        };
        let before = m.data.len();
        let (fits, ended) = match self.deflate.as_mut().filter(|_| m.compressed) {
            Some(d) => {
                let input = match n {
                    0 if body.fin => &SYNC_TAIL[body.tail..],
                    n => &self.rbuf[..n],
                };
                let Some((used, output)) = d.inflate(input) else {
                    return Some(self.fail("Invalid frame header", CLOSE_PROTOCOL_ERROR, "WebSocket Protocol Error"));
                };
                let (fits, more) = (m.append(output, self.max_buffer), output.len() == INFLATE_STEP);
                if n > 0 {
                    self.rbuf.drain(..used);
                    body.left -= used;
                } else {
                    body.tail += used;
                }
                (fits, body.left == 0 && !more && (!body.fin || body.tail == SYNC_TAIL.len()))
            }
            None => {
                let fits = m.append(&self.rbuf[..n], self.max_buffer);
                self.rbuf.drain(..n);
                body.left -= n;
                (fits, body.left == 0)
            }
        };
        // Решение без числа в Chromium: там сообщение копится сегментами по 16 КиБ, у нас — одним буфером.
        if !fits {
            return Some(self.fail("Message size is too large.", CLOSE_GOING_AWAY, ""));
        }
        let last = ended && body.fin;
        let (text, len) = (m.opcode == OP_TEXT, m.data.len());
        *made += len - before;
        if ended {
            self.body = None;
        }
        if text && let Flow::Done = self.check_utf8(last) {
            return Some(Flow::Done);
        }
        // `WebSocketChannelImpl::ConsumeDataFrame`: код закрытия — `1001`, как у Chrome (crbug.com/491996744).
        let max = if text { self.max_message.0 } else { self.max_message.1 };
        if len > max {
            return Some(self.fail("Message size is too large.", CLOSE_GOING_AWAY, ""));
        }
        if last && let Some(m) = self.message.take() {
            self.utf8_checked = 0;
            if !text {
                self.emit(WsEvent::Binary(m.data));
            } else if let Ok(s) = String::from_utf8(m.data) {
                self.emit(WsEvent::Text(s));
            }
        }
        Some(Flow::Alive)
    }

    /// `StreamingUtf8Validator`: неверная последовательность — сразу,
    /// незаконченная — только в конце сообщения.
    fn check_utf8(&mut self, last: bool) -> Flow {
        let Some(m) = &self.message else { return Flow::Alive };
        let bad = match std::str::from_utf8(&m.data[self.utf8_checked..]) {
            Ok(_) => {
                self.utf8_checked = m.data.len();
                false
            }
            Err(e) => {
                self.utf8_checked += e.valid_up_to();
                e.error_len().is_some() || last
            }
        };
        if bad {
            return self.fail("Could not decode a text frame as UTF-8.", CLOSE_PROTOCOL_ERROR, "Invalid UTF-8 in text frame");
        }
        Flow::Alive
    }

    /// `HandleCloseFrame`.
    fn close_frame(&mut self, code: u16, reason: String) -> Flow {
        match self.state {
            State::Connected => {
                // `RespondToClosingHandshake`: ответ тем же кодом и причиной.
                if !self.send(OP_CLOSE, &close_payload(code, &reason), false, None) {
                    return self.write_failed();
                }
                self.received_close = Some((code, reason));
                self.state = State::CloseWait;
                self.deadline = Some(tokio::time::Instant::now() + UNDERLYING_CLOSE_TIMEOUT);
                self.emit(WsEvent::ClosingHandshake);
            }
            State::SendClosed => {
                self.state = State::CloseWait;
                self.deadline = Some(tokio::time::Instant::now() + UNDERLYING_CLOSE_TIMEOUT);
                self.received_close = Some((code, reason));
            }
            State::CloseWait => {}
        }
        Flow::Alive
    }
}

#[cfg(test)]
mod tests {
    /// Заголовки ответа рукопожатия: имена и порядок как пришли с провода.
    #[tokio::test]
    async fn response_header_names_as_received() {
        use tokio::io::AsyncWriteExt;
        let (mut a, mut b) = tokio::io::duplex(4096);
        a.write_all(b"HTTP/1.1 101 Any Text\r\nupgrade: websocket\r\nsec-websocket-accept: abc\r\nX-oDd-CaSe: v\r\nCONNECTION: Upgrade\r\n\r\n").await.unwrap();
        let super::RawHead { status, status_text, rest, raw, .. } = super::read_head_raw(&mut b).await.unwrap();
        assert_eq!((status, status_text.as_str()), (101, "Any Text"));
        assert!(rest.is_empty());
        let names: Vec<&str> = raw.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["upgrade", "sec-websocket-accept", "X-oDd-CaSe", "CONNECTION"]);
    }

    use super::*;

    /// Съёмка Chrome 157: что из заголовков сессии берёт рукопожатие и где при этом `User-Agent`.
    #[test]
    fn session_headers_in_handshake() {
        let order = |l: &[(&str, &str)]| {
            let l: Vec<(String, String)> = l.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
            session_order(&l).into_iter().map(|(_, n)| n).collect::<Vec<_>>()
        };
        assert_eq!(order(&[("Cookie", "k=v"), ("Host", "h"), ("Via", "v"), ("X-Ok", "1")]), ["User-Agent", "Cookie", "X-Ok"]);
        assert_eq!(
            order(&[("Cookie", "k=v"), ("User-Agent", "ua"), ("X-B", "2"), ("accept-language", "xx"), ("x-A", "1")]),
            ["Cookie", "User-Agent", "X-B", "accept-language", "x-A"]
        );
        // `Pragma` и `Cache-Control` меняют значение на своём месте; без принятых заголовков порядок обычный.
        assert!(order(&[("Pragma", "v"), ("Cache-Control", "v"), ("Sec-Foo", "1"), ("Connection", "v")]).is_empty());
        assert!(session_allowed("pragma", "v") && session_allowed("Cookie2", "v") && session_allowed("X-HTTP-Method", "GET"));
        assert!(!session_allowed("X-HTTP-Method", "GET, TRACE") && !session_allowed("Expect", "e"));
    }

    #[test]
    fn accept_rfc6455_example() {
        assert_eq!(accept_of("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(&[0u8; 16]).len(), 24);
    }

    fn map(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in pairs {
            h.append(HeaderName::from_static(n), HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn values_split_on_commas_outside_quotes() {
        let h = map(&[("a", "x, \"y,z\" ,, w"), ("a", "v")]);
        assert_eq!(values(&h, "a"), ["x", "\"y,z\"", "w", "v"]);
    }

    #[test]
    fn extensions_parsed_and_validated() {
        let h = map(&[("sec-websocket-extensions", "permessage-deflate; client_max_window_bits=10; server_no_context_takeover")]);
        let (desc, p) = extensions(&h).unwrap();
        assert_eq!(desc, "permessage-deflate; client_max_window_bits=10; server_no_context_takeover");
        assert_eq!(p, Some(DeflateParams { client_no_context_takeover: false, client_max_window_bits: 10 }));
        let err = |v: &str| extensions(&map(&[("sec-websocket-extensions", v)])).unwrap_err();
        assert_eq!(err("permessage-deflate; client_max_window_bits"), "Error in permessage-deflate: client_max_window_bits must have value");
        assert_eq!(err("permessage-deflate; server_max_window_bits=08"), "Error in permessage-deflate: Received invalid server_max_window_bits parameter");
        assert_eq!(err("permessage-deflate, permessage-deflate"), "Received duplicate permessage-deflate response");
        assert_eq!(err("x-foo"), "Found an unsupported extension 'x-foo' in 'Sec-WebSocket-Extensions' header");
        assert_eq!(err("permessage-deflate; a=\"\""), "'Sec-WebSocket-Extensions' header value is rejected by the parser: permessage-deflate; a=\"\"");
        assert_eq!(
            err("permessage-deflate; server_no_context_takeover; server_no_context_takeover"),
            "Error in permessage-deflate: Received duplicate permessage-deflate extension parameter server_no_context_takeover"
        );
        assert_eq!(err("permessage-deflate; x"), "Error in permessage-deflate: Received an unexpected permessage-deflate extension parameter");
        let (_, p) = extensions(&map(&[("sec-websocket-extensions", "permessage-deflate; server_max_window_bits=\"9\"")])).unwrap();
        assert!(p.is_some());
    }

    #[test]
    fn sub_protocol_rules() {
        let req = vec!["a".to_string(), "b".to_string()];
        assert_eq!(sub_protocol(&map(&[("sec-websocket-protocol", "b")]), &req).unwrap(), "b");
        assert_eq!(
            sub_protocol(&map(&[("sec-websocket-protocol", "a, b")]), &req).unwrap_err(),
            "'Sec-WebSocket-Protocol' header must not appear more than once in a response"
        );
        assert_eq!(
            sub_protocol(&map(&[("sec-websocket-protocol", "c")]), &req).unwrap_err(),
            "'Sec-WebSocket-Protocol' header value 'c' in response does not match any of sent values"
        );
        assert_eq!(
            sub_protocol(&HeaderMap::new(), &req).unwrap_err(),
            "Sent non-empty 'Sec-WebSocket-Protocol' header but no response was received"
        );
        assert_eq!(
            sub_protocol(&map(&[("sec-websocket-protocol", "a")]), &[]).unwrap_err(),
            "Response must not include 'Sec-WebSocket-Protocol' header if not present in request: a"
        );
    }

    #[test]
    fn handshake_checks_in_chrome_order() {
        let accept = accept_of("k");
        let shake = |status, h: HeaderMap| Handshake { status, status_text: String::new(), headers: h, io: None, raw: Vec::new() };
        let ok = [("upgrade", "WebSocket"), ("sec-websocket-accept", accept.as_str()), ("connection", "keep-alive, upgrade")];
        assert!(validate(&shake(101, map(&ok)), &accept, &[]).is_ok());
        let e = |s, h| validate(&shake(s, h), &accept, &[]).err().unwrap();
        assert_eq!(e(404, HeaderMap::new()), "Error during WebSocket handshake: Unexpected response code: 404");
        assert_eq!(e(101, HeaderMap::new()), "Error during WebSocket handshake: 'Upgrade' header is missing");
        assert_eq!(
            e(101, map(&[("upgrade", "h2c")])),
            "Error during WebSocket handshake: 'Upgrade' header value is not 'WebSocket': h2c"
        );
        assert_eq!(
            e(101, map(&[("upgrade", "websocket"), ("sec-websocket-accept", "x")])),
            "Error during WebSocket handshake: Incorrect 'Sec-WebSocket-Accept' header value"
        );
        assert_eq!(
            e(101, map(&[("upgrade", "websocket"), ("sec-websocket-accept", accept.as_str()), ("connection", "close")])),
            "Error during WebSocket handshake: 'Connection' header value must contain 'Upgrade'"
        );
    }

    #[test]
    fn frame_header_rules() {
        assert!(matches!(parse_header(&[0x81]), Ok(None)));
        let (h, at) = parse_header(&[0x81, 0x05]).ok().flatten().unwrap();
        assert!(h.fin && h.opcode == OP_TEXT && h.len == 5 && at == 2 && h.mask.is_none());
        // Неминимальная длина.
        assert!(matches!(parse_header(&[0x82, 126, 0, 125]), Err(FrameError::Protocol)));
        assert!(matches!(parse_header(&[0x82, 127, 0, 0, 0, 0, 0, 0, 0xff, 0xff]), Err(FrameError::Protocol)));
        assert!(matches!(parse_header(&[0x82, 127, 0, 0, 0, 0, 0x80, 0, 0, 0]), Err(FrameError::TooBig)));
        // Управляющий: фрагментирован или длиннее 125.
        assert!(matches!(parse_header(&[0x09, 0]), Err(FrameError::Protocol)));
        assert!(matches!(parse_header(&[0x89, 126, 0, 126]), Err(FrameError::Protocol)));
    }

    #[test]
    fn client_frames_masked_minimal_length() {
        for (n, head) in [(125usize, 2usize), (126, 4), (65535, 4), (65536, 10)] {
            let data = vec![7u8; n];
            let f = encode_frame(OP_BINARY, false, &data).unwrap();
            assert_eq!(f.len(), head + 4 + n);
            assert_eq!(f[1] & 0x80, 0x80);
            let mask = &f[head..head + 4];
            assert!(f[head + 4..].iter().enumerate().all(|(i, b)| b ^ mask[i % 4] == 7));
        }
    }

    #[test]
    fn close_frames() {
        assert_eq!(parse_close(&[]).unwrap(), (1005, String::new()));
        assert!(parse_close(&[3]).is_err());
        assert_eq!(parse_close(&[0x03, 0xed]).unwrap_err().0, "Received a broken close frame containing a reserved status code.");
        assert_eq!(parse_close(&[0x03, 0xe8, b'o', b'k']).unwrap(), (1000, "ok".into()));
        assert_eq!(parse_close(&[0x03, 0xe8, 0xff]).unwrap_err().1, "Invalid UTF-8 in Close frame");
        assert!(close_payload(1005, "").is_empty());
        assert!(strictly_valid_close(1000) && strictly_valid_close(4999) && !strictly_valid_close(1006) && !strictly_valid_close(2000));
    }

    #[test]
    fn deflate_round_trip_and_empty() {
        let p = DeflateParams { client_no_context_takeover: false, client_max_window_bits: 15 };
        let mut d = Deflate::new(&p);
        assert_eq!(d.deflate(b"").unwrap(), [0]);
        let msg = b"Hello, Hello, Hello, Hello".repeat(100);
        let c = d.deflate(&msg).unwrap();
        assert!(c.len() < msg.len());
        let mut r = Deflate::new(&p);
        assert_eq!(inflate_message(&mut r, &c).unwrap(), msg);
        // RFC 7692 п. 7.2.3.1: «Hello» одним блоком.
        assert_eq!(inflate_message(&mut r, &[0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00]).unwrap(), b"Hello");
        // П. 7.2.3.4: блок с BFINAL; следующее сообщение разбирается.
        assert_eq!(inflate_message(&mut r, &[0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x00]).unwrap(), b"Hello");
        assert_eq!(inflate_message(&mut r, &[0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00]).unwrap(), b"Hello");
        let mut small = Deflate::new(&DeflateParams { client_no_context_takeover: true, client_max_window_bits: 9 });
        let c = small.deflate(&msg).unwrap();
        assert_eq!(inflate_message(&mut Deflate::new(&p), &c).unwrap(), msg);
    }

    /// Сообщение целиком шагами [`Deflate::inflate`].
    fn inflate_message(d: &mut Deflate, data: &[u8]) -> Option<Vec<u8>> {
        let input = [data, &SYNC_TAIL].concat();
        let (mut at, mut out) = (0, Vec::new());
        loop {
            let (used, output) = d.inflate(&input[at..])?;
            out.extend_from_slice(output);
            let more = output.len() == INFLATE_STEP;
            at += used;
            if at == input.len() && !more {
                return Some(out);
            }
        }
    }

    fn deflate() -> Deflate {
        Deflate::new(&DeflateParams { client_no_context_takeover: false, client_max_window_bits: 15 })
    }

    /// Кадр сервера: без маски, FIN.
    fn server_frame(opcode: u8, rsv1: bool, payload: &[u8]) -> Vec<u8> {
        let mut f = vec![0x80 | if rsv1 { 0x40 } else { 0 } | opcode];
        match payload.len() {
            n if n < 126 => f.push(n as u8),
            n if n <= 0xffff => {
                f.push(126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(payload);
        f
    }

    /// Канал поверх трубы в памяти: сервер, команды, события.
    fn channel(
        deflate: Option<Deflate>,
        set: impl FnOnce(&mut Channel),
    ) -> (tokio::io::DuplexStream, mpsc::UnboundedSender<WsCommand>, WsEvents) {
        let (server, client) = tokio::io::duplex(4096);
        let (mut channel, events) = Channel::new(Box::new(client), deflate);
        set(&mut channel);
        let (commands, rx) = mpsc::unbounded_channel();
        tokio::spawn(channel.run(rx));
        (server, commands, events)
    }

    /// Все задачи упёрлись: часы стоят (`start_paused`) и идут, только когда никому нечего делать.
    async fn idle() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    /// Сервер шлёт без остановки, страница занята: принятое перестаёт расти у ёмкости канала; забранное отпускает
    /// чтение, порядок цел.
    #[tokio::test(start_paused = true)]
    async fn unread_messages_stop_the_socket() {
        const MESSAGES: usize = 2000;
        const SIZE: usize = 10_000;
        let (mut server, commands, mut events) = channel(None, |_| {});
        let sent = Arc::new(AtomicUsize::new(0));
        let counter = sent.clone();
        tokio::spawn(async move {
            for i in 0..MESSAGES {
                server.write_all(&server_frame(OP_BINARY, false, &[i as u8; SIZE])).await.unwrap();
                counter.fetch_add(SIZE, Ordering::SeqCst);
            }
            // Соединение держится до ухода клиента.
            let _ = server.read(&mut [0u8; 64]).await;
        });
        idle().await;
        let stalled = sent.load(Ordering::SeqCst);
        // Сверх ёмкости — одно сообщение, одно чтение и труба.
        assert!((RECEIVE_CAPACITY..RECEIVE_CAPACITY + 2 * SIZE + 16 * 1024 + 4096).contains(&stalled), "{stalled}");
        idle().await;
        assert_eq!(sent.load(Ordering::SeqCst), stalled);
        for i in 0..MESSAGES {
            assert_eq!(events.recv().await, Some(WsEvent::Binary(vec![i as u8; SIZE])), "{i}");
        }
        drop(commands);
    }

    /// Событие забрано, но не разобрано: место занято до сброса [`WsHeld`].
    #[tokio::test(start_paused = true)]
    async fn held_messages_stop_the_socket() {
        const MESSAGES: usize = 100;
        const SIZE: usize = 10_000;
        let (mut server, commands, mut events) = channel(None, |_| {});
        tokio::spawn(async move {
            for i in 0..MESSAGES {
                server.write_all(&server_frame(OP_BINARY, false, &[i as u8; SIZE])).await.unwrap();
            }
            let _ = server.read(&mut [0u8; 64]).await;
        });
        let mut held = VecDeque::new();
        let mut next = 0;
        while next < MESSAGES {
            while let Ok(Some((e, place))) = tokio::time::timeout(Duration::from_secs(1), std::future::poll_fn(|cx| events.poll_held(cx))).await {
                assert_eq!(e, WsEvent::Binary(vec![next as u8; SIZE]));
                next += 1;
                held.push_back(place);
            }
            assert!(held.len() <= RECEIVE_CAPACITY / SIZE + 1, "{}", held.len());
            assert!(held.pop_front().is_some());
        }
        drop(held);
        assert_eq!(events.queued.bytes.load(Ordering::SeqCst), 0);
        drop(commands);
    }

    /// Пустые сообщения тоже заполняют очередь.
    #[tokio::test(start_paused = true)]
    async fn empty_messages_are_bounded() {
        const MESSAGES: usize = 4 * RECEIVE_CAPACITY;
        let (mut server, _commands, events) = channel(None, |_| {});
        let writer = tokio::spawn(async move {
            for _ in 0..MESSAGES / 1000 {
                server.write_all(&[0x82u8, 0].repeat(1000)).await.unwrap();
            }
        });
        idle().await;
        assert_eq!(events.queued.bytes.load(Ordering::SeqCst), RECEIVE_CAPACITY);
        assert!(!writer.is_finished());
    }

    /// Много сжатых сообщений в одном чтении: распаковывается столько, сколько берёт страница.
    #[tokio::test(start_paused = true)]
    async fn inflated_messages_wait_for_the_page() {
        const SIZE: usize = 100_000;
        let body = vec![0u8; SIZE];
        let wire: Vec<u8> = (0..100).flat_map(|_| server_frame(OP_BINARY, true, &deflate().deflate(&body).unwrap())).collect();
        assert!(wire.len() < 16 * 1024, "{}", wire.len());
        let (mut server, _commands, mut events) = channel(Some(deflate()), |_| {});
        tokio::spawn(async move {
            server.write_all(&wire).await.unwrap();
            let _ = server.read(&mut [0u8; 64]).await;
        });
        idle().await;
        assert_eq!(events.queued.bytes.load(Ordering::SeqCst), 2 * SIZE);
        for i in 0..100 {
            assert!(matches!(events.recv().await, Some(WsEvent::Binary(b)) if b == body), "{i}");
        }
    }

    /// Большое сжатое сообщение распаковывается шагами: другие задачи потока сети идут между ними.
    #[tokio::test]
    async fn inflate_yields_between_steps() {
        const STEPS: usize = 128;
        let body = vec![0u8; STEPS * INFLATE_STEP];
        let wire = server_frame(OP_BINARY, true, &deflate().deflate(&body).unwrap());
        let (mut server, _commands, mut events) = channel(Some(deflate()), |_| {});
        let ticks = Arc::new(AtomicUsize::new(0));
        let counter = ticks.clone();
        server.write_all(&wire).await.unwrap();
        let ticker = tokio::spawn(async move {
            loop {
                counter.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        });
        assert!(matches!(events.recv().await, Some(WsEvent::Binary(b)) if b == body));
        ticker.abort();
        assert!(ticks.load(Ordering::SeqCst) >= STEPS / 2, "{ticks:?}");
    }

    /// Сервер не читает, пока пишет, а страница занята и сама шлёт большое сообщение: после освобождения доходит всё.
    #[tokio::test(start_paused = true)]
    async fn blocked_write_does_not_stop_reading() {
        const MESSAGES: usize = 50;
        const BIG: usize = 1 << 20;
        let (mut server, commands, mut events) = channel(None, |_| {});
        let peer = tokio::spawn(async move {
            for _ in 0..MESSAGES {
                server.write_all(&server_frame(OP_BINARY, false, &[7; 10_000])).await.unwrap();
            }
            // Заголовок (10), маска (4) и тело.
            let mut got = vec![0u8; 14 + BIG];
            server.read_exact(&mut got).await.unwrap();
            server
        });
        idle().await;
        commands.send(WsCommand::Binary(vec![1; BIG])).unwrap();
        idle().await;
        let all = async {
            let (mut messages, mut sent) = (0, false);
            while messages < MESSAGES || !sent {
                match events.recv().await {
                    Some(WsEvent::Binary(_)) => messages += 1,
                    Some(WsEvent::Sent(n)) => sent = n == BIG as u64,
                    e => panic!("{e:?}"),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(1), all).await.expect("встречная запись встала");
        drop(peer.await.unwrap());
    }

    /// Сервер не читает: `close()` после застрявшего сообщения запускает срок закрытия, и по нему — обрыв `1006`.
    #[tokio::test(start_paused = true)]
    async fn close_behind_stuck_message_times_out() {
        let (_server, commands, mut events) = channel(None, |_| {});
        commands.send(WsCommand::Binary(vec![1; 10_000])).unwrap();
        idle().await;
        let start = tokio::time::Instant::now();
        commands.send(WsCommand::Close { code: Some(1000), reason: String::new() }).unwrap();
        let e = tokio::time::timeout(2 * CLOSING_TIMEOUT, events.recv()).await.expect("срок закрытия не запущен");
        assert_eq!(e, Some(WsEvent::Drop { was_clean: false, code: 1006, reason: String::new() }));
        let took = start.elapsed();
        assert!(took >= CLOSING_TIMEOUT && took < CLOSING_TIMEOUT + Duration::from_secs(1), "{took:?}");
    }

    /// Между застрявшим и `close()` ждёт сообщение: срок идёт только с того, как оно отдано каналу.
    #[tokio::test(start_paused = true)]
    async fn close_waits_for_queued_message() {
        const SIZE: usize = 10_000;
        let (mut server, commands, mut events) = channel(None, |_| {});
        commands.send(WsCommand::Binary(vec![1; SIZE])).unwrap();
        idle().await;
        for _ in 0..2 {
            commands.send(WsCommand::Binary(vec![2; SIZE])).unwrap();
        }
        commands.send(WsCommand::Close { code: Some(1000), reason: String::new() }).unwrap();
        assert!(tokio::time::timeout(10 * CLOSING_TIMEOUT, events.recv()).await.is_err());
        // Заголовок (4), маска (4) и тело первого.
        server.read_exact(&mut vec![0u8; 8 + SIZE]).await.unwrap();
        assert_eq!(events.recv().await, Some(WsEvent::Sent(SIZE as u64)));
        let e = tokio::time::timeout(2 * CLOSING_TIMEOUT, events.recv()).await.expect("срок закрытия не запущен");
        assert_eq!(e, Some(WsEvent::Drop { was_clean: false, code: 1006, reason: String::new() }));
    }

    /// Сообщение больше канала данных: `close()` ждёт, пока его остаток туда не поместится.
    #[tokio::test(start_paused = true)]
    async fn close_waits_for_large_message() {
        const SIZE: usize = 1 << 20;
        let (mut server, commands, mut events) = channel(None, |_| {});
        commands.send(WsCommand::Binary(vec![1; SIZE])).unwrap();
        commands.send(WsCommand::Close { code: Some(1000), reason: String::new() }).unwrap();
        assert!(tokio::time::timeout(10 * CLOSING_TIMEOUT, events.recv()).await.is_err());
        server.read_exact(&mut vec![0u8; SIZE - SEND_CAPACITY + 14]).await.unwrap();
        let e = tokio::time::timeout(2 * CLOSING_TIMEOUT, events.recv()).await.expect("срок закрытия не запущен");
        assert_eq!(e, Some(WsEvent::Drop { was_clean: false, code: 1006, reason: String::new() }));
    }

    /// Сообщение сверх предела Blink: текст консоли и Close `1001`; ровно предел проходит.
    #[tokio::test(start_paused = true)]
    async fn message_size_limit() {
        for (compressed, opcode) in [(false, OP_TEXT), (false, OP_BINARY), (true, OP_TEXT)] {
            let (mut server, _commands, mut events) =
                channel(compressed.then(deflate), |c| c.max_message = (1000, 1000));
            let frame = |n: usize| {
                let body = vec![b'a'; n];
                let wire = if compressed { deflate().deflate(&body).unwrap() } else { body };
                server_frame(opcode, compressed, &wire)
            };
            server.write_all(&frame(1000)).await.unwrap();
            assert!(matches!(events.recv().await, Some(WsEvent::Text(_) | WsEvent::Binary(_))));
            server.write_all(&frame(1001)).await.unwrap();
            assert_eq!(events.recv().await, Some(WsEvent::Fail("Message size is too large.".into())));
            let mut close = [0u8; 8];
            server.read_exact(&mut close).await.unwrap();
            assert_eq!(close[..2], [0x88, 0x82]);
            assert_eq!(u16::from_be_bytes([close[6] ^ close[2], close[7] ^ close[3]]), 1001);
        }
        assert_eq!((MAX_TEXT_MESSAGE, MAX_BINARY_MESSAGE), (1_610_612_664, 4_294_967_295));
    }

    /// Буфер сообщения не просит у распределителя больше его предела: до предела сообщение принимается, дальше —
    /// отказ соединения (сжатая бомба роняла процесс).
    #[tokio::test(start_paused = true)]
    async fn message_buffer_limit() {
        const LIMIT: usize = 300_000;
        // Больше последнего удвоения (256 КиБ), меньше предела.
        const FITS: usize = 270_000;
        for (compressed, opcode) in [(false, OP_TEXT), (false, OP_BINARY), (true, OP_TEXT), (true, OP_BINARY)] {
            let (server, _commands, mut events) = channel(compressed.then(deflate), |c| c.max_buffer = LIMIT);
            let frame = |n: usize| {
                let body = vec![b'a'; n];
                let wire = if compressed { deflate().deflate(&body).unwrap() } else { body };
                server_frame(opcode, compressed, &wire)
            };
            let (mut rd, mut wr) = tokio::io::split(server);
            let frames = [frame(FITS), frame(LIMIT + 1)].concat();
            tokio::spawn(async move {
                let _ = wr.write_all(&frames).await;
            });
            let (len, capacity) = match events.recv().await {
                Some(WsEvent::Text(t)) => (t.len(), t.capacity()),
                Some(WsEvent::Binary(b)) => (b.len(), b.capacity()),
                e => panic!("{e:?}"),
            };
            assert_eq!(len, FITS);
            assert!(capacity <= LIMIT, "{capacity}");
            assert_eq!(events.recv().await, Some(WsEvent::Fail("Message size is too large.".into())));
            let mut close = [0u8; 8];
            rd.read_exact(&mut close).await.unwrap();
            assert_eq!(close[..2], [0x88, 0x82]);
        }
        assert_eq!(MAX_BUFFER, 2_145_382_400);
        let mut m = Message { opcode: OP_TEXT, compressed: false, data: b"ab".to_vec() };
        assert!(!m.grow(usize::MAX));
        assert!(m.append(b"c", LIMIT));
        assert_eq!(m.data, b"abc");
    }

    /// Объявленная длина кадра памяти не занимает, тело проверяется по мере прихода.
    #[tokio::test(start_paused = true)]
    async fn partial_frame_is_checked_as_it_arrives() {
        let (mut server, _commands, mut events) = channel(None, |_| {});
        let mut head = vec![0x81, 127];
        head.extend_from_slice(&(i32::MAX as u64).to_be_bytes());
        head.extend_from_slice(&[b'a', 0xff]);
        server.write_all(&head).await.unwrap();
        assert_eq!(events.recv().await, Some(WsEvent::Fail("Could not decode a text frame as UTF-8.".into())));
    }

    /// Ping без чтения ответов: очередь Pong ограничена.
    #[tokio::test(start_paused = true)]
    async fn unread_pongs_are_bounded() {
        let (server, _commands, _events) = channel(None, |_| {});
        let sent = Arc::new(AtomicUsize::new(0));
        let counter = sent.clone();
        let (_unread, mut wr) = tokio::io::split(server);
        tokio::spawn(async move {
            let ping = server_frame(OP_PING, false, &[0; 125]);
            for _ in 0..100_000 {
                wr.write_all(&ping).await.unwrap();
                counter.fetch_add(ping.len(), Ordering::SeqCst);
            }
        });
        idle().await;
        let stalled = sent.load(Ordering::SeqCst);
        assert!(stalled < 2 * RECEIVE_CAPACITY, "{stalled}");
    }
}
