//! `document.fonts` — `FontFaceSet` (CSS Font Loading §3) по Blink `FontFaceSet` и
//! `FontFaceSetDocument` (Chromium 157, `core/css/font_face_set*.cc`). Набор — грани реестра окна
//! ([`crate::fonts::Registry`]) в порядке набора; состояние загрузок, `ready` и задача событий —
//! в реестре ([`crate::fonts::SetState`]), объект набора держит объекты граней и промис `ready`.
//! `check` — `FontFaceSet::check`: шорткод `font` (`ResolveFontStyle`), для каждого символа и
//! неродового семейства без совпадения в шрифтах профиля (`IsPlatformFamilyMatchAvailable`)
//! грани семейства (`FontFaceCache::Get`) должны быть загружены (`CheckFont`). `load` —
//! `FontFaceSet::load`: тот же шорткод, грани семейств под текст (`CSSSegmentedFontFace::Match`) и
//! их загрузка как у `FontFace::load`, исход — [`LoadFonts`].

use crate::font_face::FontFace;
use crate::fonts::{Outcome, Status};
use crate::events::{self, Listeners, Target};
use crate::{Dom, Event, Window};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods, FontFaceSetLoadStatus, FontFaceSetMethods,
    Platform,
};
use untra_css as css;
use untra_gfx::{FontQuery, FontSelectionRequest, ITALIC_SLOPE};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsObject, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace, TracedPromise, Wrappable, WrapperSlot};

/// `document.fonts` (Blink `FontFaceSetDocument`).
#[derive(Trace)]
pub struct FontFaceSet {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// Окно документа; `None` — документ без окна (Blink `InActiveContext` ложно).
    window: Member<Window>,
    /// У набора документа без окна — окно-создатель (Blink `GetExecutionContext`).
    creator: Member<Window>,
    /// Объекты граней по номеру (одна обёртка на грань).
    faces: MemberVec<FontFace>,
    /// Промис `ready` текущего номера [`crate::fonts::SetState::ready_epoch`].
    ready: TracedPromise,
    #[no_trace]
    ready_epoch: GcCell<u64>,
    /// Объекты граней `loaded_fonts_`/`failed_fonts_` до [`fire_done`]: грань могла уйти из набора.
    reported: MemberVec<FontFace>,
}

/// Вызов `FontFaceSet.load` (Blink `FontFaceSet::LoadFontPromiseResolver`).
#[derive(Trace)]
pub(crate) struct LoadFonts {
    /// `font_faces_` (с повторами).
    faces: MemberVec<FontFace>,
    /// `num_loading_`.
    #[no_trace]
    left: GcCell<usize>,
    /// `error_occured_`.
    #[no_trace]
    failed: GcCell<bool>,
    promise: TracedPromise,
}

impl LoadFonts {
    /// Blink `LoadFontPromiseResolver::NotifyLoaded`.
    pub(crate) fn notify_loaded<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let left = this.left.get(cx).saturating_sub(1);
        this.left.set(cx, left);
        if left == 0 && !this.failed.get(cx) {
            LoadFonts::resolve(this, cx);
        }
    }

    /// Blink `LoadFontPromiseResolver::NotifyError`: отклоняет первая ошибка.
    pub(crate) fn notify_error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, face: Gc<'s, FontFace>) {
        let left = this.left.get(cx).saturating_sub(1);
        this.left.set(cx, left);
        if this.failed.get(cx) {
            return;
        }
        this.failed.set(cx, true);
        let Some(p) = this.promise.get(cx) else { return };
        let e = FontFace::error_value(face, cx);
        let _ = p.reject(cx, e);
    }

    fn resolve<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(p) = this.promise.get(cx) else { return };
        let mut items: Vec<JsValue<'s>> = Vec::with_capacity(this.faces.len(cx));
        for i in 0..this.faces.len(cx) {
            if let Some(f) = this.faces.get(cx, i) {
                items.push(untra_js::to_js(cx, f).into());
            }
        }
        let a = JsObject::array(cx, &items).into();
        let _ = p.resolve(cx, a);
    }
}

impl Wrappable for FontFaceSet {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "FontFaceSet"
    }
}

/// `document.fonts` документа: у документа окна — набор окна (Blink `Supplement<Document>`),
/// у документа без окна — свой пустой.
pub(crate) fn of_window<'s>(cx: &mut Scope<'s, '_>, w: Option<Gc<'s, Window>>) -> Gc<'s, FontFaceSet> {
    if let Some(s) = w.and_then(|w| w.font_face_set(cx)) {
        return s;
    }
    let s = Gc::new(
        cx,
        FontFaceSet { wrapper: WrapperSlot::new(), listeners: MemberVec::new(), window: Member::empty(), creator: Member::empty(), faces: MemberVec::new(), ready: TracedPromise::empty(), ready_epoch: GcCell::new(0), reported: MemberVec::new() },
    );
    if let Some(w) = w {
        s.window.set(cx, Some(w));
        w.set_font_face_set(cx, Some(s));
    }
    s
}

/// `document.fonts` документа без окна (`DOMParser`) с окном-создателем `creator`.
pub(crate) fn of_creator<'s>(cx: &mut Scope<'s, '_>, creator: Option<Gc<'s, Window>>) -> Gc<'s, FontFaceSet> {
    let s = of_window(cx, None);
    s.creator.set(cx, creator);
    s
}

impl FontFaceSet {
    /// Окно активного документа (Blink `InActiveContext`).
    fn active<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        this.window.get(cx).filter(|w| !w.is_closed(cx))
    }

    /// Объект грани реестра с номером `id`.
    fn find<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: u64) -> Option<(usize, Gc<'s, FontFace>)> {
        (0..this.faces.len(cx)).find_map(|i| this.faces.get(cx, i).filter(|f| f.id == id).map(|f| (i, f)))
    }

    /// Объекты граней списка (Blink: `FontFace` грани `@font-face` создаётся с ней): недостающие
    /// создаются, тексты дескрипторов граней `@font-face` — одним обходом таблиц.
    fn materialize<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, list: &[FaceRef]) {
        let mut made = Vec::new();
        for &(id, status) in list {
            if FontFaceSet::find(this, cx, id).is_some() {
                continue;
            }
            w.with_fonts(|r| {
                if let Some(i) = r.index(id) {
                    r.face_mut(i).wrapped = true;
                }
            });
            let f = FontFace::new(cx, w, id, status, None, None, false);
            this.faces.push(cx, f);
            made.push(f);
        }
        let ids: Vec<u64> = made.iter().map(|f| f.id).collect();
        if ids.is_empty() {
            return;
        }
        let texts = crate::fonts::css_texts(cx, w, &ids, &crate::font_face::desc_names());
        for (id, t) in texts {
            if let Some(f) = made.iter().find(|f| f.id == id) {
                FontFace::set_texts(*f, cx, t);
            }
        }
    }

    /// Объект грани страницы держит набор, пока её грань в реестре (в наборе или грузится).
    pub(crate) fn hold<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, face: Gc<'s, FontFace>) {
        if FontFaceSet::find(this, cx, face.id).is_none() {
            this.faces.push(cx, face);
        }
    }

    /// Blink `CSSConnectedFontFaceList` (`UpdateActiveStyle`): номера и состояния граней.
    fn list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<(Gc<'s, Window>, Vec<FaceRef>)> {
        let w = FontFaceSet::active(this, cx)?;
        crate::frame_view::update_style(cx, w);
        Some((w, w.with_fonts(|r| r.faces().iter().filter(|f| f.in_set).map(|f| (f.id, f.status)).collect())))
    }
}

/// Стиль шрифта `check`: запрос подбора граней и он же для шрифтов профиля.
struct Style {
    request: FontSelectionRequest,
    weight: f32,
    italic: bool,
}

/// Номер и состояние грани набора.
type FaceRef = (u64, Status);

/// Семейства шорткода `font`: имя и родовое ли (Blink `FontFamily::FamilyIsGeneric`).
fn families(v: &css::Value, out: &mut Vec<(String, bool)>) {
    match v {
        css::Value::FamilyName(s) | css::Value::String(s) | css::Value::CustomIdent(s) => out.push((s.clone(), false)),
        css::Value::Ident(id) => out.push((id.name().to_owned(), true)),
        css::Value::List(_, l) => l.iter().for_each(|x| families(x, out)),
        _ => {}
    }
}

/// Шрифт строки `font` (Blink `FontFaceSetDocument::ResolveFontStyle` → `CSSParser::ParseFont`:
/// только шорткод, без CSS-wide слов и `var()`): семейства и запрос подбора; `None` — строка
/// пуста или не разбирается.
fn resolve_font_style(text: &str, platform: Platform) -> Option<(Vec<(String, bool)>, Style)> {
    if text.is_empty() {
        return None;
    }
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
    let parsed = css::parse_value(css::PropertyId::Font, text, &ctx)?;
    let get = |p: css::PropertyId| parsed.iter().find(|(id, _)| *id == p).map(|(_, v)| v);
    let mut fams = Vec::new();
    families(get(css::PropertyId::FontFamily)?, &mut fams);
    const CSS_WIDE: [&str; 5] = ["inherit", "initial", "unset", "revert", "revert-layer"];
    if fams.is_empty() || fams.iter().any(|(f, generic)| *generic && CSS_WIDE.contains(&f.as_str())) {
        return None;
    }
    // Вычисленные значения от родителя по умолчанию (`font-weight: 400`): `bolder`/`lighter` —
    // таблица CSS Fonts 4 §2.2 от 400.
    let weight = match get(css::PropertyId::FontWeight) {
        Some(css::Value::Numeric(n, _)) => *n as f32,
        Some(css::Value::Ident(id)) if matches!(id.name(), "bold" | "bolder") => 700.0,
        Some(css::Value::Ident(id)) if id.name() == "lighter" => 100.0,
        _ => 400.0,
    };
    let width = match get(css::PropertyId::FontStretch) {
        Some(css::Value::Numeric(n, _)) => *n as f32,
        Some(css::Value::Ident(id)) => match id.name() {
            "ultra-condensed" => 50.0,
            "extra-condensed" => 62.5,
            "condensed" => 75.0,
            "semi-condensed" => 87.5,
            "semi-expanded" => 112.5,
            "expanded" => 125.0,
            "extra-expanded" => 150.0,
            "ultra-expanded" => 200.0,
            _ => 100.0,
        },
        _ => 100.0,
    };
    let slope = match get(css::PropertyId::FontStyle) {
        Some(css::Value::Ident(id)) if matches!(id.name(), "italic" | "oblique") => ITALIC_SLOPE,
        Some(css::Value::List(_, items)) => match items.get(1) {
            Some(css::Value::Numeric(n, _)) => *n as f32,
            _ => ITALIC_SLOPE,
        },
        _ => 0.0,
    };
    Some((fams, Style { request: FontSelectionRequest::new(weight, width, slope), weight, italic: slope != 0.0 }))
}

/// Blink `FontCache::IsPlatformFamilyMatchAvailable`: семейство есть среди шрифтов профиля
/// (точное имя или его замена платформы, без запасных).
fn platform_family(w: Gc<'_, Window>, family: &str, style: &Style) -> bool {
    let Some(profile) = w.profile() else { return false };
    let text = crate::style::text_measure(profile);
    let Some(t) = (*text).as_ref() else { return false };
    let q = FontQuery { families: &[family], size_px: 10.0, weight: style.weight as u16, italic: style.italic };
    t.fonts().font(&q).is_some()
}

/// Задача событий и промисов набора (Blink `HandlePendingEventsAndPromisesSoon`), если реестр
/// её попросил.
pub(crate) fn handle_soon<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let post = w.with_fonts(|r| {
        let set = &mut r.set;
        let post = set.wanted && !set.queued;
        set.wanted = false;
        set.queued |= post;
        post
    });
    if !post {
        return;
    }
    let root = Root::new(w);
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let w = root.get(cx);
        handle_pending(cx, w);
        Ok(())
    });
}

/// Blink `HandlePendingEventsAndPromises`: `FireLoadingEvent`, `FireDoneEventIfPossible`.
fn handle_pending<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    w.with_fonts(|r| {
        r.set.queued = false;
    });
    if w.is_closed(cx) {
        return;
    }
    // `FireLoadingEvent`.
    if w.with_fonts(|r| std::mem::take(&mut r.set.fire_loading))
        && let Some(s) = w.font_face_set(cx)
    {
        let e = Event::font_face_set_load(cx, "loading");
        events::dispatch(cx, Target::Fonts(s), e, None);
    }
    if w.is_closed(cx) || w.profile().is_none() {
        return;
    }
    if !should_signal_ready(w) {
        return;
    }
    // `UpdateStyleAndLayout`: стиль и раскладка могут начать новые загрузки.
    // Без кадров отрисовки (профиль без `screen.refresh_rate`) размер вида кадра здесь — готовый:
    // страница этой раскладки не видит, а родителя с ней раскладывал бы каждый новый документ.
    // Обработчики `loadingdone` — уже вне этой области: их чтения раскладывают родителя.
    {
        let _p = (!untra_js::event_loop::frames_available(cx)).then(crate::frame_view::passive);
        crate::frame_view::update_style(cx, w);
        crate::style::window_layout(cx, w, |_, _| ());
    }
    if w.with_fonts(|r| r.set.fire_loading) || !should_signal_ready(w) {
        return;
    }
    fire_done(cx, w);
}

/// Blink `ShouldSignalReady`.
fn should_signal_ready(w: Gc<'_, Window>) -> bool {
    w.with_fonts(|r| r.set.loading.is_empty() && (r.set.is_loading || !r.set.ready_resolved))
}

/// Blink `FireDoneEvent`: `loadingdone`, при ошибках — `loadingerror`, затем исполнение `ready`.
/// Набора у страницы нет — слушать некому, меняется только состояние.
fn fire_done<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let set = w.font_face_set(cx);
    let ended = w.with_fonts(|r| {
        let set = &mut r.set;
        std::mem::take(&mut set.is_loading).then(|| (std::mem::take(&mut set.loaded), std::mem::take(&mut set.failed)))
    });
    if let (Some((loaded, failed)), Some(s)) = (ended, set) {
        let done = load_event(cx, w, s, "loadingdone", &loaded);
        let error = if failed.is_empty() { None } else { Some(load_event(cx, w, s, "loadingerror", &failed)) };
        while !s.reported.is_empty(cx) {
            s.reported.remove(cx, s.reported.len(cx) - 1);
        }
        events::dispatch(cx, Target::Fonts(s), done, None);
        if let Some(e) = error {
            events::dispatch(cx, Target::Fonts(s), e, None);
        }
    }
    w.with_fonts(|r| r.set.ready_resolved = true);
    if let Some(s) = set {
        resolve_ready(cx, s);
    }
}

/// Blink `FontFaceSetLoadEvent::CreateForFontFaces` с гранями `ids`.
fn load_event<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, s: Gc<'s, FontFaceSet>, type_: &str, ids: &[u64]) -> Gc<'s, Event> {
    let e = Event::font_face_set_load(cx, type_);
    let list: Vec<FaceRef> = w.with_fonts(|r| ids.iter().filter_map(|&id| r.index(id).map(|i| (id, r.faces()[i].status))).collect());
    FontFaceSet::materialize(s, cx, w, &list);
    for &id in ids {
        let reported = (0..s.reported.len(cx)).find_map(|i| s.reported.get(cx, i).filter(|f| f.id == id));
        if let Some(f) = reported.or_else(|| FontFaceSet::find(s, cx, id).map(|(_, f)| f)) {
            e.push_font_face(cx, f);
        }
    }
    e
}

/// Исходы граней (Blink `FontFace::SetLoadStatus`): промис `loaded`, затем отдельной задачей —
/// обратные вызовы (`FontFace::RunCallbacks`): набор, за ним вызовы `load`.
pub(crate) fn announce<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, outcomes: Vec<Outcome>) {
    for o in outcomes {
        let face = match w.font_face_set(cx) {
            Some(s) => FontFaceSet::find(s, cx, o.id).map(|(_, f)| f),
            None => None,
        };
        if let Some(f) = face {
            FontFace::settle(f, cx);
        } else if o.set_waits == 0 {
            continue;
        }
        let (w, face) = (Root::new(w), face.map(Root::new));
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let w = w.get(cx);
            let face = face.as_ref().map(|f| f.get(cx));
            w.with_fonts(|r| r.notify_set(o));
            if let (true, Some(s), Some(f)) = (o.set_waits > 0, w.font_face_set(cx), face) {
                s.reported.push(cx, f);
            }
            handle_soon(cx, w);
            if let Some(f) = face {
                FontFace::run_callbacks(f, cx);
            }
            Ok(())
        });
    }
}

fn resolve_ready<'s>(cx: &mut Scope<'s, '_>, s: Gc<'s, FontFaceSet>) {
    let Some(p) = s.ready.get(cx) else { return };
    let v = untra_js::to_js(cx, s).into();
    let _ = p.resolve(cx, v);
}

/// Blink `FontFaceSetDocument::DidLayout(Document&)`: после `load` документа — задача, если
/// набор готов дать сигнал.
pub(crate) fn did_layout<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    if !w.completely_loaded(cx) || !should_signal_ready(w) {
        return;
    }
    w.with_fonts(|r| r.set.wanted = true);
    handle_soon(cx, w);
}

/// После смены граней реестра: ушедшие из реестра грани — их объектам (объект больше не держит
/// набор), исходы загрузок — промисам `loaded` (Blink `FontFace::SetLoadStatus`).
pub(crate) fn sync<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let ejected = w.with_fonts(|r| {
        r.eject_detached();
        std::mem::take(&mut r.ejected)
    });
    let Some(s) = w.font_face_set(cx) else { return };
    for face in ejected {
        if let Some((i, f)) = FontFaceSet::find(s, cx, face.id) {
            s.faces.remove(cx, i);
            FontFace::take_face(f, cx, face);
            FontFace::settle(f, cx);
        }
    }
    for i in 0..s.faces.len(cx) {
        if let Some(f) = s.faces.get(cx, i) {
            FontFace::settle(f, cx);
        }
    }
}

impl FontFaceSetMethods<Dom> for FontFaceSet {
    /// Blink `FontFaceSet::size`.
    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if let Some((_, l)) = FontFaceSet::list(this, cx) {
            return l.len() as u32;
        }
        // Неактивный контекст: только грани страницы (`non_css_connected_faces_`).
        this.window.get(cx).map_or(0, |w| w.with_fonts(|r| r.page_set_len()) as u32)
    }

    /// Blink `hasForBinding`: грань из набора документа.
    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, FontFace>) -> bool {
        FontFaceSet::list(this, cx).is_some_and(|(_, l)| l.iter().any(|(id, _)| *id == value.id))
    }

    /// Blink `addForBinding`: грань страницы — в конец набора и в подбор шрифтов (`FontFaceCache::
    /// AddFontFace`); CSS-связанная (Chromium 157: `return this`) или уже добавленная — набор как
    /// есть.
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, FontFace>) -> Gc<'s, FontFaceSet> {
        let Some(w) = FontFaceSet::active(this, cx) else { return this };
        match FontFace::take_own(value, cx) {
            // Грань снятого правила `@font-face` в набор не возвращается (долг ADR 110).
            Some(face) if face.is_css() => {
                FontFace::put_own(value, cx, face);
                return this;
            }
            Some(face) => w.with_fonts(|r| r.set_add(value.id, Some(face))),
            None if w.with_fonts(|r| r.index(value.id).is_some_and(|i| !r.faces()[i].in_set)) => w.with_fonts(|r| r.set_add(value.id, None)),
            None => return this,
        }
        FontFaceSet::hold(this, cx, value);
        untra_js::event_loop::request_frame(cx);
        handle_soon(cx, w);
        this
    }

    /// Blink `deleteForBinding`: удаляются только грани страницы; граней `@font-face` — `false`.
    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, FontFace>) -> bool {
        let Some(w) = FontFaceSet::active(this, cx) else { return false };
        let done = w.with_fonts(|r| r.set_delete(value.id));
        if done {
            sync(cx, w);
            untra_js::event_loop::request_frame(cx);
            handle_soon(cx, w);
        }
        done
    }

    /// Blink `clearForBinding`: все грани страницы.
    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(w) = FontFaceSet::active(this, cx) else { return };
        w.with_fonts(|r| r.set_clear());
        sync(cx, w);
        untra_js::event_loop::request_frame(cx);
        handle_soon(cx, w);
    }

    /// Blink `FontFaceSet::IterationSource`: грани по порядку набора.
    fn iter_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, FontFace>> {
        let (w, l) = FontFaceSet::list(this, cx)?;
        let &(id, _) = l.get(index as usize)?;
        if FontFaceSet::find(this, cx, id).is_none() {
            FontFaceSet::materialize(this, cx, w, &l);
        }
        FontFaceSet::find(this, cx, id).map(|(_, f)| f)
    }

    /// Blink `FontFaceSet::check`.
    fn check<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, font: String, text: String) -> Fallible<bool> {
        let Some(w) = FontFaceSet::active(this, cx) else { return Ok(false) };
        let platform = w.profile().map_or_else(Platform::host, |p| crate::style::platform_of(p));
        let Some((fams, style)) = resolve_font_style(&font, platform) else {
            return Err(Error::Dom { name: "SyntaxError", message: format!("Could not resolve '{font}' as a font.") });
        };
        crate::frame_view::update_style(cx, w);
        let custom: Vec<&str> = fams.iter().filter(|(f, generic)| !*generic && !platform_family(w, f, &style)).map(|(f, _)| f.as_str()).collect();
        for c in text.chars() {
            for family in &custom {
                if w.with_fonts(|r| r.check_font(family, &style.request, c)) == Some(false) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Blink `FontFaceSet::load`.
    fn load<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, font: String, text: String) -> Fallible<JsPromise<'s>> {
        // Документ без окна: `FontFaceSetDocument::GetDocument` — документ окна-создателя.
        let this = match (this.window.get(cx), this.creator.get(cx)) {
            (None, Some(w)) => of_window(cx, Some(w)),
            _ => this,
        };
        // Неактивный контекст: Blink отдаёт пустой `ScriptPromise`, страница видит `undefined`
        // (`Thrown` без исключения клей оставляет без значения).
        let Some(w) = FontFaceSet::active(this, cx) else { return Err(Error::Thrown) };
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let platform = w.profile().map_or_else(Platform::host, |p| crate::style::platform_of(p));
        let Some((fams, style)) = resolve_font_style(&font, platform) else {
            // `RejectWithDOMException`: без приставки «Failed to execute».
            let e = Error::Dom { name: "SyntaxError", message: format!("Could not resolve '{font}' as a font.") };
            let e = e.into_value(cx).ok_or(Error::Thrown)?;
            let _ = p.reject(cx, e);
            return Ok(p);
        };
        // `StyleEngine::ComputeFont` → `UpdateActiveStyle`.
        crate::frame_view::update_style(cx, w);
        let mut list: Vec<FaceRef> = Vec::new();
        for (family, _) in fams.iter().filter(|(_, generic)| !*generic) {
            list.extend(w.with_fonts(|r| r.match_text(family, &style.request, &text)));
        }
        FontFaceSet::materialize(this, cx, w, &list);
        let l = Gc::new(cx, LoadFonts { faces: MemberVec::new(), left: GcCell::new(0), failed: GcCell::new(false), promise: TracedPromise::empty() });
        l.promise.set(cx, Some(p));
        for &(id, _) in &list {
            if let Some((_, f)) = FontFaceSet::find(this, cx, id) {
                l.faces.push(cx, f);
            }
        }
        let n = l.faces.len(cx);
        l.left.set(cx, n);
        if n == 0 {
            LoadFonts::resolve(l, cx);
        }
        for i in 0..n {
            if let Some(f) = l.faces.get(cx, i) {
                FontFace::load_with_callback(f, cx, l);
            }
        }
        Ok(p)
    }

    /// Blink `FontFaceSet::status`.
    fn status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> FontFaceSetLoadStatus {
        let loading = this.window.get(cx).is_some_and(|w| w.with_fonts(|r| r.set.is_loading));
        if loading { FontFaceSetLoadStatus::Loading } else { FontFaceSetLoadStatus::Loaded }
    }

    /// Blink `FontFaceSetDocument::ready`: промис текущего `ready_`.
    fn ready<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        // `font_face_set_document.cc:127-136`: у исполненного `ready_` сначала обновляется стиль и
        // раскладка — они могут начать загрузки и заменить `ready_` новым промисом.
        if let Some(w) = this.window.get(cx).filter(|w| w.with_fonts(|r| r.set.ready_resolved)) {
            crate::frame_view::update_style(cx, w);
        }
        let (epoch, resolved) = match this.window.get(cx) {
            Some(w) => w.with_fonts(|r| (r.set.ready_epoch, r.set.ready_resolved)),
            None => (0, false),
        };
        if let Some(p) = this.ready.get(cx).filter(|_| this.ready_epoch.get(cx) == epoch) {
            return Ok(p);
        }
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        this.ready.set(cx, Some(p));
        this.ready_epoch.set(cx, epoch);
        if resolved {
            resolve_ready(cx, this);
        }
        Ok(p)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for FontFaceSet {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Fonts(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Fonts(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Fonts(this), event)
    }
}
