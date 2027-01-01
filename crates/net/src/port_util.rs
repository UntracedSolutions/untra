// Copyright 2012 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
//
// Перенос net/base/port_util.cc (Chromium 157.0.8103.78): kRestrictedPorts и
// IsPortAllowedForScheme. Лицензия — по ADR 010 п. 5.

//! Блокировка небезопасных портов (`net::ERR_UNSAFE_PORT`). Проверка стоит в
//! одном месте пути запроса: до DNS и соединения
//! (`HttpStreamFactory::Job::DoStart`, http_stream_factory_job.cc:680).

use untra_url::{Url, default_port_for_scheme};

use crate::NetError;

/// `kRestrictedPorts`: общий список для всех схем.
const RESTRICTED_PORTS: &[u32] = &[
    0,
    1,
    7,
    9,
    11,
    13,
    15,
    17,
    19,
    20,
    21,
    22,
    23,
    25,
    37,
    42,
    43,
    53,
    69,
    77,
    79,
    87,
    95,
    101,
    102,
    103,
    104,
    109,
    110,
    111,
    113,
    115,
    117,
    119,
    123,
    135,
    137,
    139,
    143,
    161,
    179,
    389,
    427,
    465,
    512,
    513,
    514,
    515,
    526,
    530,
    531,
    532,
    540,
    548,
    554,
    556,
    563,
    587,
    601,
    636,
    989,
    990,
    993,
    995,
    1719,
    1720,
    1723,
    2049,
    3659,
    4045,
    5060,
    5061,
    6000,
    6566,
    6665,
    6666,
    6667,
    6668,
    6669,
    6697,
    10080,
];

/// `IsPortAllowedForScheme`. Список явно разрешённых портов
/// (`--explicitly-allowed-ports`) не поддерживается: в профиле его нет;
/// `kAllowablePorts` в 157 пуст; `kRestrictAbusePorts` — полевой опыт, выключен.
pub(crate) fn is_port_allowed(port: u32) -> bool {
    port <= u32::from(u16::MAX) && !RESTRICTED_PORTS.contains(&port)
}

/// Отказ `ERR_UNSAFE_PORT` для URL с запрещённым портом: порт явный, иначе
/// порт схемы (у схемы без порта по умолчанию проверять нечего).
pub(crate) fn check_url(url: &Url) -> Result<(), NetError> {
    let port = if url.has_port() {
        u32::from(url.port())
    } else {
        match default_port_for_scheme(url.protocol().as_bytes()) {
            p if p < 0 => return Ok(()),
            p => p as u32,
        }
    };
    if is_port_allowed(port) { Ok(()) } else { Err(NetError::UnsafePort(port as u16)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subresource::parse_url;

    fn url(s: &str) -> Url {
        parse_url(s).unwrap()
    }

    #[test]
    fn table_matches_chromium_157() {
        assert_eq!(RESTRICTED_PORTS.len(), 81);
        assert!(RESTRICTED_PORTS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn default_ports_are_allowed() {
        for u in ["http://a.test/", "https://a.test/", "ws://a.test/", "wss://a.test/"] {
            assert!(check_url(&url(u)).is_ok(), "{u}");
        }
    }

    #[test]
    fn restricted_ports_are_refused() {
        for p in RESTRICTED_PORTS {
            let u = url(&format!("http://a.test:{p}/"));
            assert_eq!(check_url(&u), Err(NetError::UnsafePort(*p as u16)), "{p}");
        }
        assert!(check_url(&url("https://a.test:6697/")).is_err());
    }

    #[test]
    fn other_ports_are_allowed() {
        for p in [81, 443, 8080, 8443, 10079, 10081, 65535] {
            assert!(check_url(&url(&format!("http://a.test:{p}/"))).is_ok(), "{p}");
        }
    }

    #[test]
    fn invalid_port_is_not_allowed() {
        assert!(!is_port_allowed(65536));
    }
}
