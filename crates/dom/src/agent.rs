//! Команда отладчика `setUserAgentOverride` (ADR 161) у окон потока: `navigator` и `userAgentData`. Как и
//! [`crate::emulation`], действует на всю страницу (на потоке одна страница или один воркер); ставит её `untra-page`.

use std::cell::RefCell;
use std::sync::Arc;
use untra_profile::agent::AgentOverride;

thread_local! {
    static AGENT: RefCell<Option<Arc<AgentOverride>>> = const { RefCell::new(None) };
}

/// Ставит команду потоку; `None` и пустая — значения профиля.
pub fn set_agent(agent: Option<Arc<AgentOverride>>) {
    AGENT.set(agent.filter(|a| !a.is_empty()));
}

/// Действующая команда потока.
pub fn agent() -> Option<Arc<AgentOverride>> {
    AGENT.with_borrow(Clone::clone)
}
