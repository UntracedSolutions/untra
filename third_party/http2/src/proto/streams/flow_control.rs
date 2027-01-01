use crate::frame::Reason;
use crate::proto::{WindowSize, MAX_WINDOW_SIZE};
use crate::tracing;

use std::fmt;
use std::time::{Duration, Instant};

// Untra: receive-side WINDOW_UPDATE rule of Chromium 157
// `SpdySession::IncreaseRecvWindowSize` (net/spdy/spdy_session.cc:3377-3405)
// and `SpdyStream::IncreaseRecvWindowSize` (net/spdy/spdy_stream.cc:259-297):
// released ("unacked") bytes are acknowledged once they exceed half of the
// maximum receive window, or once
// `kDefaultTimeToBufferSmallWindowUpdates` (net/spdy/spdy_session.h:119-120,
// 5 s) has passed since the previous update. The rule is evaluated only when
// bytes are released, as in Chromium (no timer).
const TIME_TO_BUFFER_SMALL_WINDOW_UPDATES: Duration = Duration::from_secs(5);

#[derive(Copy, Clone, Debug)]
pub struct FlowControl {
    /// Window the peer knows about.
    ///
    /// This can go negative if a SETTINGS_INITIAL_WINDOW_SIZE is received.
    ///
    /// For example, say the peer sends a request and uses 32kb of the window.
    /// We send a SETTINGS_INITIAL_WINDOW_SIZE of 16kb. The peer has to adjust
    /// its understanding of the capacity of the window, and that would be:
    ///
    /// ```notrust
    /// default (64kb) - used (32kb) - settings_diff (64kb - 16kb): -16kb
    /// ```
    window_size: Window,

    /// Window that we know about.
    ///
    /// This can go negative if a user declares a smaller target window than
    /// the peer knows about.
    available: Window,

    /// Untra: receive side — sum of the increments of the WINDOW_UPDATE
    /// frames decided by `release_recv`/`schedule_window_update` and not yet
    /// written. Each decision is its own frame (Chromium
    /// `SendWindowUpdateFrame`).
    window_update: WindowSize,

    /// Untra: receive side — when the last WINDOW_UPDATE was decided
    /// (Chromium `last_recv_window_update_`, set at construction).
    last_window_update: Instant,
}

impl FlowControl {
    pub fn new() -> FlowControl {
        FlowControl {
            window_size: Window(0),
            available: Window(0),
            window_update: 0,
            last_window_update: Instant::now(),
        }
    }

    /// Returns the window size as known by the peer
    pub fn window_size(&self) -> WindowSize {
        self.window_size.as_size()
    }

    /// Returns the window size available to the consumer
    pub fn available(&self) -> Window {
        self.available
    }

    /// Returns true if there is unavailable window capacity
    pub fn has_unavailable(&self) -> bool {
        if self.window_size < 0 {
            return false;
        }

        self.window_size > self.available
    }

    pub fn claim_capacity(&mut self, capacity: WindowSize) -> Result<(), Reason> {
        self.available.decrease_by(capacity)?;
        // Untra: a decided WINDOW_UPDATE never exceeds the released bytes.
        let unclaimed = (self.available.0 - self.window_size.0).max(0) as WindowSize;
        self.window_update = self.window_update.min(unclaimed);
        Ok(())
    }

    pub fn assign_capacity(&mut self, capacity: WindowSize) -> Result<(), Reason> {
        self.available.increase_by(capacity)
    }

    /// Untra: the increments of the WINDOW_UPDATE frames decided by
    /// `release_recv` or `schedule_window_update` and not yet written
    /// (Chromium sends the unacked bytes at the moment of the decision);
    /// `None` if nothing is decided.
    pub fn unclaimed_capacity(&self) -> Option<WindowSize> {
        if self.window_update > 0 {
            Some(self.window_update)
        } else {
            None
        }
    }

    /// Untra: bytes released by the consumer and not yet acknowledged nor
    /// decided to be (Chromium `unacked_recv_window_bytes_`).
    fn unacked(&self) -> i32 {
        self.available.0 - self.window_size.0 - self.window_update as i32
    }

    /// Untra: Chromium `IncreaseRecvWindowSize` (spdy_session.cc:3377-3405,
    /// spdy_stream.cc:259-297). `capacity` bytes are released by the
    /// consumer; a WINDOW_UPDATE is decided when the unacked bytes exceed
    /// `max_window / 2` or `TIME_TO_BUFFER_SMALL_WINDOW_UPDATES` has passed
    /// since the previous one. Returns the increment of the WINDOW_UPDATE
    /// decided.
    pub fn release_recv(
        &mut self,
        capacity: WindowSize,
        max_window: WindowSize,
        now: Instant,
    ) -> Result<Option<WindowSize>, Reason> {
        self.available.increase_by(capacity)?;
        let elapsed = now.saturating_duration_since(self.last_window_update);
        if i64::from(self.unacked()) > i64::from(max_window / 2)
            || elapsed >= TIME_TO_BUFFER_SMALL_WINDOW_UPDATES
        {
            return Ok(self.schedule_window_update(now));
        }
        Ok(None)
    }

    /// Untra: decide a WINDOW_UPDATE for all unacked bytes now (Chromium:
    /// the initial session WINDOW_UPDATE, spdy_session.cc:2289-2320, and
    /// `IncreaseRecvWindowSize` once the rule holds). Returns the increment
    /// decided.
    pub fn schedule_window_update(&mut self, now: Instant) -> Option<WindowSize> {
        let unacked = self.unacked();
        if unacked > 0 {
            self.window_update += unacked as WindowSize;
            self.last_window_update = now;
            Some(unacked as WindowSize)
        } else {
            None
        }
    }

    /// Untra: a WINDOW_UPDATE decided earlier is written; the peer's window
    /// grows by `incr`.
    pub fn window_update_sent(&mut self, incr: WindowSize) -> Result<(), Reason> {
        debug_assert!(incr <= self.window_update);
        self.inc_window(incr)?;
        self.window_update -= incr;
        Ok(())
    }

    /// Increase the window size.
    ///
    /// This is called after receiving a WINDOW_UPDATE frame
    pub fn inc_window(&mut self, sz: WindowSize) -> Result<(), Reason> {
        let (val, overflow) = self.window_size.0.overflowing_add(sz as i32);

        if overflow {
            return Err(Reason::FLOW_CONTROL_ERROR);
        }

        if val > MAX_WINDOW_SIZE as i32 {
            return Err(Reason::FLOW_CONTROL_ERROR);
        }

        tracing::trace!(
            "inc_window; sz={}; old={}; new={}",
            sz,
            self.window_size,
            val
        );

        self.window_size = Window(val);
        Ok(())
    }

    /// Decrement the send-side window size.
    ///
    /// This is called after receiving a SETTINGS frame with a lower
    /// INITIAL_WINDOW_SIZE value.
    pub fn dec_send_window(&mut self, sz: WindowSize) -> Result<(), Reason> {
        tracing::trace!(
            "dec_window; sz={}; window={}, available={}",
            sz,
            self.window_size,
            self.available
        );
        // ~~This should not be able to overflow `window_size` from the bottom.~~ wrong. it can.
        self.window_size.decrease_by(sz)?;
        Ok(())
    }

    /// Decrement the recv-side window size.
    ///
    /// This is called after receiving a SETTINGS ACK frame with a lower
    /// INITIAL_WINDOW_SIZE value.
    pub fn dec_recv_window(&mut self, sz: WindowSize) -> Result<(), Reason> {
        tracing::trace!(
            "dec_recv_window; sz={}; window={}, available={}",
            sz,
            self.window_size,
            self.available
        );
        // This should not be able to overflow `window_size` from the bottom.
        self.window_size.decrease_by(sz)?;
        self.available.decrease_by(sz)?;
        Ok(())
    }

    /// Decrements the window reflecting data has actually been sent. The caller
    /// must ensure that the window has capacity.
    pub fn send_data(&mut self, sz: WindowSize) -> Result<(), Reason> {
        tracing::trace!(
            "send_data; sz={}; window={}; available={}",
            sz,
            self.window_size,
            self.available
        );

        // If send size is zero it's meaningless to update flow control window
        if sz > 0 {
            // Ensure that the argument is correct
            assert!(self.window_size.0 >= sz as i32);

            // Update values
            self.window_size.decrease_by(sz)?;
            self.available.decrease_by(sz)?;
        }
        Ok(())
    }
}

/// The current capacity of a flow-controlled Window.
///
/// This number can go negative when either side has used a certain amount
/// of capacity when the other side advertises a reduction in size.
///
/// This type tries to centralize the knowledge of addition and subtraction
/// to this capacity, instead of having integer casts throughout the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd)]
pub struct Window(i32);

impl Window {
    pub fn as_size(&self) -> WindowSize {
        if self.0 < 0 {
            0
        } else {
            self.0 as WindowSize
        }
    }

    pub fn checked_size(&self) -> WindowSize {
        assert!(self.0 >= 0, "negative Window");
        self.0 as WindowSize
    }

    pub fn decrease_by(&mut self, other: WindowSize) -> Result<(), Reason> {
        if let Some(v) = self.0.checked_sub(other as i32) {
            self.0 = v;
            Ok(())
        } else {
            Err(Reason::FLOW_CONTROL_ERROR)
        }
    }

    pub fn increase_by(&mut self, other: WindowSize) -> Result<(), Reason> {
        let other = self.add(other)?;
        self.0 = other.0;
        Ok(())
    }

    pub fn add(&self, other: WindowSize) -> Result<Self, Reason> {
        if let Some(v) = self.0.checked_add(other as i32) {
            Ok(Self(v))
        } else {
            Err(Reason::FLOW_CONTROL_ERROR)
        }
    }
}

impl PartialEq<usize> for Window {
    fn eq(&self, other: &usize) -> bool {
        if self.0 < 0 {
            false
        } else {
            (self.0 as usize).eq(other)
        }
    }
}

impl PartialOrd<usize> for Window {
    fn partial_cmp(&self, other: &usize) -> Option<::std::cmp::Ordering> {
        if self.0 < 0 {
            Some(::std::cmp::Ordering::Less)
        } else {
            (self.0 as usize).partial_cmp(other)
        }
    }
}

impl fmt::Display for Window {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl From<Window> for isize {
    fn from(w: Window) -> isize {
        w.0 as isize
    }
}

/// Untra: the WINDOW_UPDATE rule of Chromium 157 (spdy_session.cc:3395-3405,
/// spdy_stream.cc:278-296); time is passed in, nothing waits.
#[cfg(test)]
mod untra_tests {
    use super::*;

    /// kSpdyStreamMaxRecvWindowSize, net/http/http_network_session.h:73.
    const STREAM_MAX: WindowSize = 6 * 1024 * 1024;
    /// kSpdySessionMaxRecvWindowSize, net/http/http_network_session.h:70.
    const SESSION_MAX: WindowSize = 15 * 1024 * 1024;
    const CHUNK: WindowSize = 16384;

    /// A receive window of `max` bytes, as a stream is created with.
    fn window(max: WindowSize) -> FlowControl {
        let mut f = FlowControl::new();
        f.inc_window(max).unwrap();
        f.assign_capacity(max).unwrap();
        f
    }

    /// Receives and releases `n` chunks at `now`; returns the increments of
    /// the WINDOW_UPDATE frames written right after each release.
    fn consume(f: &mut FlowControl, n: usize, max: WindowSize, now: Instant) -> Vec<WindowSize> {
        let mut sent = Vec::new();
        for _ in 0..n {
            f.send_data(CHUNK).unwrap();
            if let Some(incr) = f.release_recv(CHUNK, max, now).unwrap() {
                f.window_update_sent(incr).unwrap();
                sent.push(incr);
            }
        }
        sent
    }

    #[test]
    fn stream_updates_after_half_of_max() {
        let t = Instant::now();
        let mut f = window(STREAM_MAX);
        // 192 chunks are exactly 3 MiB: not more than max / 2.
        assert_eq!(consume(&mut f, 192, STREAM_MAX, t), []);
        assert_eq!(consume(&mut f, 1, STREAM_MAX, t), [193 * CHUNK]);
        assert_eq!(f.window_size(), STREAM_MAX);
        assert_eq!(consume(&mut f, 400, STREAM_MAX, t), [193 * CHUNK, 193 * CHUNK]);
    }

    #[test]
    fn session_updates_after_half_of_max() {
        let t = Instant::now();
        let mut f = window(SESSION_MAX);
        assert_eq!(consume(&mut f, 480, SESSION_MAX, t), []);
        assert_eq!(consume(&mut f, 1, SESSION_MAX, t), [481 * CHUNK]);
    }

    #[test]
    fn small_update_after_five_seconds() {
        let mut f = window(STREAM_MAX);
        // Not before the construction (`last_window_update`).
        let t = Instant::now();
        assert_eq!(consume(&mut f, 3, STREAM_MAX, t + Duration::from_millis(4999)), []);
        // 5 s after the construction: the next release acknowledges all.
        assert_eq!(consume(&mut f, 1, STREAM_MAX, t + Duration::from_secs(5)), [4 * CHUNK]);
        // The clock restarts at the update.
        assert_eq!(consume(&mut f, 1, STREAM_MAX, t + Duration::from_secs(9)), []);
        assert_eq!(consume(&mut f, 1, STREAM_MAX, t + Duration::from_secs(11)), [2 * CHUNK]);
    }

    #[test]
    fn nothing_released_nothing_sent() {
        let t = Instant::now();
        let mut f = window(STREAM_MAX);
        f.send_data(CHUNK).unwrap();
        assert_eq!(f.schedule_window_update(t + Duration::from_secs(60)), None);
        assert_eq!(f.unclaimed_capacity(), None);
    }

    #[test]
    fn decided_update_keeps_its_size() {
        // Chromium writes the unacked bytes of the moment of the decision;
        // bytes released later wait for the next decision.
        let t = Instant::now();
        let mut f = window(STREAM_MAX);
        for _ in 0..193 {
            f.send_data(CHUNK).unwrap();
            f.release_recv(CHUNK, STREAM_MAX, t).unwrap();
        }
        f.send_data(CHUNK).unwrap();
        assert_eq!(f.release_recv(CHUNK, STREAM_MAX, t).unwrap(), None);
        assert_eq!(f.unclaimed_capacity(), Some(193 * CHUNK));
    }

    #[test]
    fn initial_session_update() {
        // spdy_session.cc:2296-2320: WINDOW_UPDATE of max − 65535 with SETTINGS.
        let t = Instant::now();
        let mut f = window(65535);
        f.assign_capacity(SESSION_MAX - 65535).unwrap();
        assert_eq!(f.schedule_window_update(t), Some(SESSION_MAX - 65535));
        f.window_update_sent(SESSION_MAX - 65535).unwrap();
        assert_eq!(f.window_size(), SESSION_MAX);
    }
}
