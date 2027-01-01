//! Untra: the write queue of the session, Chromium 157 `SpdyWriteQueue`
//! (net/spdy/spdy_write_queue.cc). One FIFO per `RequestPriority`; a write is
//! taken from the highest non-empty one.

use super::store;
use crate::ext::StreamPriority;
use crate::frame::{self, Frame, Reason, StreamDependency, StreamId};
use crate::proto::WindowSize;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// `RequestPriority` (net/base/request_priority.h): THROTTLED = 0, IDLE,
/// LOWEST (`DEFAULT_PRIORITY`), LOW, MEDIUM, HIGHEST = 5.
pub(super) type Level = usize;

pub(super) const IDLE: Level = 1;
pub(super) const LOWEST: Level = 2;
pub(super) const HIGHEST: Level = 5;
pub(super) const LEVELS: usize = HIGHEST + 1;

/// `kSpdySessionMaxQueuedCappedFrames` (net/spdy/spdy_session.h:104).
const MAX_QUEUED_CAPPED: usize = 10_000;

/// Order of the writes decided by `Recv` and `Prioritize`, shared by both:
/// a write decided earlier goes first within its level.
#[derive(Debug, Clone, Default)]
pub(super) struct Seq(Arc<AtomicU64>);

impl Seq {
    pub(super) fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}

/// A pending write.
#[derive(Debug)]
pub(super) enum Write {
    /// The next frame of the stream (`EnqueueStreamWrite`); moves with the
    /// priority of the stream.
    Stream(store::Key),
    /// `EnqueuePriorityFrame`, at HIGHEST.
    Priority(frame::Priority),
    /// `SendWindowUpdateFrame`: of the session (stream 0) at HIGHEST, of a
    /// stream at its priority of the moment; not bound to the stream.
    WindowUpdate(StreamId, WindowSize),
    /// `EnqueueResetStreamFrame`: at the priority of the stream, which is
    /// closed already; not bound to it.
    Reset(StreamId, Reason),
    /// A frame of the session, at HIGHEST.
    Session(SessionFrame),
}

impl Write {
    /// `IsSpdyFrameTypeWriteCapped` (net/spdy/spdy_write_queue.cc:21).
    fn is_capped(&self) -> bool {
        !matches!(self, Write::Stream(_) | Write::Priority(_))
    }
}

/// Frames the client's session writes at HIGHEST: SETTINGS and its ACK, PING
/// and its ACK, GOAWAY.
#[derive(Debug)]
pub(crate) enum SessionFrame {
    Settings(frame::Settings),
    Ping(frame::Ping),
    GoAway(frame::GoAway),
}

impl<T> From<SessionFrame> for Frame<T> {
    fn from(frame: SessionFrame) -> Self {
        match frame {
            SessionFrame::Settings(f) => f.into(),
            SessionFrame::Ping(f) => f.into(),
            SessionFrame::GoAway(f) => f.into(),
        }
    }
}

/// A WINDOW_UPDATE decided by `Recv`, to be merged into the queue.
#[derive(Debug)]
pub(super) struct DecidedUpdate {
    pub(super) seq: u64,
    pub(super) level: Level,
    pub(super) id: StreamId,
    pub(super) incr: WindowSize,
}

#[derive(Debug)]
pub(super) struct WriteQueue {
    queues: [VecDeque<(u64, Write)>; LEVELS],
    seq: Seq,
    /// `num_queued_capped_frames`.
    capped: usize,
    /// A capped write came over the limit.
    overflowed: bool,
}

impl WriteQueue {
    pub(super) fn new(seq: Seq) -> Self {
        WriteQueue {
            queues: Default::default(),
            seq,
            capped: 0,
            overflowed: false,
        }
    }

    /// `EnqueueSessionWrite` (spdy_session.cc:2547): a capped write over the
    /// limit is not queued, and the session is to be drained.
    fn admit(&mut self, write: &Write) -> bool {
        if !write.is_capped() {
            return true;
        }
        if self.capped > MAX_QUEUED_CAPPED {
            self.overflowed = true;
            return false;
        }
        self.capped += 1;
        true
    }

    /// Whether a capped write came over the limit.
    pub(super) fn is_overflowed(&self) -> bool {
        self.overflowed
    }

    /// `Enqueue`: at the end of `level`.
    pub(super) fn enqueue(&mut self, level: Level, write: Write) {
        if !self.admit(&write) {
            return;
        }
        let seq = self.seq.next();
        self.queues[level].push_back((seq, write));
    }

    /// The stream's write just taken goes back to the head of `level`.
    pub(super) fn put_back(&mut self, level: Level, key: store::Key) {
        let q = &mut self.queues[level];
        let seq = q.front().map_or_else(|| self.seq.next(), |(seq, _)| *seq);
        q.push_front((seq, Write::Stream(key)));
    }

    /// A frame of the session decided while the write just taken was made,
    /// before it was queued: ahead of all the writes left.
    pub(super) fn put_ahead(&mut self, frame: SessionFrame) {
        let write = Write::Session(frame);
        if !self.admit(&write) {
            return;
        }
        let q = &mut self.queues[HIGHEST];
        let seq = q.front().map_or_else(|| self.seq.next(), |(seq, _)| *seq);
        q.push_front((seq, write));
    }

    /// A write decided at `seq`: after the writes of `level` decided before.
    /// Every queue is ordered by `seq`, as entries only join at the end with
    /// a new `seq`.
    pub(super) fn insert(&mut self, update: DecidedUpdate) {
        let write = Write::WindowUpdate(update.id, update.incr);
        if !self.admit(&write) {
            return;
        }
        let q = &mut self.queues[update.level];
        let at = q.partition_point(|(s, _)| *s < update.seq);
        q.insert(at, (update.seq, write));
    }

    /// `Dequeue`: the first write of the highest non-empty level.
    pub(super) fn dequeue(&mut self) -> Option<Write> {
        let (_, write) = self.queues.iter_mut().rev().find_map(|q| q.pop_front())?;
        if write.is_capped() {
            self.capped -= 1;
        }
        Some(write)
    }

    /// `ChangePriorityOfWritesForStream`: the write of the stream moves to
    /// the end of `level`.
    pub(super) fn change_level(&mut self, key: store::Key, level: Level) {
        if self.remove_stream(key) {
            self.enqueue(level, Write::Stream(key));
        }
    }

    /// `RemovePendingWritesForStream`; whether the stream was queued.
    pub(super) fn remove_stream(&mut self, key: store::Key) -> bool {
        for q in self.queues.iter_mut() {
            if let Some(at) = q
                .iter()
                .position(|(_, w)| matches!(w, Write::Stream(k) if *k == key))
            {
                q.remove(at);
                return true;
            }
        }
        false
    }

    /// Takes the writes of all streams out, in queue order. Those not bound
    /// to a stream stay: a session drained after the end of the input still
    /// writes them (`DoDrainSession`, `PumpWriteLoop`).
    pub(super) fn drain_streams(&mut self) -> Vec<store::Key> {
        let mut keys = Vec::new();
        for q in self.queues.iter_mut().rev() {
            q.retain(|(_, w)| match w {
                Write::Stream(key) => {
                    keys.push(*key);
                    false
                }
                _ => true,
            });
        }
        keys
    }
}

/// `ConvertSpdyPriorityToRequestPriority` (net/spdy/spdy_http_utils.cc:296).
fn spdy_to_level(spdy: u8) -> Level {
    let spdy = Level::from(spdy);
    if spdy > HIGHEST {
        IDLE
    } else {
        HIGHEST - spdy
    }
}

/// `Http2WeightToSpdy3Priority` (quiche spdy_protocol.cc:66); `wire` is the
/// weight − 1.
fn weight_to_spdy(wire: u8) -> u8 {
    const STEPS: f32 = 255.9 / 7.0;
    (7.0 - f32::from(wire) / STEPS) as u8
}

/// Level of the streams sent without a `StreamPriority`: from the weight of
/// the connection's HEADERS dependency, as Chromium derives the weight from
/// the request priority; `DEFAULT_PRIORITY` without one.
pub(super) fn default_level(dep: Option<StreamDependency>) -> Level {
    match dep {
        Some(dep) => {
            let mut wire = Vec::with_capacity(5);
            dep.encode(&mut wire);
            spdy_to_level(weight_to_spdy(wire[4]))
        }
        None => LOWEST,
    }
}

/// Level of a stream (`SpdyStream::priority()`).
pub(super) fn stream_level(priority: Option<StreamPriority>, default: Level) -> Level {
    priority.map_or(default, |p| spdy_to_level(p.urgency()))
}

#[cfg(test)]
mod untra_tests {
    use super::*;

    fn key_of(q: &mut WriteQueue) -> Vec<String> {
        std::iter::from_fn(|| q.dequeue())
            .map(|w| match w {
                Write::WindowUpdate(id, incr) => format!("wu{}:{}", u32::from(id), incr),
                Write::Priority(_) => "priority".into(),
                Write::Stream(_) => "stream".into(),
                Write::Reset(id, _) => format!("rst{}", u32::from(id)),
                Write::Session(_) => "session".into(),
            })
            .collect()
    }

    fn wu(id: u32, incr: WindowSize) -> Write {
        Write::WindowUpdate(id.into(), incr)
    }

    #[test]
    fn highest_level_first_fifo_within() {
        // spdy_write_queue_unittest.cc `DequeuesByPriority`, `DequeuesFIFO`.
        let mut q = WriteQueue::new(Seq::default());
        q.enqueue(LOWEST, wu(1, 1));
        q.enqueue(HIGHEST, wu(3, 1));
        q.enqueue(LOWEST, wu(5, 1));
        q.enqueue(4, wu(7, 1));
        q.enqueue(HIGHEST, wu(9, 1));
        assert_eq!(key_of(&mut q), ["wu3:1", "wu9:1", "wu7:1", "wu1:1", "wu5:1"]);
    }

    #[test]
    fn decided_update_keeps_its_place() {
        let seq = Seq::default();
        let mut q = WriteQueue::new(seq.clone());
        q.enqueue(HIGHEST, wu(1, 1));
        let decided = seq.next();
        q.enqueue(HIGHEST, wu(3, 1));
        q.insert(DecidedUpdate {
            seq: decided,
            level: HIGHEST,
            id: 0.into(),
            incr: 7,
        });
        assert_eq!(key_of(&mut q), ["wu1:1", "wu0:7", "wu3:1"]);
    }

    /// `EnqueueSessionWrite`: the write after 10001 queued capped ones is
    /// skipped and the session is to be drained; PRIORITY is not capped.
    #[test]
    fn capped_writes() {
        let mut q = WriteQueue::new(Seq::default());
        for _ in 0..=MAX_QUEUED_CAPPED {
            q.enqueue(LOWEST, wu(1, 1));
        }
        let dep = StreamDependency::new(0.into(), 0, false);
        q.enqueue(HIGHEST, Write::Priority(frame::Priority::new(1.into(), dep)));
        assert!(!q.is_overflowed());
        q.enqueue(HIGHEST, Write::Reset(3.into(), Reason::CANCEL));
        assert!(q.is_overflowed());
        assert_eq!(key_of(&mut q).len(), MAX_QUEUED_CAPPED + 2);
        assert_eq!(q.capped, 0);
    }

    #[test]
    fn levels_of_chromium() {
        // RequestPriority from SPDY priority; IDLE above the range.
        assert_eq!(
            (0..=7).map(spdy_to_level).collect::<Vec<_>>(),
            [5, 4, 3, 2, 1, 0, 1, 1]
        );
        // Weight 256 (Chrome's navigation) is SPDY 0, HIGHEST; 220 is 1;
        // weight 1 is 7.
        assert_eq!(weight_to_spdy(255), 0);
        assert_eq!(weight_to_spdy(219), 1);
        assert_eq!(weight_to_spdy(0), 7);
        let nav = StreamDependency::new(0.into(), 255, true);
        assert_eq!(default_level(Some(nav)), HIGHEST);
        assert_eq!(default_level(None), LOWEST);
    }
}
