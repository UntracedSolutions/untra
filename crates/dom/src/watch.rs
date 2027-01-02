//! Чтения для наблюдателя страницы (окно `--show`, `untra_page::Watch`). Стили и раскладку не
//! считают, код страницы не исполняют, состояния не меняют.

use crate::node::{self, Node};
use crate::{Window, focus, forms, frame_view, render_blocking, rich_edit, text_edit};
use std::hash::{DefaultHasher, Hash, Hasher};
use untra_bindings::DocumentReadyState;
use untra_js::{Gc, Scope};

/// У страницы потока есть зритель (`on`) или его больше нет.
pub fn set_viewer(on: bool) {
    crate::rendering::decided::set_viewer(on);
}

#[doc(hidden)]
pub fn has_viewer_for_testing() -> bool {
    crate::rendering::decided::has_viewer()
}

/// Версия входов картинки окна `w`: разная — картинка могла смениться, та же — не менялась.
/// Сдвиги стилей — всего потока: правка документа `iframe` тоже меняет версию. Зовёт её только зритель.
pub fn picture_version<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> u64 {
    let size = Window::viewport_size(w, cx);
    let mut h = DefaultHasher::new();
    node::style_version().hash(&mut h);
    crate::style::shared_versions().hash(&mut h);
    crate::image_size::epoch().hash(&mut h);
    frame_view::canvases().hash(&mut h);
    crate::emulation::changes().hash(&mut h);
    size.hash(&mut h);
    documents(cx, w, &mut h);
    h.finish()
}

/// Своё у вложенного кадра `w` с видом размера `size`: правка других документов его не меняет.
/// Документы кадров внутри `w` не входят.
pub(crate) fn frame_revision<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, size: (u32, u32)) -> u64 {
    let doc = w.document(cx);
    let mut h = DefaultHasher::new();
    crate::style::picture_revision(cx, doc).hash(&mut h);
    crate::style::scroll_digest(cx, doc).hash(&mut h);
    w.with_fonts(|r| r.version()).hash(&mut h);
    frame_view::images_version(cx, w).hash(&mut h);
    frame_view::canvases_version(cx, w).hash(&mut h);
    crate::emulation::changes().hash(&mut h);
    (frame_view::document_id(cx, w), size, render_blocking::begins(cx, w)).hash(&mut h);
    h.finish()
}

/// Своё у документа окна `w` и документов его кадров: шрифты, прокрутка, а у кадров — и сам
/// документ, размер вида (готовый) и начало отрисовки.
fn documents<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, h: &mut DefaultHasher) {
    w.with_fonts(|r| r.version()).hash(h);
    let doc = w.document(cx);
    crate::style::scroll_digest(cx, doc).hash(h);
    let mut i = 0;
    while let Some(c) = w.child_frame(cx, i) {
        frame_view::document_id(cx, c).hash(h);
        frame_view::ready_size(cx, c).hash(h);
        render_blocking::begins(cx, c).hash(h);
        documents(cx, c, h);
        i += 1;
    }
}

/// Документ окна `w` ещё загружается (`readyState` не `complete`).
pub fn document_loading<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let doc = w.document(cx);
    doc.ready(cx) != DocumentReadyState::Complete
}

/// Куда идёт набор с клавиатуры.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingTarget {
    /// Поле, текст которого можно показать.
    Plain,
    /// Пароль, код или номер карты.
    Secret,
    /// Поля в фокусе нет или оно не определено.
    Unknown,
}

/// Поле в фокусе в один момент события ввода.
pub struct TypingField<'s> {
    pub target: TypingTarget,
    /// Поле; `None` — его нет.
    pub field: Option<Gc<'s, Node>>,
    /// Номер смены фокуса: отличается — фокус между двумя чтениями переходил.
    pub moves: u64,
}

/// Поле в фокусе страницы окна `w`.
pub fn typing_target<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> TypingField<'s> {
    let doc = focus::focused_window(cx, w).document(cx);
    let el = focus::active_element(cx, doc);
    let field = el.filter(|&el| text_edit::is_text_control(cx, el) || rich_edit::focused_host(cx, el).is_some());
    let target = match field {
        None => TypingTarget::Unknown,
        Some(el) => {
            let password = el.is_html_element("input") && forms::input_type(cx, el) == "password";
            if password || names_secret(cx, el) { TypingTarget::Secret } else { TypingTarget::Plain }
        }
    };
    TypingField { target, field, moves: focus::moves() }
}

/// Поле с открытым текстом, назначение которого по атрибутам — секрет: показанный пароль
/// (`type=text`), одноразовый код, карта, знаки, скрытые стилем элемента.
fn names_secret<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    const PARTS: [&str; 16] = [
        "pass", "pwd", "secret", "otp", "one-time-code", "verif", "cvc", "cvv", "csc", "cc-number", "cc-exp", "cardnumber", "card number",
        "text-security", "парол", "номер карты",
    ];
    // Короткие слова — только целиком: `pin` есть и в `shipping`.
    const WORDS: [&str; 4] = ["pin", "code", "код", "пин"];
    ["autocomplete", "name", "id", "style", "aria-label", "placeholder"].iter().any(|a| {
        let Some(v) = el.attribute(cx, a) else { return false };
        let v = v.to_lowercase();
        PARTS.iter().any(|m| v.contains(m)) || v.split(|c: char| !c.is_alphanumeric()).any(|w| WORDS.contains(&w))
    })
}
