//! Очередь со размерами (Streams §8.1 «queue-with-sizes», Blink `QueueWithSizes`).

use super::fifo::{Fifo, Stack};
use untra_js::{Gc, GcCell, JsValue, MemberVec, Scope, Trace, TracedRef};

#[derive(Trace)]
struct Entry {
    value: TracedRef,
    #[no_trace]
    size: f64,
    /// Метка закрытия очереди записи (Blink — «close sentinel»).
    #[no_trace]
    close: bool,
}

/// Голова очереди записи.
pub(crate) enum Peek<'s> {
    Close,
    Value(JsValue<'s>),
}

impl<'s, 'a> Stack<Scope<'s, 'a>, Gc<'s, Entry>> for MemberVec<Entry> {
    fn len(&self, c: &mut Scope<'s, 'a>) -> usize {
        MemberVec::len(self, c)
    }
    fn push(&self, c: &mut Scope<'s, 'a>, item: Gc<'s, Entry>) {
        MemberVec::push(self, c, item);
    }
    fn pop(&self, c: &mut Scope<'s, 'a>) -> Option<Gc<'s, Entry>> {
        let last = MemberVec::len(self, c).checked_sub(1)?;
        let e = self.get(c, last)?;
        self.remove(c, last);
        Some(e)
    }
    fn top(&self, c: &mut Scope<'s, 'a>) -> Option<Gc<'s, Entry>> {
        self.get(c, MemberVec::len(self, c).checked_sub(1)?)
    }
}

#[derive(Trace)]
pub(crate) struct Queue {
    items: Fifo<MemberVec<Entry>>,
    #[no_trace]
    total: GcCell<f64>,
}

impl Queue {
    pub(crate) fn new() -> Self {
        Queue {
            items: Fifo::new(MemberVec::new(), MemberVec::new()),
            total: GcCell::new(0.0),
        }
    }

    pub(crate) fn is_empty(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.items.is_empty(cx)
    }

    pub(crate) fn total(&self, cx: &mut Scope<'_, '_>) -> f64 {
        self.total.get(cx)
    }

    /// «EnqueueValueWithSize»; размер уже проверен.
    pub(crate) fn enqueue<'s>(&self, cx: &mut Scope<'s, '_>, value: JsValue<'s>, size: f64) {
        let e = Gc::new(
            cx,
            Entry {
                value: TracedRef::empty(),
                size,
                close: false,
            },
        );
        e.value.set(cx, Some(value));
        self.items.push(cx, e);
        self.total.with(cx, |t| *t += size);
    }

    /// Метка закрытия в хвост очереди (размер 0).
    pub(crate) fn enqueue_close(&self, cx: &mut Scope<'_, '_>) {
        let e = Gc::new(
            cx,
            Entry {
                value: TracedRef::empty(),
                size: 0.0,
                close: true,
            },
        );
        self.items.push(cx, e);
    }

    /// «PeekQueueValue».
    pub(crate) fn peek<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Peek<'s>> {
        let e = self.items.front(cx)?;
        if e.close {
            return Some(Peek::Close);
        }
        Some(Peek::Value(match e.value.get(cx) {
            Some(v) => v,
            None => JsValue::undefined(cx),
        }))
    }

    /// «DequeueValue».
    pub(crate) fn dequeue<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        let e = self.items.pop_front(cx)?;
        self.total.with(cx, |t| {
            *t -= e.size;
            if *t < 0.0 {
                *t = 0.0;
            }
        });
        e.value.get(cx)
    }

    /// «ResetQueue».
    pub(crate) fn reset(&self, cx: &mut Scope<'_, '_>) {
        self.items.clear(cx);
        self.total.set(cx, 0.0);
    }
}

/// «IsNonNegativeNumber» и конечность (шаг 2–3 «EnqueueValueWithSize»).
pub(crate) fn valid_size(size: f64) -> bool {
    size >= 0.0 && size.is_finite()
}
