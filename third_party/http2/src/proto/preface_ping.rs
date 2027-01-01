//! Untra: PING of the client's session after a pause in reading and the check
//! of its answer, Chromium 157 `SpdySession::MaybeSendPrefacePing`,
//! `WritePingFrame`, `CheckPingStatus` (net/spdy/spdy_session.cc:2448-2539).

use crate::frame::Ping;

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::time::{sleep_until, Instant, Sleep};

/// Debug data of the GOAWAY of a session without an answer to its PING
/// (`DoDrainSession(ERR_HTTP2_PING_FAILED, "Failed ping.")`).
pub(crate) const FAILED_PING: &[u8] = b"Failed ping.";

/// The intervals of `PrefacePing`.
#[derive(Debug, Clone, Copy)]
pub struct PrefacePingConfig {
    /// `connection_at_risk_of_loss_time_`: a PING goes with a request after
    /// this long without a read.
    pub at_risk_after: Duration,
    /// `hung_interval_`: how long the answer is waited for.
    pub hung_interval: Duration,
}

#[derive(Debug)]
pub(super) struct PrefacePing {
    config: PrefacePingConfig,
    /// `next_ping_id_`.
    next_id: u64,
    /// `last_read_time_`.
    last_read: Instant,
    /// `ping_in_flight_`.
    in_flight: bool,
    /// `check_ping_status_pending_`; stays after the ACK until its time, no
    /// PING is sent meanwhile.
    check: Option<Check>,
}

#[derive(Debug)]
struct Check {
    /// `last_check_time`.
    last: Instant,
    timer: Pin<Box<Sleep>>,
}

impl PrefacePing {
    pub(super) fn new(config: PrefacePingConfig) -> Self {
        PrefacePing {
            config,
            next_id: 1,
            last_read: Instant::now(),
            in_flight: false,
            check: None,
        }
    }

    /// The time of the last successful read of the socket.
    pub(super) fn set_last_read(&mut self, at: Instant) {
        self.last_read = at;
    }

    /// `MaybeSendPrefacePing`: the PING to be queued at HIGHEST, if due.
    pub(super) fn take_due(&mut self) -> Option<Ping> {
        if self.in_flight || self.check.is_some() {
            return None;
        }
        let now = Instant::now();
        if now <= self.last_read + self.config.at_risk_after {
            return None;
        }
        let ping = Ping::new(self.next_id.to_be_bytes());
        self.next_id += 1;
        self.in_flight = true;
        self.check = Some(Check {
            last: now,
            timer: Box::pin(sleep_until(now + self.config.hung_interval)),
        });
        Some(ping)
    }

    /// `OnPing` with ACK; whether a PING was waiting for it. The content is
    /// not looked at.
    pub(super) fn recv_ack(&mut self) -> bool {
        std::mem::replace(&mut self.in_flight, false)
    }

    /// `CheckPingStatus`: ready when the session is to be drained.
    pub(super) fn poll_failed(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        while let Some(check) = &mut self.check {
            ready!(check.timer.as_mut().poll(cx));
            if !self.in_flight {
                self.check = None;
                break;
            }
            let now = Instant::now();
            let hung_at = self.last_read + self.config.hung_interval;
            if now > hung_at || self.last_read < check.last {
                self.check = None;
                return Poll::Ready(());
            }
            check.last = now;
            check.timer.as_mut().reset(hung_at);
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod untra_tests {
    use crate::client::{Builder, SendRequest};
    use crate::ext::StreamPriority;
    use crate::frame::Reason;
    use bytes::Bytes;
    use http::Request;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
    use tokio::time::{sleep, Instant};

    const DATA: u8 = 0;
    const HEADERS: u8 = 1;
    const SETTINGS: u8 = 4;
    const PING: u8 = 6;
    const GOAWAY: u8 = 7;
    const ACK: u8 = 1;

    const INTERVAL: Duration = Duration::from_secs(10);
    const MS: Duration = Duration::from_millis(1);

    async fn write_frame(io: &mut DuplexStream, kind: u8, flags: u8, id: u32, payload: &[u8]) {
        let mut out = (payload.len() as u32).to_be_bytes()[1..].to_vec();
        out.extend([kind, flags]);
        out.extend(id.to_be_bytes());
        out.extend(payload);
        io.write_all(&out).await.unwrap();
    }

    /// The next frame: (type, flags, stream id, payload).
    async fn frame(io: &mut DuplexStream) -> (u8, u8, u32, Vec<u8>) {
        let mut head = [0; 9];
        io.read_exact(&mut head).await.unwrap();
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
        let mut payload = vec![0; len];
        io.read_exact(&mut payload).await.unwrap();
        (head[3], head[4], id, payload)
    }

    /// The next frame, if it comes at once.
    async fn frame_now(io: &mut DuplexStream) -> Option<(u8, u8, u32, Vec<u8>)> {
        tokio::time::timeout(MS, frame(io)).await.ok()
    }

    fn ping(id: u64) -> (u8, u8, u32, Vec<u8>) {
        (PING, 0, 0, id.to_be_bytes().to_vec())
    }

    fn get() -> Request<()> {
        Request::get("https://a.test/").body(()).unwrap()
    }

    /// A connection whose last read is now.
    async fn connect(ping: bool) -> (SendRequest<Bytes>, DuplexStream) {
        let (client_io, mut io) = tokio::io::duplex(1 << 16);
        let mut builder = Builder::new();
        if ping {
            builder.preface_ping(INTERVAL, INTERVAL);
        }
        let (client, conn) = builder.handshake::<_, Bytes>(client_io).await.unwrap();
        tokio::spawn(conn);
        io.read_exact(&mut [0; 24]).await.unwrap();
        assert_eq!(frame(&mut io).await.0, SETTINGS);
        write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
        let ack = frame(&mut io).await;
        assert_eq!((ack.0, ack.1), (SETTINGS, ACK));
        (client, io)
    }

    /// spdy_session.cc:1088, :2448; the order is of `PingAndWriteLoop`
    /// (spdy_session_unittest.cc:1266). The check of the status outlives the
    /// ACK (:2518), no PING goes before it.
    #[tokio::test(start_paused = true)]
    async fn after_headers_of_a_request_after_a_pause() {
        let (mut client, mut io) = connect(true).await;
        sleep(INTERVAL).await;
        let _r1 = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame_now(&mut io).await, None, "exactly the interval");

        let _r2 = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame(&mut io).await, ping(1));
        let _r3 = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame_now(&mut io).await, None, "one PING in flight");

        // The content of the ACK is not looked at.
        write_frame(&mut io, PING, ACK, 0, &[7; 8]).await;
        sleep(INTERVAL + MS).await;
        let _r4 = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame(&mut io).await, ping(2));
    }

    /// No PING while the check of the answered one is pending.
    #[tokio::test(start_paused = true)]
    async fn none_before_the_check_of_the_last() {
        let (client_io, mut io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = Builder::new()
            .preface_ping(MS, INTERVAL)
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        io.read_exact(&mut [0; 24]).await.unwrap();
        assert_eq!(frame(&mut io).await.0, SETTINGS);
        sleep(MS * 2).await;
        let _r1 = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame(&mut io).await, ping(1));
        write_frame(&mut io, PING, ACK, 0, &[0; 8]).await;
        sleep(INTERVAL / 2).await;
        let _r2 = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame_now(&mut io).await, None);
    }

    /// `CreateDataBuffer` (spdy_session.cc:1207): the PING is queued before
    /// the DATA frame; an empty one sends none.
    #[tokio::test(start_paused = true)]
    async fn before_data_with_a_payload() {
        let (mut client, mut io) = connect(true).await;
        let post = || Request::post("https://a.test/").body(()).unwrap();
        let (_r1, mut empty) = client.send_request(post(), false).unwrap();
        let (_r2, mut full) = client.send_request(post(), false).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame(&mut io).await.0, HEADERS);
        sleep(INTERVAL + MS).await;
        empty.send_data(Bytes::new(), true).unwrap();
        assert_eq!(frame(&mut io).await, (DATA, 1, 1, vec![]));
        assert_eq!(frame_now(&mut io).await, None);
        full.send_data("ab".into(), true).unwrap();
        assert_eq!(frame(&mut io).await, ping(1));
        assert_eq!(frame(&mut io).await, (DATA, 1, 3, b"ab".to_vec()));
    }

    /// The same for a stream at HIGHEST, the level of the PING itself (the
    /// POST of a navigation).
    #[tokio::test(start_paused = true)]
    async fn before_data_of_the_highest_level() {
        let (mut client, mut io) = connect(true).await;
        let mut post = Request::post("https://a.test/").body(()).unwrap();
        post.extensions_mut().insert(StreamPriority::new(0, 255, true));
        let (_r, mut body) = client.send_request(post, false).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        sleep(INTERVAL + MS).await;
        body.send_data("ab".into(), true).unwrap();
        assert_eq!(frame(&mut io).await, ping(1));
        assert_eq!(frame(&mut io).await, (DATA, 1, 1, b"ab".to_vec()));
    }

    /// `CheckPingStatus` → `DoDrainSession(ERR_HTTP2_PING_FAILED)`.
    #[tokio::test(start_paused = true)]
    async fn without_an_answer_the_session_is_drained() {
        let (mut client, mut io) = connect(true).await;
        sleep(INTERVAL + MS).await;
        let sent = Instant::now();
        let (response, _body) = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame(&mut io).await, ping(1));
        let mut goaway = vec![0, 0, 0, 0, 0, 0, 0, 1];
        goaway.extend(b"Failed ping.");
        assert_eq!(frame(&mut io).await, (GOAWAY, 0, 0, goaway));
        assert_eq!(sent.elapsed().as_secs(), 10);
        let err = response.await.unwrap_err();
        assert!(err.is_ping_failed(), "{err:?}");
        assert_eq!(err.reason(), Some(Reason::PROTOCOL_ERROR));
        assert!(client.ready().await.unwrap_err().is_ping_failed());
        assert_eq!(io.read(&mut [0; 1]).await.unwrap(), 0, "closed");
    }

    /// Other reads put the verdict off to `last_read_time_ + hung_interval_`.
    #[tokio::test(start_paused = true)]
    async fn a_read_puts_the_check_off() {
        let (mut client, mut io) = connect(true).await;
        sleep(INTERVAL + MS).await;
        let sent = Instant::now();
        let _response = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame(&mut io).await, ping(1));
        sleep(Duration::from_secs(3)).await;
        write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
        assert_eq!(frame(&mut io).await.0, SETTINGS);
        assert_eq!(frame(&mut io).await.0, GOAWAY);
        assert_eq!(sent.elapsed().as_secs(), 13);
    }

    #[tokio::test(start_paused = true)]
    async fn off_by_default() {
        let (mut client, mut io) = connect(false).await;
        sleep(INTERVAL * 3).await;
        let _response = client.send_request(get(), true).unwrap();
        assert_eq!(frame(&mut io).await.0, HEADERS);
        assert_eq!(frame_now(&mut io).await, None);
    }
}
