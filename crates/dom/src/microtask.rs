//! Признак «ждёт микрозадачу». Сторож отбрасывает очередь микрозадач с первого JS, и ядро
//! отпускает замыкания нативных микрозадач не исполняя (`untra-js-core` SPEC, «Сторож»), поэтому
//! признак — не флаг, который снимает сама микрозадача, а жизнь её замыкания: оно держит [`Ticket`].
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::{Arc, Weak};

/// Билет микрозадачи: владеет им только её замыкание.
pub(crate) type Ticket = Arc<()>;

/// Ждёт ли владелец микрозадачу.
#[derive(Default)]
pub(crate) struct Waiting(RefCell<Weak<()>>);

impl Waiting {
    /// Микрозадача в очереди или исполняется.
    pub(crate) fn is_set(&self) -> bool {
        self.0.borrow().strong_count() > 0
    }

    /// Микрозадача отброшена, а ожидание не снято ([`Waiting::clear`]).
    pub(crate) fn is_lost(&self) -> bool {
        self.is_marked() && !self.is_set()
    }

    /// Ожидание не снято: микрозадача в очереди или отброшена.
    pub(crate) fn is_marked(&self) -> bool {
        !self.0.borrow().ptr_eq(&Weak::new())
    }

    /// Начинает ждать новую микрозадачу; билет — в её замыкание.
    #[must_use]
    pub(crate) fn start(&self) -> Ticket {
        let ticket = Arc::new(());
        *self.0.borrow_mut() = Arc::downgrade(&ticket);
        ticket
    }

    /// Ждёт ту же микрозадачу, что `other`.
    pub(crate) fn join(&self, other: &Waiting) {
        let ticket = other.0.borrow().clone();
        *self.0.borrow_mut() = ticket;
    }

    pub(crate) fn clear(&self) {
        *self.0.borrow_mut() = Weak::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_closure() {
        let (window, observer) = (Waiting::default(), Waiting::default());
        assert!(!window.is_set() && !window.is_marked() && !window.is_lost());
        let ticket = window.start();
        observer.join(&window);
        // Микрозадача началась: окно готово к новой, наблюдатель ещё ждёт своей очереди.
        window.clear();
        assert!(!window.is_set() && observer.is_set() && !observer.is_lost());
        drop(ticket);
        assert!(!observer.is_set() && observer.is_marked() && observer.is_lost());
        observer.clear();
        assert!(!observer.is_marked() && !observer.is_lost());
    }
}
