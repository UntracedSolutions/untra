use super::*;

use indexmap::{self, IndexMap};

use std::convert::Infallible;
use std::fmt;
use std::marker::PhantomData;
use std::ops;

use crate::tracing;

/// Storage for streams
#[derive(Debug)]
pub(super) struct Store {
    slab: slab::Slab<Stream>,
    ids: IndexMap<StreamId, SlabIndex>,
    /// Untra: `Stream::key_id` of the next stream.
    next_key: u64,
}

/// "Pointer" to an entry in the store
pub(super) struct Ptr<'a> {
    key: Key,
    store: &'a mut Store,
}

/// References an entry in the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    index: SlabIndex,
    /// ABA guard, since slab indices could be re-used with a new stream.
    ///
    /// Untra: the number of the stream in the store (`Stream::key_id`), not
    /// its ID: the ID may change (`Store::swap_ids`) and be given to another
    /// stream (`Send::close_unsent`) before its HEADERS frame is written.
    key_id: u64,
}

// We can never have more than `StreamId::MAX` streams in the store,
// so we can save a smaller index (u32 vs usize).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlabIndex(u32);

pub(super) struct Queue<N> {
    indices: Option<store::Indices>,
    _p: PhantomData<N>,
}

pub(super) trait Next {
    fn next(stream: &Stream) -> Option<Key>;

    fn set_next(stream: &mut Stream, key: Option<Key>);

    fn take_next(stream: &mut Stream) -> Option<Key>;

    fn is_queued(stream: &Stream) -> bool;

    fn set_queued(stream: &mut Stream, val: bool);
}

/// A linked list
#[derive(Debug, Clone, Copy)]
struct Indices {
    pub head: Key,
    pub tail: Key,
}

pub(super) enum Entry<'a> {
    Occupied(OccupiedEntry<'a>),
    Vacant(VacantEntry<'a>),
}

pub(super) struct OccupiedEntry<'a> {
    ids: indexmap::map::OccupiedEntry<'a, StreamId, SlabIndex>,
    slab: &'a slab::Slab<Stream>,
}

pub(super) struct VacantEntry<'a> {
    ids: indexmap::map::VacantEntry<'a, StreamId, SlabIndex>,
    slab: &'a mut slab::Slab<Stream>,
    next_key: &'a mut u64,
}

pub(super) trait Resolve {
    fn resolve(&mut self, key: Key) -> Ptr<'_>;
}

// ===== impl Store =====

impl Store {
    pub fn new() -> Self {
        Store {
            slab: slab::Slab::new(),
            ids: IndexMap::new(),
            next_key: 0,
        }
    }

    pub fn find_mut(&mut self, id: &StreamId) -> Option<Ptr<'_>> {
        let index = match self.ids.get(id) {
            Some(key) => *key,
            None => return None,
        };
        let key_id = self.slab[index.0 as usize].key_id;

        Some(Ptr {
            key: Key { index, key_id },
            store: self,
        })
    }

    /// Untra: the stream of `key`, if it is still in the store.
    pub fn find_by_key(&mut self, key: Key) -> Option<Ptr<'_>> {
        self.slab
            .get(key.index.0 as usize)
            .filter(|s| s.key_id == key.key_id)?;
        Some(Ptr { key, store: self })
    }

    /// Untra: the streams whose first HEADERS frame is not yet written.
    fn pending_headers(&self) -> impl Iterator<Item = (StreamId, Key)> + '_ {
        self.slab
            .iter()
            .filter(|(_, s)| s.is_headers_pending)
            .map(|(index, s)| {
                let key = Key {
                    index: SlabIndex(index as u32),
                    key_id: s.key_id,
                };
                (s.id, key)
            })
    }

    /// Untra: of `pending_headers`, the one with the lowest ID below `below`.
    pub fn lowest_pending_headers(&self, below: StreamId) -> Option<Key> {
        self.pending_headers()
            .filter(|(id, _)| *id < below)
            .min_by_key(|(id, _)| *id)
            .map(|(_, key)| key)
    }

    /// Untra: of `pending_headers`, the one with the highest ID above `above`.
    pub fn highest_pending_headers(&self, above: StreamId) -> Option<Key> {
        self.pending_headers()
            .filter(|(id, _)| *id > above)
            .max_by_key(|(id, _)| *id)
            .map(|(_, key)| key)
    }

    /// Untra: the streams `a` and `b` exchange their IDs (neither is known
    /// to the peer yet).
    pub fn swap_ids(&mut self, a: Key, b: Key) {
        let a_id = self[a].id;
        let b_id = self[b].id;
        self[a].id = b_id;
        self[b].id = a_id;
        self.ids.insert(a_id, b.index);
        self.ids.insert(b_id, a.index);
    }

    pub fn insert(&mut self, id: StreamId, val: Stream) -> Ptr<'_> {
        let key = insert_stream(&mut self.slab, &mut self.next_key, val);
        assert!(self.ids.insert(id, key.index).is_none());

        Ptr { key, store: self }
    }

    pub fn find_entry(&mut self, id: StreamId) -> Entry<'_> {
        use self::indexmap::map::Entry::*;

        match self.ids.entry(id) {
            Occupied(e) => Entry::Occupied(OccupiedEntry {
                ids: e,
                slab: &self.slab,
            }),
            Vacant(e) => Entry::Vacant(VacantEntry {
                ids: e,
                slab: &mut self.slab,
                next_key: &mut self.next_key,
            }),
        }
    }

    #[allow(clippy::blocks_in_conditions)]
    pub(crate) fn for_each<F>(&mut self, mut f: F)
    where
        F: FnMut(Ptr),
    {
        match self.try_for_each(|ptr| {
            f(ptr);
            Ok::<_, Infallible>(())
        }) {
            Ok(()) => (),
            #[allow(unused)]
            Err(infallible) => match infallible {},
        }
    }

    pub fn try_for_each<F, E>(&mut self, mut f: F) -> Result<(), E>
    where
        F: FnMut(Ptr) -> Result<(), E>,
    {
        let mut len = self.ids.len();
        let mut i = 0;

        while i < len {
            // Get the key by index, this makes the borrow checker happy
            let index = *self.ids.get_index(i).unwrap().1;
            let key_id = self.slab[index.0 as usize].key_id;

            f(Ptr {
                key: Key { index, key_id },
                store: self,
            })?;

            // TODO: This logic probably could be better...
            let new_len = self.ids.len();

            if new_len < len {
                debug_assert!(new_len == len - 1);
                len -= 1;
            } else {
                i += 1;
            }
        }

        Ok(())
    }
}

/// Untra: puts the stream in the slab under the next number.
fn insert_stream(slab: &mut slab::Slab<Stream>, next_key: &mut u64, mut val: Stream) -> Key {
    let key_id = *next_key;
    *next_key += 1;
    val.key_id = key_id;
    Key {
        index: SlabIndex(slab.insert(val) as u32),
        key_id,
    }
}

impl Resolve for Store {
    fn resolve(&mut self, key: Key) -> Ptr<'_> {
        Ptr { key, store: self }
    }
}

impl ops::Index<Key> for Store {
    type Output = Stream;

    fn index(&self, key: Key) -> &Self::Output {
        self.slab
            .get(key.index.0 as usize)
            .filter(|s| s.key_id == key.key_id)
            .unwrap_or_else(|| {
                panic!("dangling store key {:?}", key);
            })
    }
}

impl ops::IndexMut<Key> for Store {
    fn index_mut(&mut self, key: Key) -> &mut Self::Output {
        self.slab
            .get_mut(key.index.0 as usize)
            .filter(|s| s.key_id == key.key_id)
            .unwrap_or_else(|| {
                panic!("dangling store key {:?}", key);
            })
    }
}

impl Store {
    #[cfg(feature = "unstable")]
    pub fn num_active_streams(&self) -> usize {
        self.ids.len()
    }

    #[cfg(feature = "unstable")]
    pub fn num_wired_streams(&self) -> usize {
        self.slab.len()
    }
}

// While running http2 unit/integration tests, enable this debug assertion.
//
// In practice, we don't need to ensure this. But the integration tests
// help to make sure we've cleaned up in cases where we could (like, the
// runtime isn't suddenly dropping the task for unknown reasons).
#[cfg(feature = "unstable")]
impl Drop for Store {
    fn drop(&mut self) {
        use std::thread;

        if !thread::panicking() {
            debug_assert!(self.slab.is_empty());
        }
    }
}

// ===== impl Queue =====

impl<N> Queue<N>
where
    N: Next,
{
    pub fn new() -> Self {
        Queue {
            indices: None,
            _p: PhantomData,
        }
    }

    pub fn take(&mut self) -> Self {
        Queue {
            indices: self.indices.take(),
            _p: PhantomData,
        }
    }

    /// Queue the stream.
    ///
    /// If the stream is already contained by the list, return `false`.
    pub fn push(&mut self, stream: &mut store::Ptr) -> bool {
        tracing::trace!("Queue::push_back");

        if N::is_queued(stream) {
            tracing::trace!(" -> already queued");
            return false;
        }

        N::set_queued(stream, true);

        // The next pointer shouldn't be set
        debug_assert!(N::next(stream).is_none());

        // Queue the stream
        match self.indices {
            Some(ref mut idxs) => {
                tracing::trace!(" -> existing entries");

                // Update the current tail node to point to `stream`
                let key = stream.key();
                N::set_next(&mut stream.resolve(idxs.tail), Some(key));

                // Update the tail pointer
                idxs.tail = stream.key();
            }
            None => {
                tracing::trace!(" -> first entry");
                self.indices = Some(store::Indices {
                    head: stream.key(),
                    tail: stream.key(),
                });
            }
        }

        true
    }

    pub fn pop<'a, R>(&mut self, store: &'a mut R) -> Option<store::Ptr<'a>>
    where
        R: Resolve,
    {
        if let Some(mut idxs) = self.indices {
            let mut stream = store.resolve(idxs.head);

            if idxs.head == idxs.tail {
                assert!(N::next(&stream).is_none());
                self.indices = None;
            } else {
                idxs.head = N::take_next(&mut stream).unwrap();
                self.indices = Some(idxs);
            }

            debug_assert!(N::is_queued(&stream));
            N::set_queued(&mut stream, false);

            return Some(stream);
        }

        None
    }

    /// Untra: takes the stream out of the queue, wherever it is.
    pub fn remove(&mut self, stream: &mut store::Ptr) {
        if !N::is_queued(stream) {
            return;
        }
        let key = stream.key();
        let next = N::take_next(stream);
        N::set_queued(stream, false);

        let mut idxs = self.indices.expect("queued stream, empty queue");
        if idxs.head == key {
            self.indices = next.map(|head| store::Indices { head, ..idxs });
            return;
        }
        let mut at = idxs.head;
        loop {
            let mut prev = stream.resolve(at);
            let after = N::next(&prev).expect("queued stream not in the queue");
            if after == key {
                N::set_next(&mut prev, next);
                break;
            }
            at = after;
        }
        if idxs.tail == key {
            idxs.tail = at;
        }
        self.indices = Some(idxs);
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_none()
    }

    pub fn pop_if<'a, R, F>(&mut self, store: &'a mut R, f: F) -> Option<store::Ptr<'a>>
    where
        R: Resolve,
        F: Fn(&Stream) -> bool,
    {
        if let Some(idxs) = self.indices {
            let should_pop = f(&store.resolve(idxs.head));
            if should_pop {
                return self.pop(store);
            }
        }

        None
    }
}

impl<N> fmt::Debug for Queue<N> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Queue")
            .field("indices", &self.indices)
            // skip phantom data
            .finish()
    }
}

// ===== impl Ptr =====

impl<'a> Ptr<'a> {
    /// Returns the Key associated with the stream
    pub fn key(&self) -> Key {
        self.key
    }

    pub fn store_mut(&mut self) -> &mut Store {
        self.store
    }

    /// Remove the stream from the store
    pub fn remove(self) -> StreamId {
        // The stream must have been unlinked before this point
        debug_assert!(self.store.ids.get(&self.id) != Some(&self.key.index));

        // Remove the stream state
        let stream = self.store.slab.remove(self.key.index.0 as usize);
        assert_eq!(stream.key_id, self.key.key_id);
        stream.id
    }

    /// Remove the StreamId -> stream state association.
    ///
    /// This will effectively remove the stream as far as the H2 protocol is
    /// concerned.
    ///
    /// Untra: the ID may belong to another stream by now
    /// (`Send::close_unsent`).
    pub fn unlink(&mut self) {
        let id = self.id;
        if self.store.ids.get(&id) == Some(&self.key.index) {
            self.store.ids.swap_remove(&id);
        }
    }
}

impl<'a> Resolve for Ptr<'a> {
    fn resolve(&mut self, key: Key) -> Ptr<'_> {
        Ptr {
            key,
            store: &mut *self.store,
        }
    }
}

impl<'a> ops::Deref for Ptr<'a> {
    type Target = Stream;

    fn deref(&self) -> &Stream {
        &self.store[self.key]
    }
}

impl<'a> ops::DerefMut for Ptr<'a> {
    fn deref_mut(&mut self) -> &mut Stream {
        &mut self.store[self.key]
    }
}

impl<'a> fmt::Debug for Ptr<'a> {
    fn fmt(&self, fmt: &mut fmt::Formatter) -> fmt::Result {
        (**self).fmt(fmt)
    }
}

// ===== impl OccupiedEntry =====

impl<'a> OccupiedEntry<'a> {
    pub fn key(&self) -> Key {
        let index = *self.ids.get();
        let key_id = self.slab[index.0 as usize].key_id;
        Key { index, key_id }
    }
}

// ===== impl VacantEntry =====

impl<'a> VacantEntry<'a> {
    pub fn insert(self, value: Stream) -> Key {
        // Insert the value in the slab
        let key = insert_stream(self.slab, self.next_key, value);

        // Insert the handle in the ID map
        self.ids.insert(key.index);

        key
    }
}
