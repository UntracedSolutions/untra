//! Сведения о передаче ответа для `Network.*`: соединение, тайминги
//! (`ResourceTiming`), параметры TLS (`SecurityDetails`), объёмы. Источник —
//! расширения ответа `wreq` (`wreq::conn_info`), ничего не выдумывается:
//! чего нет (переиспользованное соединение, открытый HTTP) — `None` или `-1`.

use std::{
    sync::OnceLock,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use wreq::conn_info::{BodyDecoded, ConnectionInfo, RequestInfo, TlsDetails};

use crate::{ResourceTiming, SecurityDetails, Transfer};

static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Единая эпоха монотонных секунд процесса (`TimeTicks`): от неё считаются
/// `request_time` и должны считаться `timestamp` событий CDP.
pub fn ticks_of(t: Instant) -> f64 {
    let epoch = *EPOCH.get_or_init(Instant::now);
    if t >= epoch { (t - epoch).as_secs_f64() } else { -((epoch - t).as_secs_f64()) }
}

/// Текущий момент в секундах той же эпохи.
pub fn time_ticks() -> f64 {
    ticks_of(Instant::now())
}

/// Момент начала запроса: монотонный и настенный.
#[derive(Clone, Copy)]
pub(crate) struct Start {
    mono: Instant,
    wall: f64,
}

impl Start {
    pub(crate) fn now() -> Start {
        EPOCH.get_or_init(Instant::now);
        Start {
            mono: Instant::now(),
            wall: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()),
        }
    }

    /// Миллисекунды от начала запроса до `t`.
    pub(crate) fn ms_at(&self, t: Instant) -> f64 {
        Ms { start: self.mono }.at(Some(t))
    }
}

/// Сведения о сетевом ответе; `info` остаётся у вызывающего для подсчёта байтов.
pub(crate) fn of_response(resp: &wreq::Response, start: Start) -> (Transfer, Option<RequestInfo>) {
    let ext = resp.extensions();
    let conn = ext.get::<ConnectionInfo>();
    let info = ext.get::<RequestInfo>().cloned();
    let mut t = Transfer {
        connection_id: conn.map(ConnectionInfo::id),
        connection_reused: info.as_ref().is_some_and(RequestInfo::reused),
        remote_addr: resp.remote_addr().map(|a| a.to_string()),
        decoded: ext.get::<BodyDecoded>().is_some(),
        security: conn.and_then(ConnectionInfo::tls).map(|d| security(&d)),
        ..Transfer::default()
    };
    if let (Some(c), Some(i)) = (conn, &info) {
        t.timing = Some(timing(start, c, i));
    }
    t.received_bytes = info.as_ref().and_then(RequestInfo::received_bytes);
    t.sent_bytes = info.as_ref().and_then(RequestInfo::sent_bytes);
    (t, info)
}

/// Миллисекунды от начала запроса; нет момента — `-1`. Порядок этапов
/// гарантирует источник замеров, здесь он не правится.
struct Ms {
    start: Instant,
}

impl Ms {
    fn at(&self, t: Option<Instant>) -> f64 {
        match t {
            None => -1.0,
            Some(t) if t >= self.start => (t - self.start).as_secs_f64() * 1000.0,
            Some(t) => -((self.start - t).as_secs_f64() * 1000.0),
        }
    }
}

fn timing(start: Start, conn: &ConnectionInfo, req: &RequestInfo) -> ResourceTiming {
    let m = Ms { start: start.mono };
    // Переиспользованное соединение: этапов подключения у запроса нет.
    let c = if req.reused() { Default::default() } else { conn.connect_times() };
    let dns_start = m.at(c.dns_start);
    let dns_end = m.at(c.dns_end);
    let connect_start = m.at(c.connect_start);
    let ssl_start = m.at(c.ssl_start);
    let ssl_end = m.at(c.ssl_end);
    // Подключение Chrome включает TLS и кончается вместе с ним.
    let connect_end = m.at(c.ssl_end.or(c.connect_end));
    let send_start = m.at(Some(req.send_start()));
    let send_end = m.at(req.send_end());
    let receive_headers_start = m.at(req.receive_headers_start());
    let receive_headers_end = m.at(req.receive_headers_end());
    ResourceTiming {
        request_time: ticks_of(start.mono),
        wall_time: start.wall,
        proxy_start: -1.0,
        proxy_end: -1.0,
        dns_start,
        dns_end,
        connect_start,
        ssl_start,
        ssl_end,
        connect_end,
        send_start,
        send_end,
        receive_headers_start,
        receive_headers_end,
        receive_body_end: -1.0,
    }
}

/// `SSLVersionToString`, `SSLCipherSuiteToStrings` (net/ssl/ssl_cipher_suite_names.cc)
/// по стандартному имени набора шифров.
fn security(d: &TlsDetails) -> SecurityDetails {
    let protocol = match d.version {
        "TLSv1.3" => "TLS 1.3",
        "TLSv1.2" => "TLS 1.2",
        "TLSv1.1" => "TLS 1.1",
        "TLSv1" => "TLS 1.0",
        other => other,
    }
    .to_string();
    let name = d.cipher.unwrap_or("");
    let body = name.strip_prefix("TLS_").unwrap_or(name);
    // `TLS_<kx>_WITH_<cipher>_<hash>` (TLS 1.2) или `<cipher>_<hash>` (TLS 1.3).
    let (key_exchange, rest) = match body.split_once("_WITH_") {
        Some((kx, rest)) => (kx.to_string(), rest),
        None => (String::new(), body),
    };
    let (cipher, hash) = match rest.rsplit_once('_') {
        Some((c, h)) if h.starts_with("SHA") => (c, h),
        _ => (rest, ""),
    };
    let aead = cipher.ends_with("GCM") || cipher.ends_with("POLY1305");
    let mac = (!aead).then(|| match hash {
        "SHA" => "HMAC-SHA1".to_string(),
        "SHA256" => "HMAC-SHA256".to_string(),
        "SHA384" => "HMAC-SHA384".to_string(),
        other => format!("???{other}"),
    });
    SecurityDetails {
        protocol,
        key_exchange,
        key_exchange_group: d.group.map(str::to_owned),
        cipher: cipher.to_string(),
        mac: mac.filter(|m| !m.starts_with("???")),
        subject_name: d.subject_cn.clone(),
        san_list: d.san.clone(),
        issuer: d.issuer_cn.clone(),
        valid_from: d.valid_from,
        valid_to: d.valid_to,
        server_signature_algorithm: d.peer_signature_algorithm,
        encrypted_client_hello: d.ech_accepted,
        certificate: d.certificate.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tls(version: &'static str, cipher: &'static str) -> TlsDetails {
        TlsDetails {
            version,
            cipher: Some(cipher),
            group: Some("X25519"),
            peer_signature_algorithm: Some(0x0804),
            ech_accepted: false,
            subject_cn: "a".into(),
            issuer_cn: "b".into(),
            san: vec![],
            valid_from: 1,
            valid_to: 2,
            certificate: vec![],
        }
    }

    #[test]
    fn tls13_names() {
        let s = security(&tls("TLSv1.3", "TLS_AES_128_GCM_SHA256"));
        assert_eq!((s.protocol.as_str(), s.key_exchange.as_str(), s.cipher.as_str()), ("TLS 1.3", "", "AES_128_GCM"));
        assert_eq!(s.mac, None);
        let s = security(&tls("TLSv1.3", "TLS_CHACHA20_POLY1305_SHA256"));
        assert_eq!(s.cipher, "CHACHA20_POLY1305");
    }

    #[test]
    fn tls12_names() {
        let s = security(&tls("TLSv1.2", "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384"));
        assert_eq!((s.key_exchange.as_str(), s.cipher.as_str(), s.mac), ("ECDHE_RSA", "AES_256_GCM", None));
        let s = security(&tls("TLSv1.2", "TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA"));
        assert_eq!((s.key_exchange.as_str(), s.cipher.as_str()), ("ECDHE_ECDSA", "AES_128_CBC"));
        assert_eq!(s.mac.as_deref(), Some("HMAC-SHA1"));
        let s = security(&tls("TLSv1.2", "TLS_RSA_WITH_3DES_EDE_CBC_SHA"));
        assert_eq!((s.key_exchange.as_str(), s.cipher.as_str()), ("RSA", "3DES_EDE_CBC"));
    }
}
