//! Переопределения DevTools страницы (CDP `Emulation.*`, ADR 059): экран и окно под
//! `setDeviceMetricsOverride`, тип носителя и признаки `setEmulatedMedia`, касание
//! `setTouchEmulationEnabled`. Как у Chrome, действуют на всю страницу (Blink `Page`,
//! `ScreenInfo` виджета) — на все окна потока (на потоке одна страница); ставит их
//! `untra-page`, она же вычисляет экран (Blink `ScreenMetricsEmulator::Apply`). Читают
//! их только окна с профилем: без профиля члены экрана и медиа — заглушки.

use crate::Window;
use std::borrow::Cow;
use std::cell::RefCell;
use untra_js::{Gc, Scope};
use untra_profile::Profile;
use untra_profile::types::{ColorGamut, ColorScheme, Contrast, Screen};

/// Переопределения страницы; `Default` — нет ни одного.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Emulation {
    /// Экран и окно (Blink `ScreenInfo`, прямоугольники виджета и окна) вместо
    /// `profile.screen`; `None` — из профиля.
    pub screen: Option<Screen>,
    /// Эмуляция касания (Blink `DevToolsEmulator::SetTouchEventEmulationEnabled`):
    /// `navigator.maxTouchPoints`, указатель `coarse` и `hover: none` медиа-запросов.
    pub touch_points: Option<u32>,
    /// Тип носителя (Blink `Settings::MediaTypeOverride`); `None` — `screen`.
    pub media_type: Option<String>,
    /// Признаки медиа (Blink `MediaFeatureOverrides`).
    pub media: MediaOverrides,
    /// Скрипты страницы выключены (Blink `DevToolsEmulator::SetScriptExecutionDisabled` →
    /// `Settings::SetScriptEnabled(false)`): см. [`scripting_enabled`].
    pub scripts_disabled: bool,
}

/// Переопределённые признаки медиа (Blink `MediaFeatureOverrides`); `None` — из профиля.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaOverrides {
    pub color_scheme: Option<ColorScheme>,
    pub contrast: Option<Contrast>,
    pub reduced_motion: Option<bool>,
    pub reduced_data: Option<bool>,
    pub reduced_transparency: Option<bool>,
    pub forced_colors: Option<bool>,
    pub color_gamut: Option<ColorGamut>,
}

thread_local! {
    static CURRENT: RefCell<Emulation> = RefCell::new(Emulation::default());
    /// Сколько раз переопределения ставились и менялись схемы владельцев кадров ([`changes`]).
    static CHANGES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Идёт раскладка по листам ([`enter_print`] … [`leave_print`]).
    static PRINTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Стоит среда печати ([`enter_print_media`] … [`leave_print`]).
    static PRINT_ENV: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Окно просмотра верхнего уровня до печати: его видит скрипт (`innerWidth`), пока
    /// раскладка и медиа идут по листу (у Chrome `innerWidth` при печати прежний).
    static PRINT_WINDOW: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
    /// Окно просмотра медиа-запросов и единиц `vw`/`vh` верхнего уровня при печати: область листа
    /// вниз до целых CSS px (у Chrome 741 при области 741.33 и начальном блоке 742).
    static PRINT_MEDIA: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}

/// Номер смены переопределений потока и схем владельцев кадров: медиа и плотность точек меняют картинку без правок дерева.
pub(crate) fn changes() -> u64 {
    CHANGES.get()
}

/// Среда медиа документа сменилась без переопределений: схема владельца кадра
/// ([`crate::color_scheme`]).
pub(crate) fn bump() {
    CHANGES.set(CHANGES.get() + 1);
}

/// Ставит переопределения страницы потока. `window` — окно верхнего уровня живой страницы:
/// изменился размер окна просмотра — `resize` окна и `visualViewport` в следующем кадре
/// (Blink `Document::LayoutViewportWasResized`); затем медиа-запросы всех документов дерева
/// кадров пересчитываются (Blink `MediaQueryAffectingValueChanged` у каждого кадра страницы);
/// `None` — до создания окна, без событий.
pub fn set_emulation<'s>(cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>, e: Emulation) {
    let viewport = |w: Gc<'s, Window>| w.profile().map(|p| inner_size(&screen(p)));
    let before = window.and_then(viewport);
    let docs = window.map(|w| crate::rendering::documents(cx, w));
    let mut schemes = vec![];
    while let Some(d) = docs.and_then(|b| b.v.get(cx, schemes.len())) {
        schemes.push(crate::color_scheme::preferred(cx, d));
    }
    CURRENT.with(|c| *c.borrow_mut() = e);
    bump();
    let Some(w) = window else { return };
    if before != viewport(w) {
        Window::viewport_resized(w, cx);
    }
    media_changed(cx, w, &schemes);
}

/// Медиа-запросы всех документов дерева кадров от `top` пересчитываются; `schemes` — их предпочитаемые
/// схемы до смены (пусто — не менялись).
pub(crate) fn media_changed<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, schemes: &[ColorScheme]) {
    let docs = crate::rendering::documents(cx, top);
    let mut i = 0;
    while let Some(d) = docs.v.get(cx, i) {
        if schemes.get(i).is_some_and(|&s| s != crate::color_scheme::preferred(cx, d)) {
            crate::match_media::color_scheme_changed(cx, d);
        } else {
            crate::match_media::media_features_changed(cx, d);
        }
        let doc = d.document(cx);
        crate::style::animation_unsettle(cx, doc);
        crate::rendering::order(cx, doc);
        i += 1;
    }
}

/// Среда печати на время раскладки по листам ([`crate::print`]): область листа вместо окна
/// просмотра, носитель `print`, если его не переопределил `setEmulatedMedia` (Blink
/// `LocalFrameView::MediaType`), светлая схема и контраст без предпочтения поверх переопределений
/// (Blink `StyleEngine::UpdateColorScheme`). Событий не ставит.
pub(crate) fn enter_print(p: &Profile, (width, height): (u32, u32), media: (u32, u32)) {
    if PRINT_WINDOW.with(|w| w.get()).is_none() {
        PRINT_WINDOW.with(|w| w.set(Some(inner_size(&screen(p)))));
    }
    let mut e = current();
    let mut s = screen(p).into_owned();
    s.window.inner_width = width;
    s.window.inner_height = height;
    e.screen = Some(s);
    CURRENT.with(|c| *c.borrow_mut() = e);
    enter_print_media();
    PRINTING.with(|p| p.set(true));
    PRINT_MEDIA.with(|m| m.set(Some(media)));
}

/// Только носитель `print` из [`enter_print`]: окно просмотра — ещё экранное. Возвращает прежние
/// переопределения — для [`leave_print`].
pub(crate) fn enter_print_media() -> Emulation {
    let before = current();
    let mut e = before.clone();
    e.media_type.get_or_insert_with(|| "print".into());
    e.media.color_scheme = Some(ColorScheme::Light);
    e.media.contrast = Some(Contrast::NoPreference);
    CURRENT.with(|c| *c.borrow_mut() = e);
    PRINT_ENV.set(true);
    before
}

/// Возврат переопределений, что были до [`enter_print_media`].
pub(crate) fn leave_print(before: Emulation) {
    CURRENT.with(|c| *c.borrow_mut() = before);
    PRINTING.with(|p| p.set(false));
    PRINT_ENV.set(false);
    PRINT_WINDOW.with(|w| w.set(None));
    PRINT_MEDIA.with(|m| m.set(None));
}

/// Окно просмотра медиа верхнего уровня при печати; вне печати — `None`.
pub(crate) fn print_media() -> Option<(u32, u32)> {
    PRINT_MEDIA.with(|m| m.get())
}

/// Окно просмотра верхнего уровня, что видит скрипт во время печати; вне печати — `None`.
pub(crate) fn print_window() -> Option<(u32, u32)> {
    PRINT_WINDOW.with(|w| w.get())
}

/// Идёт ли раскладка по листам: у окна печати нет полос прокрутки (Blink `LayoutView::GetLayoutSize`
/// при `ShouldUsePaginatedLayout` берёт размер страницы без вычета полос).
pub(crate) fn printing() -> bool {
    PRINTING.with(|p| p.get())
}

/// Стоит ли среда печати: и у раскладки по листам, и у раскладки окна перед ней.
pub(crate) fn print_env() -> bool {
    PRINT_ENV.get()
}

fn inner_size(s: &Screen) -> (u32, u32) {
    (s.window.inner_width, s.window.inner_height)
}

/// Экран и окно страницы: переопределение или профиль.
pub(crate) fn screen(p: &Profile) -> Cow<'_, Screen> {
    match CURRENT.with(|c| c.borrow().screen.clone()) {
        Some(s) => Cow::Owned(s),
        None => Cow::Borrowed(&p.screen),
    }
}

/// Обнаружимо ли касание у окна, которое создаётся при профиле `p` и эмуляции `e` (Blink
/// `TouchEventFeatureDetection`): сенсор профиля или эмуляция касания. Окно хранит ответ
/// ([`Window::touch_detection`]): у живого смена эмуляции его не меняет.
pub fn touch_detection(p: Option<&Profile>, e: &Emulation) -> bool {
    e.touch_points.is_some() || p.is_some_and(|p| p.navigator.max_touch_points > 0)
}

/// [`touch_detection`] при нынешней эмуляции потока.
pub(crate) fn touch_detection_now(p: Option<&Profile>) -> bool {
    CURRENT.with(|c| touch_detection(p, &c.borrow()))
}

/// `navigator.maxTouchPoints`: эмуляция касания или профиль.
pub(crate) fn max_touch_points(p: &Profile) -> u32 {
    CURRENT.with(|c| c.borrow().touch_points).unwrap_or(p.navigator.max_touch_points)
}

/// Скрипты окон страницы потока исполняются (Blink `LocalDOMWindow::CanExecuteScripts`; HTML
/// «scripting is enabled»): `false` — выключены эмуляцией. Тогда скрипты разметки не
/// подготавливаются, обработчики из атрибутов не создаются, разборщик ведёт себя как при
/// выключенных сценариях (`noscript` — разметка). Код автоматизации (CDP `Runtime.evaluate`)
/// исполняется. Окна воркеров — на своих потоках, их не касается.
pub fn scripting_enabled() -> bool {
    CURRENT.with(|c| !c.borrow().scripts_disabled)
}

/// Переопределения для медиа-среды.
pub(crate) fn current() -> Emulation {
    CURRENT.with(|c| c.borrow().clone())
}
