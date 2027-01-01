//! Untra (UNTRA-CHANGES п. 8): сведения о соединении и об одном запросе для
//! журнала сети: идентификатор соединения, переиспользование, этапы
//! подключения, ход обмена по сокету, параметры TLS.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Моменты этапов установки соединения. `None` — этапа не было (адрес-литерал
/// без DNS, открытый HTTP без TLS).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConnectTimes {
    /// Начало разрешения имени.
    pub dns_start: Option<Instant>,
    /// Конец разрешения имени.
    pub dns_end: Option<Instant>,
    /// Начало TCP-соединения (после DNS).
    pub connect_start: Option<Instant>,
    /// Конец TCP-соединения.
    pub connect_end: Option<Instant>,
    /// Начало рукопожатия TLS.
    pub ssl_start: Option<Instant>,
    /// Конец рукопожатия TLS.
    pub ssl_end: Option<Instant>,
}

/// Параметры TLS-сессии соединения (то, из чего Chrome строит `SecurityDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsDetails {
    /// `SSL_get_version`: `TLSv1.3`, `TLSv1.2`...
    pub version: &'static str,
    /// Стандартное имя набора шифров (`TLS_AES_128_GCM_SHA256`).
    pub cipher: Option<&'static str>,
    /// Группа обмена ключами (`SSL_get_curve_name`).
    pub group: Option<&'static str>,
    /// Код схемы подписи сервера (`SSL_get_peer_signature_algorithm`).
    pub peer_signature_algorithm: Option<u16>,
    /// Принят ли ECH.
    pub ech_accepted: bool,
    /// CN субъекта листового сертификата.
    pub subject_cn: String,
    /// CN издателя.
    pub issuer_cn: String,
    /// SAN: DNS-имена и адреса (IP — текстом).
    pub san: Vec<String>,
    /// `notBefore`, секунды Unix.
    pub valid_from: i64,
    /// `notAfter`, секунды Unix.
    pub valid_to: i64,
    /// DER листового сертификата.
    pub certificate: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct IoClock {
    epoch: Instant,
    read_bytes: AtomicU64,
    write_bytes: AtomicU64,
    armed: AtomicBool,
    /// Наносекунды от `epoch` + 1; 0 — не было.
    write_end: AtomicU64,
    first_read: AtomicU64,
}

#[derive(Debug)]
pub(crate) struct ConnShared {
    id: u64,
    times: Mutex<ConnectTimes>,
    tls: Mutex<Option<TlsDetails>>,
    io: IoClock,
}

impl ConnShared {
    pub(crate) fn new() -> Arc<ConnShared> {
        Arc::new(ConnShared {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            times: Mutex::new(ConnectTimes::default()),
            tls: Mutex::new(None),
            io: IoClock {
                epoch: Instant::now(),
                read_bytes: AtomicU64::new(0),
                write_bytes: AtomicU64::new(0),
                armed: AtomicBool::new(false),
                write_end: AtomicU64::new(0),
                first_read: AtomicU64::new(0),
            },
        })
    }

    pub(crate) fn mark(&self, f: impl FnOnce(&mut ConnectTimes)) {
        f(&mut self.times.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub(crate) fn set_tls(&self, d: Option<TlsDetails>) {
        *self.tls.lock().unwrap_or_else(|e| e.into_inner()) = d;
    }

    fn ns(&self) -> u64 {
        self.io.epoch.elapsed().as_nanos() as u64 + 1
    }

    fn at(&self, ns: u64) -> Option<Instant> {
        (ns != 0).then(|| self.io.epoch + Duration::from_nanos(ns - 1))
    }

    pub(crate) fn on_read(&self, n: usize) {
        self.io.read_bytes.fetch_add(n as u64, Ordering::Relaxed);
        if n > 0 && self.io.armed.load(Ordering::Acquire) {
            let _ = self.io.first_read.compare_exchange(
                0,
                self.ns(),
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
        }
    }

    pub(crate) fn on_write(&self, n: usize) {
        self.io.write_bytes.fetch_add(n as u64, Ordering::Relaxed);
        if n > 0 && self.io.armed.load(Ordering::Acquire) && self.io.first_read.load(Ordering::Acquire) == 0 {
            self.io.write_end.store(self.ns(), Ordering::Release);
        }
    }

    /// Начало отправки запроса по этому соединению.
    pub(crate) fn arm(self: &Arc<Self>, reused: bool, http2: bool) -> RequestInfo {
        self.io.write_end.store(0, Ordering::Release);
        self.io.first_read.store(0, Ordering::Release);
        self.io.armed.store(true, Ordering::Release);
        RequestInfo {
            shared: self.clone(),
            reused,
            http2,
            send_start: Instant::now(),
            base_read: self.io.read_bytes.load(Ordering::Relaxed),
            base_write: self.io.write_bytes.load(Ordering::Relaxed),
            send_end: None,
            receive_headers_start: None,
            receive_headers_end: None,
            body_bytes: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// Сведения о соединении, на котором получен ответ.
#[derive(Debug, Clone)]
pub struct ConnectionInfo(pub(crate) Arc<ConnShared>);

impl ConnectionInfo {
    /// Номер соединения, уникальный в процессе, начиная с 1.
    pub fn id(&self) -> u64 {
        self.0.id
    }

    /// Этапы установки соединения (как они были при его создании).
    pub fn connect_times(&self) -> ConnectTimes {
        *self.0.times.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Параметры TLS (`None` — открытое соединение).
    pub fn tls(&self) -> Option<TlsDetails> {
        self.0.tls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Расширение ответа: тело распаковано (`Content-Encoding` известен и был разрешён запросом).
/// Заголовки при этом — с провода.
#[derive(Debug, Clone, Copy)]
pub struct BodyDecoded;

/// Сведения об одном запросе: ход обмена по сокету.
#[derive(Debug, Clone)]
pub struct RequestInfo {
    shared: Arc<ConnShared>,
    reused: bool,
    http2: bool,
    send_start: Instant,
    base_read: u64,
    base_write: u64,
    send_end: Option<Instant>,
    receive_headers_start: Option<Instant>,
    receive_headers_end: Option<Instant>,
    body_bytes: Arc<AtomicU64>,
}

impl RequestInfo {
    pub(crate) fn finish_headers(&mut self) {
        self.receive_headers_end = Some(Instant::now());
        // HTTP/2: метки сокета общие для потоков (кадры соседних потоков,
        // SETTINGS, PING), по потоку их не отделить — не заполняем.
        if self.http2 {
            return;
        }
        self.receive_headers_start = self.shared.at(self.shared.io.first_read.load(Ordering::Acquire));
        self.send_end = self.shared.at(self.shared.io.write_end.load(Ordering::Acquire));
    }

    /// Соединение взято из пула (не создано для этого запроса).
    pub fn reused(&self) -> bool {
        self.reused
    }

    /// Момент, когда соединение готово и запрос передан HTTP-уровню.
    pub fn send_start(&self) -> Instant {
        self.send_start
    }

    /// Конец записи запроса в сокет (последняя запись до первого байта ответа).
    pub fn send_end(&self) -> Option<Instant> {
        self.send_end
    }

    /// Первый байт ответа из сокета.
    pub fn receive_headers_start(&self) -> Option<Instant> {
        self.receive_headers_start
    }

    /// Заголовки ответа разобраны.
    pub fn receive_headers_end(&self) -> Option<Instant> {
        self.receive_headers_end
    }

    /// Байты, прочитанные из сокета с начала запроса (заголовки, тело, разбиение
    /// на куски; для TLS — после расшифровки). Только HTTP/1.x: у HTTP/2
    /// соединение общее для потоков, число по потоку здесь неизвестно.
    pub fn received_bytes(&self) -> Option<u64> {
        (!self.http2).then(|| self.shared.io.read_bytes.load(Ordering::Relaxed).saturating_sub(self.base_read))
    }

    /// Счётчик, который HTTP-уровень наращивает при чтении тела.
    pub(crate) fn body_counter(&self) -> Arc<AtomicU64> {
        self.body_bytes.clone()
    }

    /// Сырые байты тела на момент вызова: HTTP/1 — после снятия chunked, HTTP/2 —
    /// полезная нагрузка DATA; в обоих случаях до content-decoding. Считаются по
    /// мере чтения тела потребителем (итог — после конца тела).
    pub fn encoded_body_bytes(&self) -> u64 {
        self.body_bytes.load(Ordering::Relaxed)
    }

    /// Байты, записанные в сокет с начала запроса (только HTTP/1.x).
    pub fn sent_bytes(&self) -> Option<u64> {
        (!self.http2).then(|| self.shared.io.write_bytes.load(Ordering::Relaxed).saturating_sub(self.base_write))
    }
}
