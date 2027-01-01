use super::store::Resolve;
use super::*;

use crate::frame::Reason;

use crate::codec::UserError;
use crate::codec::UserError::*;

use crate::tracing;

use super::dependencies::Dependencies;
use super::write_queue::{self, Level, Seq, SessionFrame, Write, WriteQueue, LEVELS};
use crate::ext::StreamPriority;
use crate::frame::StreamDependency;

use bytes::buf::Take;
use std::{
    cmp::{self, Ordering},
    fmt, io, mem,
    task::{Context, Poll, Waker},
};

/// Untra: Chromium 157 `kMaxSpdyFrameChunkSize` (net/spdy/spdy_session.h:76):
/// 16 KiB minus the 9-byte frame header.
const MAX_SPDY_FRAME_CHUNK_SIZE: usize = 16 * 1024 - 9;

/// # Warning
///
/// Queued streams are ordered by stream ID, as we need to ensure that
/// lower-numbered streams are sent headers before higher-numbered ones.
/// This is because "idle" stream IDs – those which have been initiated but
/// have yet to receive frames – will be implicitly closed on receipt of a
/// frame on a higher stream ID. If these queues was not ordered by stream
/// IDs, some mechanism would be necessary to ensure that the lowest-numbered]
/// idle stream is opened first.
#[derive(Debug)]
pub(super) struct Prioritize {
    /// Untra: the write queue of the session (Chromium `SpdyWriteQueue`):
    /// streams waiting for socket capacity to send a frame, PRIORITY and
    /// WINDOW_UPDATE frames, by priority.
    queue: WriteQueue,

    /// Untra: level of the streams without a `StreamPriority`.
    default_level: Level,

    /// Untra: the HEADERS dependency of the streams without a
    /// `StreamPriority`, for a HEADERS frame renumbered (`pop_frame`).
    headers_stream_dependency: Option<StreamDependency>,

    /// Queue of streams waiting for window capacity to produce data.
    pending_capacity: store::Queue<stream::NextSendCapacity>,

    /// Streams waiting for capacity due to max concurrency
    ///
    /// The `SendRequest` handle is `Clone`. This enables initiating requests
    /// from many tasks. However, offering this capability while supporting
    /// backpressure at some level is tricky. If there are many `SendRequest`
    /// handles and a single stream becomes available, which handle gets
    /// assigned that stream? Maybe that handle is no longer ready to send a
    /// request.
    ///
    /// The strategy used is to allow each `SendRequest` handle one buffered
    /// request. A `SendRequest` handle is ready to send a request if it has no
    /// associated buffered requests. This is the same strategy as `mpsc` in the
    /// futures library.
    ///
    /// Untra: by level, as Chromium `SpdySession::pending_create_stream_queues_`.
    pending_open: [store::Queue<stream::NextOpen>; LEVELS],

    /// Connection level flow control governing sent data
    flow: FlowControl,

    /// Stream ID of the last stream opened.
    last_opened_id: StreamId,

    /// What `DATA` frame is currently being sent in the codec.
    in_flight_data_frame: InFlightData,

    /// The maximum amount of bytes a stream should buffer.
    max_buffer_size: usize,

    /// Untra: dependency graph of the streams with a per-request
    /// `StreamPriority` whose HEADERS frame is written (Chromium
    /// `SpdySession::priority_dependency_state_`, active streams).
    dependencies: Dependencies,

    /// Untra: frames of the streams closed before they were written, to be
    /// dropped from the buffer (`drop_unsent_frames`).
    unsent_frames: Vec<buffer::Deque>,

    /// Untra: PING of the client's session; `None` without it.
    preface_ping: Option<PrefacePing>,
}

#[derive(Debug, Eq, PartialEq)]
enum InFlightData {
    /// There is no `DATA` frame in flight.
    Nothing,
    /// There is a `DATA` frame in flight belonging to the given stream.
    DataFrame(store::Key),
    /// There was a `DATA` frame, but the stream's queue was since cleared.
    Drop,
}

pub(crate) struct Prioritized<B> {
    // The buffer
    inner: Take<B>,

    end_of_stream: bool,

    // The stream that this is associated with
    stream: store::Key,
}

// ===== impl Prioritize =====

impl Prioritize {
    pub fn new(config: &Config, seq: Seq) -> Prioritize {
        let mut flow = FlowControl::new();

        flow.inc_window(config.remote_init_window_sz)
            .expect("invalid initial window size");

        // TODO: proper error handling
        let _res = flow.assign_capacity(config.remote_init_window_sz);
        debug_assert!(_res.is_ok());

        tracing::trace!("Prioritize::new; flow={:?}", flow);

        Prioritize {
            queue: WriteQueue::new(seq),
            default_level: write_queue::default_level(config.headers_stream_dependency),
            headers_stream_dependency: config.headers_stream_dependency,
            pending_capacity: store::Queue::new(),
            pending_open: std::array::from_fn(|_| store::Queue::new()),
            flow,
            last_opened_id: StreamId::ZERO,
            in_flight_data_frame: InFlightData::Nothing,
            max_buffer_size: config.local_max_buffer_size,
            dependencies: Dependencies::default(),
            unsent_frames: Vec::new(),
            preface_ping: config.preface_ping.map(PrefacePing::new),
        }
    }

    /// Untra: the level of the stream's writes (`SpdyStream::priority()`).
    fn level_of(&self, stream: &Stream) -> Level {
        write_queue::stream_level(stream.priority, self.default_level)
    }

    /// Untra: `EnqueueStreamWrite`: the stream's next frame goes to the end
    /// of its level; a stream has one write in the queue.
    fn push_stream(&mut self, stream: &mut store::Ptr) {
        if stream.is_pending_send {
            return;
        }
        // ensure that stream is not queued for being opened
        // if it's being put into queue for sending data
        debug_assert!(!stream.is_pending_open);
        stream.is_pending_send = true;
        let level = self.level_of(stream);
        self.queue.enqueue(level, Write::Stream(stream.key()));
    }

    /// Untra: Chromium gives a stream its ID when its HEADERS frame is
    /// written (`SpdySession::DoWrite` → `ActivateCreatedStream`), so the
    /// IDs go on the wire in order. A stream whose HEADERS goes ahead of
    /// those of streams created before it takes the lowest of their IDs.
    fn wire_stream(stream: &mut store::Ptr) {
        let id = stream.id;
        if let Some(other) = stream.store_mut().lowest_pending_headers(id) {
            let key = stream.key();
            stream.store_mut().swap_ids(key, other);
        }
    }

    /// Untra: Chromium `SpdyStream::SetPriority` →
    /// `SpdySession::UpdateStreamPriority`. Nothing changes at the same
    /// `RequestPriority`. The pending write of the stream moves to the end
    /// of the new level (`ChangePriorityOfWritesForStream`), as does a stream
    /// waiting for its slot (`ChangeStreamRequestPriority`,
    /// spdy_session.cc:1792). Before its
    /// HEADERS frame is written the stream is not active (Chromium: stream id
    /// 0): the frame is written with the new priority. After, the stream moves
    /// in the dependency graph (`Http2PriorityDependencies::OnStreamUpdate`)
    /// and a PRIORITY frame is queued at HIGHEST per update
    /// (`EnqueuePriorityFrame`).
    pub fn update_priority(
        &mut self,
        stream: &mut store::Ptr,
        p: StreamPriority,
        task: &mut Option<Waker>,
    ) {
        if stream.priority.is_none() || stream.state.is_closed() {
            return;
        }
        let old = self.level_of(stream);
        let new = write_queue::stream_level(Some(p), self.default_level);
        stream.priority = Some(p);
        if old == new {
            return;
        }
        if stream.is_pending_open {
            self.pending_open[old].remove(stream);
            self.pending_open[new].push(stream);
        }
        if stream.is_pending_send {
            self.queue.change_level(stream.key(), new);
        }
        if !self.dependencies.contains(stream.id) {
            return;
        }
        self.purge_closed_dependencies(stream.store_mut());
        let updates = self.dependencies.on_update(stream.id, p);
        if updates.is_empty() {
            return;
        }
        for u in updates {
            self.queue.enqueue(
                write_queue::HIGHEST,
                Write::Priority(frame::Priority::new(u.id, u.dependency())),
            );
        }
        if let Some(task) = task.take() {
            task.wake();
        }
    }

    /// Untra: closed streams leave the dependency graph (Chromium
    /// `CloseActiveStream` → `OnStreamDestruction`); applied before the graph
    /// is read.
    fn purge_closed_dependencies(&mut self, store: &mut Store) {
        let closed: Vec<StreamId> = self
            .dependencies
            .ids()
            .filter(|id| store.find_mut(id).map_or(true, |s| s.state.is_closed()))
            .collect();
        for id in closed {
            self.dependencies.on_destruction(id);
        }
    }

    pub(crate) fn max_buffer_size(&self) -> usize {
        self.max_buffer_size
    }

    /// Queue a frame to be sent to the remote
    pub fn queue_frame<B>(
        &mut self,
        frame: Frame<B>,
        buffer: &mut Buffer<Frame<B>>,
        stream: &mut store::Ptr,
        task: &mut Option<Waker>,
    ) {
        let _span = tracing::trace_span!("Prioritize::queue_frame", ?stream.id);
        // Queue the frame in the buffer
        stream.pending_send.push_back(buffer, frame);
        self.schedule_send(stream, task);
    }

    pub fn schedule_send(&mut self, stream: &mut store::Ptr, task: &mut Option<Waker>) {
        // If the stream is waiting to be opened, nothing more to do.
        if stream.is_send_ready() {
            tracing::trace!(?stream.id, "schedule_send");
            // Queue the stream
            self.push_stream(stream);

            // Notify the connection.
            if let Some(task) = task.take() {
                task.wake();
            }
        }
    }

    pub fn queue_open(&mut self, stream: &mut store::Ptr) {
        let level = self.level_of(stream);
        self.pending_open[level].push(stream);
    }

    /// Untra: a frame of the client's session: `EnqueueSessionWrite` at
    /// HIGHEST.
    pub fn queue_session_frame(&mut self, frame: SessionFrame) {
        self.queue
            .enqueue(write_queue::HIGHEST, Write::Session(frame));
    }

    /// Untra: see `PrefacePing::recv_ack`.
    pub fn recv_preface_ping_ack(&mut self) -> bool {
        self.preface_ping.as_mut().map_or(false, PrefacePing::recv_ack)
    }

    /// Untra: see `PrefacePing::poll_failed`.
    pub fn poll_ping_failed(
        &mut self,
        cx: &mut Context,
        last_read: tokio::time::Instant,
    ) -> Poll<()> {
        let Some(ping) = &mut self.preface_ping else {
            return Poll::Pending;
        };
        ping.set_last_read(last_read);
        ping.poll_failed(cx)
    }

    /// Untra: `MaybeSendPrefacePing`: the PING to queue, if one is due.
    fn take_preface_ping(&mut self) -> Option<SessionFrame> {
        let ping = self.preface_ping.as_mut().and_then(PrefacePing::take_due)?;
        Some(SessionFrame::Ping(ping))
    }

    /// Untra: whether the writes queued came over Chromium's limit; those
    /// decided by `recv` count as queued.
    pub fn is_write_queue_overflowed(&mut self, recv: &mut Recv) -> bool {
        self.merge_window_updates(recv);
        self.queue.is_overflowed()
    }

    /// Untra: WINDOW_UPDATE frames decided since, in decision order.
    fn merge_window_updates(&mut self, recv: &mut Recv) {
        for update in recv.take_window_updates() {
            self.queue.insert(update);
        }
    }

    /// Untra: Chromium creates a stream within the limit at the request
    /// (`SpdySession::TryCreateStream`), so its HEADERS frame takes its place
    /// in the write queue then. Whether the stream is open; otherwise it has
    /// to wait in `pending_open`.
    pub fn try_open(&mut self, stream: &mut store::Ptr, counts: &mut Counts) -> bool {
        if self.pending_open.iter().any(|q| !q.is_empty()) || !counts.can_inc_num_send_streams() {
            return false;
        }
        counts.inc_num_send_streams(stream);
        true
    }

    /// Send a data frame
    pub fn send_data<B>(
        &mut self,
        frame: frame::Data<B>,
        buffer: &mut Buffer<Frame<B>>,
        stream: &mut store::Ptr,
        counts: &mut Counts,
        task: &mut Option<Waker>,
    ) -> Result<(), UserError>
    where
        B: Buf,
    {
        let sz = frame.payload().remaining();

        if sz > MAX_WINDOW_SIZE as usize {
            return Err(UserError::PayloadTooBig);
        }

        let sz = sz as WindowSize;

        if !stream.state.is_send_streaming() {
            if stream.state.is_closed() {
                return Err(InactiveStreamId);
            } else {
                return Err(UnexpectedFrameType);
            }
        }

        // Update the buffered data counter
        stream.buffered_send_data += sz as usize;

        let _span =
            tracing::trace_span!("send_data", sz, requested = stream.requested_send_capacity);
        tracing::trace!(buffered = stream.buffered_send_data);

        // Implicitly request more send capacity if not enough has been
        // requested yet.
        if (stream.requested_send_capacity as usize) < stream.buffered_send_data {
            // Update the target requested capacity
            stream.requested_send_capacity =
                cmp::min(stream.buffered_send_data, WindowSize::MAX as usize) as WindowSize;

            // `try_assign_capacity` will queue the stream to `pending_capacity` if the capcaity
            // cannot be assigned at the time it is called.
            self.try_assign_capacity(stream);
        }

        if frame.is_end_stream() {
            stream.state.send_close();
            self.reserve_capacity(0, stream, counts);
        }

        tracing::trace!(
            available = %stream.send_flow.available(),
            buffered = stream.buffered_send_data,
        );

        // The `stream.buffered_send_data == 0` check is here so that, if a zero
        // length data frame is queued to the front (there is no previously
        // queued data), it gets sent out immediately even if there is no
        // available send window.
        //
        // Sending out zero length data frames can be done to signal
        // end-of-stream.
        //
        if stream.send_flow.available() > 0 || stream.buffered_send_data == 0 {
            // The stream currently has capacity to send the data frame, so
            // queue it up and notify the connection task.
            self.queue_frame(frame.into(), buffer, stream, task);
        } else {
            // The stream has no capacity to send the frame now, save it but
            // don't notify the connection task. Once additional capacity
            // becomes available, the frame will be flushed.
            stream.pending_send.push_back(buffer, frame.into());
        }

        Ok(())
    }

    /// Request capacity to send data
    pub fn reserve_capacity(
        &mut self,
        capacity: WindowSize,
        stream: &mut store::Ptr,
        counts: &mut Counts,
    ) {
        let _span = tracing::trace_span!(
            "reserve_capacity",
            ?stream.id,
            requested = capacity,
            effective = (capacity as usize) + stream.buffered_send_data,
            curr = stream.requested_send_capacity
        );

        // Actual capacity is `capacity` + the current amount of buffered data.
        // If it were less, then we could never send out the buffered data.
        let capacity = (capacity as usize) + stream.buffered_send_data;

        match capacity.cmp(&(stream.requested_send_capacity as usize)) {
            Ordering::Equal => {
                // Nothing to do
            }
            Ordering::Less => {
                // Update the target requested capacity
                stream.requested_send_capacity = capacity as WindowSize;

                // Currently available capacity assigned to the stream
                let available = stream.send_flow.available().as_size();

                // If the stream has more assigned capacity than requested, reclaim
                // some for the connection
                if available as usize > capacity {
                    let diff = available - capacity as WindowSize;

                    // TODO: proper error handling
                    let _res = stream.send_flow.claim_capacity(diff);
                    debug_assert!(_res.is_ok());

                    self.assign_connection_capacity(diff, stream, counts);
                }
            }
            Ordering::Greater => {
                // If trying to *add* capacity, but the stream send side is closed,
                // there's nothing to be done.
                if stream.state.is_send_closed() {
                    return;
                }

                // Update the target requested capacity
                stream.requested_send_capacity =
                    cmp::min(capacity, WindowSize::MAX as usize) as WindowSize;

                // Try to assign additional capacity to the stream. If none is
                // currently available, the stream will be queued to receive some
                // when more becomes available.
                self.try_assign_capacity(stream);
            }
        }
    }

    pub fn recv_stream_window_update(
        &mut self,
        inc: WindowSize,
        stream: &mut store::Ptr,
        is_server: bool,
    ) -> Result<(), Reason> {
        let _span = tracing::trace_span!(
            "recv_stream_window_update",
            ?stream.id,
            ?stream.state,
            inc,
            flow = ?stream.send_flow
        );

        // Untra: `SpdySession::OnWindowUpdate` (spdy_session.cc:3157), client
        // only.
        if inc == 0 {
            return Err(Reason::FLOW_CONTROL_ERROR);
        }

        if stream.state.is_send_closed() && stream.buffered_send_data == 0 {
            // Untra: the client keeps the window of a stream until it is
            // closed (`SpdyStream::AdjustSendWindowSize`, spdy_stream.cc:162).
            if !is_server && !stream.state.is_closed() {
                return stream.send_flow.inc_window(inc);
            }

            // We can't send any data, so don't bother doing anything else.
            return Ok(());
        }

        // Update the stream level flow control.
        stream.send_flow.inc_window(inc)?;

        // If the stream is waiting on additional capacity, then this will
        // assign it (if available on the connection) and notify the producer
        self.try_assign_capacity(stream);

        Ok(())
    }

    pub fn recv_connection_window_update(
        &mut self,
        inc: WindowSize,
        store: &mut Store,
        counts: &mut Counts,
    ) -> Result<(), Reason> {
        // Update the connection's window
        self.flow.inc_window(inc)?;

        self.assign_connection_capacity(inc, store, counts);
        Ok(())
    }

    /// Reclaim all capacity assigned to the stream and re-assign it to the
    /// connection
    pub fn reclaim_all_capacity(&mut self, stream: &mut store::Ptr, counts: &mut Counts) {
        let available = stream.send_flow.available().as_size();
        if available > 0 {
            // TODO: proper error handling
            let _res = stream.send_flow.claim_capacity(available);
            debug_assert!(_res.is_ok());
            // Re-assign all capacity to the connection
            self.assign_connection_capacity(available, stream, counts);
        }
    }

    /// Reclaim just reserved capacity, not buffered capacity, and re-assign
    /// it to the connection
    pub fn reclaim_reserved_capacity(&mut self, stream: &mut store::Ptr, counts: &mut Counts) {
        // only reclaim reserved capacity that isn't already buffered
        if stream.send_flow.available().as_size() as usize > stream.buffered_send_data {
            let reserved =
                stream.send_flow.available().as_size() - stream.buffered_send_data as WindowSize;

            // Panic safety: due to how `reserved` is computed it can't be greater
            // than what's available.
            stream
                .send_flow
                .claim_capacity(reserved)
                .expect("window size should be greater than reserved");

            self.assign_connection_capacity(reserved, stream, counts);
        }
    }

    pub fn clear_pending_capacity(&mut self, store: &mut Store, counts: &mut Counts) {
        let _span = tracing::trace_span!("clear_pending_capacity");
        while let Some(stream) = self.pending_capacity.pop(store) {
            counts.transition(stream, |_, _stream| {
                tracing::trace!(?_stream.id, "clear_pending_capacity");
            })
        }
    }

    pub fn assign_connection_capacity<R>(
        &mut self,
        inc: WindowSize,
        store: &mut R,
        counts: &mut Counts,
    ) where
        R: Resolve,
    {
        let _span = tracing::trace_span!("assign_connection_capacity", inc);

        // TODO: proper error handling
        let _res = self.flow.assign_capacity(inc);
        debug_assert!(_res.is_ok());

        // Assign newly acquired capacity to streams pending capacity.
        while self.flow.available() > 0 {
            let stream = match self.pending_capacity.pop(store) {
                Some(stream) => stream,
                None => return,
            };

            // Streams pending capacity may have been reset before capacity
            // became available. In that case, the stream won't want any
            // capacity, and so we shouldn't "transition" on it, but just evict
            // it and continue the loop.
            if !(stream.state.is_send_streaming() || stream.buffered_send_data > 0) {
                continue;
            }

            counts.transition(stream, |_, stream| {
                // Try to assign capacity to the stream. This will also re-queue the
                // stream if there isn't enough connection level capacity to fulfill
                // the capacity request.
                self.try_assign_capacity(stream);
            })
        }
    }

    /// Request capacity to send data
    fn try_assign_capacity(&mut self, stream: &mut store::Ptr) {
        // Streams over the max concurrent count should not have capacity assign to avoid starving the connection
        // capacity for open streams
        if stream.is_pending_open {
            return;
        }

        let total_requested = stream.requested_send_capacity;

        // Total requested should never go below actual assigned
        // (Note: the window size can go lower than assigned)
        debug_assert!(stream.send_flow.available() <= total_requested as usize);

        // The amount of additional capacity that the stream requests.
        // Don't assign more than the window has available!
        let additional = cmp::min(
            total_requested - stream.send_flow.available().as_size(),
            // Can't assign more than what is available
            stream.send_flow.window_size() - stream.send_flow.available().as_size(),
        );
        let _span = tracing::trace_span!("try_assign_capacity", ?stream.id);
        tracing::trace!(
            requested = total_requested,
            additional,
            buffered = stream.buffered_send_data,
            window = stream.send_flow.window_size(),
            conn = %self.flow.available()
        );

        if additional == 0 {
            // Nothing more to do
            return;
        }

        // The stream may have been reset or closed since capacity was requested.
        if !stream.state.is_send_streaming() && stream.buffered_send_data == 0 {
            return;
        }

        // The amount of currently available capacity on the connection
        let conn_available = self.flow.available().as_size();

        // First check if capacity is immediately available
        if conn_available > 0 {
            // The amount of capacity to assign to the stream
            // TODO: Should prioritization factor into this?
            let assign = cmp::min(conn_available, additional);

            tracing::trace!(capacity = assign, "assigning");

            // Assign the capacity to the stream
            stream.assign_capacity(assign, self.max_buffer_size);

            // Claim the capacity from the connection
            // TODO: proper error handling
            let _res = self.flow.claim_capacity(assign);
            debug_assert!(_res.is_ok());
        }

        tracing::trace!(
            available = %stream.send_flow.available(),
            requested = stream.requested_send_capacity,
            buffered = stream.buffered_send_data,
            has_unavailable = %stream.send_flow.has_unavailable()
        );

        if stream.send_flow.available() < stream.requested_send_capacity as usize
            && stream.send_flow.has_unavailable()
        {
            // The stream requires additional capacity and the stream's
            // window has available capacity, but the connection window
            // does not.
            //
            // In this case, the stream needs to be queued up for when the
            // connection has more capacity.
            self.pending_capacity.push(stream);
        }

        // If data is buffered and the stream is send ready, then
        // schedule the stream for execution
        if stream.buffered_send_data > 0 && stream.is_send_ready() {
            // TODO: This assertion isn't *exactly* correct. There can still be
            // buffered send data while the stream's pending send queue is
            // empty. This can happen when a large data frame is in the process
            // of being **partially** sent. Once the window has been sent, the
            // data frame will be returned to the prioritization layer to be
            // re-scheduled.
            //
            // That said, it would be nice to figure out how to make this
            // assertion correctly.
            //
            // debug_assert!(!stream.pending_send.is_empty());

            self.push_stream(stream);
        }
    }

    pub fn poll_complete<T, B>(
        &mut self,
        cx: &mut Context,
        buffer: &mut Buffer<Frame<B>>,
        store: &mut Store,
        counts: &mut Counts,
        recv: &mut Recv,
        dst: &mut Codec<T, Prioritized<B>>,
    ) -> Poll<io::Result<()>>
    where
        T: AsyncWrite + Unpin,
        B: Buf,
    {
        self.drop_unsent_frames(buffer);
        if let Some(ping) = &mut self.preface_ping {
            ping.set_last_read(dst.last_read());
        }

        // Ensure codec is ready
        ready!(dst.poll_ready(cx))?;

        // Reclaim any frame that has previously been written
        self.reclaim_frame(buffer, store, dst);

        // The max frame length
        let max_frame_len = if counts.peer().is_server() {
            dst.max_send_frame_size()
        } else {
            // Untra: Chromium 157 `SpdySession::CreateDataFrame` sends at
            // most `kMaxSpdyFrameChunkSize` bytes per DATA frame
            // (net/spdy/spdy_session.cc:1143, spdy_session.h:76).
            cmp::min(dst.max_send_frame_size(), MAX_SPDY_FRAME_CHUNK_SIZE)
        };

        tracing::trace!("poll_complete");

        loop {
            // Untra: every stream given a slot queues its HEADERS at the
            // end of its level (Chromium `ProcessPendingStreamRequests`, then
            // `EnqueueStreamWrite`).
            while let Some(mut stream) = self.pop_pending_open(store, counts) {
                self.push_stream(&mut stream);
                self.try_assign_capacity(&mut stream);
            }

            match self.pop_frame(buffer, store, max_frame_len, counts, recv) {
                Some(frame) => {
                    tracing::trace!(?frame, "writing");

                    debug_assert_eq!(self.in_flight_data_frame, InFlightData::Nothing);
                    if let Frame::Data(ref frame) = frame {
                        self.in_flight_data_frame = InFlightData::DataFrame(frame.payload().stream);
                    }
                    dst.buffer(frame).expect("invalid frame");

                    // Ensure the codec is ready to try the loop again.
                    ready!(dst.poll_ready(cx))?;

                    // Because, always try to reclaim...
                    self.reclaim_frame(buffer, store, dst);
                }
                None => {
                    // Try to flush the codec.
                    ready!(dst.flush(cx))?;

                    // This might release a data frame...
                    if !self.reclaim_frame(buffer, store, dst) {
                        return Poll::Ready(Ok(()));
                    }

                    // No need to poll ready as poll_complete() does this for
                    // us...
                }
            }
        }
    }

    /// Tries to reclaim a pending data frame from the codec.
    ///
    /// Returns true if a frame was reclaimed.
    ///
    /// When a data frame is written to the codec, it may not be written in its
    /// entirety (large chunks are split up into potentially many data frames).
    /// In this case, the stream needs to be reprioritized.
    fn reclaim_frame<T, B>(
        &mut self,
        buffer: &mut Buffer<Frame<B>>,
        store: &mut Store,
        dst: &mut Codec<T, Prioritized<B>>,
    ) -> bool
    where
        B: Buf,
    {
        let _span = tracing::trace_span!("try_reclaim_frame");

        // First check if there are any data chunks to take back
        if let Some(frame) = dst.take_last_data_frame() {
            self.reclaim_frame_inner(buffer, store, frame)
        } else {
            false
        }
    }

    fn reclaim_frame_inner<B>(
        &mut self,
        buffer: &mut Buffer<Frame<B>>,
        store: &mut Store,
        frame: frame::Data<Prioritized<B>>,
    ) -> bool
    where
        B: Buf,
    {
        tracing::trace!(
            ?frame,
            sz = frame.payload().inner.get_ref().remaining(),
            "reclaimed"
        );

        let mut eos = false;
        let key = frame.payload().stream;

        match mem::replace(&mut self.in_flight_data_frame, InFlightData::Nothing) {
            InFlightData::Nothing => panic!("wasn't expecting a frame to reclaim"),
            InFlightData::Drop => {
                tracing::trace!("not reclaiming frame for cancelled stream");
                return false;
            }
            InFlightData::DataFrame(k) => {
                debug_assert_eq!(k, key);
            }
        }

        let mut frame = frame.map(|prioritized| {
            // TODO: Ensure fully written
            eos = prioritized.end_of_stream;
            prioritized.inner.into_inner()
        });

        if frame.payload().has_remaining() {
            let mut stream = store.resolve(key);

            if eos {
                frame.set_end_stream(true);
            }

            self.push_back_frame(frame.into(), buffer, &mut stream);

            return true;
        }

        false
    }

    /// Push the frame to the front of the stream's deque, scheduling the
    /// stream if needed.
    fn push_back_frame<B>(
        &mut self,
        frame: Frame<B>,
        buffer: &mut Buffer<Frame<B>>,
        stream: &mut store::Ptr,
    ) {
        // Push the frame to the front of the stream's deque
        stream.pending_send.push_front(buffer, frame);

        // If needed, schedule the sender
        if stream.send_flow.available() > 0 {
            debug_assert!(!stream.pending_send.is_empty());
            self.push_stream(stream);
        }
    }

    pub fn clear_queue<B>(&mut self, buffer: &mut Buffer<Frame<B>>, stream: &mut store::Ptr) {
        let _span = tracing::trace_span!("clear_queue", ?stream.id);

        // TODO: make this more efficient?
        while let Some(_frame) = stream.pending_send.pop_front(buffer) {
            tracing::trace!(?_frame, "dropping");
        }

        stream.buffered_send_data = 0;
        stream.requested_send_capacity = 0;
        // Untra: such a stream is closed by `close_unsent`.
        debug_assert!(!stream.is_headers_pending);
        if let InFlightData::DataFrame(key) = self.in_flight_data_frame {
            if stream.key() == key {
                // This stream could get cleaned up now - don't allow the buffered frame to get reclaimed.
                self.in_flight_data_frame = InFlightData::Drop;
            }
        }
    }

    /// Untra: closes a stream whose HEADERS frame is not written: it leaves
    /// every queue and gives its capacity back.
    pub fn close_unsent(&mut self, stream: &mut store::Ptr, counts: &mut Counts) {
        let level = self.level_of(stream);
        self.pending_open[level].remove(stream);
        stream.is_headers_pending = false;
        stream.closed_unsent = true;
        self.take_out(stream, counts);
    }

    /// Untra: the client resets a stream whose HEADERS frame is written:
    /// Chromium `SpdySession::ResetStreamIterator` (spdy_session.cc:1879).
    /// RST_STREAM goes to the end of the stream's level and is not bound to
    /// the stream (`EnqueueResetStreamFrame`); the stream is closed at once,
    /// none of its waiting frames is written.
    pub fn reset_written(
        &mut self,
        reason: Reason,
        stream: &mut store::Ptr,
        counts: &mut Counts,
        task: &mut Option<Waker>,
    ) {
        let level = self.level_of(stream);
        self.queue.enqueue(level, Write::Reset(stream.id, reason));
        if self.in_flight_data_frame == InFlightData::DataFrame(stream.key()) {
            // The rest of the frame is not to be reclaimed.
            self.in_flight_data_frame = InFlightData::Drop;
        }
        self.take_out(stream, counts);
        if let Some(task) = task.take() {
            task.wake();
        }
    }

    /// Untra: RST_STREAM of the client for a stream that is not active, on
    /// IDLE: `SpdySession::OnStreamError` (spdy_session.cc:2837). No stream is
    /// created and no ID is used up.
    pub fn reset_inactive(&mut self, id: StreamId, reason: Reason, task: &mut Option<Waker>) {
        self.queue.enqueue(write_queue::IDLE, Write::Reset(id, reason));
        if let Some(task) = task.take() {
            task.wake();
        }
    }

    /// Untra: a closed stream leaves the queues, its frames are dropped, and
    /// it gives its capacity back.
    fn take_out(&mut self, stream: &mut store::Ptr, counts: &mut Counts) {
        if mem::take(&mut stream.is_pending_send) {
            self.queue.remove_stream(stream.key());
        }
        self.pending_capacity.remove(stream);
        self.unsent_frames
            .push(mem::replace(&mut stream.pending_send, buffer::Deque::new()));
        stream.buffered_send_data = 0;
        stream.requested_send_capacity = 0;
        self.reclaim_all_capacity(stream, counts);
    }

    /// Untra: the frames `take_out` has left in the buffer, which is not at
    /// hand when a stream handle is dropped.
    pub fn drop_unsent_frames<B>(&mut self, buffer: &mut Buffer<Frame<B>>) {
        for mut frames in self.unsent_frames.drain(..) {
            while frames.pop_front(buffer).is_some() {}
        }
    }

    pub fn clear_pending_send(&mut self, store: &mut Store, counts: &mut Counts) {
        for key in self.queue.drain_streams() {
            let mut stream = store.resolve(key);
            stream.is_pending_send = false;
            let is_pending_reset = stream.is_pending_reset_expiration();
            if let Some(reason) = stream.state.get_scheduled_reset() {
                stream.set_reset(reason, Initiator::Library);
            }
            counts.transition_after(stream, is_pending_reset);
        }
    }

    pub fn clear_pending_open(&mut self, store: &mut Store, counts: &mut Counts) {
        for queue in self.pending_open.iter_mut().rev() {
            while let Some(stream) = queue.pop(store) {
                let is_pending_reset = stream.is_pending_reset_expiration();
                counts.transition_after(stream, is_pending_reset);
            }
        }
    }

    fn pop_frame<B>(
        &mut self,
        buffer: &mut Buffer<Frame<B>>,
        store: &mut Store,
        max_len: usize,
        counts: &mut Counts,
        recv: &mut Recv,
    ) -> Option<Frame<Prioritized<B>>>
    where
        B: Buf,
    {
        let _span = tracing::trace_span!("pop_frame");

        loop {
            self.merge_window_updates(recv);
            let key = match self.queue.dequeue() {
                None => return None,
                Some(Write::Priority(frame)) => return Some(frame.into()),
                Some(Write::WindowUpdate(id, incr)) => {
                    match recv.window_update_written(id, incr, store) {
                        Some(incr) => return Some(frame::WindowUpdate::new(id, incr).into()),
                        None => continue,
                    }
                }
                Some(Write::Reset(id, reason)) => {
                    return Some(frame::Reset::new(id, reason).into());
                }
                Some(Write::Session(frame)) => return Some(frame.into()),
                Some(Write::Stream(key)) => key,
            };
            let mut stream = store.resolve(key);
            stream.is_pending_send = false;
            let _span = tracing::trace_span!("popped", ?stream.id, ?stream.state);

            // It's possible that this stream, besides having data to send,
            // is also queued to send a reset, and thus is already in the queue
            // to wait for "some time" after a reset.
            //
            // To be safe, we just always ask the stream.
            let is_pending_reset = stream.is_pending_reset_expiration();

            tracing::trace!(is_pending_reset);

            let frame = match stream.pending_send.pop_front(buffer) {
                Some(Frame::Data(mut frame)) => {
                    // Untra: queued before the stream's ID changed
                    // (`wire_stream`).
                    if frame.stream_id() != stream.id {
                        let eos = frame.is_end_stream();
                        frame = frame::Data::new(stream.id, frame.into_payload());
                        frame.set_end_stream(eos);
                    }
                    if let Some(reason) = stream.state.get_scheduled_reset() {
                        // If a reset is scheduled due to cancellation or
                        // an error, discard buffered DATA and let the `None`
                        // arm emit the RST_STREAM on the next iteration.
                        //
                        // NO_ERROR is excluded. Per RFC 9113 §8.1, a NO_ERROR
                        // stream reset may only be sent after a complete
                        // response, which requires sending all queued DATA.
                        if reason != Reason::NO_ERROR {
                            stream.pending_send.push_front(buffer, frame.into());
                            self.clear_queue(buffer, &mut stream);
                            self.reclaim_all_capacity(&mut stream, counts);
                            self.push_stream(&mut stream);
                            continue;
                        }
                    }

                    // Get the amount of capacity remaining for stream's
                    // window.
                    let stream_capacity = stream.send_flow.available();
                    let sz = frame.payload().remaining();

                    tracing::trace!(
                        sz,
                        eos = frame.is_end_stream(),
                        window = %stream_capacity,
                        available = %stream.send_flow.available(),
                        requested = stream.requested_send_capacity,
                        buffered = stream.buffered_send_data,
                        "data frame"
                    );

                    // Zero length data frames always have capacity to
                    // be sent.
                    if sz > 0 && stream_capacity == 0 {
                        tracing::trace!("stream capacity is 0");

                        // Ensure that the stream is waiting for
                        // connection level capacity
                        //
                        // TODO: uncomment
                        // debug_assert!(stream.is_pending_send_capacity);

                        // The stream has no more capacity, this can
                        // happen if the remote reduced the stream
                        // window. In this case, we need to buffer the
                        // frame and wait for a window update...
                        stream.pending_send.push_front(buffer, frame.into());

                        continue;
                    }

                    // Only send up to the max frame length
                    let len = cmp::min(sz, max_len);

                    // Only send up to the stream's window capacity
                    let len =
                        cmp::min(len, stream_capacity.as_size() as usize) as WindowSize;

                    // There *must* be be enough connection level
                    // capacity at this point.
                    debug_assert!(len <= self.flow.window_size());

                    // Check if the stream level window the peer knows is available. In some
                    // scenarios, maybe the window we know is available but the window which
                    // peer knows is not.
                    if len > 0 && len > stream.send_flow.window_size() {
                        stream.pending_send.push_front(buffer, frame.into());
                        continue;
                    }

                    // Untra: `CreateDataBuffer` queues the PING before the
                    // DATA frame with a payload is.
                    let ping = if len > 0 { self.take_preface_ping() } else { None };
                    if let Some(ping) = ping {
                        stream.pending_send.push_front(buffer, frame.into());
                        stream.is_pending_send = true;
                        self.queue.put_back(self.level_of(&stream), stream.key());
                        self.queue.put_ahead(ping);
                        continue;
                    }

                    tracing::trace!(len, "sending data frame");

                    // Update the flow control
                    {
                        let _span = tracing::trace_span!("updating stream flow");

                        stream.send_data(len, self.max_buffer_size);

                        // Assign the capacity back to the connection that
                        // was just consumed from the stream in the previous
                        // line.
                        // TODO: proper error handling
                        let _res = self.flow.assign_capacity(len);
                        debug_assert!(_res.is_ok());
                    }

                    let (eos, len) = {
                        let _span = tracing::trace_span!("updating connection flow");

                        // TODO: proper error handling
                        let _res = self.flow.send_data(len);
                        debug_assert!(_res.is_ok());

                        // Wrap the frame's data payload to ensure that the
                        // correct amount of data gets written.

                        let eos = frame.is_end_stream();
                        let len = len as usize;

                        if frame.payload().remaining() > len {
                            frame.set_end_stream(false);
                        }
                        (eos, len)
                    };

                    Frame::Data(frame.map(|buf| Prioritized {
                        inner: buf.take(len),
                        end_of_stream: eos,
                        stream: stream.key(),
                    }))
                }
                Some(Frame::PushPromise(pp)) => {
                    let mut pushed =
                        stream.store_mut().find_mut(&pp.promised_id()).unwrap();
                    pushed.is_pending_push = false;
                    // Transition stream from pending_push to pending_open
                    // if possible
                    if !pushed.pending_send.is_empty() {
                        if counts.can_inc_num_send_streams() {
                            counts.inc_num_send_streams(&mut pushed);
                            self.push_stream(&mut pushed);
                        } else {
                            self.queue_open(&mut pushed);
                        }
                    }
                    Frame::PushPromise(pp)
                }
                // Untra: the stream becomes active when its HEADERS
                // frame is written (Chromium `SpdySession::DoWrite` →
                // `ActivateCreatedStream`, then `CreateHeaders` →
                // `OnStreamCreation` with the current priority).
                Some(Frame::Headers(mut frame)) => {
                    let first = mem::replace(&mut stream.is_headers_pending, false);
                    if first {
                        Self::wire_stream(&mut stream);
                        // Untra: `CreateHeaders` is called when its turn to be
                        // written comes: the PING goes after HEADERS.
                        if let Some(ping) = self.take_preface_ping() {
                            self.queue_session_frame(ping);
                        }
                    }
                    if frame.stream_id() != stream.id {
                        let dep = self
                            .headers_stream_dependency
                            .filter(|_| first && stream.priority.is_none());
                        frame = renumber_headers(frame, stream.id, dep);
                    }
                    if let Some(p) = stream
                        .priority
                        .filter(|_| !self.dependencies.contains(stream.id))
                    {
                        self.purge_closed_dependencies(stream.store_mut());
                        // `set_stream_dependency` replaces the flags
                        // (upstream sets END_STREAM after it).
                        let eos = frame.is_end_stream();
                        frame.set_stream_dependency(
                            self.dependencies.on_creation(stream.id, p),
                        );
                        if eos {
                            frame.set_end_stream();
                        }
                    }
                    Frame::Headers(frame)
                }
                Some(frame) => frame.map(|_| {
                    unreachable!(
                        "Frame::map closure will only be called \
                         on DATA frames."
                    )
                }),
                None => {
                    if let Some(reason) = stream.state.get_scheduled_reset() {
                        stream.set_reset(reason, Initiator::Library);

                        let frame = frame::Reset::new(stream.id, reason);
                        Frame::Reset(frame)
                    } else {
                        // If the stream receives a RESET from the peer, it may have
                        // had data buffered to be sent, but all the frames are cleared
                        // in clear_queue(). Instead of doing O(N) traversal through queue
                        // to remove, lets just ignore the stream here.
                        tracing::trace!("removing dangling stream from pending_send");
                        // Since this should only happen as a consequence of `clear_queue`,
                        // we must be in a closed state of some kind.
                        debug_assert!(stream.state.is_closed());
                        counts.transition_after(stream, is_pending_reset);
                        continue;
                    }
                }
            };

            tracing::trace!("pop_frame; frame={:?}", frame);

            if cfg!(debug_assertions) && stream.state.is_idle() {
                debug_assert!(stream.id > self.last_opened_id);
                self.last_opened_id = stream.id;
            }

            if !stream.pending_send.is_empty() || stream.state.is_scheduled_reset() {
                // TODO: Only requeue the sender IF it is ready to send
                // the next frame. i.e. don't requeue it if the next
                // frame is a data frame and the stream does not have
                // any more capacity.
                self.push_stream(&mut stream);
            }

            counts.transition_after(stream, is_pending_reset);

            return Some(frame);
        }
    }

    fn pop_pending_open<'s>(
        &mut self,
        store: &'s mut Store,
        counts: &mut Counts,
    ) -> Option<store::Ptr<'s>> {
        tracing::trace!("schedule_pending_open");
        // check for any pending open streams
        if counts.can_inc_num_send_streams() {
            // Untra: the first of the highest level
            // (`GetNextPendingStreamRequest`, spdy_session.cc:1805).
            let queue = self.pending_open.iter_mut().rev().find(|q| !q.is_empty());
            if let Some(mut stream) = queue.and_then(|q| q.pop(store)) {
                tracing::trace!("schedule_pending_open; stream={:?}", stream.id);

                counts.inc_num_send_streams(&mut stream);
                stream.notify_send();
                return Some(stream);
            }
        }

        None
    }
}

/// Untra: a HEADERS frame queued before the stream's ID changed
/// (`Prioritize::wire_stream`); `dep` is the dependency it was created with.
fn renumber_headers(
    frame: frame::Headers,
    id: StreamId,
    dep: Option<StreamDependency>,
) -> frame::Headers {
    let eos = frame.is_end_stream();
    let (pseudo, fields) = frame.into_parts();
    let mut frame = frame::Headers::new(id, pseudo, fields);
    // `set_stream_dependency` replaces the flags.
    if let Some(dep) = dep {
        frame.set_stream_dependency(dep);
    }
    if eos {
        frame.set_end_stream();
    }
    frame
}

// ===== impl Prioritized =====

impl<B> Buf for Prioritized<B>
where
    B: Buf,
{
    fn remaining(&self) -> usize {
        self.inner.remaining()
    }

    fn chunk(&self) -> &[u8] {
        self.inner.chunk()
    }

    fn chunks_vectored<'a>(&'a self, dst: &mut [std::io::IoSlice<'a>]) -> usize {
        self.inner.chunks_vectored(dst)
    }

    fn advance(&mut self, cnt: usize) {
        self.inner.advance(cnt)
    }
}

impl<B: Buf> fmt::Debug for Prioritized<B> {
    fn fmt(&self, fmt: &mut fmt::Formatter) -> fmt::Result {
        fmt.debug_struct("Prioritized")
            .field("remaining", &self.inner.get_ref().remaining())
            .field("end_of_stream", &self.end_of_stream)
            .field("stream", &self.stream)
            .finish()
    }
}
