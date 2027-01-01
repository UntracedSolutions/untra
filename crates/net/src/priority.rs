//! Смена приоритета загрузки после её начала (Chromium 157: `URLLoader::
//! SetPriority` → `HttpNetworkTransaction::SetPriority` →
//! `SpdyHttpStream::SetPriority` (spdy_http_stream.cc:634) →
//! `SpdyStream::SetPriority` (spdy_stream.cc:151) →
//! `SpdySession::UpdateStreamPriority` (spdy_session.cc:1231-1253)).
//!
//! Ручка действует на запросы, выполненные внутри [`PriorityHandle::scope`]:
//! на каждом шаге подресурса (редирект, повтор) срочность заголовка
//! `priority` и потока HTTP/2 — последняя заданная, поток привязывается к
//! ручке; смена после открытия потока — кадры PRIORITY по
//! `Http2PriorityDependencies::OnStreamUpdate` (их строит `http2`). Запрос
//! CORS-preflight ручку не берёт (`CorsURLLoader::SetPriority` передаёт её
//! только основному загрузчику, cors_url_loader.cc:799-803).

use std::{
    fmt,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use wreq::http2;

use crate::{NetError, chrome::StreamPriorities, headers::stream_priority};

tokio::task_local! {
    static CURRENT: PriorityHandle;
}

/// `net::RequestPriority` (net/base/request_priority.h:28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequestPriority {
    Throttled,
    Idle,
    Lowest,
    Low,
    Medium,
    Highest,
}

impl RequestPriority {
    /// SPDY-приоритет — срочность RFC 9218 и уровень дерева зависимостей:
    /// `ConvertRequestPriorityToSpdyPriority` (spdy_http_utils.cc:287-292),
    /// `MAXIMUM_PRIORITY − priority`.
    pub const fn urgency(self) -> u8 {
        RequestPriority::Highest as u8 - self as u8
    }
}

/// Ручка смены приоритета одной загрузки. Клоны — одна ручка.
#[derive(Clone, Default)]
pub struct PriorityHandle(Arc<Shared>);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Поток HTTP/2 последнего шага.
    link: http2::PriorityHandle,
}

#[derive(Default)]
struct State {
    urgency: Option<u8>,
    /// Веса потоков соединения шага (ADR 030); до первого шага — нет.
    streams: Option<&'static StreamPriorities>,
}

impl fmt::Debug for PriorityHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PriorityHandle").field(&self.0.state().urgency).finish()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PriorityHandle {
    pub fn new() -> PriorityHandle {
        PriorityHandle::default()
    }

    /// Новый приоритет загрузки. До отправки шага — его заголовок `priority`
    /// и HEADERS; после — кадры PRIORITY открытого потока HTTP/2 (у закрытого
    /// и у HTTP/1.1 — ничего).
    pub fn set(&self, priority: RequestPriority) -> Result<(), NetError> {
        let urgency = priority.urgency();
        let mut s = self.0.state();
        s.urgency = Some(urgency);
        if let Some(p) = stream_priority(s.streams, urgency)? {
            self.0.link.set(p);
        }
        Ok(())
    }

    /// Выполняет `f` (вызов [`crate::Client::fetch`] или
    /// [`crate::Client::fetch_stream`]) с этой ручкой.
    pub async fn scope<F: Future>(&self, f: F) -> F::Output {
        CURRENT.scope(self.clone(), f).await
    }
}

/// Шаг подресурса внутри [`PriorityHandle::scope`]: срочность шага (последняя
/// заданная или `urgency` по виду запроса) и ручка потока HTTP/2 (есть
/// таблица весов `streams`).
pub(crate) fn adopt(streams: Option<&'static StreamPriorities>, urgency: u8) -> (u8, Option<http2::PriorityHandle>) {
    CURRENT
        .try_with(|h| {
            let mut s = h.0.state();
            if streams.is_some() {
                s.streams = streams;
            }
            (s.urgency.unwrap_or(urgency), streams.map(|_| h.0.link.clone()))
        })
        .unwrap_or((urgency, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ConvertRequestPriorityToSpdyPriority`: HIGHEST → 0 … THROTTLED → 5.
    #[test]
    fn spdy_priority() {
        use RequestPriority::*;
        let u: Vec<u8> = [Highest, Medium, Low, Lowest, Idle, Throttled].iter().map(|p| p.urgency()).collect();
        assert_eq!(u, [0, 1, 2, 3, 4, 5]);
    }

    /// Вне `scope` шаг идёт со срочностью вида и без ручки.
    #[test]
    fn outside_scope() {
        let (u, link) = adopt(None, 2);
        assert_eq!((u, link.is_none()), (2, true));
    }
}
