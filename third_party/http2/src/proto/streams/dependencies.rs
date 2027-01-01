// Copyright 2016 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Untra: ported from Chromium 157.0.8103.78,
// net/spdy/http2_priority_dependencies.cc (`Http2PriorityDependencies`). The
// dependency graph is a single list: per SPDY priority (urgency), streams in
// order of creation. The weight of a stream is the one of its
// `StreamPriority` (Chromium: `Spdy3PriorityToHttp2Weight(priority)`; here the
// caller takes it from the profile), the dependency is always the one of its
// `StreamPriority` too (Chromium: always exclusive).

use std::collections::VecDeque;

use crate::ext::StreamPriority;
use crate::frame::{StreamDependency, StreamId};

/// `spdy::kV3LowestPriority`.
const LOWEST: usize = 7;

/// `Http2PriorityDependencies::DependencyUpdate`: a PRIORITY frame to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DependencyUpdate {
    pub(crate) id: StreamId,
    pub(crate) parent_stream_id: StreamId,
    /// Wire weight (weight − 1).
    pub(crate) weight: u8,
    pub(crate) exclusive: bool,
}

impl DependencyUpdate {
    fn new(id: StreamId, parent: Option<StreamId>, p: &StreamPriority) -> Self {
        DependencyUpdate {
            id,
            parent_stream_id: parent.unwrap_or(StreamId::ZERO),
            weight: p.weight(),
            exclusive: p.is_exclusive(),
        }
    }

    pub(crate) fn dependency(&self) -> StreamDependency {
        StreamDependency::new(self.parent_stream_id, self.weight, self.exclusive)
    }
}

/// `Http2PriorityDependencies`.
#[derive(Debug, Default)]
pub(crate) struct Dependencies {
    /// `id_priority_lists_`: per SPDY priority, streams in order of entry.
    lists: [VecDeque<(StreamId, StreamPriority)>; LOWEST + 1],
}

/// SPDY priority of `p` (`spdy::SpdyPriority`, 0..=7).
fn level(p: &StreamPriority) -> usize {
    usize::from(p.urgency()).min(LOWEST)
}

impl Dependencies {
    /// `OnStreamCreation`: the parent is the last stream of the nearest
    /// non-empty level with priority `>= p` (`PriorityLowerBound`), else 0.
    /// Stream ids are not reused, so `id` is new.
    pub(crate) fn on_creation(&mut self, id: StreamId, p: StreamPriority) -> StreamDependency {
        debug_assert!(self.find(id).is_none(), "stream {id:?} created twice");
        let parent = self.lower_bound(level(&p));
        self.lists[level(&p)].push_back((id, p));
        DependencyUpdate::new(id, parent, &p).dependency()
    }

    /// `OnStreamUpdate`: the PRIORITY frames of a change of `id`'s priority —
    /// only if its parent changes (then its child first moves to its old
    /// parent); `id` moves to the end of its new level in any case.
    pub(crate) fn on_update(&mut self, id: StreamId, p: StreamPriority) -> Vec<DependencyUpdate> {
        let mut result = Vec::with_capacity(2);
        let Some((l, i)) = self.find(id) else {
            return result;
        };
        if l == level(&p) {
            return result;
        }
        let old_parent = self.parent_of(id);
        let mut new_parent = self.lower_bound(level(&p));
        // Moving `id` from MEDIUM to LOW where HIGH = {other}, MEDIUM = {id}
        // and LOW = {}: `PriorityLowerBound` is `id` itself; its parent does
        // not change.
        if new_parent == Some(id) {
            new_parent = old_parent;
        }
        if old_parent != new_parent {
            if let Some((child, cp)) = self.child_of(id) {
                result.push(DependencyUpdate::new(child, old_parent, &cp));
            }
            result.push(DependencyUpdate::new(id, new_parent, &p));
        }
        self.lists[l].remove(i);
        self.lists[level(&p)].push_back((id, p));
        result
    }

    /// `OnStreamDestruction`.
    pub(crate) fn on_destruction(&mut self, id: StreamId) {
        if let Some((l, i)) = self.find(id) {
            self.lists[l].remove(i);
        }
    }

    /// Whether `id` is in the graph.
    pub(crate) fn contains(&self, id: StreamId) -> bool {
        self.find(id).is_some()
    }

    /// Streams in the graph, in no particular order.
    pub(crate) fn ids(&self) -> impl Iterator<Item = StreamId> + '_ {
        self.lists.iter().flatten().map(|(id, _)| *id)
    }

    /// `entry_by_stream_id_`: level and position of `id`.
    fn find(&self, id: StreamId) -> Option<(usize, usize)> {
        self.lists
            .iter()
            .enumerate()
            .find_map(|(l, list)| list.iter().position(|(s, _)| *s == id).map(|i| (l, i)))
    }

    /// `PriorityLowerBound`: the last stream of the nearest non-empty level
    /// `<= level`.
    fn lower_bound(&self, level: usize) -> Option<StreamId> {
        self.lists[..=level]
            .iter()
            .rev()
            .find_map(|l| l.back().map(|(id, _)| *id))
    }

    /// `ParentOfStream`.
    fn parent_of(&self, id: StreamId) -> Option<StreamId> {
        let (l, i) = self.find(id)?;
        if i > 0 {
            return Some(self.lists[l][i - 1].0);
        }
        // At the head of its level: the last stream of the next-highest
        // non-empty level.
        if l == 0 {
            return None;
        }
        self.lower_bound(l - 1)
    }

    /// `ChildOfStream`.
    fn child_of(&self, id: StreamId) -> Option<(StreamId, StreamPriority)> {
        let (l, i) = self.find(id)?;
        if let Some(next) = self.lists[l].get(i + 1) {
            return Some(*next);
        }
        // At the end of its level: the head of the next-lowest non-empty level.
        self.lists[l + 1..].iter().find_map(|list| list.front().copied())
    }
}

/// Chromium `net/spdy/http2_priority_dependencies_unittest.cc` (same tag), with
/// its expectations. Weights: `Spdy3PriorityToHttp2Weight` of tag 157.
#[cfg(test)]
mod tests {
    use super::*;

    const HIGHEST: u8 = 0;
    const MEDIUM: u8 = 1;
    const LOW: u8 = 2;
    const LOWEST: u8 = 7;

    /// `spdy::Spdy3PriorityToHttp2Weight` (spdy_protocol.cc:60-64).
    fn weight(u: u8) -> u16 {
        const STEPS: f32 = 255.9 / 7.0;
        (STEPS * f32::from(7 - u)) as u16 + 1
    }

    fn p(u: u8) -> StreamPriority {
        StreamPriority::new(u, (weight(u) - 1) as u8, true)
    }

    fn id(n: u32) -> StreamId {
        StreamId::from(n)
    }

    #[derive(Default)]
    struct T(Dependencies);

    impl T {
        /// `TestStreamCreation`.
        fn create(&mut self, n: u32, u: u8, parent: u32) {
            let got = self.0.on_creation(id(n), p(u));
            assert_eq!(got, StreamDependency::new(id(parent), p(u).weight(), true), "OnStreamCreation({n}, {u})");
        }

        /// `TestStreamUpdate`: (id, parent id, weight).
        fn update(&mut self, n: u32, u: u8, want: &[(u32, u32, u16)]) {
            let got: Vec<_> = self
                .0
                .on_update(id(n), p(u))
                .into_iter()
                .map(|d| {
                    assert!(d.exclusive);
                    (u32::from(d.id), u32::from(d.parent_stream_id), u16::from(d.weight) + 1)
                })
                .collect();
            assert_eq!(got, want, "OnStreamUpdate({n}, {u})");
        }

        fn destroy(&mut self, n: u32) {
            self.0.on_destruction(id(n));
        }
    }

    #[test]
    fn spdy3_weights() {
        let w: Vec<_> = (0..=7).map(weight).collect();
        assert_eq!(w, [256, 220, 183, 147, 110, 74, 37, 1]);
    }

    #[test]
    fn same_priority() {
        let mut t = T::default();
        t.create(1, MEDIUM, 0);
        t.create(2, MEDIUM, 1);
        t.create(3, MEDIUM, 2);
    }

    #[test]
    fn different_priority_increasing() {
        let mut t = T::default();
        t.create(1, LOWEST, 0);
        t.create(2, MEDIUM, 0);
        t.create(3, HIGHEST, 0);
    }

    #[test]
    fn different_priority_decreasing() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        t.create(2, MEDIUM, 1);
        t.create(3, LOWEST, 2);
    }

    #[test]
    fn completion_before_issue() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        t.destroy(1);
        t.create(2, MEDIUM, 0);
        t.destroy(2);
        t.create(3, LOWEST, 0);
    }

    #[test]
    fn some_completions() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        t.create(2, MEDIUM, 1);
        t.destroy(2);
        t.create(3, LOWEST, 1);
    }

    #[test]
    fn complex() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        t.create(2, MEDIUM, 1);
        t.create(3, MEDIUM, 2);
        t.destroy(1);
        t.create(4, MEDIUM, 3);
        t.create(5, LOWEST, 4);
        t.create(6, MEDIUM, 4);
        t.destroy(3);
        t.create(7, MEDIUM, 6);
        t.create(8, LOW, 7);
        for n in [2, 4, 5, 6, 7] {
            t.destroy(n);
        }
        t.create(9, MEDIUM, 0);
        t.create(10, HIGHEST, 0);
    }

    #[test]
    fn update_single_stream() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        for u in [HIGHEST, MEDIUM, LOWEST, HIGHEST] {
            t.update(1, u, &[]);
        }
    }

    #[test]
    fn update_three_streams() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        t.create(2, MEDIUM, 1);
        t.create(3, LOWEST, 2);
        let (highest, medium, lowest) = (weight(HIGHEST), weight(MEDIUM), weight(LOWEST));
        t.update(1, HIGHEST, &[]);
        t.update(2, MEDIUM, &[]);
        t.update(3, LOWEST, &[]);
        t.update(1, MEDIUM, &[(2, 0, medium), (1, 2, medium)]);
        t.update(3, HIGHEST, &[(3, 0, highest)]);
        t.update(3, LOWEST, &[(2, 0, medium), (3, 1, lowest)]);
        t.update(1, HIGHEST, &[(3, 2, lowest), (1, 0, highest)]);
    }

    #[test]
    fn update_complex() {
        let mut t = T::default();
        t.create(1, HIGHEST, 0);
        t.create(2, LOWEST, 1);
        t.create(3, LOWEST, 2);
        t.create(4, HIGHEST, 1);
        t.create(5, MEDIUM, 4);
        t.create(6, MEDIUM, 5);
        t.create(7, LOW, 6);
        let (highest, medium, lowest) = (weight(HIGHEST), weight(MEDIUM), weight(LOWEST));
        t.update(2, HIGHEST, &[(3, 7, lowest), (2, 4, highest)]);
        t.update(3, MEDIUM, &[(3, 6, medium)]);
    }
}
