//! `FontFace` (CSS Font Loading §2) по Blink `FontFace`: объект грани окна (номер
//! [`crate::fonts::Face::id`]). Грань `@font-face` и грань набора живут в реестре окна
//! ([`crate::fonts::Registry`]), объект их держит набор ([`crate::font_face_set`]); грань
//! страницы вне набора (и ушедшая из реестра) принадлежит только объекту и собирается с ним
//! (Blink: `FontFace` вне `FontFaceCache` держит лишь обёртка; идущая загрузка —
//! `HasPendingActivity` — держит грань в реестре, а объект — в наборе до исхода).

use crate::font_face_set::LoadFonts;
use crate::fonts::{Face, Status};
use crate::{Dom, Window};
use untra_bindings::{ArrayBufferOrArrayBufferViewOrString, FontFaceDescriptors, FontFaceLoadStatus, FontFaceMethods, Platform};
use untra_css as css;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, GcCell, JsBuffer, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace, TracedPromise, TracedRef, Wrappable, WrapperSlot};

/// Дескрипторы грани со строкой по умолчанию (геттеры `FontFace` без значения) и именем
/// дескриптора CSS, по порядку `FontFace::FontFace` (`SetPropertyFromString` для каждого).
/// `variant` не разбирается (дескриптора `font-variant` в разборе `@font-face` нет — долг ADR 110).
const DESCS: [(&str, &str); 11] = [
    ("font-style", "normal"),
    ("font-weight", "normal"),
    ("font-stretch", "normal"),
    ("unicode-range", "U+0-10FFFF"),
    ("font-feature-settings", "normal"),
    ("font-variation-settings", "normal"),
    ("font-display", "auto"),
    ("ascent-override", "normal"),
    ("descent-override", "normal"),
    ("line-gap-override", "normal"),
    ("size-adjust", "100%"),
];

/// Имена дескрипторов [`DESCS`].
pub(crate) fn desc_names() -> [&'static str; DESCS.len()] {
    DESCS.map(|d| d.0)
}

/// Тексты дескрипторов (`CSSValue::CssText()`; `None` — дескриптор не задан).
pub(crate) type Texts = Vec<Option<String>>;

/// Грань документа для страницы (Blink `FontFace`).
#[derive(Trace)]
pub struct FontFace {
    wrapper: WrapperSlot,
    window: Member<Window>,
    /// Номер грани.
    #[no_trace]
    pub(crate) id: u64,
    /// Последнее известное состояние (`status_`).
    #[no_trace]
    status: GcCell<Status>,
    /// `error_`: имя и текст `DOMException`; `None` при ошибке — `NetworkError` загрузки.
    #[no_trace]
    error: GcCell<Option<(&'static str, String)>>,
    /// Тексты дескрипторов [`DESCS`]; `None` — у грани `@font-face` ещё не получены.
    #[no_trace]
    texts: GcCell<Option<Texts>>,
    /// Blink `font_family_needs_quoting_` (только конструктор): `family` — в кавычках.
    #[no_trace]
    quote_family: bool,
    /// Грань вне реестра: страницы вне набора или ушедшая из реестра.
    #[no_trace]
    own: GcCell<Option<Box<Face>>>,
    /// Исход грани уже отдан промису `loaded` (или поставлен задачей).
    #[no_trace]
    settled: GcCell<bool>,
    /// `loaded_property_`: создаётся при первом чтении.
    loaded: TracedPromise,
    /// `error_` объектом JS: один и тот же у `loaded` и у `FontFaceSet.load`.
    error_object: TracedRef,
    /// `callbacks_`: вызовы `FontFaceSet.load`, ждущие исхода грани.
    waiters: MemberVec<LoadFonts>,
}

impl Wrappable for FontFace {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "FontFace"
    }
}

/// Контекст разбора дескрипторов (`ParseCSSValue`): флаги платформы профиля.
fn parse_ctx<R>(w: Option<Gc<'_, Window>>, f: impl FnOnce(&css::Context) -> R) -> R {
    let platform = match w {
        Some(w) => w.profile().map_or_else(Platform::host, |p| crate::style::platform_of(p)),
        None => Platform::host(),
    };
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    f(&css::Context { enabled: &enabled, ua_sheet: false, quirks: false })
}

/// Источник конструктора: строка `src` или буфер (`BinaryData`).
pub(crate) enum FaceSource<'s> {
    Text(String),
    Binary(JsBuffer<'s>),
}

impl FontFace {
    /// Объект грани реестра (`@font-face`; `texts` — `None`, получаются набором) или грани
    /// страницы (`own`).
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, id: u64, status: Status, own: Option<Face>, texts: Option<Texts>, quote_family: bool) -> Gc<'s, FontFace> {
        let f = Gc::new(
            cx,
            FontFace {
                wrapper: WrapperSlot::new(),
                window: Member::empty(),
                id,
                status: GcCell::new(status),
                error: GcCell::new(None),
                texts: GcCell::new(texts),
                quote_family,
                own: GcCell::new(own.map(Box::new)),
                settled: GcCell::new(false),
                loaded: TracedPromise::empty(),
                error_object: TracedRef::empty(),
                waiters: MemberVec::new(),
            },
        );
        f.window.set(cx, Some(w));
        f
    }

    /// Blink `FontFace::Create(context, family, source, descriptors)`: дескрипторы по порядку
    /// (`SetPropertyFromString`, первая ошибка — `SyntaxError` грани), затем источник — строка
    /// (`ParseCSSValue(Src)`, неверная — `SyntaxError`, `InitCSSFontFace`) или байты
    /// (`InitCSSFontFace(data)`: при ошибке дескриптора не читаются; годные — `loaded` сразу,
    /// иначе `SyntaxError`). Грань — у объекта, вне реестра и набора.
    pub(crate) fn create<'s>(cx: &mut Scope<'s, '_>, family: String, source: FaceSource<'s>, descs: [Option<String>; DESCS.len()]) -> Fallible<Gc<'s, FontFace>> {
        let w = crate::node::current_window(cx).ok_or(Error::Thrown)?;
        let quote_family = css::Value::FamilyName(family.clone()).css_text() != family;
        let mut rule = css::FontFaceRule::new(family, Vec::new());
        let mut error: Option<(&'static str, String)> = None;
        let mut texts = vec![None; DESCS.len()];
        parse_ctx(Some(w), |ctx| {
            for (i, v) in descs.iter().enumerate() {
                let Some(v) = v else { continue };
                match css::FontFaceRule::descriptor_text(DESCS[i].0, v, ctx) {
                    Some(t) if rule.set_descriptor(DESCS[i].0, v, ctx) => texts[i] = Some(t),
                    _ if error.is_none() => error = Some(("SyntaxError", format!("Failed to set '{v}' as a property value."))),
                    _ => {}
                }
            }
        });
        let mut body = None;
        match source {
            FaceSource::Text(src) => match parse_ctx(Some(w), |ctx| css::FontFaceRule::parse_src(&src, ctx)) {
                Some(list) => rule.src = list,
                None if error.is_none() => {
                    error = Some(("SyntaxError", format!("The source provided ('{src}') could not be parsed as a value list.")));
                }
                None => {}
            },
            FaceSource::Binary(_) if error.is_some() => body = Some(None),
            FaceSource::Binary(b) => {
                // Копия байт буфера страницы (`SharedBuffer::Create(data)`).
                let b: std::sync::Arc<[u8]> = b.to_vec(cx).into();
                let ok = crate::fonts::decode(&w, &b);
                if !ok {
                    error = Some(("SyntaxError", "Invalid font data in ArrayBuffer.".to_owned()));
                }
                body = Some(ok.then_some(b));
            }
        }
        let env = crate::fonts::face_env(cx, w);
        let base = Window::base_url(w, cx).to_string();
        let failed = error.is_some();
        let face = w.with_fonts(|r| r.page_face(rule, &base, &env, body, failed));
        let f = FontFace::new(cx, w, face.id, face.status, Some(face), Some(texts), quote_family);
        f.error.set(cx, error);
        Ok(f)
    }

    /// `f` над гранью объекта: из реестра окна или своей.
    fn with_face<'s, R>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut Face) -> R) -> Option<R> {
        let mut f = Some(f);
        if let Some(w) = this.window.get(cx) {
            let hit = w.with_fonts(|r| {
                let i = r.index(this.id)?;
                Some((f.take()?)(r.face_mut(i)))
            });
            if hit.is_some() {
                return hit;
            }
        }
        let f = f?;
        this.own.with(cx, |o| o.as_deref_mut().map(f))
    }

    /// Грань ушла из реестра ([`crate::font_face_set::sync`]): теперь она у объекта.
    pub(crate) fn take_face<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, face: Face) {
        this.status.set(cx, face.status);
        this.own.set(cx, Some(Box::new(face)));
    }

    /// Грань объекта, если она не в реестре (для `add` и `load`).
    pub(crate) fn take_own<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Face> {
        this.own.with(cx, Option::take).map(|b| *b)
    }

    /// Вернуть грань объекту (`add` не принял её).
    pub(crate) fn put_own<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, face: Face) {
        this.own.set(cx, Some(Box::new(face)));
    }

    /// Тексты дескрипторов грани `@font-face` получены набором.
    pub(crate) fn set_texts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, texts: Texts) {
        this.texts.set(cx, Some(texts));
    }

    pub(crate) fn has_texts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.texts.with(cx, |t| t.is_some())
    }

    /// Состояние из реестра или своей грани (иначе последнее известное).
    pub(crate) fn status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Status {
        if let Some(s) = FontFace::with_face(this, cx, |f| f.status) {
            this.status.set(cx, s);
        }
        this.status.get(cx)
    }

    /// Исход грани для промиса (`error_` или `NetworkError`).
    fn outcome<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Result<JsValue<'s>, JsValue<'s>>> {
        match FontFace::status(this, cx) {
            Status::Loaded => Some(Ok(untra_js::to_js(cx, this).into())),
            Status::Error => Some(Err(FontFace::error_value(this, cx))),
            Status::Unloaded | Status::Loading => None,
        }
    }

    /// `error_` грани (`DOMException`).
    pub(crate) fn error_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        if let Some(v) = this.error_object.get(cx) {
            return v;
        }
        let (name, message) = this.error.get(cx).unwrap_or(("NetworkError", "A network error occurred.".into()));
        let v = Error::Dom { name, message }.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
        this.error_object.set(cx, Some(v));
        v
    }

    /// Незапрошенная грань начинает загрузку (Blink `CSSFontFace::Load`). Грань вне набора на время
    /// загрузки — в реестре, объект — в наборе (`HasPendingActivity`).
    fn start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let Some(w) = this.window.get(cx) else { return };
        if FontFace::status(this, cx) != Status::Unloaded {
            return;
        }
        let own = FontFace::take_own(this, cx);
        if own.is_some() {
            let s = crate::font_face_set::of_window(cx, Some(w));
            crate::font_face_set::FontFaceSet::hold(s, cx, this);
        }
        let mut actions = Vec::new();
        w.with_fonts(|r| {
            let i = match own {
                Some(face) => Some(r.attach(face)),
                None => r.index(this.id),
            };
            if let Some(i) = i {
                r.load(i, &mut actions);
            }
        });
        crate::fonts::run(cx, w, actions);
    }

    /// Blink `FontFace::LoadWithCallback` → `AddCallback`: у грани с исходом — сразу, иначе
    /// ждёт [`FontFace::run_callbacks`].
    pub(crate) fn load_with_callback<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, callback: Gc<'s, LoadFonts>) {
        FontFace::start(this, cx);
        match FontFace::status(this, cx) {
            Status::Loaded => LoadFonts::notify_loaded(callback, cx),
            Status::Error => LoadFonts::notify_error(callback, cx, this),
            Status::Unloaded | Status::Loading => this.waiters.push(cx, callback),
        }
    }

    /// Blink `FontFace::RunCallbacks` для вызовов `FontFaceSet.load`.
    pub(crate) fn run_callbacks<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let loaded = FontFace::status(this, cx) == Status::Loaded;
        while let Some(c) = this.waiters.get(cx, 0) {
            this.waiters.remove(cx, 0);
            if loaded {
                LoadFonts::notify_loaded(c, cx);
            } else {
                LoadFonts::notify_error(c, cx, this);
            }
        }
    }

    /// Blink `FontFace::SetLoadStatus`: исход грани — промису `loaded` задачей `kDOMManipulation`
    /// (`LoadedProperty::Resolve`/`Reject` через `PostTask`), не синхронно. Зовётся набором после
    /// каждой смены состояний граней ([`crate::font_face_set::sync`]).
    pub(crate) fn settle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.settled.get(cx) || this.loaded.get(cx).is_none() || !matches!(FontFace::status(this, cx), Status::Loaded | Status::Error) {
            return;
        }
        this.settled.set(cx, true);
        let root = Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let f = root.get(cx);
            if let (Some(p), Some(r)) = (f.loaded.get(cx), FontFace::outcome(f, cx)) {
                let _ = match r {
                    Ok(v) => p.resolve(cx, v),
                    Err(v) => p.reject(cx, v),
                };
            }
            Ok(())
        });
    }

    /// Текст дескриптора `i` ([`DESCS`]): `CssText()` значения или значение по умолчанию.
    fn desc<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize) -> String {
        FontFace::ensure_texts(this, cx);
        this.texts.with(cx, |t| t.as_ref().and_then(|t| t.get(i).cloned().flatten())).unwrap_or_else(|| DESCS[i].1.to_owned())
    }

    /// Тексты грани `@font-face`, если набор их ещё не получил.
    fn ensure_texts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if FontFace::has_texts(this, cx) {
            return;
        }
        let Some(w) = this.window.get(cx) else { return };
        let got = crate::fonts::css_texts(cx, w, &[this.id], &desc_names()).pop().map(|(_, t)| t);
        this.texts.set(cx, Some(got.unwrap_or_else(|| vec![None; DESCS.len()])));
    }

    /// Новое правило грани (в реестре — с пересчётом подбора).
    fn apply_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, rule: css::FontFaceRule) {
        let env = crate::fonts::face_env(cx, w);
        if w.with_fonts(|r| r.index(this.id).is_some()) {
            w.with_fonts(|r| r.set_rule(this.id, rule, &env));
        } else {
            this.own.with(cx, |o| o.as_deref_mut().map(|f| f.set_rule(rule, &env)));
        }
    }

    /// Blink `FontFace::setX` → `SetPropertyFromString` c `ExceptionState`: неверное значение —
    /// `SyntaxError`; верное меняет грань (`InvalidateFontFaceOnDescriptorUpdate`).
    fn set_desc<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize, value: String) -> Fallible<()> {
        let Some(w) = this.window.get(cx) else { return Ok(()) };
        FontFace::ensure_texts(this, cx);
        let Some(mut rule) = FontFace::with_face(this, cx, |f| f.rule.clone()) else { return Ok(()) };
        let text = parse_ctx(Some(w), |ctx| css::FontFaceRule::descriptor_text(DESCS[i].0, &value, ctx).filter(|_| rule.set_descriptor(DESCS[i].0, &value, ctx)));
        let Some(text) = text else {
            return Err(Error::Dom { name: "SyntaxError", message: format!("Failed to set '{value}' as a property value.") });
        };
        FontFace::apply_rule(this, cx, w, rule);
        this.texts.with(cx, |t| {
            if let Some(t) = t {
                t[i] = Some(text);
            }
        });
        Ok(())
    }
}

impl FontFaceMethods<Dom> for FontFace {
    /// Blink `FontFace::Create` (`V8UnionArrayBufferOrArrayBufferViewOrString`).
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        family: String,
        source: ArrayBufferOrArrayBufferViewOrString<'s>,
        descriptors: FontFaceDescriptors,
    ) -> Fallible<Gc<'s, Self>> {
        let source = match source {
            ArrayBufferOrArrayBufferViewOrString::ArrayBuffer(b) | ArrayBufferOrArrayBufferViewOrString::ArrayBufferView(b) => FaceSource::Binary(b),
            ArrayBufferOrArrayBufferViewOrString::String(s) => FaceSource::Text(s),
        };
        let d = descriptors;
        // `width` (если задан) вместо `stretch` (Blink `FontFace::FontFace`).
        let descs = [
            d.style,
            d.weight,
            d.width.unwrap_or(d.stretch),
            d.unicode_range,
            d.feature_settings,
            d.variation_settings,
            d.display,
            d.ascent_override,
            d.descent_override,
            d.line_gap_override,
            d.size_adjust,
        ]
        .map(Some);
        FontFace::create(cx, family, source, descs)
    }

    /// Blink `FontFace::family`: у грани конструктора — `SerializeFontFamily`, если имя требует
    /// кавычек (`SetFontFamilyNeedsQuoting`).
    fn family<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let family = FontFace::with_face(this, cx, |f| f.family().to_owned()).unwrap_or_default();
        if this.quote_family { css::Value::FamilyName(family).css_text() } else { family }
    }

    /// Blink `FontFace::setFamily`: имя как есть, без разбора.
    fn set_family<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let Some(w) = this.window.get(cx) else { return Ok(()) };
        let Some(mut rule) = FontFace::with_face(this, cx, |f| f.rule.clone()) else { return Ok(()) };
        if rule.family == value {
            return Ok(());
        }
        rule.family = value;
        FontFace::apply_rule(this, cx, w, rule);
        Ok(())
    }

    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 0)
    }
    fn set_style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 0, value)
    }
    fn weight<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 1)
    }
    fn set_weight<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 1, value)
    }
    fn stretch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 2)
    }
    fn set_stretch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 2, value)
    }
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 2)
    }
    fn set_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 2, value)
    }
    fn unicode_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 3)
    }
    fn set_unicode_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 3, value)
    }
    fn feature_settings<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 4)
    }
    fn set_feature_settings<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 4, value)
    }
    fn variation_settings<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 5)
    }
    fn set_variation_settings<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 5, value)
    }
    fn display<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 6)
    }
    fn set_display<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 6, value)
    }
    fn ascent_override<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 7)
    }
    fn set_ascent_override<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 7, value)
    }
    fn descent_override<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 8)
    }
    fn set_descent_override<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 8, value)
    }
    fn line_gap_override<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 9)
    }
    fn set_line_gap_override<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 9, value)
    }
    fn size_adjust<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        FontFace::desc(this, cx, 10)
    }
    fn set_size_adjust<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        FontFace::set_desc(this, cx, 10, value)
    }

    fn status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> FontFaceLoadStatus {
        match FontFace::status(this, cx) {
            Status::Unloaded => FontFaceLoadStatus::Unloaded,
            Status::Loading => FontFaceLoadStatus::Loading,
            Status::Loaded => FontFaceLoadStatus::Loaded,
            Status::Error => FontFaceLoadStatus::Error,
        }
    }

    /// Blink `FontFace::loaded` (`FontStatusPromise`): один промис на грань; исход, уже известный
    /// при создании, — сразу.
    fn loaded<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        if let Some(p) = this.loaded.get(cx) {
            return Ok(p);
        }
        let p = JsPromise::new(cx).ok_or(Error::Thrown)?;
        this.loaded.set(cx, Some(p));
        if let Some(r) = FontFace::outcome(this, cx) {
            this.settled.set(cx, true);
            let _ = match r {
                Ok(v) => p.resolve(cx, v),
                Err(v) => p.reject(cx, v),
            };
        }
        Ok(p)
    }

    /// Blink `FontFace::load`: загрузка ([`FontFace::start`]), исход — промис `loaded`.
    fn load<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        FontFace::start(this, cx);
        <FontFace as FontFaceMethods<Dom>>::loaded(this, cx)
    }
}
