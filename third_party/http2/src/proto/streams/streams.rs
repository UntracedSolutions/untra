use std::{
    fmt, io,
    sync::{Arc, Weak},
    task::{Context, Poll, Waker},
};

use bytes::{Buf, Bytes};
use http::{HeaderMap, Request, Response};
use tokio::io::AsyncWrite;

use super::{
    frame::{Priorities, PseudoOrder, StreamDependency},
    recv::RecvHeaderBlockError,
    store::{self, Entry, Resolve, Store},
    sync::Mutex,
    Buffer, Config, Counts, Prioritized, Recv, Send, Stream, StreamId,
};
use crate::{
    client,
    codec::{Codec, SendError, UserError},
    ext::{PriorityHandle, Protocol, StreamPriority},
    frame::{self, Frame, Reason},
    proto,
    proto::{peer, Error, Initiator, Open, Peer, WindowSize},
    server, tracing,
};

#[derive(Debug)]
pub(crate) struct Streams<B, P>
where
    P: Peer,
{
    /// Holds most of the connection and stream related state for processing
    /// HTTP/2 frames associated with streams.
    inner: Arc<Mutex<Inner>>,

    /// This is the queue of frames to be written to the wire. This is split out
    /// to avoid requiring a `B` generic on all public API types even if `B` is
    /// not technically required.
    ///
    /// Currently, splitting this out requires a second `Arc` + `Mutex`.
    /// However, it should be possible to avoid this duplication with a little
    /// bit of unsafe code. This optimization has been postponed until it has
    /// been shown to be necessary.
    send_buffer: Arc<SendBuffer<B>>,

    _p: ::std::marker::PhantomData<P>,
}

// Like `Streams` but with a `peer::Dyn` field instead of a static `P: Peer` type parameter.
// Ensures that the methods only get one instantiation, instead of two (client and server)
#[derive(Debug)]
pub(crate) struct DynStreams<'a, B> {
    inner: &'a Mutex<Inner>,

    send_buffer: &'a SendBuffer<B>,

    peer: peer::Dyn,
}

/// Untra: a stream waiting to be opened, known to the `SendRequest` that sent
/// it. Not a reference: the stream is cancelled when the user drops its
/// handles.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingOpen(store::Key);

/// Reference to the stream state
#[derive(Debug)]
pub(crate) struct StreamRef<B> {
    opaque: OpaqueStreamRef,
    send_buffer: Arc<SendBuffer<B>>,
}

/// Reference to the stream state that hides the send data chunk generic
pub(crate) struct OpaqueStreamRef {
    inner: Arc<Mutex<Inner>>,
    key: store::Key,
}

/// Fields needed to manage state related to managing the set of streams. This
/// is mostly split out to make ownership happy.
///
/// TODO: better name
#[derive(Debug)]
struct Inner {
    /// Tracks send & recv stream concurrency.
    counts: Counts,

    /// Connection level state and performs actions on streams
    actions: Actions,

    /// Stores stream state
    store: Store,

    /// The number of stream refs to this shared state.
    refs: usize,

    /// Headers stream dependency
    headers_stream_dependency: Option<StreamDependency>,

    /// Pseudo order of the headers stream
    headers_pseudo_order: Option<PseudoOrder>,

    /// Priority of the headers stream
    priorities: Option<Priorities>,
}

/// Untra: state behind `PriorityHandle`: the latest priority set and the
/// stream it applies to.
#[derive(Debug, Default)]
pub(crate) struct PriorityLink {
    state: std::sync::Mutex<LinkState>,
}

#[derive(Debug, Default)]
struct LinkState {
    priority: Option<StreamPriority>,
    /// Untra: the store key, as the stream's ID may change until its
    /// HEADERS frame is written.
    stream: Option<(Weak<Mutex<Inner>>, store::Key)>,
}

impl PriorityLink {
    fn state(&self) -> std::sync::MutexGuard<'_, LinkState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `SpdyStream::SetPriority`. The link lock is released before the
    /// connection is locked (`send_request` takes them in the other order).
    pub(crate) fn set(&self, p: StreamPriority) {
        let stream = {
            let mut s = self.state();
            s.priority = Some(p);
            s.stream.clone()
        };
        if let Some((inner, key)) = stream {
            if let Some(inner) = inner.upgrade() {
                inner.lock().update_priority(key, p);
            }
        }
    }

    /// Binds the link to a newly opened stream; returns the priority set
    /// before, if any.
    fn bind(&self, inner: Weak<Mutex<Inner>>, key: store::Key) -> Option<StreamPriority> {
        let mut s = self.state();
        s.stream = Some((inner, key));
        s.priority
    }
}

#[derive(Debug)]
struct Actions {
    /// Manages state transitions initiated by receiving frames
    recv: Recv,

    /// Manages state transitions initiated by sending frames
    send: Send,

    /// Task that calls `poll_complete`.
    task: Option<Waker>,

    /// If the connection errors, a copy is kept for any StreamRefs.
    conn_error: Option<proto::Error>,
}

/// Contains the buffer of frames to be written to the wire.
#[derive(Debug)]
struct SendBuffer<B> {
    inner: Mutex<Buffer<Frame<B>>>,
}

// ===== impl Streams =====

impl<B, P> Streams<B, P>
where
    B: Buf,
    P: Peer,
{
    pub fn new(config: Config) -> Self {
        let peer = P::r#dyn();

        Streams {
            inner: Inner::new(peer, config),
            send_buffer: Arc::new(SendBuffer::new()),

            _p: ::std::marker::PhantomData,
        }
    }

    pub fn set_target_connection_window_size(&mut self, size: WindowSize) -> Result<(), Reason> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        me.actions
            .recv
            .set_target_connection_window(size, &mut me.actions.task)
    }

    pub fn next_incoming(&mut self) -> Option<StreamRef<B>> {
        let mut me = self.inner.lock();
        let me = &mut *me;
        me.actions.recv.next_incoming(&mut me.store).map(|key| {
            let stream = &mut me.store.resolve(key);
            tracing::trace!(
                "next_incoming; id={:?}, state={:?}",
                stream.id,
                stream.state
            );
            // TODO: ideally, OpaqueStreamRefs::new would do this, but we're holding
            // the lock, so it can't.
            me.refs += 1;

            // Pending-accepted remotely-reset streams are counted.
            if stream.state.is_remote_reset() {
                me.counts.dec_num_remote_reset_streams();
            }

            StreamRef {
                opaque: OpaqueStreamRef::new(self.inner.clone(), stream),
                send_buffer: self.send_buffer.clone(),
            }
        })
    }

    pub fn send_pending_refusal<T>(
        &mut self,
        cx: &mut Context,
        dst: &mut Codec<T, Prioritized<B>>,
    ) -> Poll<io::Result<()>>
    where
        T: AsyncWrite + Unpin,
    {
        let mut me = self.inner.lock();
        let me = &mut *me;
        me.actions.recv.send_pending_refusal(cx, dst)
    }

    pub fn clear_expired_reset_streams(&mut self) {
        let mut me = self.inner.lock();
        let me = &mut *me;
        me.actions
            .recv
            .clear_expired_reset_streams(&mut me.store, &mut me.counts);
    }

    pub fn poll_complete<T>(
        &mut self,
        cx: &mut Context,
        dst: &mut Codec<T, Prioritized<B>>,
    ) -> Poll<io::Result<()>>
    where
        T: AsyncWrite + Unpin,
    {
        let mut me = self.inner.lock();
        me.poll_complete(&self.send_buffer, cx, dst)
    }

    pub fn apply_remote_settings(
        &mut self,
        frame: &frame::Settings,
        is_initial: bool,
    ) -> Result<(), Error> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        me.counts.apply_remote_settings(frame, is_initial);

        me.actions.send.apply_remote_settings(
            frame,
            send_buffer,
            &mut me.store,
            &mut me.counts,
            &mut me.actions.task,
        )
    }

    pub fn apply_local_settings(&mut self, frame: &frame::Settings) -> Result<(), Error> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        me.actions.recv.apply_local_settings(frame, &mut me.store)
    }

    pub fn send_request(
        &mut self,
        mut request: Request<()>,
        end_of_stream: bool,
        pending: Option<PendingOpen>,
    ) -> Result<(StreamRef<B>, bool), SendError> {
        use http::Method;

        use super::stream::ContentLength;

        let protocol = request.extensions_mut().remove::<Protocol>();
        let stream_priority = request.extensions_mut().remove::<StreamPriority>();
        let priority_handle = request.extensions_mut().remove::<PriorityHandle>();

        // Clear before taking lock, incase extensions contain a StreamRef.
        request.extensions_mut().clear();

        // TODO: There is a hazard with assigning a stream ID before the
        // prioritize layer. If prioritization reorders new streams, this
        // implicitly closes the earlier stream IDs.
        //
        // See: hyperium/h2#11
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        me.actions.ensure_no_conn_error()?;
        me.actions.send.ensure_next_stream_id()?;

        // The `pending` argument is provided by the `Client`, and holds
        // a store `Key` of a `Stream` that may have been not been opened
        // yet. Untra: a cancelled one is not in the store any more.
        //
        // If that stream is still pending, the Client isn't allowed to
        // queue up another pending stream. They should use `poll_ready`.
        if let Some(PendingOpen(key)) = pending {
            if me
                .store
                .find_by_key(key)
                .map_or(false, |s| s.is_pending_open)
            {
                return Err(UserError::Rejected.into());
            }
        }

        if me.counts.peer().is_server() {
            // Servers cannot open streams. PushPromise must first be reserved.
            return Err(UserError::UnexpectedFrameType.into());
        }

        // Untra: taken (`Send::open`) once the request is queued; a rejected
        // one leaves no gap in the IDs.
        let stream_id = me.actions.send.ensure_next_stream_id()?;

        let mut stream = Stream::new(
            stream_id,
            me.actions.send.init_window_sz(),
            me.actions.recv.init_window_sz(),
        );

        if *request.method() == Method::HEAD {
            stream.content_length = ContentLength::Head;
        }

        // Priorities frame check before sending the request.
        if let Some(priorities) = &me.priorities {
            let next_id = priorities
                .max_stream_id()
                .next_id()
                .map_err(|_| SendError::User(UserError::OverflowedStreamId))?;

            if next_id > stream_id {
                return Err(SendError::User(UserError::OverflowedStreamId));
            }
        }

        // Untra: a per-request priority puts the stream in the dependency
        // graph when its HEADERS frame is written, which then takes its
        // dependency from it (`Prioritize::pop_frame`).
        stream.priority = stream_priority;
        let stream_dependency = match stream_priority {
            Some(_) => None,
            None => me.headers_stream_dependency,
        };

        // Convert the message
        let headers = client::Peer::convert_send_message(
            stream_id,
            request,
            protocol,
            end_of_stream,
            me.headers_pseudo_order.clone(),
            stream_dependency,
        )?;

        let mut stream = me.store.insert(stream.id, stream);

        // Untra: a priority set through the handle before the request is
        // sent is the one of its HEADERS (Chromium `SpdyStream::SetPriority`
        // before the stream is active).
        if let Some(h) = priority_handle.filter(|_| stream_priority.is_some()) {
            if let Some(p) = h.link().bind(Arc::downgrade(&self.inner), stream.key()) {
                stream.priority = Some(p);
            }
        }

        let sent = me.actions.send.send_priority_and_headers(
            me.priorities.clone(),
            headers,
            send_buffer,
            &mut stream,
            &mut me.counts,
            &mut me.actions.task,
        );

        // send_headers can return a UserError, if it does,
        // we should forget about this stream.
        if let Err(err) = sent {
            stream.unlink();
            stream.remove();
            return Err(err.into());
        }
        me.actions.send.open()?;

        // Given that the stream has been initialized, it should not be in the
        // closed state.
        debug_assert!(!stream.state.is_closed());

        // TODO: ideally, OpaqueStreamRefs::new would do this, but we're holding
        // the lock, so it can't.
        me.refs += 1;

        let is_full = me.counts.next_send_stream_will_reach_capacity();
        Ok((
            StreamRef {
                opaque: OpaqueStreamRef::new(self.inner.clone(), &mut stream),
                send_buffer: self.send_buffer.clone(),
            },
            is_full,
        ))
    }

    pub(crate) fn is_extended_connect_protocol_enabled(&self) -> bool {
        self.inner
            .lock()
            .actions
            .send
            .is_extended_connect_protocol_enabled()
    }

    pub fn current_max_send_streams(&self) -> usize {
        let me = self.inner.lock();
        me.counts.max_send_streams()
    }

    pub fn current_max_recv_streams(&self) -> usize {
        let me = self.inner.lock();
        me.counts.max_recv_streams()
    }
}

impl<B> DynStreams<'_, B> {
    pub fn is_buffer_empty(&self) -> bool {
        self.send_buffer.is_empty()
    }

    pub fn is_server(&self) -> bool {
        self.peer.is_server()
    }

    pub fn recv_headers(&mut self, frame: frame::Headers) -> Result<(), Error> {
        let mut me = self.inner.lock();

        me.recv_headers(self.send_buffer, frame)
    }

    pub fn recv_data(&mut self, frame: frame::Data) -> Result<(), Error> {
        let mut me = self.inner.lock();
        me.recv_data(self.peer, self.send_buffer, frame)
    }

    pub fn recv_reset(&mut self, frame: frame::Reset) -> Result<(), Error> {
        let mut me = self.inner.lock();

        me.recv_reset(self.send_buffer, frame)
    }

    /// Notify all streams that a connection-level error happened.
    pub fn handle_error(&mut self, err: proto::Error) -> StreamId {
        let mut me = self.inner.lock();
        me.handle_error(self.send_buffer, err)
    }

    pub fn recv_go_away(&mut self, frame: &frame::GoAway) -> Result<(), Error> {
        let mut me = self.inner.lock();
        me.recv_go_away(self.send_buffer, frame)
    }

    pub fn last_processed_id(&self) -> StreamId {
        self.inner.lock().actions.recv.last_processed_id()
    }

    /// Untra: see `PrefacePing::recv_ack`.
    pub fn recv_preface_ping_ack(&mut self) -> bool {
        self.inner.lock().actions.send.recv_preface_ping_ack()
    }

    pub fn recv_window_update(&mut self, frame: frame::WindowUpdate) -> Result<(), Error> {
        let mut me = self.inner.lock();
        me.recv_window_update(self.send_buffer, frame)
    }

    pub fn recv_push_promise(&mut self, frame: frame::PushPromise) -> Result<(), Error> {
        let mut me = self.inner.lock();
        me.recv_push_promise(self.send_buffer, frame)
    }

    pub fn recv_eof(&mut self, clear_pending_accept: bool) -> Result<(), ()> {
        let mut me = self.inner.lock();
        me.recv_eof(self.send_buffer, clear_pending_accept)
    }

    pub fn send_reset(
        &mut self,
        id: StreamId,
        reason: Reason,
    ) -> Result<(), crate::proto::error::GoAway> {
        let mut me = self.inner.lock();
        me.send_reset(self.send_buffer, id, reason)
    }

    pub fn send_go_away(&mut self, last_processed_id: StreamId) {
        let mut me = self.inner.lock();
        me.actions.recv.go_away(last_processed_id);
    }
}

impl Inner {
    /// Untra: whether `id` is not in `active_streams_` of Chromium: the client
    /// has not written its HEADERS frame (a stream may wait for the ID), the
    /// stream is closed, or the server has not opened it. Chromium ignores
    /// the frames of such a stream (spdy_session.cc:2890, :3007, :3148,
    /// :3193). Always false for the server.
    fn is_inactive(&mut self, id: StreamId) -> bool {
        if self.counts.peer().is_server() || id.is_zero() {
            return false;
        }
        match self.store.find_mut(&id) {
            Some(stream) => stream.is_headers_pending || stream.is_closed(),
            None => true,
        }
    }

    /// Untra: `PriorityHandle::set` of stream `id`; a stream gone from the
    /// store is closed and is not changed.
    fn update_priority(&mut self, key: store::Key, p: StreamPriority) {
        if let Some(mut stream) = self.store.find_by_key(key) {
            self.actions
                .send
                .update_priority(&mut stream, p, &mut self.actions.task);
        }
    }

    fn new(peer: peer::Dyn, config: Config) -> Arc<Mutex<Self>> {
        let seq = super::write_queue::Seq::default();
        Arc::new(Mutex::new(Inner {
            counts: Counts::new(peer, &config),
            actions: Actions {
                recv: Recv::new(peer, &config, seq.clone()),
                send: Send::new(&config, seq),
                task: None,
                conn_error: None,
            },
            store: Store::new(),
            refs: 1,
            headers_stream_dependency: config.headers_stream_dependency,
            headers_pseudo_order: config.headers_pseudo_order,
            priorities: config.priorities,
        }))
    }

    fn recv_headers<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        frame: frame::Headers,
    ) -> Result<(), Error> {
        let id = frame.stream_id();

        // Untra: Chromium ignores frames of a stream that is not active.
        if self.is_inactive(id) {
            return Ok(());
        }

        // A stream cannot depend on itself. An endpoint MUST treat this as a
        // stream error (Section 5.4.2) of type `PROTOCOL_ERROR`.
        //
        // Untra: the server only, see `Headers::depends_on_itself`.
        if self.counts.peer().is_server() && frame.depends_on_itself() {
            proto_err!(stream: "invalid HEADERS dependency ID");
            return Err(Error::library_reset(id, Reason::PROTOCOL_ERROR));
        }

        // The GOAWAY process has begun. All streams with a greater ID than
        // specified as part of GOAWAY should be ignored.
        if id > self.actions.recv.max_stream_id() {
            tracing::trace!(
                "id ({:?}) > max_stream_id ({:?}), ignoring HEADERS",
                id,
                self.actions.recv.max_stream_id()
            );
            return Ok(());
        }

        let key = match self.store.find_entry(id) {
            Entry::Occupied(e) => e.key(),
            Entry::Vacant(e) => {
                // Untra: only the server gets here, see `is_inactive`.
                match self
                    .actions
                    .recv
                    .open(id, Open::Headers, &mut self.counts)?
                {
                    Some(stream_id) => {
                        let stream = Stream::new(
                            stream_id,
                            self.actions.send.init_window_sz(),
                            self.actions.recv.init_window_sz(),
                        );

                        e.insert(stream)
                    }
                    None => return Ok(()),
                }
            }
        };

        let stream = self.store.resolve(key);

        if stream.is_pending_open {
            proto_err!(conn: "recv_headers: received frame on idle stream {:?}", id);
            return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
        }

        if stream.state.is_local_error() {
            // Locally reset streams must ignore frames "for some time".
            // This is because the remote may have sent trailers before
            // receiving the RST_STREAM frame.
            tracing::trace!("recv_headers; ignoring trailers on {:?}", stream.id);
            return Ok(());
        }

        let actions = &mut self.actions;
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        self.counts.transition(stream, |counts, stream| {
           tracing::trace!(
                "recv_headers; stream={:?}; state={:?}",
                stream.id,
                stream.state
            );

            let res = if stream.state.is_recv_headers() {
                match actions.recv.recv_headers(frame, stream, counts) {
                    Ok(()) => Ok(()),
                    Err(RecvHeaderBlockError::Oversize(resp)) => {
                        if let Some(resp) = resp {
                            let sent = actions.send.send_headers(
                                resp, send_buffer, stream, counts, &mut actions.task);
                            debug_assert!(sent.is_ok(), "oversize response should not fail");

                            actions.send.schedule_implicit_reset(
                                stream,
                                Reason::PROTOCOL_ERROR,
                                counts,
                                &mut actions.task);

                            actions.recv.enqueue_reset_expiration(stream, counts);

                            Ok(())
                        } else {
                            Err(Error::library_reset(stream.id, Reason::PROTOCOL_ERROR))
                        }
                    },
                    Err(RecvHeaderBlockError::State(err)) => Err(err),
                }
            } else {
                if !frame.is_end_stream() {
                    // Receiving trailers that don't set EOS is a "malformed"
                    // message. Malformed messages are a stream error.
                    proto_err!(stream: "recv_headers: trailers frame was not EOS; stream={:?}", stream.id);
                    return Err(Error::library_reset(stream.id, Reason::PROTOCOL_ERROR));
                }

                actions.recv.recv_trailers(frame, stream, counts.peer().is_server())
            };

            actions.reset_on_recv_stream_err(send_buffer, stream, counts, res)
        })
    }

    fn recv_data<B>(
        &mut self,
        peer: peer::Dyn,
        send_buffer: &SendBuffer<B>,
        frame: frame::Data,
    ) -> Result<(), Error> {
        let id = frame.stream_id();

        // Untra: Chromium counts the DATA of a stream that is not active
        // against the session window and drops it (`OnStreamFrameData`).
        if self.is_inactive(id) {
            let sz = frame.flow_controlled_len();
            assert!(sz <= super::MAX_WINDOW_SIZE as usize);
            return self.actions.recv.ignore_data(sz as WindowSize);
        }

        let stream = match self.store.find_mut(&id) {
            Some(stream) => stream,
            None => {
                // The GOAWAY process has begun. All streams with a greater ID
                // than specified as part of GOAWAY should be ignored.
                if id > self.actions.recv.max_stream_id() {
                    tracing::trace!(
                        "id ({:?}) > max_stream_id ({:?}), ignoring DATA",
                        id,
                        self.actions.recv.max_stream_id()
                    );

                    // We still need to account for connection-level flow control.
                    let sz = frame.flow_controlled_len();
                    assert!(sz <= super::MAX_WINDOW_SIZE as usize);
                    let sz = sz as WindowSize;
                    self.actions.recv.ignore_data(sz)?;

                    return Ok(());
                }

                if self.actions.may_have_forgotten_stream(peer, id) {
                    tracing::debug!("recv_data for old stream={:?}, sending STREAM_CLOSED", id,);

                    let sz = frame.flow_controlled_len();
                    // This should have been enforced at the codec::FramedRead layer, so
                    // this is just a sanity check.
                    assert!(sz <= super::MAX_WINDOW_SIZE as usize);
                    let sz = sz as WindowSize;
                    self.actions.recv.ignore_data(sz)?;

                    return Err(Error::library_reset(id, Reason::STREAM_CLOSED));
                }

                proto_err!(conn: "recv_data: stream not found; id={:?}", id);
                return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
            }
        };

        let actions = &mut self.actions;
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        self.counts.transition(stream, |counts, stream| {
            let sz = frame.flow_controlled_len();
            let res = actions.recv.recv_data(frame, stream, peer.is_server());

            // Any stream error after receiving a DATA frame means
            // we won't give the data to the user, and so they can't
            // release the capacity. We do it automatically.
            if let Err(Error::Reset(..)) = res {
                actions
                    .recv
                    .release_connection_capacity(sz as WindowSize, &mut None);
            }
            actions.reset_on_recv_stream_err(send_buffer, stream, counts, res)
        })
    }

    fn recv_reset<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        frame: frame::Reset,
    ) -> Result<(), Error> {
        let id = frame.stream_id();

        if id.is_zero() {
            proto_err!(conn: "recv_reset: invalid stream ID 0");
            return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
        }

        // Untra: Chromium ignores frames of a stream that is not active.
        if self.is_inactive(id) {
            return Ok(());
        }

        // Untra: it ends the session of the client with all its streams
        // (`SpdySession::OnRstStream`, spdy_session.cc:2927).
        if frame.reason() == Reason::HTTP_1_1_REQUIRED && !self.counts.peer().is_server() {
            return Err(Error::remote_go_away(Bytes::new(), frame.reason()));
        }

        // The GOAWAY process has begun. All streams with a greater ID than
        // specified as part of GOAWAY should be ignored.
        if id > self.actions.recv.max_stream_id() {
            tracing::trace!(
                "id ({:?}) > max_stream_id ({:?}), ignoring RST_STREAM",
                id,
                self.actions.recv.max_stream_id()
            );
            return Ok(());
        }

        let stream = match self.store.find_mut(&id) {
            Some(stream) => stream,
            None => {
                // TODO: Are there other error cases?
                self.actions
                    .ensure_not_idle(self.counts.peer(), id)
                    .map_err(Error::library_go_away)?;

                return Ok(());
            }
        };

        if stream.is_pending_open {
            proto_err!(conn: "recv_reset: received frame on idle stream {:?}", id);
            return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
        }

        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        let actions = &mut self.actions;

        self.counts.transition(stream, |counts, stream| {
            actions.recv.recv_reset(frame, stream, counts)?;
            actions.send.handle_error(send_buffer, stream, counts);
            assert!(stream.state.is_closed());
            Ok(())
        })
    }

    fn recv_window_update<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        frame: frame::WindowUpdate,
    ) -> Result<(), Error> {
        let id = frame.stream_id();

        // Untra: Chromium ignores frames of a stream that is not active, with
        // any increment.
        if self.is_inactive(id) {
            return Ok(());
        }

        // Untra: for the server it is an error of the connection, as in the
        // decoder of upstream; for the client, `SpdySession::OnWindowUpdate`.
        if frame.size_increment() == 0 && (id.is_zero() || self.counts.peer().is_server()) {
            proto_err!(conn: "recv_window_update: increment of 0; stream={:?}", id);
            return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
        }

        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        if id.is_zero() {
            self.actions
                .send
                .recv_connection_window_update(frame, &mut self.store, &mut self.counts)
                .map_err(Error::library_go_away)?;
        } else {
            // The remote may send window updates for streams that the local now
            // considers closed. It's ok...
            if let Some(stream) = self.store.find_mut(&id) {
                if stream.is_pending_open {
                    proto_err!(conn: "recv_window_update: received frame on idle stream {:?}", id);
                    return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
                }

                // Untra: a stream reset here is closed at once and gives its
                // slot back.
                let actions = &mut self.actions;
                return self.counts.transition(stream, |counts, stream| {
                    let res = actions
                        .send
                        .recv_stream_window_update(
                            frame.size_increment(),
                            send_buffer,
                            stream,
                            counts,
                            &mut actions.task,
                        )
                        .map_err(|reason| Error::library_reset(id, reason));

                    actions.reset_on_recv_stream_err(send_buffer, stream, counts, res)
                });
            } else {
                self.actions
                    .ensure_not_idle(self.counts.peer(), id)
                    .map_err(Error::library_go_away)?;
            }
        }

        Ok(())
    }

    fn handle_error<B>(&mut self, send_buffer: &SendBuffer<B>, err: proto::Error) -> StreamId {
        let actions = &mut self.actions;
        let counts = &mut self.counts;
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        let last_processed_id = actions.recv.last_processed_id();

        if !counts.peer().is_server() {
            actions.recv.start_draining();
        }

        self.store.for_each(|stream| {
            counts.transition(stream, |counts, stream| {
                actions.recv.handle_error(&err, &mut *stream);
                actions.send.handle_error(send_buffer, stream, counts);
            })
        });
        actions.send.drop_unsent_frames(send_buffer);

        actions.conn_error = Some(err);

        last_processed_id
    }

    fn recv_go_away<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        frame: &frame::GoAway,
    ) -> Result<(), Error> {
        let actions = &mut self.actions;
        let counts = &mut self.counts;
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        let last_stream_id = frame.last_stream_id();

        actions
            .send
            .recv_go_away(last_stream_id, counts.peer().is_server())?;

        let err = Error::remote_go_away(frame.debug_data().clone(), frame.reason());

        let peer = counts.peer();
        self.store.for_each(|stream| {
            // Untra: Chromium `SpdySession::StartGoingAway` closes every
            // stream whose HEADERS frame is not written as well.
            if stream.is_headers_pending
                || (stream.id > last_stream_id && peer.is_local_init(stream.id))
            {
                counts.transition(stream, |counts, stream| {
                    actions.recv.handle_error(&err, &mut *stream);
                    actions.send.handle_error(send_buffer, stream, counts);
                })
            }
        });

        actions.conn_error = Some(err);

        Ok(())
    }

    fn recv_push_promise<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        frame: frame::PushPromise,
    ) -> Result<(), Error> {
        let id = frame.stream_id();
        let promised_id = frame.promised_id();

        // First, ensure that the initiating stream is still in a valid state.
        let parent_key = match self.store.find_mut(&id) {
            Some(stream) => {
                // The GOAWAY process has begun. All streams with a greater ID
                // than specified as part of GOAWAY should be ignored.
                if id > self.actions.recv.max_stream_id() {
                    tracing::trace!(
                        "id ({:?}) > max_stream_id ({:?}), ignoring PUSH_PROMISE",
                        id,
                        self.actions.recv.max_stream_id()
                    );
                    return Ok(());
                }

                // The stream must be receive open
                if !stream.state.ensure_recv_open()? {
                    proto_err!(conn: "recv_push_promise: initiating stream is not opened");
                    return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
                }

                stream.key()
            }
            None => {
                proto_err!(conn: "recv_push_promise: initiating stream is in an invalid state");
                return Err(Error::library_go_away(Reason::PROTOCOL_ERROR));
            }
        };

        // TODO: Streams in the reserved states do not count towards the concurrency
        // limit. However, it seems like there should be a cap otherwise this
        // could grow in memory indefinitely.

        // Ensure that we can reserve streams
        self.actions.recv.ensure_can_reserve()?;

        // Next, open the stream.
        //
        // If `None` is returned, then the stream is being refused. There is no
        // further work to be done.
        if self
            .actions
            .recv
            .open(promised_id, Open::PushPromise, &mut self.counts)?
            .is_none()
        {
            return Ok(());
        }

        // Try to handle the frame and create a corresponding key for the pushed stream
        // this requires a bit of indirection to make the borrow checker happy.
        let child_key: Option<store::Key> = {
            // Create state for the stream
            let stream = self.store.insert(promised_id, {
                Stream::new(
                    promised_id,
                    self.actions.send.init_window_sz(),
                    self.actions.recv.init_window_sz(),
                )
            });

            let actions = &mut self.actions;

            self.counts.transition(stream, |counts, stream| {
                let stream_valid = actions.recv.recv_push_promise(frame, stream);

                match stream_valid {
                    Ok(()) => Ok(Some(stream.key())),
                    _ => {
                        let mut send_buffer = send_buffer.inner.lock();
                        actions
                            .reset_on_recv_stream_err(
                                &mut *send_buffer,
                                stream,
                                counts,
                                stream_valid,
                            )
                            .map(|()| None)
                    }
                }
            })?
        };
        // If we're successful, push the headers and stream...
        if let Some(child) = child_key {
            let mut ppp = self.store[parent_key].pending_push_promises.take();
            ppp.push(&mut self.store.resolve(child));

            let parent = &mut self.store.resolve(parent_key);
            parent.pending_push_promises = ppp;
            parent.notify_push();
        };

        Ok(())
    }

    fn recv_eof<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        clear_pending_accept: bool,
    ) -> Result<(), ()> {
        let actions = &mut self.actions;
        let counts = &mut self.counts;
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        if actions.conn_error.is_none() {
            actions.conn_error = Some(
                io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "connection closed because of a broken pipe",
                )
                .into(),
            );
        }

        tracing::trace!("Streams::recv_eof");

        if !counts.peer().is_server() {
            actions.recv.start_draining();
        }

        self.store.for_each(|stream| {
            counts.transition(stream, |counts, stream| {
                actions.recv.recv_eof(stream);

                // This handles resetting send state associated with the
                // stream
                actions.send.handle_error(send_buffer, stream, counts);
            })
        });

        actions.send.drop_unsent_frames(send_buffer);

        actions.clear_queues(clear_pending_accept, &mut self.store, counts);
        Ok(())
    }

    fn poll_complete<T, B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        cx: &mut Context,
        dst: &mut Codec<T, Prioritized<B>>,
    ) -> Poll<io::Result<()>>
    where
        T: AsyncWrite + Unpin,
        B: Buf,
    {
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        // Untra: WINDOW_UPDATE frames go through the write queue with the
        // frames of the streams (Chromium `SpdyWriteQueue`).
        ready!(self.actions.send.poll_complete(
            cx,
            send_buffer,
            &mut self.store,
            &mut self.counts,
            &mut self.actions.recv,
            dst
        ))?;

        // Nothing else to do, track the task
        self.actions.task = Some(cx.waker().clone());

        Poll::Ready(Ok(()))
    }

    fn send_reset<B>(
        &mut self,
        send_buffer: &SendBuffer<B>,
        id: StreamId,
        reason: Reason,
    ) -> Result<(), crate::proto::error::GoAway> {
        // Untra: the decoder has refused a frame of a stream that is not
        // active.
        if self.is_inactive(id) {
            self.actions
                .send
                .reset_inactive(id, reason, &mut self.actions.task);
            return Ok(());
        }

        let key = match self.store.find_entry(id) {
            Entry::Occupied(e) => e.key(),
            Entry::Vacant(e) => {
                // Resetting a stream we don't know about? That could be OK...
                //
                // 1. As a server, we just received a request, but that request was bad, so we're
                //    resetting before even accepting it. This is totally fine.
                //
                // 2. The remote may have sent us a frame on new stream that it's *not* supposed to
                //    have done, and thus, we don't know the stream. In that case, sending a reset
                //    will "open" the stream in our store. Maybe that should be a connection error
                //    instead? At least for now, we need to update what our vision of the next
                //    stream is.
                if self.counts.peer().is_local_init(id) {
                    // We normally would open this stream, so update our
                    // next-send-id record.
                    self.actions.send.maybe_reset_next_stream_id(id);
                } else {
                    // We normally would recv this stream, so update our
                    // next-recv-id record.
                    self.actions.recv.maybe_reset_next_stream_id(id);
                }

                let stream = Stream::new(id, 0, 0);

                e.insert(stream)
            }
        };

        let stream = self.store.resolve(key);
        let mut send_buffer = send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;
        self.actions.send_reset(
            stream,
            reason,
            Initiator::Library,
            &mut self.counts,
            send_buffer,
        )
    }
}

impl<B> Streams<B, client::Peer>
where
    B: Buf,
{
    pub fn poll_pending_open(
        &mut self,
        cx: &Context,
        pending: Option<PendingOpen>,
    ) -> Poll<Result<(), crate::Error>> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        me.actions.ensure_no_conn_error()?;
        me.actions.send.ensure_next_stream_id()?;

        if let Some(mut stream) = pending.and_then(|p| me.store.find_by_key(p.0)) {
            tracing::trace!("poll_pending_open; stream = {:?}", stream.is_pending_open);
            if stream.is_pending_open {
                stream.wait_send(cx);
                return Poll::Pending;
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl<B, P> Streams<B, P>
where
    P: Peer,
{
    pub fn as_dyn(&self) -> DynStreams<'_, B> {
        let Self {
            inner,
            send_buffer,
            _p,
            ..
        } = self;
        DynStreams {
            inner,
            send_buffer,
            peer: P::r#dyn(),
        }
    }

    /// This function is safe to call multiple times.
    ///
    /// A `Result` is returned to avoid panicking if the mutex is poisoned.
    pub fn recv_eof(&mut self, clear_pending_accept: bool) -> Result<(), ()> {
        self.as_dyn().recv_eof(clear_pending_accept)
    }

    pub(crate) fn max_send_streams(&self) -> usize {
        self.inner.lock().counts.max_send_streams()
    }

    pub(crate) fn max_recv_streams(&self) -> usize {
        self.inner.lock().counts.max_recv_streams()
    }

    #[cfg(feature = "unstable")]
    pub fn num_active_streams(&self) -> usize {
        let me = self.inner.lock();
        me.store.num_active_streams()
    }

    /// Untra: a frame of the client's session goes to the write queue at
    /// HIGHEST (Chromium `SpdySession::EnqueueSessionWrite`); written by
    /// `poll_complete`.
    pub fn queue_session_frame(&self, frame: super::SessionFrame) {
        self.inner.lock().actions.send.queue_session_frame(frame);
    }

    /// Untra: ready when the client's session has got no answer to its PING;
    /// see `PrefacePing::poll_failed`.
    pub fn poll_ping_failed(&self, cx: &mut Context, last_read: tokio::time::Instant) -> Poll<()> {
        self.inner.lock().actions.send.poll_ping_failed(cx, last_read)
    }

    /// Untra: the client's session is to be drained: too many frames queued.
    pub fn is_write_queue_overflowed(&self) -> bool {
        let me = &mut *self.inner.lock();
        me.actions.send.is_write_queue_overflowed(&mut me.actions.recv)
    }

    pub fn has_streams(&self) -> bool {
        let me = self.inner.lock();
        me.counts.has_streams()
    }

    pub fn has_streams_or_other_references(&self) -> bool {
        let me = self.inner.lock();
        me.counts.has_streams() || me.refs > 1
    }

    #[cfg(feature = "unstable")]
    pub fn num_wired_streams(&self) -> usize {
        let me = self.inner.lock();
        me.store.num_wired_streams()
    }
}

// no derive because we don't need B and P to be Clone.
impl<B, P> Clone for Streams<B, P>
where
    P: Peer,
{
    fn clone(&self) -> Self {
        self.inner.lock().refs += 1;
        Streams {
            inner: self.inner.clone(),
            send_buffer: self.send_buffer.clone(),
            _p: ::std::marker::PhantomData,
        }
    }
}

impl<B, P> Drop for Streams<B, P>
where
    P: Peer,
{
    fn drop(&mut self) {
        let mut inner = self.inner.lock();
        inner.refs -= 1;
        if inner.refs == 1 {
            if let Some(task) = inner.actions.task.take() {
                task.wake();
            }
        }
    }
}

// ===== impl StreamRef =====

impl<B> StreamRef<B> {
    pub fn send_data(&mut self, data: B, end_stream: bool) -> Result<(), UserError>
    where
        B: Buf,
    {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let stream = me.store.resolve(self.opaque.key);
        let actions = &mut me.actions;
        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        me.counts.transition(stream, |counts, stream| {
            // Create the data frame
            let mut frame = frame::Data::new(stream.id, data);
            frame.set_end_stream(end_stream);

            // Send the data frame
            actions
                .send
                .send_data(frame, send_buffer, stream, counts, &mut actions.task)
        })
    }

    pub fn send_trailers(&mut self, trailers: HeaderMap) -> Result<(), UserError> {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let stream = me.store.resolve(self.opaque.key);
        let actions = &mut me.actions;
        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        me.counts.transition(stream, |counts, stream| {
            // Create the trailers frame
            let frame = frame::Headers::trailers(stream.id, trailers);

            // Send the trailers frame
            actions
                .send
                .send_trailers(frame, send_buffer, stream, counts, &mut actions.task)
        })
    }

    pub fn send_reset(&mut self, reason: Reason) {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let stream = me.store.resolve(self.opaque.key);
        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        match me
            .actions
            .send_reset(stream, reason, Initiator::User, &mut me.counts, send_buffer)
        {
            Ok(()) => (),
            Err(crate::proto::error::GoAway { .. }) => {
                // this should never happen, because Initiator::User resets do
                // not count toward the local limit.
                // we could perhaps make this state impossible, if we made the
                // initiator argument a generic, and so this could return
                // Infallible instead of an impossible GoAway, but oh well.
                unreachable!("Initiator::User should not error sending reset");
            }
        }
    }

    pub fn send_informational_headers(&mut self, frame: frame::Headers) -> Result<(), UserError> {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let stream = me.store.resolve(self.opaque.key);
        let actions = &mut me.actions;
        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        me.counts.transition(stream, |counts, stream| {
            // For informational responses (1xx), we need to send headers without
            // changing the stream state. This allows multiple informational responses
            // to be sent before the final response.

            // Validate that this is actually an informational response
            debug_assert!(
                frame.is_informational(),
                "Frame must be informational after conversion from informational response"
            );

            // Ensure the frame is not marked as end_stream for informational responses
            if frame.is_end_stream() {
                return Err(UserError::UnexpectedFrameType);
            }

            // Send the interim informational headers directly to the buffer without state changes
            // This bypasses the normal send_headers flow that would transition the stream state
            actions.send.send_interim_informational_headers(
                frame,
                send_buffer,
                stream,
                counts,
                &mut actions.task,
            )
        })
    }

    pub fn send_response(
        &mut self,
        mut response: Response<()>,
        end_of_stream: bool,
    ) -> Result<(), UserError> {
        // Clear before taking lock, incase extensions contain a StreamRef.
        response.extensions_mut().clear();
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let stream = me.store.resolve(self.opaque.key);
        let actions = &mut me.actions;
        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        me.counts.transition(stream, |counts, stream| {
            let frame = server::Peer::convert_send_message(stream.id, response, end_of_stream);

            actions
                .send
                .send_headers(frame, send_buffer, stream, counts, &mut actions.task)
        })
    }

    pub fn send_push_promise(
        &mut self,
        mut request: Request<()>,
    ) -> Result<StreamRef<B>, UserError> {
        // Clear before taking lock, incase extensions contain a StreamRef.
        request.extensions_mut().clear();
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let mut send_buffer = self.send_buffer.inner.lock();
        let send_buffer = &mut *send_buffer;

        let actions = &mut me.actions;
        let promised_id = actions.send.reserve_local()?;

        let child_key = {
            let mut child_stream = me.store.insert(
                promised_id,
                Stream::new(
                    promised_id,
                    actions.send.init_window_sz(),
                    actions.recv.init_window_sz(),
                ),
            );
            child_stream.state.reserve_local()?;
            child_stream.is_pending_push = true;
            child_stream.key()
        };

        let pushed = {
            let mut stream = me.store.resolve(self.opaque.key);

            let frame = crate::server::Peer::convert_push_message(stream.id, promised_id, request)?;

            actions
                .send
                .send_push_promise(frame, send_buffer, &mut stream, &mut actions.task)
        };

        if let Err(err) = pushed {
            let mut child_stream = me.store.resolve(child_key);
            child_stream.unlink();
            child_stream.remove();
            return Err(err);
        }

        me.refs += 1;
        let opaque =
            OpaqueStreamRef::new(self.opaque.inner.clone(), &mut me.store.resolve(child_key));

        Ok(StreamRef {
            opaque,
            send_buffer: self.send_buffer.clone(),
        })
    }

    /// Called by the server after the stream is accepted. Given that clients
    /// initialize streams by sending HEADERS, the request will always be
    /// available.
    ///
    /// # Panics
    ///
    /// This function panics if the request isn't present.
    pub fn take_request(&self) -> Request<()> {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.opaque.key);
        me.actions.recv.take_request(&mut stream)
    }

    /// Called by a client to see if the current stream is pending open
    pub fn pending_open(&self) -> Option<PendingOpen> {
        let mut me = self.opaque.inner.lock();
        me.store
            .resolve(self.opaque.key)
            .is_pending_open
            .then_some(PendingOpen(self.opaque.key))
    }

    /// Request capacity to send data
    pub fn reserve_capacity(&mut self, capacity: WindowSize) {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.opaque.key);

        me.actions
            .send
            .reserve_capacity(capacity, &mut stream, &mut me.counts)
    }

    /// Returns the stream's current send capacity.
    pub fn capacity(&self) -> WindowSize {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.opaque.key);

        me.actions.send.capacity(&mut stream)
    }

    /// Request to be notified when the stream's capacity increases
    pub fn poll_capacity(&mut self, cx: &Context) -> Poll<Option<Result<WindowSize, UserError>>> {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.opaque.key);

        me.actions.send.poll_capacity(cx, &mut stream)
    }

    /// Request to be notified for if a `RST_STREAM` is received for this stream.
    pub(crate) fn poll_reset(
        &mut self,
        cx: &Context,
        mode: proto::PollReset,
    ) -> Poll<Result<Reason, crate::Error>> {
        let mut me = self.opaque.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.opaque.key);

        me.actions.send.poll_reset(cx, &mut stream, mode)
    }

    pub fn clone_to_opaque(&self) -> OpaqueStreamRef {
        self.opaque.clone()
    }

    pub fn stream_id(&self) -> StreamId {
        self.opaque.stream_id()
    }
}

impl<B> Clone for StreamRef<B> {
    fn clone(&self) -> Self {
        StreamRef {
            opaque: self.opaque.clone(),
            send_buffer: self.send_buffer.clone(),
        }
    }
}

// ===== impl OpaqueStreamRef =====

impl OpaqueStreamRef {
    fn new(inner: Arc<Mutex<Inner>>, stream: &mut store::Ptr) -> OpaqueStreamRef {
        stream.ref_inc();
        OpaqueStreamRef {
            inner,
            key: stream.key(),
        }
    }
    /// Called by a client to check for a received response.
    pub fn poll_response(&mut self, cx: &Context) -> Poll<Result<Response<()>, proto::Error>> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);

        me.actions.recv.poll_response(cx, &mut stream)
    }

    /// Called by a client to check for informational responses (1xx status codes)
    pub fn poll_informational(
        &mut self,
        cx: &Context,
    ) -> Poll<Option<Result<Response<()>, proto::Error>>> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);

        me.actions.recv.poll_informational(cx, &mut stream)
    }
    /// Called by a client to check for a pushed request.
    pub fn poll_pushed(
        &mut self,
        cx: &Context,
    ) -> Poll<Option<Result<(Request<()>, OpaqueStreamRef), proto::Error>>> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);
        me.actions
            .recv
            .poll_pushed(cx, &mut stream)
            .map_ok(|(h, key)| {
                me.refs += 1;
                let opaque_ref =
                    OpaqueStreamRef::new(self.inner.clone(), &mut me.store.resolve(key));
                (h, opaque_ref)
            })
    }

    pub fn is_end_stream(&self) -> bool {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let stream = me.store.resolve(self.key);

        me.actions.recv.is_end_stream(&stream)
    }

    pub fn poll_data(&mut self, cx: &Context) -> Poll<Option<Result<Bytes, proto::Error>>> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);

        me.actions.recv.poll_data(cx, &mut stream)
    }

    pub fn poll_trailers(&mut self, cx: &Context) -> Poll<Option<Result<HeaderMap, proto::Error>>> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);

        me.actions.recv.poll_trailers(cx, &mut stream)
    }

    pub(crate) fn available_recv_capacity(&self) -> isize {
        let me = self.inner.lock();
        let me = &*me;

        let stream = &me.store[self.key];
        stream.recv_flow.available().into()
    }

    pub(crate) fn used_recv_capacity(&self) -> WindowSize {
        let me = self.inner.lock();
        let me = &*me;

        let stream = &me.store[self.key];
        stream.in_flight_recv_data
    }

    /// Releases recv capacity back to the peer. This may result in sending
    /// WINDOW_UPDATE frames on both the stream and connection.
    pub fn release_capacity(&mut self, capacity: WindowSize) -> Result<(), UserError> {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);

        me.actions
            .recv
            .release_capacity(capacity, &mut stream, &mut me.actions.task)
    }

    /// Clear the receive queue and set the status to no longer receive data frames.
    pub(crate) fn clear_recv_buffer(&mut self) {
        let mut me = self.inner.lock();
        let me = &mut *me;

        let mut stream = me.store.resolve(self.key);
        stream.is_recv = false;
        me.actions.recv.clear_recv_buffer(&mut stream);
    }

    pub fn stream_id(&self) -> StreamId {
        self.inner.lock().store[self.key].id
    }
}

impl fmt::Debug for OpaqueStreamRef {
    fn fmt(&self, fmt: &mut fmt::Formatter) -> fmt::Result {
        #[cfg(feature = "parking_lot")]
        let lock_result = self.inner.try_lock();
        #[cfg(not(feature = "parking_lot"))]
        let lock_result = self.inner.try_lock().ok();

        match lock_result {
            Some(me) => {
                let stream = &me.store[self.key];
                fmt.debug_struct("OpaqueStreamRef")
                    .field("stream_id", &stream.id)
                    .field("ref_count", &stream.ref_count)
                    .finish()
            }
            None => fmt
                .debug_struct("OpaqueStreamRef")
                .field("inner", &"<Locked>")
                .finish(),
        }
    }
}

impl Clone for OpaqueStreamRef {
    fn clone(&self) -> Self {
        // Increment the ref count
        let mut inner = self.inner.lock();
        inner.store.resolve(self.key).ref_inc();
        inner.refs += 1;

        OpaqueStreamRef {
            inner: self.inner.clone(),
            key: self.key,
        }
    }
}

impl Drop for OpaqueStreamRef {
    fn drop(&mut self) {
        drop_stream_ref(&self.inner, self.key);
    }
}

// TODO: Move back in fn above
fn drop_stream_ref(inner: &Mutex<Inner>, key: store::Key) {
    let mut me = inner.lock();

    let me = &mut *me;
    me.refs -= 1;
    let mut stream = me.store.resolve(key);

    tracing::trace!("drop_stream_ref; stream={:?}", stream);

    // decrement the stream's ref count by 1.
    stream.ref_dec();

    let actions = &mut me.actions;

    // If the stream is not referenced and it is already
    // closed (does not have to go through logic below
    // of canceling the stream), we should notify the task
    // (connection) so that it can close properly
    if stream.ref_count == 0 && stream.is_closed() {
        if let Some(task) = actions.task.take() {
            task.wake();
        }
    }

    me.counts.transition(stream, |counts, stream| {
        maybe_cancel(stream, actions, counts);

        if stream.ref_count == 0 {
            // Release any recv window back to connection, no one can access
            // it anymore.
            actions
                .recv
                .release_closed_capacity(stream, &mut actions.task);

            // We won't be able to reach our push promises anymore
            let mut ppp = stream.pending_push_promises.take();
            while let Some(promise) = ppp.pop(stream.store_mut()) {
                counts.transition(promise, |counts, stream| {
                    maybe_cancel(stream, actions, counts);
                });
            }
        }
    });
}

fn maybe_cancel(stream: &mut store::Ptr, actions: &mut Actions, counts: &mut Counts) {
    if stream.is_canceled_interest() {
        // Server is allowed to early respond without fully consuming the client input stream
        // But per the RFC, must send a RST_STREAM(NO_ERROR) in such cases. https://www.rfc-editor.org/rfc/rfc7540#section-8.1
        // Some other http2 implementation may interpret other error code as fatal if not respected (i.e: nginx https://trac.nginx.org/nginx/ticket/2376)
        let reason = if counts.peer().is_server()
            && stream.state.is_send_closed()
            && stream.state.is_recv_streaming()
        {
            Reason::NO_ERROR
        } else {
            Reason::CANCEL
        };

        actions
            .send
            .schedule_implicit_reset(stream, reason, counts, &mut actions.task);
        actions.recv.enqueue_reset_expiration(stream, counts);
    }
}

// ===== impl SendBuffer =====

impl<B> SendBuffer<B> {
    fn new() -> Self {
        let inner = Mutex::new(Buffer::new());
        SendBuffer { inner }
    }

    pub fn is_empty(&self) -> bool {
        let buf = self.inner.lock();
        buf.is_empty()
    }
}

// ===== impl Actions =====

impl Actions {
    fn send_reset<B>(
        &mut self,
        stream: store::Ptr,
        reason: Reason,
        initiator: Initiator,
        counts: &mut Counts,
        send_buffer: &mut Buffer<Frame<B>>,
    ) -> Result<(), crate::proto::error::GoAway> {
        counts.transition(stream, |counts, stream| {
            if initiator.is_library() {
                if counts.can_inc_num_local_error_resets() {
                    counts.inc_num_local_error_resets();
                } else {
                    tracing::warn!(
                        "locally-reset streams reached limit ({:?})",
                        counts.max_local_error_resets().unwrap(),
                    );
                    return Err(crate::proto::error::GoAway {
                        reason: Reason::ENHANCE_YOUR_CALM,
                        debug_data: "too_many_internal_resets".into(),
                    });
                }
            }

            self.send.send_reset(
                reason,
                initiator,
                send_buffer,
                stream,
                counts,
                &mut self.task,
            );
            self.recv.enqueue_reset_expiration(stream, counts);
            // if a RecvStream is parked, ensure it's notified
            stream.notify_recv();

            Ok(())
        })
    }

    fn reset_on_recv_stream_err<B>(
        &mut self,
        buffer: &mut Buffer<Frame<B>>,
        stream: &mut store::Ptr,
        counts: &mut Counts,
        res: Result<(), Error>,
    ) -> Result<(), Error> {
        if let Err(Error::Reset(stream_id, reason, initiator)) = res {
            debug_assert_eq!(stream_id, stream.id);

            if counts.can_inc_num_local_error_resets() {
                counts.inc_num_local_error_resets();

                // Reset the stream.
                self.send
                    .send_reset(reason, initiator, buffer, stream, counts, &mut self.task);
                self.recv.enqueue_reset_expiration(stream, counts);
                // if a RecvStream is parked, ensure it's notified
                stream.notify_recv();
                Ok(())
            } else {
                tracing::warn!(
                    "reset_on_recv_stream_err; locally-reset streams reached limit ({:?})",
                    counts.max_local_error_resets().unwrap(),
                );
                Err(Error::library_go_away_data(
                    Reason::ENHANCE_YOUR_CALM,
                    "too_many_internal_resets",
                ))
            }
        } else {
            res
        }
    }

    fn ensure_not_idle(&mut self, peer: peer::Dyn, id: StreamId) -> Result<(), Reason> {
        if peer.is_local_init(id) {
            self.send.ensure_not_idle(id)
        } else {
            self.recv.ensure_not_idle(id)
        }
    }

    fn ensure_no_conn_error(&self) -> Result<(), proto::Error> {
        if let Some(ref err) = self.conn_error {
            Err(err.clone())
        } else {
            Ok(())
        }
    }

    /// Check if we possibly could have processed and since forgotten this stream.
    ///
    /// If we send a RST_STREAM for a stream, we will eventually "forget" about
    /// the stream to free up memory. It's possible that the remote peer had
    /// frames in-flight, and by the time we receive them, our own state is
    /// gone. We *could* tear everything down by sending a GOAWAY, but it
    /// is more likely to be latency/memory constraints that caused this,
    /// and not a bad actor. So be less catastrophic, the spec allows
    /// us to send another RST_STREAM of STREAM_CLOSED.
    fn may_have_forgotten_stream(&self, peer: peer::Dyn, id: StreamId) -> bool {
        if id.is_zero() {
            return false;
        }
        if peer.is_local_init(id) {
            self.send.may_have_created_stream(id)
        } else {
            self.recv.may_have_created_stream(id)
        }
    }

    fn clear_queues(&mut self, clear_pending_accept: bool, store: &mut Store, counts: &mut Counts) {
        self.recv.clear_queues(clear_pending_accept, store, counts);
        self.send.clear_queues(store, counts);
    }
}

/// Untra: per-request `StreamPriority` on the wire (from the removed
/// `untra-net` test `http2_extension_and_fallback`).
#[cfg(test)]
mod untra_tests {
    use bytes::Bytes;
    use http::Request;
    use tokio::io::AsyncReadExt;

    use crate::ext::StreamPriority;

    /// HEADERS frames of the first `n` streams: (stream id, dependency id,
    /// weight, exclusive), read from the raw server side.
    async fn headers_priorities(
        io: &mut tokio::io::DuplexStream,
        n: usize,
    ) -> Vec<(u32, u32, u8, bool)> {
        preface(io).await;
        priority_frames(io, n)
            .await
            .into_iter()
            .map(|(kind, id, dep, w, e)| {
                assert_eq!(kind, HEADERS, "PRIORITY frame of stream {id}");
                (id, dep, w, e)
            })
            .collect()
    }

    async fn preface(io: &mut tokio::io::DuplexStream) {
        let mut preface = [0; 24];
        io.read_exact(&mut preface).await.unwrap();
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
    }

    const DATA: u8 = 0;
    const HEADERS: u8 = 1;
    const PRIORITY: u8 = 2;

    /// The next `n` HEADERS, PRIORITY and DATA frames: (type, stream id,
    /// dependency id, wire weight, exclusive); zeros for DATA.
    async fn priority_frames(io: &mut tokio::io::DuplexStream, n: usize) -> Vec<(u8, u32, u32, u8, bool)> {
        let mut out = Vec::new();
        while out.len() < n {
            let mut head = [0; 9];
            io.read_exact(&mut head).await.unwrap();
            let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let (kind, flags) = (head[3], head[4]);
            let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
            let mut payload = vec![0; len];
            io.read_exact(&mut payload).await.unwrap();
            let p = match kind {
                HEADERS => {
                    assert!(flags & 0x20 != 0, "HEADERS of stream {id} without PRIORITY");
                    if flags & 0x8 != 0 {
                        &payload[1..]
                    } else {
                        &payload[..]
                    }
                }
                PRIORITY => &payload[..],
                DATA => {
                    out.push((DATA, id, 0, 0, false));
                    continue;
                }
                _ => continue,
            };
            let dep = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
            out.push((kind, id, dep & 0x7fff_ffff, p[4], dep >> 31 == 1));
        }
        out
    }

    /// Wire weight by urgency: Chromium `Spdy3PriorityToHttp2Weight` − 1.
    fn prio(u: u8) -> StreamPriority {
        const WEIGHTS: [u8; 8] = [255, 219, 182, 146, 109, 73, 36, 0];
        StreamPriority::new(u, WEIGHTS[usize::from(u)], true)
    }

    fn w(u: u8) -> u8 {
        prio(u).weight()
    }

    /// A stream without the extension gets the connection-wide dependency and
    /// does not enter the tree: the next prioritized stream does not depend on
    /// it; prioritized streams depend on each other by urgency. Weight 200 is
    /// of urgency 1: the last request goes ahead of the one of urgency 2.
    #[tokio::test]
    async fn extension_and_fallback() {
        let (client_io, mut server_io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = crate::client::Builder::new()
            .headers_stream_dependency(crate::frame::StreamDependency::new(0.into(), 200, false))
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut responses = Vec::new();
        for p in [
            None,
            Some(StreamPriority::new(1, 219, true)),
            Some(StreamPriority::new(2, 182, true)),
            None,
        ] {
            let mut req = Request::get("https://a.test/").body(()).unwrap();
            if let Some(p) = p {
                req.extensions_mut().insert(p);
            }
            client = client.ready().await.unwrap();
            responses.push(client.send_request(req, true).unwrap());
        }
        assert_eq!(
            headers_priorities(&mut server_io, 4).await,
            [
                (1, 0, 200, false),
                (3, 0, 219, true),
                (5, 0, 200, false),
                (7, 3, 182, true),
            ]
        );
    }

    /// Streams within the limit are created at the request: the HEADERS frames
    /// waiting for the writer go by level, not by the order of the requests.
    #[tokio::test]
    async fn waiting_headers_by_level() {
        let (mut client, mut io) = connect(&crate::client::Builder::new(), 1 << 16).await;
        let _sent = [get(&mut client, 3), get(&mut client, 0), get(&mut client, 1)];
        let order: Vec<_> = priority_frames(&mut io, 3)
            .await
            .into_iter()
            .map(|(kind, id, _, weight, _)| (kind, id, weight))
            .collect();
        assert_eq!(order, [(HEADERS, 1, w(0)), (HEADERS, 3, w(1)), (HEADERS, 5, w(3))]);
    }

    /// Slots given at once: the HEADERS frames go by level.
    #[tokio::test]
    async fn several_slots_by_level() {
        let mut builder = crate::client::Builder::new();
        builder.initial_max_send_streams(1);
        let (mut client, mut io) = connect(&builder, 1 << 16).await;
        let _active = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        let _waiting = [3, 0, 1].map(|u| get(&mut client.clone(), u));
        assert_eq!(stream_frames(&mut io).await, []);
        // SETTINGS_MAX_CONCURRENT_STREAMS = 10.
        write_frame(&mut io, SETTINGS, 0, 0, &[0, 3, 0, 0, 0, 10]).await;
        let order: Vec<_> = priority_frames(&mut io, 3)
            .await
            .into_iter()
            .map(|(kind, id, _, weight, _)| (kind, id, weight))
            .collect();
        assert_eq!(order, [(HEADERS, 3, w(0)), (HEADERS, 5, w(1)), (HEADERS, 7, w(3))]);
    }

    /// A stream open since the request and cancelled before its HEADERS frame
    /// is written gives its slot back once.
    #[tokio::test]
    async fn unsent_gives_slot_back() {
        for explicit in [true, false] {
            let mut builder = crate::client::Builder::new();
            builder.initial_max_send_streams(1);
            let (mut client, mut io) = connect(&builder, 1 << 16).await;
            let sent = get(&mut client, 1);
            let _held = cancel(sent, explicit);
            let _next = get(&mut client.clone(), 1);
            let _waiting = get(&mut client.clone(), 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            reply(&mut io, 1).await;
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        }
    }

    /// A lower limit does not take back the slots of the streams not written
    /// yet (Chromium `created_streams_`); the next request waits.
    #[tokio::test]
    async fn lower_limit_keeps_created() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
        assert_eq!(stream_frames(&mut io).await, []);
        write_frame(&mut io, SETTINGS, 0, 0, &[0, 3, 0, 0, 0, 1]).await;
        let _sent = [get(&mut client, 1), get(&mut client, 1)];
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1), (HEADERS, 3)]);
        let _waiting = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, []);
        reply(&mut io, 1).await;
        assert_eq!(stream_frames(&mut io).await, []);
        reply(&mut io, 3).await;
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 5)]);
    }

    /// GOAWAY closes the streams open since the request whose HEADERS frame
    /// is not written.
    #[tokio::test]
    async fn goaway_closes_created() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
        let (active, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        let mut payload = 0x7fff_ffff_u32.to_be_bytes().to_vec();
        payload.extend([0; 4]);
        write_frame(&mut io, GOAWAY, 0, 0, &payload).await;
        let created = [get(&mut client, 1), get(&mut client, 3)];
        assert_eq!(stream_frames(&mut io).await, []);
        for (response, _body) in created {
            assert!(response.await.unwrap_err().is_go_away());
        }
        reply(&mut io, 1).await;
        assert_eq!(active.await.unwrap().status(), 200);
    }

    /// The dependency set when the HEADERS frame is written keeps its
    /// END_STREAM flag: a GET without a body ends the stream, a request with
    /// a body does not.
    #[tokio::test]
    async fn headers_keep_end_stream() {
        let (client_io, mut server_io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = crate::client::Builder::new()
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut responses = Vec::new();
        for end_of_stream in [true, false] {
            let mut req = Request::get("https://a.test/").body(()).unwrap();
            req.extensions_mut().insert(prio(1));
            client = client.ready().await.unwrap();
            responses.push(client.send_request(req, end_of_stream).unwrap());
        }
        preface(&mut server_io).await;
        let mut flags = Vec::new();
        while flags.len() < 2 {
            let mut head = [0; 9];
            server_io.read_exact(&mut head).await.unwrap();
            let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
            let mut payload = vec![0; len];
            server_io.read_exact(&mut payload).await.unwrap();
            if head[3] == HEADERS {
                flags.push(head[4] & 0x25);
            }
        }
        // END_STREAM 0x1, END_HEADERS 0x4, PRIORITY 0x20.
        assert_eq!(flags, [0x25, 0x24]);
    }

    /// `PriorityHandle::set` (Chromium `SpdySession::UpdateStreamPriority`):
    /// PRIORITY frames only when the parent changes, in the order of
    /// `Http2PriorityDependencies::OnStreamUpdate` — Chromium
    /// `HttpPriorityDependencyTest.UpdateThreeStreams` on the wire (stream ids
    /// 1, 3, 5 for 1, 2, 3). A priority set before the request is sent is the
    /// one of its HEADERS.
    #[tokio::test]
    async fn handle_sends_priority_frames() {
        use crate::ext::PriorityHandle;

        let (client_io, mut server_io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = crate::client::Builder::new()
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut responses = Vec::new();
        let mut handles = Vec::new();
        for u in [0, 1, 7] {
            let h = PriorityHandle::new();
            let mut req = Request::get("https://a.test/").body(()).unwrap();
            req.extensions_mut().insert(prio(u));
            req.extensions_mut().insert(h.clone());
            client = client.ready().await.unwrap();
            responses.push(client.send_request(req, true).unwrap());
            handles.push(h);
        }
        preface(&mut server_io).await;
        assert_eq!(
            priority_frames(&mut server_io, 3).await,
            [
                (HEADERS, 1, 0, w(0), true),
                (HEADERS, 3, 1, w(1), true),
                (HEADERS, 5, 3, w(7), true),
            ]
        );
        // Same priority: nothing.
        handles[0].set(prio(0));
        handles[1].set(prio(1));
        handles[2].set(prio(7));
        handles[0].set(prio(1));
        handles[2].set(prio(0));
        handles[2].set(prio(7));
        handles[0].set(prio(0));
        assert_eq!(
            priority_frames(&mut server_io, 7).await,
            [
                (PRIORITY, 3, 0, w(1), true),
                (PRIORITY, 1, 3, w(1), true),
                (PRIORITY, 5, 0, w(0), true),
                (PRIORITY, 3, 0, w(1), true),
                (PRIORITY, 5, 1, w(7), true),
                (PRIORITY, 5, 3, w(7), true),
                (PRIORITY, 1, 0, w(0), true),
            ]
        );

        // Set before sending: HEADERS carries the new priority (after 3, the
        // last stream of urgency 1), no PRIORITY frame.
        let h = PriorityHandle::new();
        h.set(prio(1));
        let mut req = Request::get("https://a.test/").body(()).unwrap();
        req.extensions_mut().insert(prio(7));
        req.extensions_mut().insert(h);
        client = client.ready().await.unwrap();
        responses.push(client.send_request(req, true).unwrap());
        assert_eq!(priority_frames(&mut server_io, 1).await, [(HEADERS, 7, 3, w(1), true)]);
    }

    /// A closed stream leaves the graph (`OnStreamDestruction`): changing its
    /// priority sends nothing, and the graph goes on without it.
    #[tokio::test]
    async fn closed_stream_sends_nothing() {
        use crate::ext::PriorityHandle;
        use tokio::io::AsyncWriteExt;

        let (client_io, mut server_io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = crate::client::Builder::new()
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut responses = Vec::new();
        let mut handles = Vec::new();
        for u in [0, 1, 2] {
            let h = PriorityHandle::new();
            let mut req = Request::get("https://a.test/").body(()).unwrap();
            req.extensions_mut().insert(prio(u));
            req.extensions_mut().insert(h.clone());
            client = client.ready().await.unwrap();
            responses.push(client.send_request(req, true).unwrap());
            handles.push(h);
        }
        preface(&mut server_io).await;
        assert_eq!(
            priority_frames(&mut server_io, 3).await,
            [
                (HEADERS, 1, 0, w(0), true),
                (HEADERS, 3, 1, w(1), true),
                (HEADERS, 5, 3, w(2), true),
            ]
        );
        // Server SETTINGS, then `:status: 200` with END_STREAM on stream 3.
        server_io.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();
        server_io.write_all(&[0, 0, 1, 1, 5, 0, 0, 0, 3, 0x88]).await.unwrap();
        let resp = responses.remove(1).0.await.unwrap();
        assert_eq!(resp.status(), 200);
        drop(resp);
        // Stream 3 is closed: nothing. Then 1 moves to the bottom: its child is
        // 5 (3 is gone), which moves to 0.
        handles[1].set(prio(7));
        handles[0].set(prio(7));
        assert_eq!(
            priority_frames(&mut server_io, 2).await,
            [(PRIORITY, 5, 0, w(2), true), (PRIORITY, 1, 5, w(7), true)]
        );
    }

    /// A change before the HEADERS frame is written (Chromium: the stream is
    /// not active yet, stream id 0) goes into the HEADERS frame; no PRIORITY
    /// frame. The stream enters the graph at its new level.
    #[tokio::test]
    async fn set_before_headers_written() {
        use crate::ext::PriorityHandle;

        let (client_io, mut server_io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = crate::client::Builder::new()
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut responses = Vec::new();
        let mut send = |client: &mut crate::client::SendRequest<Bytes>, u: u8| {
            let h = PriorityHandle::new();
            let mut req = Request::get("https://a.test/").body(()).unwrap();
            req.extensions_mut().insert(prio(u));
            req.extensions_mut().insert(h.clone());
            responses.push(client.send_request(req, true).unwrap());
            h
        };
        client = client.ready().await.unwrap();
        send(&mut client, 0);
        preface(&mut server_io).await;
        assert_eq!(priority_frames(&mut server_io, 1).await, [(HEADERS, 1, 0, w(0), true)]);
        // The connection task does not run between `send_request` and `set`
        // (current-thread runtime, no await).
        client = client.ready().await.unwrap();
        send(&mut client, 7).set(prio(1));
        client = client.ready().await.unwrap();
        send(&mut client, 1);
        assert_eq!(
            priority_frames(&mut server_io, 2).await,
            [(HEADERS, 3, 1, w(1), true), (HEADERS, 5, 3, w(1), true)]
        );
    }

    /// PRIORITY frames go ahead of DATA queued before them (Chromium
    /// `EnqueuePriorityFrame` at HIGHEST).
    #[tokio::test]
    async fn priority_ahead_of_data() {
        use crate::ext::PriorityHandle;

        let (client_io, mut server_io) = tokio::io::duplex(1 << 16);
        let (mut client, conn) = crate::client::Builder::new()
            .handshake::<_, Bytes>(client_io)
            .await
            .unwrap();
        tokio::spawn(conn);
        let h = PriorityHandle::new();
        let mut req = Request::post("https://a.test/").body(()).unwrap();
        req.extensions_mut().insert(prio(0));
        req.extensions_mut().insert(h.clone());
        client = client.ready().await.unwrap();
        let (_r1, mut body) = client.send_request(req, false).unwrap();
        let mut req = Request::get("https://a.test/").body(()).unwrap();
        req.extensions_mut().insert(prio(1));
        client = client.ready().await.unwrap();
        let _r3 = client.send_request(req, true).unwrap();
        preface(&mut server_io).await;
        assert_eq!(
            priority_frames(&mut server_io, 2).await,
            [(HEADERS, 1, 0, w(0), true), (HEADERS, 3, 1, w(1), true)]
        );
        body.send_data(Bytes::from_static(b"abc"), true).unwrap();
        h.set(prio(1));
        assert_eq!(
            priority_frames(&mut server_io, 3).await,
            [
                (PRIORITY, 3, 0, w(1), true),
                (PRIORITY, 1, 3, w(1), true),
                (DATA, 1, 0, 0, false),
            ]
        );
    }
    const RST_STREAM: u8 = 3;
    const SETTINGS: u8 = 4;
    const PING: u8 = 6;
    const GOAWAY: u8 = 7;
    const WINDOW_UPDATE: u8 = 8;

    type Sent = (crate::client::ResponseFuture, crate::SendStream<Bytes>);

    async fn connect(
        builder: &crate::client::Builder,
        pipe: usize,
    ) -> (crate::client::SendRequest<Bytes>, tokio::io::DuplexStream) {
        let (client_io, mut server_io) = tokio::io::duplex(pipe);
        let (client, conn) = builder.handshake::<_, Bytes>(client_io).await.unwrap();
        tokio::spawn(conn);
        preface(&mut server_io).await;
        write_frame(&mut server_io, SETTINGS, 0, 0, &[]).await;
        (client, server_io)
    }

    /// A request without a body; the connection task does not run before the
    /// next await (current-thread runtime).
    fn get(client: &mut crate::client::SendRequest<Bytes>, u: u8) -> Sent {
        let mut req = Request::get("https://a.test/").body(()).unwrap();
        req.extensions_mut().insert(prio(u));
        client.send_request(req, true).unwrap()
    }

    /// Cancels the request: RST_STREAM asked for, the handles stay alive, or
    /// all handles dropped.
    fn cancel(mut sent: Sent, explicit: bool) -> Option<Sent> {
        explicit.then(|| {
            sent.1.send_reset(crate::Reason::CANCEL);
            sent
        })
    }

    async fn write_frame(
        io: &mut tokio::io::DuplexStream,
        kind: u8,
        flags: u8,
        id: u32,
        payload: &[u8],
    ) {
        use tokio::io::AsyncWriteExt;

        let mut frame = (payload.len() as u32).to_be_bytes()[1..].to_vec();
        frame.extend([kind, flags]);
        frame.extend(id.to_be_bytes());
        frame.extend(payload);
        io.write_all(&frame).await.unwrap();
    }

    /// `:status: 200` with END_STREAM.
    async fn reply(io: &mut tokio::io::DuplexStream, id: u32) {
        write_frame(io, HEADERS, 0x5, id, &[0x88]).await;
    }

    /// Every stream frame, and GOAWAY, the client has to write: (type, stream
    /// id). A PING ACK may go ahead of them; between two of them a waiting
    /// frame is written.
    async fn stream_frames(io: &mut tokio::io::DuplexStream) -> Vec<(u8, u32)> {
        let mut frames = frames(io).await;
        frames.retain(|f| f.1 != 0 || f.0 == GOAWAY);
        frames.into_iter().map(|f| (f.0, f.1)).collect()
    }

    /// As `stream_frames`, with the WINDOW_UPDATE frames of the connection and
    /// the last four bytes of every frame: error code or increment.
    async fn frames(io: &mut tokio::io::DuplexStream) -> Vec<(u8, u32, u32)> {
        let mut out = Vec::new();
        let mut first = true;
        loop {
            let before = out.len();
            write_frame(io, PING, 0, 0, &[0; 8]).await;
            loop {
                let mut head = [0; 9];
                io.read_exact(&mut head).await.unwrap();
                let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
                let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
                let mut payload = vec![0; len];
                io.read_exact(&mut payload).await.unwrap();
                let tail = payload.iter().rev().take(4).rev();
                let tail = tail.fold(0, |n, b| n << 8 | u32::from(*b));
                match head[3] {
                    PING if head[4] & 1 != 0 => break,
                    // Error code: the second half of the fixed part.
                    GOAWAY => out.push((GOAWAY, id, u32::from(payload[7]))),
                    kind if id != 0 || kind == WINDOW_UPDATE => out.push((kind, id, tail)),
                    _ => {}
                }
            }
            if !first && out.len() == before {
                return out;
            }
            first = false;
        }
    }

    /// Chromium `SpdySession::CloseCreatedStream`: a stream cancelled before
    /// its HEADERS frame is written sends nothing, and the next one gets its
    /// ID.
    async fn cancelled_before_headers(explicit: bool) {
        let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
        client = client.ready().await.unwrap();
        let first = get(&mut client, 1);
        let _held = cancel(first, explicit);
        let (response, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        reply(&mut io, 1).await;
        assert_eq!(response.await.unwrap().status(), 200);
    }

    #[tokio::test]
    async fn reset_before_headers() {
        cancelled_before_headers(true).await;
    }

    #[tokio::test]
    async fn dropped_before_headers() {
        cancelled_before_headers(false).await;
    }

    /// The same for a stream that has its slot and waits in the write queue
    /// behind the body of a more important one.
    async fn cancelled_in_write_queue(explicit: bool) {
        let (mut client, mut io) = connect(&Default::default(), 1 << 10).await;
        client = client.ready().await.unwrap();
        let mut req = Request::post("https://a.test/").body(()).unwrap();
        req.extensions_mut().insert(prio(0));
        let (_response, mut body) = client.send_request(req, false).unwrap();
        body.send_data(Bytes::from(vec![0; 40_000]), true).unwrap();
        let queued = get(&mut client, 7);
        // The connection writes until the pipe is full.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let _held = cancel(queued, explicit);
        let _next = get(&mut client, 7);
        assert_eq!(
            stream_frames(&mut io).await,
            [(HEADERS, 1), (DATA, 1), (DATA, 1), (DATA, 1), (HEADERS, 3)]
        );
    }

    #[tokio::test]
    async fn reset_in_write_queue() {
        cancelled_in_write_queue(true).await;
    }

    #[tokio::test]
    async fn dropped_in_write_queue() {
        cancelled_in_write_queue(false).await;
    }

    /// The middle one of three waiting streams is cancelled: no gap in the
    /// IDs, which go by the order of the HEADERS frames.
    async fn middle_of_three_cancelled(explicit: bool) {
        let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
        client = client.ready().await.unwrap();
        let (low, _b1) = get(&mut client, 7);
        let middle = get(&mut client, 5);
        let (high, _b3) = get(&mut client, 3);
        let _held = cancel(middle, explicit);
        assert_eq!(
            priority_frames(&mut io, 2).await,
            [(HEADERS, 1, 0, w(3), true), (HEADERS, 3, 1, w(7), true)]
        );
        assert_eq!(stream_frames(&mut io).await, []);
        reply(&mut io, 1).await;
        assert_eq!(high.await.unwrap().status(), 200);
        reply(&mut io, 3).await;
        assert_eq!(low.await.unwrap().status(), 200);
        let _next = get(&mut client, 3);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 5)]);
    }

    #[tokio::test]
    async fn middle_of_three_reset() {
        middle_of_three_cancelled(true).await;
    }

    #[tokio::test]
    async fn middle_of_three_dropped() {
        middle_of_three_cancelled(false).await;
    }

    /// A stream waiting for the concurrent streams limit is cancelled: the
    /// `SendRequest` that sent it is ready again, and the next waiting stream
    /// takes the slot and the ID.
    async fn cancelled_at_limit(explicit: bool) {
        let mut builder = crate::client::Builder::new();
        builder.initial_max_send_streams(1);
        let (mut client, mut io) = connect(&builder, 1 << 16).await;
        let active = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        client = client.ready().await.unwrap();
        let mut other = client.clone();
        let waiting = get(&mut client, 1);
        let ready = tokio::spawn(client.ready());
        assert_eq!(stream_frames(&mut io).await, []);
        assert!(!ready.is_finished());
        let _held = cancel(waiting, explicit);
        assert_eq!(stream_frames(&mut io).await, []);
        assert!(ready.is_finished());
        let (next, _body) = get(&mut other, 1);
        assert_eq!(stream_frames(&mut io).await, []);
        reply(&mut io, 1).await;
        assert_eq!(active.0.await.unwrap().status(), 200);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        reply(&mut io, 3).await;
        assert_eq!(next.await.unwrap().status(), 200);
    }

    #[tokio::test]
    async fn reset_at_limit() {
        cancelled_at_limit(true).await;
    }

    #[tokio::test]
    async fn dropped_at_limit() {
        cancelled_at_limit(false).await;
    }

    /// After its HEADERS frame a cancelled stream sends RST_STREAM and keeps
    /// its ID.
    #[tokio::test]
    async fn cancelled_after_headers() {
        for explicit in [true, false] {
            let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
            client = client.ready().await.unwrap();
            let sent = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            let _held = cancel(sent, explicit);
            assert_eq!(stream_frames(&mut io).await, [(RST_STREAM, 1)]);
            let _next = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        }
    }

    /// The handle of a cancelled stream does not reach the stream that got
    /// its ID.
    #[tokio::test]
    async fn handle_of_cancelled_stream() {
        use crate::ext::PriorityHandle;

        for explicit in [true, false] {
            let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
            client = client.ready().await.unwrap();
            let h = PriorityHandle::new();
            let mut req = Request::get("https://a.test/").body(()).unwrap();
            req.extensions_mut().insert(prio(7));
            req.extensions_mut().insert(h.clone());
            let first = client.send_request(req, true).unwrap();
            let _held = cancel(first, explicit);
            let _next = get(&mut client, 3);
            h.set(prio(0));
            assert_eq!(
                priority_frames(&mut io, 1).await,
                [(HEADERS, 1, 0, w(3), true)]
            );
        }
    }

    /// The last stream ID, given back, is used by the next request.
    #[tokio::test]
    async fn last_stream_id_given_back() {
        const LAST: u32 = 0x7fff_ffff;

        for explicit in [true, false] {
            let mut builder = crate::client::Builder::new();
            builder.initial_stream_id(LAST);
            let (mut client, mut io) = connect(&builder, 1 << 16).await;
            client = client.ready().await.unwrap();
            let first = get(&mut client, 1);
            let _held = cancel(first, explicit);
            let _next = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, LAST)]);
            assert!(client.ready().await.is_err());
        }
    }

    /// GOAWAY (Chromium `SpdySession::StartGoingAway`): the streams without a
    /// written HEADERS frame are closed whatever its last stream ID, the
    /// active ones go on.
    #[tokio::test]
    async fn goaway_closes_unsent() {
        let mut builder = crate::client::Builder::new();
        builder.initial_max_send_streams(1);
        let (mut client, mut io) = connect(&builder, 1 << 16).await;
        let (active, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        let waiting: Vec<_> = (0..3)
            .map(|_| tokio::spawn(get(&mut client.clone(), 1).0))
            .collect();
        let mut payload = 0x7fff_ffff_u32.to_be_bytes().to_vec();
        payload.extend([0; 4]);
        write_frame(&mut io, GOAWAY, 0, 0, &payload).await;
        assert_eq!(stream_frames(&mut io).await, []);
        for w in waiting {
            assert!(w.is_finished());
            assert!(w.await.unwrap().unwrap_err().is_go_away());
        }
        reply(&mut io, 1).await;
        assert_eq!(active.await.unwrap().status(), 200);
    }

    /// Frames of the server on an ID no HEADERS frame is written for are
    /// ignored (Chromium: not in `active_streams_`), whether a stream waits
    /// for that ID (3) or not (101).
    #[tokio::test]
    async fn frames_on_unwritten_id() {
        let mut builder = crate::client::Builder::new();
        builder.initial_max_send_streams(1);
        let (mut client, mut io) = connect(&builder, 1 << 16).await;
        let (active, _b1) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        let (waiting, _b2) = get(&mut client.clone(), 1);
        for id in [3, 101] {
            write_frame(&mut io, WINDOW_UPDATE, 0, id, &[0, 0, 0, 1]).await;
            write_frame(&mut io, HEADERS, 0x4, id, &[0x88]).await;
            write_frame(&mut io, DATA, 0, id, b"abc").await;
            write_frame(&mut io, RST_STREAM, 0, id, &[0, 0, 0, 8]).await;
            assert_eq!(stream_frames(&mut io).await, [], "stream {id}");
        }
        reply(&mut io, 1).await;
        assert_eq!(active.await.unwrap().status(), 200);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        reply(&mut io, 3).await;
        assert_eq!(waiting.await.unwrap().status(), 200);
    }

    /// Literal field `x-a: 1` with incremental indexing.
    const INDEXED_FIELD: &[u8] = b"\x40\x03x-a\x011";

    fn no_retained_resets() -> crate::client::Builder {
        let mut builder = crate::client::Builder::new();
        builder.max_concurrent_reset_streams(0);
        builder
    }

    /// The server goes on with stream `id`, which is not in Chromium's
    /// `active_streams_`: nothing is written for it, DATA and its padding come
    /// back to the connection window, the header blocks are decoded, and the
    /// next request of the connection gets stream `next`.
    async fn assert_ignored(
        client: &mut crate::client::SendRequest<Bytes>,
        io: &mut tokio::io::DuplexStream,
        id: u32,
        next: u32,
    ) {
        let mut block = vec![0x88];
        block.extend(INDEXED_FIELD);
        write_frame(io, HEADERS, 0x4, id, &block).await;
        assert_eq!(frames(io).await, [], "HEADERS, stream {id}");
        // Over a half of the connection window (65535), the last one padded.
        for flags in [0, 0x8] {
            write_frame(io, DATA, flags, id, &[100; 16_384]).await;
        }
        let window: Vec<_> = frames(io).await;
        assert!(window.iter().all(|f| (f.0, f.1) == (WINDOW_UPDATE, 0)), "DATA, stream {id}: {window:?}");
        assert_eq!(window.iter().map(|f| f.2).sum::<u32>(), 2 * 16_384);
        write_frame(io, WINDOW_UPDATE, 0, id, &[0, 0, 0, 1]).await;
        write_frame(io, WINDOW_UPDATE, 0, id, &[0x7f, 0xff, 0xff, 0xff]).await;
        assert_eq!(frames(io).await, [], "WINDOW_UPDATE, stream {id}");
        write_frame(io, WINDOW_UPDATE, 0, id, &[0; 4]).await;
        assert_eq!(frames(io).await, [], "WINDOW_UPDATE of 0, stream {id}");
        // Trailers, END_STREAM and not.
        write_frame(io, HEADERS, 0x5, id, &[0xbe]).await;
        write_frame(io, HEADERS, 0x4, id, &[0xbe]).await;
        assert_eq!(frames(io).await, [], "trailers, stream {id}");
        write_frame(io, RST_STREAM, 0, id, &[0, 0, 0, 8]).await;
        assert_eq!(frames(io).await, [], "RST_STREAM, stream {id}");

        let (response, _body) = get(client, 1);
        assert_eq!(stream_frames(io).await, [(HEADERS, next)]);
        write_frame(io, HEADERS, 0x5, next, &[0x88, 0xbe]).await;
        assert_eq!(response.await.unwrap().headers()["x-a"], "1");
    }

    /// A cancelled stream that is no longer in the store.
    #[tokio::test]
    async fn frames_on_forgotten_id() {
        let (mut client, mut io) = connect(&no_retained_resets(), 1 << 17).await;
        let sent = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        cancel(sent, false);
        assert_eq!(stream_frames(&mut io).await, [(RST_STREAM, 1)]);
        assert_ignored(&mut client, &mut io, 1, 3).await;
    }

    /// A stream closed by both sides, or by RST_STREAM of the server, with its
    /// handles alive.
    #[tokio::test]
    async fn frames_on_closed_stream() {
        for reset in [false, true] {
            let (mut client, mut io) = connect(&no_retained_resets(), 1 << 17).await;
            let (response, _body) = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            if reset {
                write_frame(&mut io, RST_STREAM, 0, 1, &[0, 0, 0, 8]).await;
            } else {
                reply(&mut io, 1).await;
            }
            let _response = response.await;
            assert_ignored(&mut client, &mut io, 1, 3).await;
        }
    }

    /// IDs of the server, none of which is opened.
    #[tokio::test]
    async fn frames_on_even_id() {
        for id in [2, 100] {
            let (mut client, mut io) = connect(&no_retained_resets(), 1 << 17).await;
            assert_ignored(&mut client, &mut io, id, 1).await;
        }
    }

    /// `OnWindowUpdate`: an increment of 0 resets an active stream and closes
    /// the connection on stream 0.
    #[tokio::test]
    async fn window_update_of_zero() {
        let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
        let (response, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        write_frame(&mut io, WINDOW_UPDATE, 0, 1, &[0; 4]).await;
        assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, 3)]);
        assert!(response.await.is_err());
        write_frame(&mut io, WINDOW_UPDATE, 0, 0, &[0; 4]).await;
        assert_eq!(all_goaways(&mut io).await, [1]);
    }

    /// Error codes of the GOAWAY frames up to the end of the output.
    async fn all_goaways(io: &mut tokio::io::DuplexStream) -> Vec<u8> {
        let mut out = Vec::new();
        let mut head = [0; 9];
        while io.read_exact(&mut head).await.is_ok() {
            let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let mut payload = vec![0; len];
            io.read_exact(&mut payload).await.unwrap();
            if head[3] == GOAWAY {
                out.push(payload[7]);
            }
        }
        out
    }

    /// `OnStreamError`: a malformed header block of a stream that is not
    /// active is answered with RST_STREAM(PROTOCOL_ERROR); a waiting request
    /// and the IDs to come are not touched.
    #[tokio::test]
    async fn malformed_headers_on_inactive_id() {
        let mut builder = no_retained_resets();
        builder.initial_max_send_streams(1);
        let (mut client, mut io) = connect(&builder, 1 << 16).await;
        let (active, _b1) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        let (waiting, _b2) = get(&mut client.clone(), 1);
        let mut block = INDEXED_FIELD.to_vec();
        block.push(0x88);
        for id in [3, 101, 2] {
            write_frame(&mut io, HEADERS, 0x4, id, &block).await;
            assert_eq!(frames(&mut io).await, [(RST_STREAM, id, 1)]);
        }
        reply(&mut io, 1).await;
        assert_eq!(active.await.unwrap().status(), 200);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        // A closed stream is answered too, each time.
        for _ in 0..2 {
            write_frame(&mut io, HEADERS, 0x4, 1, &block).await;
            assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, 1)]);
        }
        write_frame(&mut io, HEADERS, 0x5, 3, &[0x88, 0xbe]).await;
        assert_eq!(waiting.await.unwrap().headers()["x-a"], "1");
    }

    /// The server is as upstream: RST_STREAM(STREAM_CLOSED) for DATA of a
    /// forgotten stream, GOAWAY for a WINDOW_UPDATE of 0.
    #[tokio::test]
    async fn server_on_forgotten_id() {
        use http::Response;
        use tokio::io::AsyncWriteExt;

        let (mut io, server_io) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut conn = crate::server::handshake(server_io).await.unwrap();
            while let Some(Ok((_req, mut respond))) = conn.accept().await {
                respond.send_response(Response::new(()), true).unwrap();
            }
        });
        io.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await.unwrap();
        write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
        // GET https://a/
        write_frame(&mut io, HEADERS, 0x5, 1, b"\x82\x87\x84\x01\x01a").await;
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        write_frame(&mut io, DATA, 0, 1, b"abc").await;
        assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, 5)]);
        write_frame(&mut io, WINDOW_UPDATE, 0, 1, &[0; 4]).await;
        assert_eq!(all_goaways(&mut io).await, [1]);
    }

    /// The server does not renumber its pushed streams: PUSH_PROMISE has
    /// announced their IDs.
    #[tokio::test]
    async fn pushed_streams_keep_ids() {
        use http::Response;

        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut conn = crate::server::handshake(server_io).await.unwrap();
            let (_req, mut respond) = conn.accept().await.unwrap().unwrap();
            let mut push = |path: &str| {
                let req = Request::get(format!("https://a.test{path}"))
                    .body(())
                    .unwrap();
                respond.push_request(req).unwrap()
            };
            let (mut a, mut b) = (push("/a"), push("/b"));
            tokio::spawn(async move { while conn.accept().await.is_some() {} });
            // PUSH_PROMISE frames are written first.
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            for (pushed, path) in [(&mut b, "/b"), (&mut a, "/a")] {
                let resp = Response::builder().header("path", path).body(()).unwrap();
                pushed.send_response(resp, true).unwrap();
            }
            respond.send_response(Response::new(()), true).unwrap();
        });
        let (mut client, conn) = crate::client::handshake(client_io).await.unwrap();
        tokio::spawn(conn);
        let (mut response, _body): Sent = get(&mut client, 1);
        let mut pushes = response.push_promises();
        for path in ["/a", "/b"] {
            let (req, pushed) = pushes.push_promise().await.unwrap().unwrap().into_parts();
            assert_eq!(req.uri().path(), path);
            assert_eq!(pushed.await.unwrap().headers()["path"], path);
        }
    }

    /// The next `n` frames from the HEADERS frame of stream 1 on: (type, ACK
    /// or END_STREAM, stream id). All the frames up to the end of the output
    /// if it comes first.
    async fn all_frames(io: &mut tokio::io::DuplexStream, n: usize) -> Vec<(u8, bool, u32)> {
        let mut out = Vec::new();
        while out.len() < n {
            let mut head = [0; 9];
            if io.read_exact(&mut head).await.is_err() {
                break;
            }
            let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
            io.read_exact(&mut vec![0; len]).await.unwrap();
            if !out.is_empty() || (head[3], id) == (HEADERS, 1) {
                out.push((head[3], head[4] & 1 != 0, id));
            }
        }
        out
    }

    /// The connection task runs until it can do no more.
    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    /// A request with a body of 40000 bytes (three DATA frames) and trailers.
    fn post(client: &mut crate::client::SendRequest<Bytes>, u: u8) -> Sent {
        let mut req = Request::post("https://a.test/").body(()).unwrap();
        req.extensions_mut().insert(prio(u));
        let mut sent = client.send_request(req, false).unwrap();
        sent.1.send_data(Bytes::from(vec![0; 40_000]), false).unwrap();
        sent.1.send_trailers(http::HeaderMap::new()).unwrap();
        sent
    }

    async fn ended(sent: Sent) {
        assert_eq!(sent.0.await.unwrap().status(), 200);
    }

    fn one_at_a_time() -> crate::client::Builder {
        let mut builder = crate::client::Builder::new();
        builder.initial_max_send_streams(1);
        builder
    }

    /// `GetNextPendingStreamRequest`: the slot goes to the first request of
    /// the highest level.
    #[tokio::test]
    async fn slot_by_level() {
        let (client, mut io) = connect(&one_at_a_time(), 1 << 16).await;
        let mut sent = vec![get(&mut client.clone(), 7)];
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        sent.extend([3, 0, 1, 0].map(|u| get(&mut client.clone(), u)));
        let mut sent: Vec<_> = sent.into_iter().map(Some).collect();
        // The requests in the order of their HEADERS frames.
        for (at, id) in [0, 2, 4, 3, 1].into_iter().zip([1, 3, 5, 7, 9]) {
            if id != 1 {
                assert_eq!(stream_frames(&mut io).await, [(HEADERS, id)]);
            }
            reply(&mut io, id).await;
            ended(sent[at].take().unwrap()).await;
        }
    }

    /// `ChangeStreamRequestPriority`: a waiting request goes to the end of
    /// its new level; `CancelStreamRequest`: it leaves the queue.
    #[tokio::test]
    async fn waiting_changed_and_cancelled() {
        use crate::ext::PriorityHandle;

        for explicit in [true, false] {
            let (client, mut io) = connect(&one_at_a_time(), 1 << 16).await;
            let active = get(&mut client.clone(), 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            let waiting = |u| {
                let h = PriorityHandle::new();
                let mut req = Request::get("https://a.test/").body(()).unwrap();
                req.extensions_mut().insert(prio(u));
                req.extensions_mut().insert(h.clone());
                (client.clone().send_request(req, true).unwrap(), h)
            };
            let (moved, moved_h) = waiting(1);
            let (second, _h) = waiting(1);
            let (cancelled, cancelled_h) = waiting(3);
            let (raised, raised_h) = waiting(7);
            raised_h.set(prio(0));
            cancelled_h.set(prio(0));
            moved_h.set(prio(3));
            moved_h.set(prio(1));
            let _held = cancel(cancelled, explicit);
            assert_eq!(stream_frames(&mut io).await, []);
            reply(&mut io, 1).await;
            ended(active).await;
            for (id, sent) in [(3, raised), (5, second), (7, moved)] {
                assert_eq!(stream_frames(&mut io).await, [(HEADERS, id)]);
                reply(&mut io, id).await;
                ended(sent).await;
            }
            assert_eq!(stream_frames(&mut io).await, []);
        }
    }

    /// `EnqueueResetStreamFrame`: RST_STREAM goes to the end of the level of
    /// its stream.
    #[tokio::test]
    async fn reset_at_end_of_level() {
        for explicit in [true, false] {
            let (mut client, mut io) = connect(&Default::default(), 1 << 10).await;
            let first = get(&mut client, 1);
            let _post = post(&mut client, 2);
            settle().await;
            let _second = get(&mut client, 1);
            let _held = cancel(first, explicit);
            let _third = get(&mut client, 1);
            let _high = get(&mut client, 0);
            assert_eq!(
                all_frames(&mut io, 7).await,
                [
                    (HEADERS, true, 1),
                    (HEADERS, false, 3),
                    (DATA, false, 3),
                    (HEADERS, true, 5),
                    (HEADERS, true, 7),
                    (RST_STREAM, false, 1),
                    (HEADERS, true, 9),
                ]
            );
        }
    }

    /// `ResetStreamIterator`: a stream cancelled in the middle of its body
    /// writes neither the rest of it nor the trailers, and gives its slot
    /// back at once. The frame being written is finished.
    #[tokio::test]
    async fn cancelled_in_body() {
        for explicit in [true, false] {
            let builder = one_at_a_time();
            let (client, mut io) = connect(&builder, 1 << 10).await;
            let sent = post(&mut client.clone(), 0);
            settle().await;
            let _waiting = get(&mut client.clone(), 0);
            let _held = cancel(sent, explicit);
            assert_eq!(
                stream_frames(&mut io).await,
                [(HEADERS, 1), (DATA, 1), (RST_STREAM, 1), (HEADERS, 3)]
            );
        }
    }

    /// A stream with a body cancelled in the write queue: nothing of it is
    /// written, its slot and ID go to the next one.
    #[tokio::test]
    async fn cancelled_unsent_with_body() {
        for explicit in [true, false] {
            let mut builder = crate::client::Builder::new();
            builder.initial_max_send_streams(2);
            let (client, mut io) = connect(&builder, 1 << 10).await;
            let _blocking = post(&mut client.clone(), 0);
            settle().await;
            let unsent = post(&mut client.clone(), 1);
            let _waiting = get(&mut client.clone(), 1);
            settle().await;
            let _held = cancel(unsent, explicit);
            assert_eq!(
                stream_frames(&mut io).await,
                [
                    (HEADERS, 1),
                    (DATA, 1),
                    (DATA, 1),
                    (DATA, 1),
                    (HEADERS, 1),
                    (HEADERS, 3),
                ]
            );
        }
    }

    /// The connection is lost with streams being written, queued and waiting
    /// for a slot: all of them fail, the connection task ends.
    #[tokio::test]
    async fn connection_lost_with_queue() {
        let mut builder = crate::client::Builder::new();
        builder.initial_max_send_streams(3);
        let (client_io, mut io) = tokio::io::duplex(1 << 10);
        let (client, conn) = builder.handshake::<_, Bytes>(client_io).await.unwrap();
        let conn = tokio::spawn(conn);
        preface(&mut io).await;
        let sent = [
            post(&mut client.clone(), 1),
            post(&mut client.clone(), 1),
            get(&mut client.clone(), 0),
            get(&mut client.clone(), 0),
            post(&mut client.clone(), 3),
        ];
        let responses = sent.map(|(response, body)| (tokio::spawn(response), body));
        settle().await;
        drop(io);
        settle().await;
        assert!(conn.is_finished());
        // The input has ended between frames: not an error of the connection.
        conn.await.expect("no panic").unwrap();
        for (response, _body) in responses {
            assert!(response.is_finished());
            assert!(response.await.unwrap().is_err());
        }
        assert!(client.ready().await.is_err());
    }

    /// PING ACK and SETTINGS ACK wait at HIGHEST behind the writes queued
    /// there before and ahead of the lower levels (`EnqueueSessionWrite`).
    #[tokio::test]
    async fn acks_in_queue() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 10).await;
        let _post = post(&mut client, 2);
        settle().await;
        let _low = get(&mut client, 1);
        let _before = get(&mut client, 0);
        write_frame(&mut io, PING, 0, 0, &[0; 8]).await;
        write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
        settle().await;
        let _after = get(&mut client, 0);
        assert_eq!(
            all_frames(&mut io, 7).await,
            [
                (HEADERS, false, 1),
                (DATA, false, 1),
                (HEADERS, true, 3),
                (PING, true, 0),
                (SETTINGS, true, 0),
                (HEADERS, true, 5),
                (HEADERS, true, 7),
            ]
        );
    }

    /// `DoDrainSession` with an error: GOAWAY behind the PING ACK, nothing of
    /// the streams after it.
    #[tokio::test]
    async fn goaway_in_queue() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 10).await;
        let (response, _body) = post(&mut client, 2);
        settle().await;
        write_frame(&mut io, PING, 0, 0, &[0; 8]).await;
        // An increment of 0 is a connection error.
        write_frame(&mut io, WINDOW_UPDATE, 0, 0, &[0; 4]).await;
        assert_eq!(
            all_frames(&mut io, usize::MAX).await,
            [
                (HEADERS, false, 1),
                (DATA, false, 1),
                (PING, true, 0),
                (GOAWAY, false, 0),
            ]
        );
        assert!(response.await.is_err());
    }

    /// The end of the input, between frames or inside one (an error of the
    /// connection): the PING ACK queued before it is written, the frames of
    /// the streams are not.
    #[tokio::test]
    async fn ping_ack_after_eof() {
        use tokio::io::AsyncWriteExt;

        for inside_frame in [false, true] {
            let (client_io, mut io) = tokio::io::duplex(1 << 10);
            let (mut client, conn) = crate::client::handshake(client_io).await.unwrap();
            let conn = tokio::spawn(conn);
            preface(&mut io).await;
            let (response, _body) = post(&mut client, 2);
            settle().await;
            write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
            write_frame(&mut io, PING, 0, 0, &[0; 8]).await;
            if inside_frame {
                io.write_all(&[0, 0, 8, PING]).await.unwrap();
            }
            io.shutdown().await.unwrap();
            assert_eq!(
                all_frames(&mut io, usize::MAX).await,
                [
                    (HEADERS, false, 1),
                    (DATA, false, 1),
                    (SETTINGS, true, 0),
                    (PING, true, 0),
                ]
            );
            assert!(response.await.is_err());
            assert_eq!(conn.await.unwrap().is_err(), inside_frame);
        }
    }

    /// `kSpdySessionMaxQueuedCappedFrames`: a server that sends PING and does
    /// not read is left, without GOAWAY.
    #[tokio::test]
    async fn too_many_acks() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 10).await;
        let (response, _body) = post(&mut client, 2);
        let response = tokio::spawn(response);
        settle().await;
        for _ in 0..10_001 {
            write_frame(&mut io, PING, 0, 0, &[0; 8]).await;
        }
        settle().await;
        assert!(!response.is_finished());
        write_frame(&mut io, PING, 0, 0, &[0; 8]).await;
        settle().await;
        assert!(response.is_finished());
        assert!(response.await.unwrap().is_err());
        let frames = all_frames(&mut io, usize::MAX).await;
        assert_eq!(frames[..2], [(HEADERS, false, 1), (DATA, false, 1)]);
        assert_eq!(frames[2..], vec![(PING, true, 0); 10_001]);
    }

    /// An input giving at most `limit` bytes to a read: every read of the
    /// connection takes of the budget of its task.
    struct Trickle {
        io: tokio::io::DuplexStream,
        limit: usize,
    }

    impl tokio::io::AsyncRead for Trickle {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let limit = self.limit.min(buf.remaining());
            let mut part = vec![0; limit];
            let mut part = tokio::io::ReadBuf::new(&mut part);
            std::task::ready!(std::pin::Pin::new(&mut self.io).poll_read(cx, &mut part))?;
            buf.put_slice(part.filled());
            std::task::Poll::Ready(Ok(()))
        }
    }

    impl tokio::io::AsyncWrite for Trickle {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
        }

        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.io).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
        }
    }

    /// `SpdySession::DoReadLoop` gives way to the writes after 32 KB or 20 ms
    /// of reading: more PING frames in the input at once than the write queue
    /// may hold are all answered, with large reads and with small ones that
    /// use up the budget of the task.
    #[tokio::test]
    async fn pings_at_once() {
        use tokio::io::AsyncWriteExt;

        const PINGS: u32 = 25_000;
        for limit in [usize::MAX, 17, 5] {
            let (client_io, mut io) = tokio::io::duplex(1 << 20);
            let client_io = Trickle { io: client_io, limit };
            let (mut client, conn) = crate::client::handshake(client_io).await.unwrap();
            tokio::spawn(conn);
            preface(&mut io).await;
            let mut input = vec![0, 0, 0, SETTINGS, 0, 0, 0, 0, 0];
            for n in 0..PINGS {
                input.extend([0, 0, 8, PING, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                input.extend(n.to_be_bytes());
            }
            // The pipe takes all of it before the client runs.
            io.write_all(&input).await.unwrap();
            let mut acks = 0;
            while acks < PINGS {
                let mut head = [0; 9];
                io.read_exact(&mut head).await.unwrap();
                let mut payload = vec![0; usize::from(head[1]) << 8 | usize::from(head[2])];
                io.read_exact(&mut payload).await.unwrap();
                if head[3] == PING {
                    assert_eq!((head[4], &payload[4..]), (1, &acks.to_be_bytes()[..]));
                    acks += 1;
                }
            }
            let sent = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            reply(&mut io, 1).await;
            ended(sent).await;
        }
    }

    /// `SpdyStream::IncreaseSendWindowSize`: the window of a stream that has
    /// ended its request is counted on; over 2^31 - 1 the stream is reset.
    #[tokio::test]
    async fn window_update_after_request() {
        const MAX: u32 = 0x7fff_ffff;
        for increments in [&[MAX][..], &[MAX - 65_535, 1]] {
            let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
            let (response, _body) = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            let (last, before) = increments.split_last().unwrap();
            for inc in before {
                write_frame(&mut io, WINDOW_UPDATE, 0, 1, &inc.to_be_bytes()).await;
                assert_eq!(frames(&mut io).await, []);
            }
            write_frame(&mut io, WINDOW_UPDATE, 0, 1, &last.to_be_bytes()).await;
            assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, 3)]);
            assert!(response.await.is_err());
            let sent = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
            reply(&mut io, 3).await;
            ended(sent).await;
        }
    }

    /// `UpdateStreamsSendWindowSize`: SETTINGS_INITIAL_WINDOW_SIZE changes the
    /// window of a stream that has ended its request too.
    #[tokio::test]
    async fn initial_window_after_request() {
        let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
        let (response, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        write_frame(&mut io, SETTINGS, 0, 0, &[0, 4, 0, 0, 0, 0]).await;
        write_frame(&mut io, WINDOW_UPDATE, 0, 1, &[0x7f, 0xff, 0xff, 0xff]).await;
        assert_eq!(frames(&mut io).await, []);
        write_frame(&mut io, WINDOW_UPDATE, 0, 1, &[0, 0, 0, 1]).await;
        assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, 3)]);
        assert!(response.await.is_err());
    }

    /// As above, over 2^31 - 1: an error of the connection, GOAWAY alone.
    #[tokio::test]
    async fn initial_window_overflow() {
        for ended in [true, false] {
            let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
            let req = Request::post("https://a.test/").body(()).unwrap();
            let (response, _body) = client.send_request(req, ended).unwrap();
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            write_frame(&mut io, WINDOW_UPDATE, 0, 1, &(0x7fff_ffff_u32 - 65_535).to_be_bytes()).await;
            assert_eq!(frames(&mut io).await, []);
            // 65536.
            write_frame(&mut io, SETTINGS, 0, 0, &[0, 4, 0, 1, 0, 0]).await;
            assert_eq!(last_frames(&mut io).await, [(GOAWAY, 0, 3)]);
            assert!(response.await.is_err());
        }
    }

    /// The frames up to the end of the output without SETTINGS and PING ACK:
    /// (type, stream id, error code or the last four bytes).
    async fn last_frames(io: &mut tokio::io::DuplexStream) -> Vec<(u8, u32, u32)> {
        let mut out = Vec::new();
        let mut head = [0; 9];
        loop {
            tokio::select! {
                biased;
                read = io.read_exact(&mut head) => if read.is_err() { break },
                () = settle() => panic!("no end of the output after {out:?}"),
            }
            let mut payload = vec![0; usize::from(head[1]) << 8 | usize::from(head[2])];
            io.read_exact(&mut payload).await.unwrap();
            let id = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
            let tail = payload.iter().skip(if head[3] == GOAWAY { 4 } else { 0 }).take(4);
            let tail = tail.fold(0, |n, b| n << 8 | u32::from(*b));
            match head[3] {
                PING | SETTINGS => assert_eq!(head[4] & 1, 1),
                GOAWAY => {
                    assert_eq!(payload[..4], [0; 4], "last_good_stream_id");
                    out.push((GOAWAY, id, tail));
                }
                kind => out.push((kind, id, tail)),
            }
        }
        out
    }

    /// `SpdySession::OnPing`: an ACK without a PING of ours drains the
    /// session with PROTOCOL_ERROR; the ACK of our PING is not checked by
    /// content and is expected once.
    #[tokio::test]
    async fn unexpected_ping_ack() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
        let (response, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        write_frame(&mut io, PING, 1, 0, &[0; 8]).await;
        assert_eq!(last_frames(&mut io).await, [(GOAWAY, 0, 1)]);
        assert!(response.await.is_err());

        let (client_io, mut io) = tokio::io::duplex(1 << 16);
        let (_client, mut conn) = crate::client::handshake(client_io).await.unwrap();
        let mut pings = conn.ping_pong().unwrap();
        let conn = tokio::spawn(conn);
        preface(&mut io).await;
        write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
        pings.send_ping(crate::Ping::opaque()).unwrap();
        settle().await;
        write_frame(&mut io, PING, 1, 0, &[7; 8]).await;
        std::future::poll_fn(|cx| pings.poll_pong(cx)).await.unwrap();
        settle().await;
        assert!(!conn.is_finished());
        write_frame(&mut io, PING, 1, 0, &[7; 8]).await;
        assert_eq!(all_goaways(&mut io).await, [1]);
        assert!(conn.await.unwrap().is_err());
    }

    /// `SpdySession::OnGoAway` has no check of the last stream ID against the
    /// one of the GOAWAY before it.
    #[tokio::test]
    async fn goaway_with_greater_id() {
        let (mut client, mut io) = connect(&Default::default(), 1 << 16).await;
        let active = get(&mut client, 1);
        let refused = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1), (HEADERS, 3)]);
        for last in [1, 3, 0x7fff_ffff_u32] {
            let mut payload = last.to_be_bytes().to_vec();
            payload.extend([0; 4]);
            write_frame(&mut io, GOAWAY, 0, 0, &payload).await;
            assert_eq!(stream_frames(&mut io).await, [], "GOAWAY of {last}");
        }
        assert!(refused.0.await.unwrap_err().is_go_away());
        reply(&mut io, 1).await;
        ended(active).await;
    }

    /// `SpdySession::EnqueueWrite` drops what a draining session queues: the
    /// body given back after the end of the input, or after an error of the
    /// connection, sends no WINDOW_UPDATE.
    #[tokio::test]
    async fn window_update_when_draining() {
        use tokio::io::AsyncWriteExt;

        for error in [false, true] {
            let (mut client, mut io) = connect(&Default::default(), 1 << 10).await;
            let (response, _body) = post(&mut client, 2);
            settle().await;
            write_frame(&mut io, HEADERS, 0x4, 1, &[0x88]).await;
            let mut body = response.await.unwrap().into_body();
            // Over a half of the window.
            for _ in 0..3 {
                write_frame(&mut io, DATA, 0, 1, &[0; 16_384]).await;
            }
            if error {
                // An increment of 0 is a connection error.
                write_frame(&mut io, WINDOW_UPDATE, 0, 0, &[0; 4]).await;
            } else {
                io.shutdown().await.unwrap();
            }
            settle().await;
            body.flow_control().release_capacity(3 * 16_384).unwrap();
            settle().await;
            let mut frames = all_frames(&mut io, usize::MAX).await;
            frames.retain(|f| f.0 != SETTINGS);
            let mut expected = vec![(HEADERS, false, 1), (DATA, false, 1)];
            if error {
                expected.push((GOAWAY, false, 0));
            }
            assert_eq!(frames, expected);
        }
    }

    /// Chromium does not check the dependency of a HEADERS or PRIORITY frame:
    /// a stream depending on itself gets its response, and the header block
    /// is decoded.
    #[tokio::test]
    async fn self_dependency() {
        let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
        let (response, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        write_frame(&mut io, PRIORITY, 0, 1, &[0, 0, 0, 1, 15]).await;
        assert_eq!(frames(&mut io).await, []);
        let mut payload = vec![0, 0, 0, 1, 15, 0x88];
        payload.extend(INDEXED_FIELD);
        write_frame(&mut io, HEADERS, 0x25, 1, &payload).await;
        assert_eq!(frames(&mut io).await, []);
        assert_eq!(response.await.unwrap().headers()["x-a"], "1");
        let (response, _body) = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        write_frame(&mut io, HEADERS, 0x5, 3, &[0x88, 0xbe]).await;
        assert_eq!(response.await.unwrap().headers()["x-a"], "1");
    }

    /// The server resets a stream depending on itself, as upstream, with its
    /// header block decoded.
    #[tokio::test]
    async fn server_self_dependency() {
        use tokio::io::AsyncWriteExt;

        let (mut io, server_io) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut conn = crate::server::handshake(server_io).await.unwrap();
            while let Some(Ok((req, mut respond))) = conn.accept().await {
                assert_eq!(req.headers()["x-a"], "1");
                respond.send_response(http::Response::new(()), true).unwrap();
            }
        });
        io.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await.unwrap();
        write_frame(&mut io, SETTINGS, 0, 0, &[]).await;
        // GET https://a/
        let mut payload = b"\0\0\0\x01\x0f\x82\x87\x84\x01\x01a".to_vec();
        payload.extend(INDEXED_FIELD);
        write_frame(&mut io, HEADERS, 0x25, 1, &payload).await;
        assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, 1)]);
        write_frame(&mut io, HEADERS, 0x5, 3, b"\x82\x87\x84\x01\x01a\xbe").await;
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        write_frame(&mut io, PRIORITY, 0, 5, &[0, 0, 0, 5, 15]).await;
        assert_eq!(frames(&mut io).await, [(RST_STREAM, 5, 1)]);
    }

    /// `SpdyStream::OnDataReceived` and `OnHeadersReceived` out of turn while
    /// the request is being sent: RST_STREAM, the connection goes on and gets
    /// its window back.
    #[tokio::test]
    async fn frames_after_end_of_response() {
        const PROTOCOL_ERROR: u32 = 1;
        const STREAM_CLOSED: u32 = 5;
        type Frame = (u8, u8, &'static [u8]);
        const RESPONSE: Frame = (HEADERS, 0x4, &[0x88]);
        const RESPONSE_END: Frame = (HEADERS, 0x5, &[0x88]);
        const BODY: Frame = (DATA, 0, &[0; 16_384]);
        const BODY_END: Frame = (DATA, 1, &[0; 16_384]);
        const EMPTY: Frame = (DATA, 0, &[]);
        const PADDING: Frame = (DATA, 0x8, &[3, 0, 0, 0]);
        const EMPTY_END: Frame = (DATA, 1, &[]);
        const TRAILERS: Frame = (HEADERS, 0x5, INDEXED_FIELD);
        let cases: [(&[Frame], Frame, u32); 10] = [
            (&[], BODY, PROTOCOL_ERROR),
            (&[EMPTY, PADDING], EMPTY_END, PROTOCOL_ERROR),
            (&[RESPONSE_END, EMPTY, PADDING], BODY, STREAM_CLOSED),
            (&[RESPONSE_END], EMPTY_END, STREAM_CLOSED),
            (&[RESPONSE, BODY_END], BODY_END, STREAM_CLOSED),
            (&[RESPONSE_END], TRAILERS, STREAM_CLOSED),
            (&[RESPONSE, TRAILERS, EMPTY, PADDING], BODY, PROTOCOL_ERROR),
            (&[RESPONSE, TRAILERS], BODY_END, PROTOCOL_ERROR),
            (&[RESPONSE, TRAILERS], EMPTY_END, STREAM_CLOSED),
            (&[RESPONSE, TRAILERS], TRAILERS, PROTOCOL_ERROR),
        ];
        for (i, (before, last, code)) in cases.into_iter().enumerate() {
            let (mut client, mut io) = connect(&no_retained_resets(), 1 << 17).await;
            let req = Request::post("https://a.test/").body(()).unwrap();
            let sent = client.send_request(req, false).unwrap();
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
            for (kind, flags, payload) in before {
                write_frame(&mut io, *kind, *flags, 1, payload).await;
            }
            assert_eq!(frames(&mut io).await, [], "case {i}");
            write_frame(&mut io, last.0, last.1, 1, last.2).await;
            assert_eq!(frames(&mut io).await, [(RST_STREAM, 1, code)], "case {i}");
            drop(sent);
            // Over a half of the connection window with what is above.
            let mut window = 0;
            for _ in 0..3 {
                write_frame(&mut io, DATA, 0, 1, &[0; 16_384]).await;
                for f in frames(&mut io).await {
                    assert_eq!((f.0, f.1), (WINDOW_UPDATE, 0), "case {i}");
                    window += f.2;
                }
            }
            let bytes = before.iter().chain([&last]).filter(|f| f.0 == DATA).map(|f| f.2.len());
            let bytes = bytes.sum::<usize>() as u32;
            assert!(window >= bytes + 2 * 16_384, "case {i}: {window}, {bytes}");
            let sent = get(&mut client, 1);
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
            reply(&mut io, 3).await;
            ended(sent).await;
        }
    }

    /// `SpdySession::OnRstStream` (of an active stream), `OnGoAway` (with any
    /// last stream ID) and `DoDrainSession` with HTTP_1_1_REQUIRED: all the
    /// streams end with it, the connection is closed without GOAWAY.
    #[tokio::test]
    async fn http_1_1_required_ends_the_session() {
        const REQUIRED: [u8; 4] = [0, 0, 0, 13];
        let cases: [(u8, u32, Vec<u8>); 3] = [
            (RST_STREAM, 1, REQUIRED.to_vec()),
            (GOAWAY, 0, [[0, 0, 0, 0], REQUIRED].concat()),
            (GOAWAY, 0, [[0, 0, 0, 3], REQUIRED].concat()),
        ];
        for (i, (kind, id, payload)) in cases.into_iter().enumerate() {
            let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
            let sent = [get(&mut client, 1), get(&mut client, 1)];
            assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1), (HEADERS, 3)]);
            write_frame(&mut io, kind, 0, id, &payload).await;
            for (response, _body) in sent {
                let e = response.await.unwrap_err();
                assert!(e.is_go_away() && e.is_remote(), "case {i}: {e:?}");
                assert_eq!(e.reason(), Some(crate::Reason::HTTP_1_1_REQUIRED), "case {i}");
            }
            let mut rest = Vec::new();
            io.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, [], "case {i}");
        }

        // Not of an active stream: nothing.
        let (mut client, mut io) = connect(&no_retained_resets(), 1 << 16).await;
        let sent = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 1)]);
        reply(&mut io, 1).await;
        ended(sent).await;
        write_frame(&mut io, RST_STREAM, 0, 1, &REQUIRED).await;
        let sent = get(&mut client, 1);
        assert_eq!(stream_frames(&mut io).await, [(HEADERS, 3)]);
        reply(&mut io, 3).await;
        ended(sent).await;
    }
}
