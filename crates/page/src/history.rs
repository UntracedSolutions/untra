//! Обход истории сеанса по запросу браузера (CDP `Page.navigateToHistoryEntry`, назад/вперёд MCP):
//! решение «тот же документ или загрузка» и обход внутри документа тем же путём, что `history.go()`.

use crate::Page;
use untra_bindings::{HistoryMethods, WindowMethods};
use untra_dom::{Dom, History, Window};
use untra_js_core::glue;

/// Чем оборачивается обход истории окна верхнего уровня ([`Page::traverse_history`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryTraversal {
    /// Запись — запись текущего документа: обход внутри документа поставлен задачей цикла событий
    /// (`popstate`, затем задачей `hashchange`), документ не перезагружается.
    SameDocument,
    /// Записи нет в истории текущего документа: ничего не сделано, запись другого документа
    /// загружает вызывающий (по своей истории вкладки).
    OtherDocument,
}

impl Page {
    /// Обход истории окна на `delta` записей от активной по запросу браузера. Решение — как у Chrome
    /// (`NavigationControllerImpl::DetermineActionForHistoryNavigation`,
    /// `content/browser/renderer_host/navigation_controller_impl.cc:4180-4199`): другая запись того же
    /// документа (тот же document sequence number, другой item sequence number) — обход внутри
    /// документа; история сеанса документа (`untra_dom::history_entries`) — ровно записи текущего
    /// документа, поэтому цель внутри неё — тот же документ, вне её — загрузка (`OtherDocument`).
    /// Обход внутри документа — тот же, что `history.go(delta)` (HTML «traverse the history by a
    /// delta»: очередь обходов, `navigate`, `popstate`, `hashchange`), но вызывается нативно: страница
    /// обращения не видит. Скрипты здесь не исполняются — обход идёт задачей цикла событий.
    /// `delta == 0` — текущая запись: Chrome шлёт «лишнюю» навигацию того же документа без
    /// видимых странице событий (`navigation_controller_impl.cc:3765-3794`) — здесь ничего.
    pub fn traverse_history(&mut self, delta: i32) -> HistoryTraversal {
        self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            let (urls, index) = untra_dom::history_entries(cx, w);
            let target = isize::try_from(delta).ok().and_then(|d| index.checked_add_signed(d));
            if !target.is_some_and(|t| t < urls.len()) {
                return HistoryTraversal::OtherDocument;
            }
            if delta != 0 {
                let history = <Window as WindowMethods<Dom>>::history(w, cx);
                // `go` с ненулевым сдвигом только ставит обход в очередь и не падает.
                let _ = <History as HistoryMethods<Dom>>::go(history, cx, delta);
            }
            HistoryTraversal::SameDocument
        })
    }
}
