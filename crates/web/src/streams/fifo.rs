//! Очередь FIFO на двух стопках: снятие головы — амортизированно O(1) (вместо сдвига `Vec::remove(0)`).
//! Не знает движка: стопка — любой [`Stack`] (у потоков — `MemberVec` с `Scope` в роли контекста).

use untra_js::Trace;

/// Стопка с контекстом `C` (для `MemberVec` — `Scope`) и элементом `I`.
pub(crate) trait Stack<C, I> {
    fn len(&self, c: &mut C) -> usize;
    fn push(&self, c: &mut C, item: I);
    /// Снимает верхний элемент.
    fn pop(&self, c: &mut C) -> Option<I>;
    /// Верхний элемент без снятия.
    fn top(&self, c: &mut C) -> Option<I>;
}

/// `back` принимает новые элементы; `front` хранит голову в обратном порядке (первый — сверху).
#[derive(Trace)]
pub(crate) struct Fifo<S: Trace> {
    back: S,
    front: S,
}

impl<S: Trace> Fifo<S> {
    pub(crate) fn new(back: S, front: S) -> Self {
        Fifo { back, front }
    }

    pub(crate) fn is_empty<C, I>(&self, c: &mut C) -> bool
    where
        S: Stack<C, I>,
    {
        self.back.len(c) == 0 && self.front.len(c) == 0
    }

    pub(crate) fn push<C, I>(&self, c: &mut C, item: I)
    where
        S: Stack<C, I>,
    {
        self.back.push(c, item);
    }

    /// Первый элемент; пустой `front` пополняется хвостом (каждый элемент переносится один раз).
    pub(crate) fn front<C, I>(&self, c: &mut C) -> Option<I>
    where
        S: Stack<C, I>,
    {
        if self.front.len(c) == 0 {
            while let Some(i) = self.back.pop(c) {
                self.front.push(c, i);
            }
        }
        self.front.top(c)
    }

    pub(crate) fn pop_front<C, I>(&self, c: &mut C) -> Option<I>
    where
        S: Stack<C, I>,
    {
        self.front(c)?;
        self.front.pop(c)
    }

    pub(crate) fn clear<C, I>(&self, c: &mut C)
    where
        S: Stack<C, I>,
    {
        while self.back.pop(c).is_some() {}
        while self.front.pop(c).is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Trace, Default)]
    struct V {
        #[no_trace]
        v: RefCell<Vec<i32>>,
    }

    impl Stack<(), i32> for V {
        fn len(&self, _: &mut ()) -> usize {
            self.v.borrow().len()
        }
        fn push(&self, _: &mut (), i: i32) {
            self.v.borrow_mut().push(i);
        }
        fn pop(&self, _: &mut ()) -> Option<i32> {
            self.v.borrow_mut().pop()
        }
        fn top(&self, _: &mut ()) -> Option<i32> {
            self.v.borrow().last().copied()
        }
    }

    fn fifo() -> Fifo<V> {
        Fifo::new(V::default(), V::default())
    }

    #[test]
    fn empty_queue_has_no_front() {
        let f = fifo();
        assert!(f.is_empty(&mut ()));
        assert_eq!(f.front(&mut ()), None);
        assert_eq!(f.pop_front(&mut ()), None);
    }

    #[test]
    fn order_is_fifo_across_tail_transfers() {
        let f = fifo();
        let c = &mut ();
        for i in 0..3 {
            f.push(c, i);
        }
        assert_eq!(f.front(c), Some(0)); // перенос хвоста: 0,1,2
        f.push(c, 3); // новые — в хвост, не обгоняют голову
        f.push(c, 4);
        assert_eq!(f.pop_front(c), Some(0));
        assert_eq!(f.pop_front(c), Some(1));
        f.push(c, 5);
        assert_eq!(f.pop_front(c), Some(2));
        assert_eq!(f.front(c), Some(3)); // второй перенос: 3,4,5
        assert_eq!(f.pop_front(c), Some(3));
        assert_eq!(f.pop_front(c), Some(4));
        assert_eq!(f.pop_front(c), Some(5));
        assert!(f.is_empty(c));
        f.push(c, 6);
        assert_eq!(f.pop_front(c), Some(6));
    }

    #[test]
    fn alternating_push_pop_matches_vecdeque() {
        let f = fifo();
        let c = &mut ();
        let mut model = std::collections::VecDeque::new();
        let mut n = 0;
        for step in 0..500u32 {
            // псевдослучайная, но детерминированная смесь: серии push и pop разной длины
            let pushes = (step * 7 + 3) % 5;
            for _ in 0..pushes {
                f.push(c, n);
                model.push_back(n);
                n += 1;
            }
            for _ in 0..(step * 3 + 1) % 4 {
                assert_eq!(f.pop_front(c), model.pop_front());
            }
            assert_eq!(f.front(c), model.front().copied());
            assert_eq!(f.is_empty(c), model.is_empty());
        }
    }

    #[test]
    fn clear_drops_both_stacks() {
        let f = fifo();
        let c = &mut ();
        f.push(c, 1);
        f.push(c, 2);
        assert_eq!(f.front(c), Some(1));
        f.push(c, 3);
        f.clear(c);
        assert!(f.is_empty(c));
        f.push(c, 9);
        assert_eq!(f.pop_front(c), Some(9));
    }
}
