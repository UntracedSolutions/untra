//! `FileList` (File API §5) и поле `input type=file` как Blink `file_input_type.cc` (Chrome 157): список
//! файлов поля, выбор по щелчку и выбор путями (`DOM.setFileInputFiles`). Окна выбора у движка нет: щелчок
//! сообщается хозяину страницы ([`FileChooserHost`]), файлы приходят только путями.

use crate::node::{Node, StyleDirt, TreeBump, bump_dirty, doc_of, window_of};
use crate::{Dom, forms};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use untra_bindings::FileListMethods;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot};
use untra_web::Blob;

#[derive(Trace)]
pub struct FileList {
    wrapper: WrapperSlot,
    files: MemberVec<Blob>,
}

impl Wrappable for FileList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "FileList"
    }
}

impl FileList {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, files: &[Root<Blob>]) -> Gc<'s, FileList> {
        let list = Gc::new(cx, FileList { wrapper: WrapperSlot::new(), files: MemberVec::new() });
        for f in files {
            let f = f.get(cx);
            list.files.push(cx, f);
        }
        list
    }

    fn to_vec<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<Root<Blob>> {
        (0..this.files.len(cx)).filter_map(|i| this.files.get(cx, i)).map(Root::new).collect()
    }

    pub(crate) fn push(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, file: Gc<'_, Blob>) {
        this.files.push(cx, file);
    }

    pub(crate) fn clear(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) {
        for i in (0..this.files.len(cx)).rev() {
            this.files.remove(cx, i);
        }
    }
}

impl FileListMethods<Dom> for FileList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.files.len(cx)).unwrap_or(u32::MAX)
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Blob>> {
        this.files.get(cx, index as usize)
    }

    /// `[Serializable]`: файлы по порядку, у каждого — длина и шаги сериализации `File`.
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        let mut out = Vec::new();
        for f in FileList::to_vec(this, cx) {
            let b = f.get(cx).encode();
            out.extend_from_slice(&(b.len() as u64).to_le_bytes());
            out.extend_from_slice(&b);
        }
        out
    }

    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, mut data: &[u8]) -> Option<Gc<'s, Self>> {
        let mut files = Vec::new();
        while !data.is_empty() {
            let (len, rest) = data.split_at_checked(8)?;
            let len = usize::try_from(u64::from_le_bytes(len.try_into().ok()?)).ok()?;
            let (file, rest) = rest.split_at_checked(len)?;
            files.push(Root::new(Blob::decode(cx, file, true)?));
            data = rest;
        }
        Some(FileList::new(cx, &files))
    }
}

// --- тип файла по имени (Chromium `net/base/mime_util.cc`) ---

/// Blink `GetContentTypeFromFileName`: тип по расширению после последней точки, нет — пусто.
/// В Chrome между первой и второй таблицами — реестр Windows; реестра здесь нет (долг SPEC).
fn content_type(path: &str) -> &'static str {
    path.rsplit_once('.').and_then(|(_, ext)| crate::mime::well_known_for_extension(ext)).unwrap_or("")
}

/// `File` пути `path` (Blink `File::CreateForUserProvidedFile`/`CreateWithRelativePath`).
fn file_of<'s>(cx: &mut Scope<'s, '_>, path: &Path, relative: &str) -> Gc<'s, Blob> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Blob::from_disk(cx, path, content_type(&path.to_string_lossy()), &name, relative)
}

// --- поле ---

fn is_file_input<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("input") && forms::input_type(cx, el) == "file"
}

/// `input.files`: у `type=file` — список (один объект до замены), у прочих — нет.
pub(crate) fn files<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, FileList>> {
    if !is_file_input(cx, el) {
        return None;
    }
    let rare = el.ensure_rare(cx);
    if let Some(l) = rare.files.get(cx) {
        return Some(l);
    }
    let l = FileList::new(cx, &[]);
    rare.files.set(cx, Some(l));
    Some(l)
}

/// Выбранные файлы поля.
pub(crate) fn chosen<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Vec<Root<Blob>> {
    match el.rare(cx).and_then(|r| r.files.get(cx)) {
        Some(l) if is_file_input(cx, el) => FileList::to_vec(l, cx),
        _ => Vec::new(),
    }
}

/// Blink `ValueInFilenameValueMode`: выдуманный путь и имя первого файла.
pub(crate) fn value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    let Some(f) = chosen(cx, el).first().map(|f| f.get(cx)) else { return String::new() };
    f.file_name().map_or_else(String::new, |name| format!("C:\\fakepath\\{name}"))
}

/// Значение поля сменилось: `:valid`/`:invalid` и раскладка.
fn changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let edit = bump_dirty(cx, TreeBump::Form, el, StyleDirt::Form);
    crate::rendering::element_state_changed(cx, el, edit);
}

/// Blink `FileInputType::SetValue` с пустой строкой (и сброс формы): тот же объект списка пустеет.
pub(crate) fn clear<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if chosen(cx, el).is_empty() {
        return;
    }
    if let Some(l) = files(cx, el) {
        FileList::clear(l, cx);
        changed(cx, el);
    }
}

/// Blink `HTMLInputElement::UpdateType`: у поля нового типа — новый список (`old` — прежний `type`).
pub(crate) fn type_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, old: Option<&str>) {
    let was = old.is_some_and(|t| t.eq_ignore_ascii_case("file"));
    if was && el.is_html_element("input") && !is_file_input(cx, el)
        && let Some(r) = el.rare(cx)
    {
        r.files.set(cx, None);
    }
}

/// Blink `CopyNonAttributeProperties`: у копии поля — копии файлов.
pub(crate) fn cloned<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, to: Gc<'s, Node>) {
    let source = chosen(cx, from);
    if source.is_empty() {
        return;
    }
    let mut copies = Vec::with_capacity(source.len());
    for f in source {
        let f = f.get(cx);
        copies.push(Root::new(Blob::clone_file(f, cx)));
    }
    let list = FileList::new(cx, &copies);
    to.ensure_rare(cx).files.set(cx, Some(list));
}

/// Blink `FileInputType::SetFiles`: список заменён на `list` (тот же объект); `true` — файлы другие.
pub(crate) fn set_files<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, list: Gc<'s, FileList>) -> bool {
    let Some(old) = files(cx, el) else { return false };
    let (a, b) = (FileList::to_vec(old, cx), FileList::to_vec(list, cx));
    let differ = a.len() != b.len() || a.iter().zip(&b).any(|(x, y)| !y.get(cx).has_same_source(&x.get(cx)));
    el.ensure_rare(cx).files.set(cx, Some(list));
    changed(cx, el);
    // `FileInputType::UpdateView` обращается к тени, даже когда файлы прежние.
    forms::create_shadow(cx, el);
    differ
}

/// Blink `SetFilesAndDispatchEvents`: `input` и `change`, если файлы другие или `force` (выбор из открытого
/// окна), иначе `cancel`.
fn set_and_dispatch<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, list: Option<Gc<'s, FileList>>, force: bool) {
    let differ = list.is_some_and(|l| set_files(cx, el, l));
    if differ || force {
        forms::fire_bubbling(cx, el, "input", true);
        forms::fire_bubbling(cx, el, "change", false);
    } else {
        forms::fire_bubbling(cx, el, "cancel", false);
    }
}

/// Выбор файлов `paths` полем `el` (Blink `HTMLInputElement::SetFilesFromPaths`, CDP `DOM.setFileInputFiles`).
/// `false` — узел не поле файлов. `webkitdirectory` — содержимое каталога `paths[0]`, отдельной задачей; без
/// `multiple` — только первый файл; пустой список — ничего.
pub fn set_files_from_paths<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, paths: &[PathBuf]) -> bool {
    if !is_file_input(cx, el) {
        return false;
    }
    let Some(first) = paths.first() else { return true };
    if el.attribute(cx, "webkitdirectory").is_some() {
        let (field, dir) = (Root::new(el), first.clone());
        post_task(cx, TaskSource::UserInteraction, move |cx| {
            let el = field.get(cx);
            directory_chosen(cx, el, &dir);
            Ok(())
        });
        return true;
    }
    let take = if el.attribute(cx, "multiple").is_some() { paths.len() } else { 1 };
    let mut files = Vec::with_capacity(take);
    for p in paths.iter().take(take).filter(|p| !p.as_os_str().is_empty()) {
        files.push(Root::new(file_of(cx, p, "")));
    }
    let list = FileList::new(cx, &files);
    set_and_dispatch(cx, el, Some(list), false);
    true
}

/// Каталог обойдён (`FileChooserImpl::EnumerateChosenDirectory`); нет каталога — выбор отменён.
fn directory_chosen<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, dir: &Path) {
    if !is_file_input(cx, el) {
        return;
    }
    if !dir.is_dir() {
        return set_and_dispatch(cx, el, None, false);
    }
    // `CreateFileList`: относительный путь начинается с имени самого каталога.
    let root = dir.parent().unwrap_or(dir);
    let mut files = Vec::new();
    for p in directory_files(dir) {
        let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
        files.push(Root::new(file_of(cx, &p, &rel)));
    }
    let list = FileList::new(cx, &files);
    set_and_dispatch(cx, el, Some(list), true);
}

/// `base::IsLink`: символьная ссылка, в Windows и junction (`IsReparseTagNameSurrogate`) — так же считает
/// `FileType::is_symlink`.
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Каталог, в который заходит `base::FileEnumerator`: в Windows — без точки повторного анализа любого вида.
fn enters(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return false; // FILE_ATTRIBUTE_REPARSE_POINT
    }
    meta.is_dir()
}

/// Файлы каталога в порядке `base::FileEnumerator`: записи каталога по алфавиту без регистра (порядок NTFS),
/// подкаталоги — после них, последний раньше. Ссылок и всего внутри каталогов-ссылок, в том числе самого `dir`,
/// нет (`file_chooser_impl.cc`, `RemoveSymlinks`).
fn directory_files(dir: &Path) -> Vec<PathBuf> {
    // Черта в конце пути ведёт по ссылке.
    let dir: PathBuf = dir.components().collect();
    if is_link(&dir) {
        return Vec::new();
    }
    let (mut out, mut pending) = (Vec::new(), vec![dir]);
    while let Some(d) = pending.pop() {
        let Ok(read) = std::fs::read_dir(&d) else { continue };
        let mut list: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
        list.sort_by_cached_key(|p| p.file_name().map(|n| n.to_string_lossy().to_uppercase()));
        for p in list {
            if is_link(&p) {
                continue;
            }
            if !p.is_dir() {
                out.push(p);
            } else if enters(&p) {
                pending.push(p);
            }
        }
    }
    out
}

// --- щелчок ---

/// Ответ хозяина на открытие окна выбора (`probe::FileChooserOpened`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileChooserReply {
    /// Окно не открывать: файлы придут путями.
    pub suppressed: bool,
    /// Вместе с `suppressed` — выбор отменён сразу.
    pub canceled: bool,
}

/// Хозяин окна выбора страницы (`untra-page`).
pub trait FileChooserHost {
    fn opened<'s>(&self, cx: &mut Scope<'s, '_>, field: Gc<'s, Node>, multiple: bool) -> FileChooserReply;
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn FileChooserHost>>> = const { RefCell::new(None) };
}

/// Хозяин окна выбора страницы потока (как [`crate::set_dialog_host`]); `dom` держит слабо. `None` — снять.
pub fn set_file_chooser_host(host: Option<&Rc<dyn FileChooserHost>>) {
    HOST.with_borrow_mut(|h| *h = host.map(Rc::downgrade));
}

/// Blink `FileInputType::HandleDOMActivateEvent`: окно выбора — только с активацией пользователя, она
/// расходуется. Возврат — `click` обработан.
pub(crate) fn activate<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !is_file_input(cx, el) || crate::html_element::is_disabled_form_control(cx, el) {
        return false;
    }
    let window = doc_of(cx, el).and_then(|d| window_of(cx, d));
    let Some(w) = window.filter(|w| crate::user_activation::has_transient(cx, *w)) else {
        let text = "File chooser dialog can only be shown with a user activation.";
        crate::csp::browser_message(crate::ConsoleSource::Javascript, "warning", text.into());
        return false;
    };
    crate::user_activation::consume(cx, w);
    let multiple = el.attribute(cx, "multiple").is_some();
    let host = HOST.with_borrow(|h| h.as_ref().and_then(Weak::upgrade));
    let reply = host.map(|h| h.opened(cx, el, multiple)).unwrap_or_default();
    if reply.suppressed && reply.canceled {
        set_and_dispatch(cx, el, None, false);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type_like_chromium() {
        assert_eq!(content_type("/a/b.TXT"), "text/plain");
        assert_eq!(content_type("/a/b.js"), "text/javascript");
        assert_eq!(content_type("/a/b.csv"), "text/csv");
        assert_eq!(content_type("/a.txt/b"), "");
        assert_eq!(content_type("b.tar.gz"), "application/gzip");
        assert_eq!(content_type("b.unknown"), "");
    }

    /// `RemoveSymlinks`: ссылок, всего внутри каталогов-ссылок и содержимого выбранного каталога-ссылки нет.
    #[cfg(unix)]
    #[test]
    fn directory_without_links() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("untra-file-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("dir");
        std::fs::create_dir_all(dir.join("sub")).expect("каталог теста");
        std::fs::create_dir_all(base.join("out")).expect("каталог теста");
        for f in ["dir/x", "dir/sub/y", "out/secret"] {
            std::fs::write(base.join(f), f).expect("файл теста");
        }
        symlink(base.join("out/secret"), dir.join("file")).expect("ссылка");
        symlink(base.join("out"), dir.join("folder")).expect("ссылка");
        symlink(base.join("out/secret"), dir.join("sub/deep")).expect("ссылка");
        symlink(&dir, base.join("chosen")).expect("ссылка");
        let (real, chosen) = (directory_files(&dir), directory_files(&base.join("chosen")));
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(real, [dir.join("x"), dir.join("sub/y")]);
        assert_eq!(chosen, Vec::<PathBuf>::new());
    }
}
