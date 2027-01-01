//! Окно выбора файлов страницы под CDP (`Page.setInterceptFileChooserDialog`, `Page.fileChooserOpened`,
//! `DOM.setFileInputFiles`): Blink `InspectorPageAgent::FileChooserOpened` и
//! `InspectorDOMAgent::setFileInputFiles`. Самого окна у движка нет: без перехвата щелчок по полю открыл
//! бы его, и страница не узнала бы об этом до выбора — событий нет и здесь.

use crate::frames::Frames;
use crate::{FrameId, Page};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use untra_dom::{FileChooserHost, FileChooserReply, Node};
use untra_js::{Gc, Root, Scope};
use untra_js_core::glue;

/// Что делать со щелчком по полю файлов: сумма агентов `Page` всех сессий цели.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileChooserMode {
    /// Окно не открывать.
    pub suppress: bool,
    /// Выбор отменён сразу (событие `cancel` у поля).
    pub cancel: bool,
    /// Сообщать об открытии ([`Page::take_file_choosers`]).
    pub report: bool,
}

/// Открытое окно выбора (`Page.fileChooserOpened`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileChooserOpening {
    pub frame: FrameId,
    pub backend: u32,
    pub multiple: bool,
}

thread_local! {
    /// Режим живёт дольше документа: у потока одна страница, навигация его не меняет.
    static MODE: Cell<FileChooserMode> = const { Cell::new(FileChooserMode { suppress: false, cancel: false, report: false }) };
}

/// Ставит режим окна выбора страницы этого потока (действует и на следующие документы).
pub fn set_file_chooser_mode(mode: FileChooserMode) {
    MODE.set(mode);
}

/// Хозяин окна выбора страницы; неразобранные открытия — у её кадров ([`crate::frames::Inner::opened`]).
pub(crate) struct Choosers {
    frames: Rc<Frames>,
}

impl FileChooserHost for Choosers {
    fn opened<'s>(&self, cx: &mut Scope<'s, '_>, field: Gc<'s, Node>, multiple: bool) -> FileChooserReply {
        let mode = MODE.get();
        if mode.report
            && let (Some(w), _) = untra_dom::node_windows(cx, field)
        {
            let frame = self.frames.frame_of(cx, w);
            self.frames.inner().opened.borrow_mut().push((Root::new(field), frame, multiple));
        }
        FileChooserReply { suppressed: mode.suppress, canceled: mode.cancel }
    }
}

/// Хозяин окна выбора страницы `frames`; `dom` держит его слабо, живёт он в странице.
pub(crate) fn install(frames: &Rc<Frames>) -> Rc<Choosers> {
    let host = Rc::new(Choosers { frames: frames.clone() });
    let dyn_host: Rc<dyn FileChooserHost> = host.clone();
    untra_dom::set_file_chooser_host(Some(&dyn_host));
    host
}

impl Page {
    /// Окна выбора, открытые с прошлого вызова (при `report` режима), по порядку.
    pub fn take_file_choosers(&mut self) -> Vec<FileChooserOpening> {
        let opened = self.frames.inner().opened.take();
        self.openings(opened)
    }

    pub(crate) fn openings(&mut self, opened: Vec<(Root<Node>, FrameId, bool)>) -> Vec<FileChooserOpening> {
        if opened.is_empty() {
            return Vec::new();
        }
        let mut refs = std::mem::take(&mut self.refs);
        let out = self.with_scope(|scope, _| {
            let cx = glue::cx(scope);
            opened
                .iter()
                .map(|(n, frame, multiple)| {
                    let node = n.get(cx);
                    FileChooserOpening { frame: *frame, backend: refs.id_of(cx, node), multiple: *multiple }
                })
                .collect()
        });
        self.refs = refs;
        out
    }

    /// CDP `DOM.setFileInputFiles`: файлы `paths` выбраны полем `backend` (`input`, `change` или `cancel` —
    /// до возврата; содержимое каталога у `webkitdirectory` — отдельной задачей).
    pub fn set_file_input_files(&mut self, backend: u32, paths: &[PathBuf]) -> Result<(), String> {
        let field = self.with_backend_node(backend, |cx, n, _| untra_dom::set_files_from_paths(cx, n, paths))?;
        if field { Ok(()) } else { Err("Node is not a file input element".into()) }
    }
}
