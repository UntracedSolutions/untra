//! Обработчик простых диалогов страницы (`alert`/`confirm`/`prompt`, [`untra_dom::DialogHost`]) от верхнего
//! крейта — как `JavaScriptDialogManager`/`PageHandler` браузера Chrome. Обработчик живёт на потоке страницы и
//! вызывается синхронно: скрипт, таймеры и задачи страницы стоят, пока он не вернёт ответ (как
//! `ScopedPagePauser` Blink, `core/page/chrome_client.cc:95`). Обработчик вернул `None` (показать некому) или
//! его нет — диалог подавлен, как `WebContentsImpl::RunJavaScriptDialog` без обработчиков
//! (`web_contents_impl.cc:9752`): `confirm` → `false`, `prompt` → `null`.

use std::cell::RefCell;
use std::rc::Rc;
pub use untra_dom::{DialogKind, DialogReply, DialogRequest};

/// Обработчик диалогов: ответ или `None` — показать некому.
pub type DialogHandler = dyn Fn(&DialogRequest) -> Option<DialogReply>;

struct Host(Box<DialogHandler>);

impl untra_dom::DialogHost for Host {
    fn run(&self, req: DialogRequest) -> DialogReply {
        (self.0)(&req).unwrap_or_default()
    }
}

thread_local! {
    static HOST: RefCell<Option<Rc<dyn untra_dom::DialogHost>>> = const { RefCell::new(None) };
}

/// Ставит обработчик диалогов страниц этого потока (на потоке одна страница; действует и на следующие документы);
/// `None` — снять (диалоги подавляются).
pub fn set_dialog_handler(handler: Option<Box<DialogHandler>>) {
    let host: Option<Rc<dyn untra_dom::DialogHost>> = handler.map(|h| Rc::new(Host(h)) as Rc<dyn untra_dom::DialogHost>);
    untra_dom::set_dialog_host(host.as_ref());
    HOST.with_borrow_mut(|h| *h = host);
}
