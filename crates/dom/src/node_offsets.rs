//! Смещения прокрутки, записанные у самих узлов: плотный номер (`untra_layout::ScrollState`) их не
//! удержит — у узла его нет или он сменится. Запись, поиск и снятие — O(1).

use crate::Node;
use untra_js::{Gc, GcCell, Member, MemberVec, Root, Scope, Trace};
use untra_layout::ScrollOffset;

/// Какой это список: место узла в каждом — своё.
#[derive(Clone, Copy)]
pub(crate) enum List {
    /// `NodeRare::scrolled_aside`.
    Aside,
    /// `AnimationFrames::clamped`.
    Clamped,
}

/// Место узла в списке и его смещение, по [`List`].
pub(crate) type Places = [Option<(u32, ScrollOffset)>; 2];

/// Место списка; пустое — узел забран: держать снятый узел список не должен.
#[derive(Trace)]
struct Place {
    node: Member<Node>,
}

/// Узел (документ — окно) и его смещение, в порядке записи.
#[derive(Trace)]
pub(crate) struct NodeOffsets {
    nodes: MemberVec<Place>,
    #[no_trace]
    list: List,
    #[no_trace]
    live: GcCell<usize>,
}

impl NodeOffsets {
    pub(crate) fn new(list: List) -> Self {
        NodeOffsets { nodes: MemberVec::new(), list, live: GcCell::new(0) }
    }

    pub(crate) fn len(&self, cx: &mut Scope<'_, '_>) -> usize {
        self.live.get(cx)
    }

    pub(crate) fn is_empty(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.len(cx) == 0
    }

    pub(crate) fn has<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
        self.find(cx, n).is_some()
    }

    /// Записывает смещение узла; уже записанное остаётся.
    pub(crate) fn keep<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, at: ScrollOffset) {
        if self.has(cx, n) {
            return;
        }
        let place = self.nodes.len(cx) as u32;
        let slot = Gc::new(cx, Place { node: Member::empty() });
        slot.node.set(cx, Some(n));
        self.nodes.push(cx, slot);
        self.set(cx, n, Some((place, at)));
        self.live.with(cx, |live| *live += 1);
    }

    /// Забирает смещение узла.
    pub(crate) fn take<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<ScrollOffset> {
        let (place, at) = self.find(cx, n)?;
        self.set(cx, n, None);
        if let Some(slot) = self.nodes.get(cx, place as usize) {
            slot.node.set(cx, None);
        }
        let live = self.live.with(cx, |live| {
            *live -= 1;
            *live
        });
        if live == 0 {
            self.clear(cx);
        } else if self.nodes.len(cx) > 2 * live + 16 {
            // Пустых больше половины: список пишется заново, в среднем O(1) на снятие.
            for (n, at) in self.drain(cx) {
                let n = n.get(cx);
                self.keep(cx, n, at);
            }
        }
        Some(at)
    }

    pub(crate) fn all<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<(Root<Node>, ScrollOffset)> {
        let mut all = Vec::with_capacity(self.len(cx));
        for i in 0..self.nodes.len(cx) {
            let Some(n) = self.node_at(cx, i) else { continue };
            if let Some((_, at)) = self.find(cx, n).filter(|&(place, _)| place as usize == i) {
                all.push((Root::new(n), at));
            }
        }
        all
    }

    /// Забирает все.
    pub(crate) fn drain<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<(Root<Node>, ScrollOffset)> {
        let all = self.all(cx);
        for (n, _) in &all {
            let n = n.get(cx);
            self.set(cx, n, None);
        }
        self.clear(cx);
        all
    }

    fn node_at<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, Node>> {
        self.nodes.get(cx, i)?.node.get(cx)
    }

    fn clear(&self, cx: &mut Scope<'_, '_>) {
        for i in (0..self.nodes.len(cx)).rev() {
            self.nodes.remove(cx, i);
        }
        self.live.set(cx, 0);
    }

    /// Место, оставшееся от прежнего списка (окно закрыто, узел ушёл в другой документ), не считается.
    fn find<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<(u32, ScrollOffset)> {
        let (place, at) = n.rare(cx)?.offset_places.get(cx)[self.list as usize]?;
        self.node_at(cx, place as usize).is_some_and(|m| Gc::ptr_eq(m, n)).then_some((place, at))
    }

    fn set<'s>(&self, cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, to: Option<(u32, ScrollOffset)>) {
        n.ensure_rare(cx).offset_places.with(cx, |places| places[self.list as usize] = to);
    }
}
