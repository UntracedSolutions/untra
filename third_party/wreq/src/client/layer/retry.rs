//! Middleware for retrying requests.

mod classify;
mod scope;

use std::{error::Error as StdError, future::Ready, sync::Arc, time::Duration};

use http::{Request, Response};
use tower::{
    BoxError,
    retry::{
        Policy,
        budget::{Budget, TpsBudget},
    },
};
use wreq_proto::body::Incoming;

pub(crate) use self::{
    classify::{Action, Classifier, ClassifyFn, ReqRep},
    scope::{ScopeFn, Scoped},
};
use crate::{Body, retry};

/// A retry policy for HTTP requests.
#[derive(Clone)]
pub struct RetryPolicy {
    budget: Option<Arc<TpsBudget>>,
    classifier: Classifier,
    max_retries_per_request: u32,
    retry_cnt: u32,
    /// Повторы после ошибок соединения (`retry_attempts_on_connection_errors_`).
    conn_retries: u32,
    /// Повторы после отказа потока h2 (`retry_attempts_`).
    stream_retries: u32,
    scope: Scoped,
}

impl RetryPolicy {
    /// Create a new `RetryPolicy`.
    #[inline]
    pub fn new(policy: retry::Policy) -> Self {
        Self {
            budget: policy
                .budget
                .map(|budget| Arc::new(TpsBudget::new(Duration::from_secs(10), 10, budget))),
            classifier: policy.classifier,
            max_retries_per_request: policy.max_retries_per_request,
            retry_cnt: 0,
            conn_retries: 0,
            stream_retries: 0,
            scope: policy.scope,
        }
    }
}

type Req = Request<Body>;

type Res = Response<Incoming>;

impl Policy<Req, Res, BoxError> for RetryPolicy {
    type Future = Ready<()>;

    fn retry(&mut self, req: &mut Req, result: &mut Result<Res, BoxError>) -> Option<Self::Future> {
        let action = match (&self.classifier, result.as_ref().err()) {
            (Classifier::ProtocolNacks, Some(err)) => match chrome_retry_reason(&**err) {
                // http_network_transaction.cc:2194-2260: ошибки соединения — до 50 повторов.
                Some(Reason::Connection) if self.conn_retries < MAX_RETRY_ATTEMPTS_ON_CONNECTION_ERRORS => {
                    self.conn_retries += 1;
                    Action::Retryable
                }
                // :2286-2301 (HasExceededMaxRetries): отказ потока, GOAWAY — до 2 повторов.
                Some(Reason::Stream) if self.stream_retries < MAX_RETRY_ATTEMPTS => {
                    self.stream_retries += 1;
                    Action::Retryable
                }
                Some(Reason::Http11) => Action::Retryable,
                _ => Action::Success,
            },
            _ => self.classifier.classify(req, result),
        };
        match action {
            Action::Success => {
                trace!(
                    "Request successful, no retry needed: {} {}",
                    req.method(),
                    req.uri()
                );

                if let Some(ref budget) = self.budget {
                    budget.deposit();
                    trace!("Token deposited back to retry budget");
                }
                None
            }
            Action::Retryable => {
                if self.budget.as_ref().map(|b| b.withdraw()).unwrap_or(true) {
                    self.retry_cnt += 1;

                    trace!(
                        "Retrying request ({}/{} attempts): {} {} - {}",
                        self.retry_cnt,
                        self.max_retries_per_request,
                        req.method(),
                        req.uri(),
                        match result {
                            Ok(res) => format!("HTTP {}", res.status()),
                            Err(e) => format!("Error: {}", e),
                        }
                    );

                    Some(std::future::ready(()))
                } else {
                    debug!(
                        "Request is retryable but retry budget exhausted: {} {}",
                        req.method(),
                        req.uri()
                    );
                    None
                }
            }
        }
    }

    fn clone_request(&mut self, req: &Req) -> Option<Req> {
        if self.retry_cnt > 0 && !self.scope.applies_to(req) {
            trace!("not in scope, not retrying");
            return None;
        }

        if self.retry_cnt >= self.max_retries_per_request {
            trace!("max_retries_per_request hit");
            return None;
        }

        let body = req.body().try_clone()?;
        let mut new = http::Request::new(body);
        *new.method_mut() = req.method().clone();
        *new.uri_mut() = req.uri().clone();
        *new.version_mut() = req.version();
        *new.headers_mut() = req.headers().clone();
        *new.extensions_mut() = req.extensions().clone();

        Some(new)
    }
}

// Untra: выбор повтора запроса по Chromium 157.0.8103.78
// (Copyright 2012 The Chromium Authors, BSD-style license; ADR 010 п. 5):
// net/http/http_network_transaction.cc (`GetRetryReasonForIOError`, `HandleIOError`,
// `ShouldResendRequest`, `kMaxRetryAttempts`, `kMaxRetryAttemptsOnConnectionErrors`),
// net/spdy/spdy_session.cc (`OnGoAway`, `StartGoingAway`).
/// `kMaxRetryAttempts` (http_network_transaction.cc:108).
pub(crate) const MAX_RETRY_ATTEMPTS: u32 = 2;

/// `kMaxRetryAttemptsOnConnectionErrors` (http_network_transaction.cc:112).
pub(crate) const MAX_RETRY_ATTEMPTS_ON_CONNECTION_ERRORS: u32 = 50;

/// Класс повтора по `HttpNetworkTransaction::HandleIOError`.
#[derive(Debug, PartialEq, Eq)]
enum Reason {
    /// RESET, CLOSED, ABORTED, NOT_CONNECTED, EMPTY_RESPONSE: только на переиспользованном
    /// соединении (`ShouldResendRequest`); заголовков ответа нет, раз ошибка вернулась.
    Connection,
    /// h2 REFUSED_STREAM (в том числе GOAWAY NO_ERROR, spdy_session.cc:2966) и PING_FAILED:
    /// повтор независимо от переиспользования.
    Stream,
    /// Сервер требует HTTP/1.1 (`HandleHttp11Required`, :2047): без счётчика, следующее
    /// соединение h2 уже не предлагает.
    Http11,
}

/// h2 `HTTP_1_1_REQUIRED` от сервера (`ERR_HTTP_1_1_REQUIRED`): RST_STREAM или GOAWAY,
/// `http2` отдаёт оба как GOAWAY.
pub(crate) fn is_http_11_required(err: &(dyn StdError + 'static)) -> bool {
    let mut source = Some(err);
    while let Some(e) = source {
        if let Some(h2) = e.downcast_ref::<http2::Error>() {
            return h2.is_go_away() && h2.is_remote() && h2.reason() == Some(http2::Reason::HTTP_1_1_REQUIRED);
        }
        source = e.source();
    }
    false
}

/// Chrome 157, `GetRetryReasonForIOError` + `ShouldResendRequest`. Ошибки TLS early data и
/// QUIC здесь не возникают (нет 0-RTT, QUIC).
fn chrome_retry_reason(err: &(dyn StdError + 'static)) -> Option<Reason> {
    if is_http_11_required(err) {
        return Some(Reason::Http11);
    }
    let mut reused = false;
    let mut connection = false;
    let mut cur = Some(err);
    while let Some(e) = cur {
        if let Some(c) = e.downcast_ref::<crate::client::layer::client::Error>() {
            reused |= c.is_reused_connection();
        }
        if let Some(h2) = e.downcast_ref::<http2::Error>() {
            // Graceful GOAWAY: незавершённые потоки закрываются как REFUSED_STREAM.
            if h2.is_go_away() && h2.is_remote() && h2.reason() == Some(http2::Reason::NO_ERROR) {
                return Some(Reason::Stream);
            }
            // https://www.rfc-editor.org/rfc/rfc9113.html#section-8.7-3.2
            if h2.is_reset() && h2.is_remote() && h2.reason() == Some(http2::Reason::REFUSED_STREAM) {
                return Some(Reason::Stream);
            }
            if h2.is_ping_failed() {
                return Some(Reason::Stream);
            }
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind::*;
            // EPIPE Chrome отображает в ERR_CONNECTION_RESET (net_error_mapping.cc).
            connection |= matches!(
                io.kind(),
                ConnectionReset | BrokenPipe | ConnectionAborted | NotConnected | UnexpectedEof
            );
        }
        if let Some(p) = e.downcast_ref::<wreq_proto::Error>() {
            // Закрытие до конца сообщения: ERR_CONNECTION_CLOSED / ERR_EMPTY_RESPONSE.
            connection |= p.is_incomplete_message() || p.is_closed();
        }
        cur = e.source();
    }
    (connection && reused).then_some(Reason::Connection)
}
