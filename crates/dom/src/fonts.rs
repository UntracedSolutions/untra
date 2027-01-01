// Copyright 2014 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/css/:
//   font_face.cc (Create, InitCSSFontFace), css_font_face.cc (Load, FontLoaded, MaybeLoadFont),
//   css_segmented_font_face.cc (WillUseFontData, FontFaceList), font_face_cache.cc (Get),
//   css_font_selector_base.cc (WillUseFontData), css_font_face_src_value.cc (Fetch);
//   core/layout/layout_text.cc (StyleDidChange: триггер загрузки);
//   platform/fonts/font_fallback_iterator.cc (Next, RangeSetContributesForHint: загрузка при
//   шейпинге).

//! Грани `@font-face` документа и загрузка веб-шрифтов (Blink `FontFaceCache`, `CSSFontFace`,
//! `RemoteFontFaceSource`). Реестр — в окне ([`Registry`]); грани собираются из действующих
//! таблиц автора при обновлении стиля, загрузка ленивая: по тексту с боксом (Blink
//! `LayoutText::StyleDidChange` → `Font::WillUseFontData`) — только первое семейство
//! `font-family`, только первый символ текста против `unicode-range` (`CSSFontFace::MaybeLoadFont`),
//! и по шейпингу при раскладке ([`DocFonts`] — `FontSelector` раскладки: грани, чей
//! `unicode-range` пересекает ещё не покрытые символы прогона, `FontFallbackIterator::Next`).
//! Пришедшая грань меняет версию реестра (ключ кэша раскладки) и заказывает кадр: перемер текста
//! и загрузки, которые открыл перемер.
//! Запрос — [`crate::ResourceHost::font`], отсечка повторов — ключ ресурса окна (общий с
//! предзагрузкой `as=font`), пока шрифт грузится — `load` окна задержан. Упрощения — SPEC.

use crate::node::{self, Node};
use crate::subresources::{self, CrossOrigin, Delivery, Fetch, Subresource};
use crate::window::Window;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use untra_css::{self as css, Context, PropertyId, Value, ValueId};
use untra_gfx::{
    FaceDescriptors, FontSelectionCapabilities, FontSelectionRange, FontSelectionRequest, ITALIC_SLOPE, MetricsOverride, WebFace,
};
use untra_js::{Gc, Scope};
use untra_layout::{FaceLookup, FontSelector};
use untra_style::ComputedStyle;

/// Состояние грани (Blink `FontFace::LoadStatusType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Unloaded,
    Loading,
    Loaded,
    Error,
}

/// Источник грани (`CSSFontFaceSource`).
#[derive(Clone, Debug)]
enum Source {
    /// `url()`: запрос и его ключ ресурса окна; `failed` — ресурс с ошибкой (`IsValid` ложно).
    Remote { fetch: Box<FetchSpec>, key: String, failed: bool },
    /// `local()`: шрифты устройства не видны странице — только семейства профиля (долг: сверка
    /// имени гарнитуры), сейчас недоступен.
    Local,
}

/// Параметры запроса `url()` (без `Fetch`: тот не клонируется).
#[derive(Clone, Debug)]
pub(crate) struct FetchSpec {
    url: url::Url,
    cross_origin: CrossOrigin,
    referrer: Option<url::Url>,
    referrer_policy: Option<String>,
    untimed: bool,
}

/// Грань документа (`FontFace` + `CSSFontFace`).
pub(crate) struct Face {
    /// Номер грани в окне: связь с её объектом `FontFace` ([`crate::font_face_set`]).
    pub(crate) id: u64,
    /// Правило и адрес таблицы — идентичность между пересборками набора (Blink держит грань по
    /// указателю `StyleRuleFontFace`).
    pub(crate) rule: css::FontFaceRule,
    /// Адрес таблицы; `None` — грань страницы (конструктор `FontFace`, не связана с CSS).
    sheet: Option<String>,
    /// Грань в наборе документа (`FontFaceCache`): CSS-связанные — всегда, грани страницы — после
    /// `document.fonts.add` до `delete`/`clear`. Подбор, загрузки набора и `ready` видят только их.
    pub(crate) in_set: bool,
    /// `family` в нижнем регистре — ключ сравнения имён (посчитан один раз при создании грани).
    family_key: String,
    caps: FontSelectionCapabilities,
    /// Дескрипторы шрифта грани (`size-adjust`, переопределения метрик, оси).
    desc: Arc<FaceDescriptors>,
    ranges: Vec<(u32, u32)>,
    sources: VecDeque<Source>,
    pub(crate) status: Status,
    /// Тело загруженной грани: её гарнитура — [`web_face`] (`CSSFontFace` →
    /// `FontCustomPlatformData`).
    body: Option<Arc<[u8]>>,
    /// Правило таблицы, если сеттер `FontFace` заменил [`Face::rule`]: идентичность грани между
    /// пересборками (Blink держит `StyleRuleFontFace`, а не значения объекта).
    origin: Option<Box<css::FontFaceRule>>,
    /// У грани есть объект `FontFace` ([`crate::font_face_set`]): ушедшая из реестра грань
    /// переходит к нему ([`Registry::ejected`]).
    pub(crate) wrapped: bool,
    /// Сколько раз набор ждёт исхода грани (Blink `FontFace::callbacks_`: `AddCallback(FontFaceSet)`
    /// на каждый `AddToLoadingFonts`).
    set_waits: u32,
    _live: LiveFace,
}

/// Исход загрузки грани (Blink `FontFace::SetLoadStatus`): обратные вызовы — отдельной задачей
/// ([`crate::font_face_set::announce`]).
#[derive(Clone, Copy)]
pub(crate) struct Outcome {
    pub(crate) id: u64,
    pub(crate) ok: bool,
    /// [`Face::set_waits`] на момент исхода.
    pub(crate) set_waits: u32,
}

thread_local! {
    /// Живые грани потока (реестры, объекты `FontFace`, ушедшие из реестра).
    static LIVE_FACES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Счётчик живых [`Face`].
struct LiveFace;

impl LiveFace {
    fn new() -> LiveFace {
        LIVE_FACES.with(|c| c.set(c.get() + 1));
        LiveFace
    }
}

impl Drop for LiveFace {
    fn drop(&mut self) {
        LIVE_FACES.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Число живых граней на потоке: грань вне набора живёт, пока жив её объект `FontFace`.
pub fn faces_for_testing() -> usize {
    LIVE_FACES.with(std::cell::Cell::get)
}

impl Face {
    /// Грань `@font-face` (не страницы).
    pub(crate) fn is_css(&self) -> bool {
        self.sheet.is_some()
    }

    /// Семейство грани (`FontFace::family_`).
    pub(crate) fn family(&self) -> &str {
        &self.rule.family
    }

    /// Правило таблицы грани (идентичность между пересборками).
    fn origin(&self) -> &css::FontFaceRule {
        self.origin.as_deref().unwrap_or(&self.rule)
    }

    /// Blink `FontFace::SetPropertyValue` → `InvalidateFontFaceOnDescriptorUpdate`: дескрипторы
    /// грани заменены, подбор и метрики — заново; правило таблицы остаётся идентичностью.
    pub(crate) fn set_rule(&mut self, rule: css::FontFaceRule, env: &css::FontFaceEnv) {
        let resolved = rule.resolve(env);
        let caps = capabilities(&resolved);
        self.caps = caps;
        self.ranges = resolved.unicode_range.clone();
        self.desc = Arc::new(descriptors(&resolved, caps));
        self.family_key = resolved.family.to_lowercase();
        if self.sheet.is_some() && self.origin.is_none() {
            self.origin = Some(Box::new(std::mem::replace(&mut self.rule, rule)));
        } else {
            self.rule = rule;
        }
    }

    /// `CSSFontFace::Ranges()->Contains`: пустой список — весь Юникод.
    fn contains(&self, c: char) -> bool {
        let c = c as u32;
        self.ranges.is_empty() || self.ranges.iter().any(|&(a, b)| (a..=b).contains(&c))
    }

    /// Диапазоны грани (`FontDataForRangeSet::Ranges`): без `unicode-range` — весь Юникод.
    fn range_set(&self) -> Vec<(u32, u32)> {
        if self.ranges.is_empty() { vec![(0, char::MAX as u32)] } else { self.ranges.clone() }
    }

    /// Blink `RemoteFontFaceSource::IsPendingDataUrl`: текущий источник — ресурс `data:`.
    fn pending_data_url(&self) -> bool {
        matches!(self.sources.front(), Some(Source::Remote { fetch, .. }) if fetch.url.scheme() == "data")
    }
}

/// Грани документа окна и тела пришедших шрифтов.
#[derive(Default)]
pub(crate) struct Registry {
    /// Грани, связанные с CSS, в порядке набора (Blink `FontFaceList::css_connected_face_`; слои
    /// каскада не учитываются — долг до перехода на `untra_style::Styles::font_faces`).
    faces: Vec<Face>,
    /// Тела шрифтов окна по ключу ресурса (`None` — ошибка): общий кэш граней и предзагрузок.
    bodies: HashMap<String, Option<Arc<[u8]>>>,
    /// Загрузки, начатые раскладкой ([`DocFonts::will_use_range`]): запросы — после неё.
    pending: Vec<Action>,
    /// Версия граней для замера: растёт, когда грань пришла или ушла в ошибку и когда меняется
    /// набор граней (ключ кэша раскладки).
    version: u64,
    /// Грань пришла после последней раскладки кадра: кадр раскладывает документ снова.
    relayout: bool,
    /// Подбор граней семейства под запрос ([`Registry::segmented`]): зависит только от набора
    /// граней и их возможностей, поэтому сбрасывается в [`Registry::update`]; статус грани сюда не
    /// входит.
    segments: RefCell<Segments>,
    /// Номер следующей новой грани ([`Face::id`]).
    next_id: u64,
    /// Состояние `document.fonts` (Blink `FontFaceSet`): загрузки, события, `ready`.
    pub(crate) set: SetState,
    /// Грани с объектом `FontFace`, ушедшие из реестра (правило снято, грань страницы вне набора
    /// без загрузки): их забирают объекты ([`crate::font_face_set::sync`]).
    pub(crate) ejected: Vec<Face>,
    /// Исходы граней, о которых ещё не сообщено ([`run`]).
    outcomes: Vec<Outcome>,
}

/// Состояние набора граней документа (Blink `FontFaceSet`/`FontFaceSetDocument`).
#[derive(Default)]
pub(crate) struct SetState {
    /// `is_loading_`.
    pub(crate) is_loading: bool,
    /// `should_fire_loading_event_`.
    pub(crate) fire_loading: bool,
    /// `ready_` исполнен.
    pub(crate) ready_resolved: bool,
    /// Номер `ready_`: растёт при `Reset` (новый ожидающий промис).
    pub(crate) ready_epoch: u64,
    /// `pending_task_queued_`.
    pub(crate) queued: bool,
    /// Нужна задача `HandlePendingEventsAndPromises` (просьба из реестра без `Scope`).
    pub(crate) wanted: bool,
    /// `loading_fonts_`: номера граней; грань уходит обратным вызовом исхода (`NotifyLoaded`,
    /// `NotifyError`), а не самим исходом.
    pub(crate) loading: Vec<u64>,
    /// `loaded_fonts_`, `failed_fonts_`: номера граней.
    pub(crate) loaded: Vec<u64>,
    pub(crate) failed: Vec<u64>,
}

/// `str::to_lowercase` без выделения, когда имя уже в нижнем регистре (посимвольно: любой символ с
/// иным нижним регистром — обычный путь).
fn lowercase(s: &str) -> std::borrow::Cow<'_, str> {
    if s.chars().all(|c| c.to_lowercase().eq(std::iter::once(c))) {
        std::borrow::Cow::Borrowed(s)
    } else {
        std::borrow::Cow::Owned(s.to_lowercase())
    }
}

/// Кеш подбора: (семейство в нижнем регистре, запрос) → индексы граней.
type Segments = HashMap<String, HashMap<FontSelectionRequest, Arc<[usize]>>>;

/// Описатели граней по адресу `Arc`: `Weak` держит адрес занятым.
type Descs = HashMap<usize, (std::sync::Weak<FaceDescriptors>, Rc<FaceDescriptors>)>;

/// Действие после изменения реестра (без заёма окна): запрос шрифта.
pub(crate) enum Action {
    Fetch(FetchSpec),
    /// Ресурс уже пришёл (повтор ключа): обработать тело.
    Ready(String),
}

/// Стиль документа обновлён ([`crate::sheets::update_style_resources`]): `shown` — элементы с
/// боксом (не внутри `display: none`) и их стили по порядку дерева; пусто — стиль не менялся.
/// Грани пересобираются из таблиц, затем текст элементов запускает загрузки.
pub(crate) fn style_updated<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, doc: Gc<'s, Node>, shown: Vec<crate::style::Shown>) {
    let relayout = w.with_fonts(|r| std::mem::take(&mut r.relayout));
    let changed = !shown.is_empty();
    if changed {
        let t0 = std::time::Instant::now();
        style_did_change(cx, w, doc, shown);
        node::trace(|| format!("fonts style {}ms", t0.elapsed().as_millis()));
    }
    // Кадр раскладывает документ (Blink `UpdateStyleAndLayout`): шейпинг текста семейством
    // документа начинает загрузку граней (`FontFallbackIterator::Next` → `BeginLoadIfNeeded`).
    // Без незапрошенных граней раскладка загрузок не даст — её откладывают до запроса геометрии.
    if (changed || relayout) && w.with_fonts(|r| r.faces.iter().any(|f| f.status == Status::Unloaded)) {
        crate::style::window_layout(cx, w, |_, _| ());
    }
}

/// Триггер `LayoutText::StyleDidChange`: грани пересобираются из таблиц, текст элементов с боксом
/// запускает загрузки по первому символу.
fn style_did_change<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, doc: Gc<'s, Node>, shown: Vec<crate::style::Shown>) {
    let faces = collect_faces(cx, w, doc, false);
    let env = face_env(cx, w);
    w.with_fonts(|r| r.update(faces, &env));
    crate::font_face_set::sync(cx, w);
    if w.with_fonts(|r| r.faces.is_empty()) {
        return;
    }
    let mut actions = Vec::new();
    for crate::style::Shown { idx, style, pseudo } in shown {
        let Some(family) = first_family(&style) else { continue };
        let Some(el) = crate::style::style_element(cx, doc, idx) else { continue };
        if !children_have_boxes(cx, el) {
            continue;
        }
        // Строки `content` `::before`/`::after` — свои `LayoutText` со стилем псевдоэлемента
        // (`attr()` разбор `content` не отдаёт, `counter()` и кавычки — не строки: долг).
        for p in &pseudo {
            let Some(family) = first_family(p) else { continue };
            let request = request_of(p);
            for text in content_strings(p) {
                if !text.chars().all(is_space_or_newline) {
                    w.with_fonts(|r| r.will_use_font_data(&family, &request, text, &mut actions));
                }
            }
        }
        let request = request_of(&style);
        let mut c = el.first_child(cx);
        while let Some(t) = c {
            if t.is_text() {
                let data = t.data(cx);
                if !data.chars().all(is_space_or_newline) {
                    w.with_fonts(|r| r.will_use_font_data(&family, &request, &data, &mut actions));
                }
            }
            c = t.next_sibling(cx);
        }
    }
    run(cx, w, actions);
}

/// Строки вычисленного `content` (без замещающего текста после `/`).
fn content_strings(style: &ComputedStyle) -> Vec<&str> {
    let Some(Value::List(_, parts)) = style.get(PropertyId::Content) else { return Vec::new() };
    match parts.first() {
        Some(Value::List(_, items)) => items.iter().filter_map(|v| if let Value::String(s) = v { Some(s.as_str()) } else { None }).collect(),
        _ => Vec::new(),
    }
}

/// Blink `IsSpaceOrNewline` (`ContainsOnlyWhitespaceOrEmpty`).
fn is_space_or_newline(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}' | '\u{b}')
}

/// Получают ли дети элемента и его потомков боксы (Blink `CanHaveChildren`/
/// `LayoutObjectIsNeeded`): не внутри заменяемых элементов, `br`, `wbr` и элементов с
/// теневым деревом UA, кроме `textarea` (её текст рисует внутренний редактор её шрифтом).
fn children_have_boxes<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let mut cur = Some(el);
    while let Some(n) = cur {
        if let Some(q) = n.qual_name().filter(|q| q.ns == html5ever::ns!(html))
            && &*q.local != "textarea"
            && crate::inner_text::leaf_element(&q.local)
        {
            return false;
        }
        cur = n.parent(cx).filter(|p| p.is_element());
    }
    true
}

/// Первое семейство `font-family`, если это имя семейства (Blink `Font::WillUseFontData` берёт
/// `FontDescription::Family()`; родовое семейство — только прогрев системных шрифтов).
fn first_family(style: &ComputedStyle) -> Option<String> {
    fn first(v: &Value) -> Option<Option<String>> {
        match v {
            Value::FamilyName(s) | Value::String(s) | Value::CustomIdent(s) => Some(Some(s.clone())),
            Value::Ident(_) => Some(None),
            Value::List(_, l) => l.iter().find_map(first),
            _ => None,
        }
    }
    first(style.get(PropertyId::FontFamily)?)?.filter(|s| !s.is_empty())
}

/// Запрос подбора стиля (`FontDescription::GetFontSelectionRequest`): вычисленные `font-weight`,
/// `font-stretch` (проценты), `font-style` (`italic` — `kItalicSlopeValue`, `oblique` без угла —
/// 14°, угол — как есть).
pub(crate) fn request_of(style: &ComputedStyle) -> FontSelectionRequest {
    let num = |p| match style.get(p) {
        Some(Value::Numeric(n, _)) => Some(*n as f32),
        _ => None,
    };
    let weight = num(PropertyId::FontWeight).unwrap_or(400.0);
    let width = num(PropertyId::FontStretch).unwrap_or(100.0);
    let slope = match style.get(PropertyId::FontStyle) {
        Some(Value::Ident(ValueId::Italic | ValueId::Oblique)) => ITALIC_SLOPE,
        Some(Value::List(_, items)) => match items.get(1) {
            Some(Value::Numeric(n, _)) => *n as f32,
            _ => ITALIC_SLOPE,
        },
        _ => 0.0,
    };
    FontSelectionRequest::new(weight, width, slope)
}

/// Грань правила `@font-face` и её таблицы (Blink `FontFace::Create(Document*, StyleRuleFontFace)`
/// и `InitCSSFontFace`): `src` — `url()` поддерживаемых форматов (неподдерживаемые `format()`
/// отброшены разбором) и `local()`.
struct NewFace {
    rule: css::FontFaceRule,
    /// Адрес таблицы (база `url()`).
    sheet: String,
    /// Таблица ресурса; `None` — `<style>` (реферер и политика документа).
    source: Option<crate::sheets::Source>,
    /// Таблица изолированного мира ([`crate::sheets::Parsed::isolated`]).
    isolated: bool,
    /// Тело правила (только для [`css_texts`]).
    block: Option<String>,
}

/// Грани действующих таблиц автора по порядку (Blink `ScopedStyleResolver::AddFontFaceRules`):
/// импорты — на месте правила `@import`, `@media` — по среде окна, `@supports`, блоки `@layer`.
/// Заменить обёрткой над `untra_style::Styles::font_faces` (порядок слоёв) — обёртки в `dom` ещё нет.
fn collect_faces<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, doc: Gc<'s, Node>, blocks: bool) -> Vec<NewFace> {
    let quirks = doc.quirks(cx) == node::Quirks::Full;
    let env = subresources::Env::of(cx, w, quirks);
    let Some(profile) = w.profile() else { return Vec::new() };
    let platform = crate::style::platform_of(profile);
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
    let mut out = Vec::new();
    for (root, media) in crate::style::author_sheets(cx, doc) {
        if let Some(m) = media.as_deref().filter(|m| !m.trim().is_empty())
            && !env.media_list_matches(&css::MediaList::parse(m, &ctx))
        {
            continue;
        }
        let mut chain = vec![root.url.split('#').next().unwrap_or_default().to_owned()];
        sheet_faces(&w, &root, &ctx, &env, &mut chain, blocks, &mut out);
    }
    out
}

/// Тексты дескрипторов граней `@font-face` (`ids`) по их правилам (Blink `FontFace::Create` →
/// `SetPropertyFromStyle`, геттеры — `CssText()`): один обход таблиц на вызов.
pub(crate) fn css_texts<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, ids: &[u64], names: &[&str]) -> Vec<(u64, Vec<Option<String>>)> {
    let doc = w.document(cx);
    let quirks = doc.quirks(cx) == node::Quirks::Full;
    let Some(profile) = w.profile() else { return Vec::new() };
    let platform = crate::style::platform_of(profile);
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let ctx = Context { enabled: &enabled, ua_sheet: false, quirks };
    let all = collect_faces(cx, w, doc, true);
    w.with_fonts(|r| {
        ids.iter()
            .filter_map(|&id| {
                let f = &r.faces[r.index(id)?];
                let nf = all.iter().rev().find(|nf| f.sheet.as_ref() == Some(&nf.sheet) && *f.origin() == nf.rule)?;
                let block = nf.block.as_deref()?;
                Some((id, names.iter().map(|n| css::FontFaceRule::block_descriptor_text(block, n, &ctx)).collect()))
            })
            .collect()
    })
}

fn sheet_faces(
    w: &Window,
    sheet: &crate::sheets::Parsed,
    ctx: &Context,
    env: &subresources::Env,
    chain: &mut Vec<String>,
    blocks: bool,
    out: &mut Vec<NewFace>,
) {
    let source = w.with_sheets(|s| s.source(sheet.url.split('#').next().unwrap_or_default()));
    let mut imports = sheet.imports.iter();
    let mut walk = |rules: &[css::Rule], out: &mut Vec<NewFace>, chain: &mut Vec<String>| {
        rules_faces(w, sheet, &source, rules, &mut imports, ctx, env, chain, blocks, out)
    };
    walk(&sheet.sheet.rules, out, chain);
}

#[allow(clippy::too_many_arguments)]
fn rules_faces<'a>(
    w: &Window,
    sheet: &crate::sheets::Parsed,
    source: &Option<crate::sheets::Source>,
    rules: &[css::Rule],
    imports: &mut impl Iterator<Item = &'a Option<crate::sheets::Import>>,
    ctx: &Context,
    env: &subresources::Env,
    chain: &mut Vec<String>,
    blocks: bool,
    out: &mut Vec<NewFace>,
) {
    for rule in rules {
        match rule {
            css::Rule::Import(i) => {
                let Some(Some(import)) = imports.next() else { continue };
                if !i.supported || !env.media_list_matches(&i.media) {
                    continue;
                }
                let Some(child) = w.with_sheets(|s| s.parsed(&import.key)) else { continue };
                let url = child.url.split('#').next().unwrap_or_default().to_owned();
                if chain.contains(&url) {
                    continue;
                }
                chain.push(url);
                sheet_faces(w, &child, ctx, env, chain, blocks, out);
                chain.pop();
            }
            css::Rule::Media(m) if env.media_list_matches(&m.media) => {
                rules_faces(w, sheet, source, &m.rules, imports, ctx, env, chain, blocks, out);
            }
            css::Rule::Supports(s) if s.supported => {
                rules_faces(w, sheet, source, &s.rules, imports, ctx, env, chain, blocks, out);
            }
            css::Rule::LayerBlock(b) => rules_faces(w, sheet, source, &b.rules, imports, ctx, env, chain, blocks, out),
            css::Rule::Unparsed(u) => {
                if let Some(rule) = u.font_face(ctx) {
                    out.push(NewFace { rule, sheet: sheet.url.clone(), source: source.clone(), isolated: sheet.isolated, block: if blocks { u.block.clone() } else { None } });
                }
            }
            _ => {}
        }
    }
}

/// Среда `calc()` дескрипторов (Blink `FontFace::EnsureLengthResolver` → `MediaValues`
/// документа): окно просмотра и единицы шрифта медиа-среды — метрики шрифта начального стиля
/// документа (`style::initial_font_sizes`, как у медиазапросов). Без профиля — запасные доли em
/// из CSS Values 4 при 16px.
pub(crate) fn face_env<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> css::FontFaceEnv {
    let f = w.profile().map_or(
        css::FontSizes {
            em: 16.0,
            rem: 16.0,
            ex: 8.0,
            rex: 8.0,
            ch: 8.0,
            rch: 8.0,
            ic: 16.0,
            ric: 16.0,
            cap: 16.0,
            rcap: 16.0,
            lh: 16.0 * 1.2,
            rlh: 16.0 * 1.2,
        },
        crate::style::initial_font_sizes,
    );
    let (vw, vh) = Window::style_viewport(w, cx).unwrap_or((0, 0));
    css::FontFaceEnv {
        root_font_size: f.em,
        ex: f.ex,
        ch: f.ch,
        line_height: f.lh,
        cap: f.cap,
        ic: f.ic,
        viewport_width: f64::from(vw),
        viewport_height: f64::from(vh),
    }
}

/// Возможности подбора грани (`FontFace::GetFontSelectionCapabilities`).
fn capabilities(r: &css::ResolvedFontFace) -> FontSelectionCapabilities {
    let range = |f: &css::FontRange| {
        let mut r = FontSelectionRange::new(f.min, f.max);
        r.from_auto = f.auto;
        r
    };
    FontSelectionCapabilities { width: range(&r.stretch), slope: range(&r.slope), weight: range(&r.weight) }
}

/// Дескрипторы шрифта грани (`FontFace::GetFontMetricsOverride`, `GetSizeAdjust`,
/// `GetVariationSettings`): проценты — доли размера шрифта.
fn descriptors(r: &css::ResolvedFontFace, capabilities: FontSelectionCapabilities) -> FaceDescriptors {
    let share = |v: Option<f32>| v.map(|p| p / 100.0);
    FaceDescriptors {
        capabilities,
        size_adjust: share(r.size_adjust),
        metrics_override: MetricsOverride {
            ascent: share(r.ascent_override),
            descent: share(r.descent_override),
            line_gap: share(r.line_gap_override),
        },
        variation_settings: r
            .variation_settings
            .iter()
            .filter_map(|(tag, v)| Some((<[u8; 4]>::try_from(tag.as_bytes()).ok()?, *v as f32)))
            .collect(),
    }
}

/// Значение `crossorigin()` модификатора `url()`; без него — `anonymous`.
fn cross_origin(m: &css::UrlModifiers) -> CrossOrigin {
    match m.cross_origin {
        Some(id) if id.name() == "use-credentials" => CrossOrigin::UseCredentials,
        _ => CrossOrigin::Anonymous,
    }
}

impl Registry {
    /// Новый набор граней: грань того же правила той же таблицы сохраняет состояние (Blink
    /// `FontFaceCache::Add` по `StyleRuleFontFace`), прочие создаются, ушедшие снимаются.
    fn update(&mut self, faces: Vec<NewFace>, env: &css::FontFaceEnv) {
        let before = self.faces.len();
        self.segments.get_mut().clear();
        let mut old: Vec<Option<Face>> = std::mem::take(&mut self.faces).into_iter().map(Some).collect();
        let mut kept_all = true;
        for (n, nf) in faces.into_iter().enumerate() {
            let kept = old.iter_mut().position(|f| f.as_ref().is_some_and(|f| f.in_set && *f.origin() == nf.rule && f.sheet.as_ref() == Some(&nf.sheet)));
            if let Some(face) = kept.and_then(|k| {
                kept_all &= k == n;
                old[k].take()
            }) {
                self.faces.push(face);
                continue;
            }
            kept_all = false;
            let base = nf.sheet.clone();
            let face = self.new_face(nf.rule, Some(nf.sheet), &base, nf.source.as_ref(), nf.isolated, env);
            self.faces.push(face);
        }
        // Грани страницы — после CSS-связанных (Blink `FontFaceList`: `css_connected_face_`, затем
        // `non_css_connected_face_`), в прежнем порядке.
        // Снятая грань `@font-face` догружается вне набора (Blink: `FontFace::HasPendingActivity`,
        // `loading_fonts_` её держит), без загрузки — переходит к своему объекту.
        for mut f in old.into_iter().flatten() {
            if f.is_css() {
                f.in_set = false;
                if f.status != Status::Loading {
                    if f.wrapped {
                        self.ejected.push(f);
                    }
                    continue;
                }
            }
            self.faces.push(f);
        }
        if !kept_all || self.faces.len() != before {
            self.version += 1;
        }
    }

    /// Грань из правила (Blink `FontFace::Create` + `InitCSSFontFace`): `url()` — от адреса таблицы
    /// `base` (у грани страницы — документа), `local()` — источник профиля.
    fn new_face(
        &mut self,
        rule: css::FontFaceRule,
        sheet: Option<String>,
        base: &str,
        source: Option<&crate::sheets::Source>,
        isolated: bool,
        env: &css::FontFaceEnv,
    ) -> Face {
        self.next_id += 1;
        let resolved = rule.resolve(env);
        let caps = capabilities(&resolved);
        let base = url::Url::parse(base).ok();
        let sources = resolved
            .src
            .iter()
            .filter_map(|s| match s {
                css::FontSrc::Local(_) => Some(Source::Local),
                css::FontSrc::Url { url, modifiers, .. } => {
                    let url = match &base {
                        Some(b) => b.join(url).ok()?,
                        None => url::Url::parse(url).ok()?,
                    };
                    let co = cross_origin(modifiers);
                    let referrer_policy = modifiers.referrer_policy.map(|id| id.name().to_owned()).or_else(|| source.map(|s| s.policy.clone()));
                    let key = subresources::key(Subresource::Font, Some(co), &url);
                    let fetch = FetchSpec { url, cross_origin: co, referrer: source.map(|s| s.url.clone()), referrer_policy, untimed: isolated || source.is_some_and(|s| s.dirty) };
                    Some(Source::Remote { fetch: Box::new(fetch), key, failed: false })
                }
            })
            .collect();
        Face {
            id: self.next_id,
            family_key: resolved.family.to_lowercase(),
            ranges: resolved.unicode_range.clone(),
            desc: Arc::new(descriptors(&resolved, caps)),
            in_set: sheet.is_some(),
            rule,
            sheet,
            caps,
            sources,
            status: Status::Unloaded,
            body: None,
            origin: None,
            wrapped: false,
            set_waits: 0,
            _live: LiveFace::new(),
        }
    }

    /// Версия граней для замера (ключ кэша раскладки).
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// Blink `FontFallbackIterator::Next` по граням семейства (с конца, `CSSSegmentedFontFace`):
    /// грань, чей `unicode-range` содержит ещё не покрытый символ прогона, участвует
    /// (`RangeSetContributesForHint`; не загруженная — только если символ не взяла грузящаяся
    /// грань прогона, `AlreadyLoadingRangeForHintChar`, кроме источника `data:`), незапрошенная
    /// начинает загрузку (`BeginLoadIfNeeded`), грузящаяся дописывает свой диапазон в `tracked`
    /// (общий для семейств прогона, `tracked_loading_range_sets_`); загруженная забирает символы,
    /// глифы которых у неё есть (дальше по списку идут только «дыры»).
    fn begin_loads(&mut self, family: &str, request: &FontSelectionRequest, text: &str, tracked: &mut Vec<Vec<(u32, u32)>>) {
        // Нечего грузить: у грузящейся грани есть побочный эффект (`tracked`), у незапрошенной —
        // загрузка; загруженные и ошибочные только сужают подсказку.
        let segment = self.segmented(family, request);
        if segment.iter().all(|&i| matches!(self.faces[i].status, Status::Loaded | Status::Error)) {
            return;
        }
        let mut hint: Vec<char> = Vec::new();
        for c in text.chars() {
            if !hint.contains(&c) {
                hint.push(c);
            }
        }
        let already_loading = |tracked: &Vec<Vec<(u32, u32)>>, c: char| tracked.iter().any(|set| set.iter().any(|&(a, b)| (a..=b).contains(&(c as u32))));
        let mut actions = std::mem::take(&mut self.pending);
        for i in segment.iter().rev().copied() {
            if hint.is_empty() {
                break;
            }
            let face = &self.faces[i];
            // `IsPendingCustomFont` — грань не загружена; `IsPendingDataUrlCustomFont` — её
            // источник `data:` (загрузка без сети).
            let pending = face.status != Status::Loaded && !face.pending_data_url();
            let contributes = hint.iter().any(|&c| face.contains(c) && (!pending || !already_loading(tracked, c)));
            if !contributes {
                continue;
            }
            match face.status {
                Status::Error => {}
                Status::Loaded => {
                    if let Some(web) = face.body.as_ref().and_then(web_face) {
                        hint.retain(|&c| !(self.faces[i].contains(c) && web.has_glyph(c)));
                    }
                }
                Status::Loading => tracked.push(self.faces[i].range_set()),
                Status::Unloaded => {
                    self.load(i, &mut actions);
                    if self.faces[i].status == Status::Loading {
                        tracked.push(self.faces[i].range_set());
                    }
                }
            }
        }
        self.pending = actions;
    }

    /// Blink `SegmentedFontData::IsLoading`: грузится ли хоть одна грань семейства для запроса.
    fn is_loading(&self, family: &str, request: &FontSelectionRequest) -> bool {
        self.segmented(family, request).iter().any(|&i| self.faces[i].status == Status::Loading)
    }

    /// Грани семейства, подобранные под запрос (Blink `FontFaceCache::Get`: грани с одинаковыми
    /// возможностями — один `CSSSegmentedFontFace`, лучший — `FontSelectionAlgorithm`), по
    /// порядку набора.
    fn segmented(&self, family: &str, request: &FontSelectionRequest) -> Arc<[usize]> {
        let family = lowercase(family);
        if let Some(hit) = self.segments.borrow().get(&*family).and_then(|m| m.get(request)) {
            return hit.clone();
        }
        SEGMENTED_COMPUTED.with(|c| c.set(c.get() + 1));
        let found: Arc<[usize]> = self.compute_segmented(&family, request).into();
        self.segments.borrow_mut().entry(family.into_owned()).or_default().insert(*request, found.clone());
        found
    }

    fn compute_segmented(&self, family: &str, request: &FontSelectionRequest) -> Vec<usize> {
        let of_family: Vec<usize> = (0..self.faces.len()).filter(|&i| self.faces[i].in_set && self.faces[i].family_key == family).collect();
        let mut caps: Vec<FontSelectionCapabilities> = Vec::new();
        for &i in &of_family {
            if !caps.contains(&self.faces[i].caps) {
                caps.push(self.faces[i].caps);
            }
        }
        let Some(best) = untra_gfx::select_face(request, &caps) else { return Vec::new() };
        of_family.into_iter().filter(|&i| self.faces[i].caps == caps[best]).collect()
    }

    /// Blink `CSSFontSelectorBase::WillUseFontData` → `CSSSegmentedFontFace::WillUseFontData`:
    /// грани с конца до первой, которая уже не `unloaded` или чей `unicode-range` содержит первый
    /// символ текста (её загрузка начинается).
    fn will_use_font_data(&mut self, family: &str, request: &FontSelectionRequest, text: &str, actions: &mut Vec<Action>) {
        let first = text.chars().next().unwrap_or('\0');
        for i in self.segmented(family, request).iter().rev().copied() {
            if self.faces[i].status != Status::Unloaded {
                return;
            }
            if self.faces[i].contains(first) {
                self.load(i, actions);
                return;
            }
        }
    }

    /// Blink `CSSFontFace::Load`: первый годный источник — загрузка (уже пришедший — сразу
    /// обработка); источников не осталось — `error`.
    pub(crate) fn load(&mut self, i: usize, actions: &mut Vec<Action>) {
        if self.faces[i].status == Status::Unloaded {
            self.faces[i].status = Status::Loading;
            // `CSSFontFace::SetLoadStatus`: `BeginFontLoading` — только грань набора.
            if self.faces[i].in_set {
                self.begin_font_loading(i);
            }
        }
        let face = &mut self.faces[i];
        while let Some(src) = face.sources.front() {
            match src {
                Source::Remote { fetch, key, failed: false } => {
                    match self.bodies.get(key) {
                        Some(_) => actions.push(Action::Ready(key.clone())),
                        None => actions.push(Action::Fetch((**fetch).clone())),
                    }
                    return;
                }
                _ => {
                    face.sources.pop_front();
                }
            }
        }
        if face.in_set {
            self.version += 1;
        }
        self.set_outcome(i, false);
    }

    /// Blink `FontFace::SetLoadStatus(kLoaded | kError)`.
    fn set_outcome(&mut self, i: usize, ok: bool) {
        let face = &mut self.faces[i];
        face.status = if ok { Status::Loaded } else { Status::Error };
        self.outcomes.push(Outcome { id: face.id, ok, set_waits: std::mem::take(&mut face.set_waits) });
    }

    /// Blink `FontFaceSetDocument::NotifyLoaded`/`NotifyError` (на каждый `AddCallback` набора).
    pub(crate) fn notify_set(&mut self, o: Outcome) {
        for _ in 0..o.set_waits {
            if o.ok { self.set.loaded.push(o.id) } else { self.set.failed.push(o.id) }
            self.remove_from_loading(o.id);
        }
    }

    /// Blink `FontFaceSetDocument::BeginFontLoading` → `FontFaceSet::AddToLoadingFonts`.
    fn begin_font_loading(&mut self, i: usize) {
        let face = &mut self.faces[i];
        face.set_waits += 1;
        let id = face.id;
        let set = &mut self.set;
        if !set.is_loading {
            set.is_loading = true;
            set.fire_loading = true;
            if set.ready_resolved {
                set.ready_resolved = false;
                set.ready_epoch += 1;
            }
            set.wanted = true;
        }
        if !set.loading.contains(&id) {
            set.loading.push(id);
        }
    }

    /// Blink `FontFaceSet::RemoveFromLoadingFonts`: грузящихся не осталось — задача событий.
    fn remove_from_loading(&mut self, id: u64) {
        self.set.loading.retain(|&l| l != id);
        if self.set.loading.is_empty() {
            self.set.wanted = true;
        }
    }

    /// Номер грани `id` в векторе.
    pub(crate) fn index(&self, id: u64) -> Option<usize> {
        self.faces.iter().position(|f| f.id == id)
    }

    /// Грань страницы вне набора (Blink `FontFace::Create` из строки или байтов): в реестр не
    /// входит, принадлежит объекту `FontFace`. `body` — двоичный источник
    /// (`BinaryDataFontFaceSource`): годный — `loaded`, иначе `error`; `error` — источник или
    /// дескриптор не разобран (`SetError`).
    pub(crate) fn page_face(&mut self, rule: css::FontFaceRule, base: &str, env: &css::FontFaceEnv, body: Option<Option<Arc<[u8]>>>, error: bool) -> Face {
        let mut face = self.new_face(rule, None, base, None, false, env);
        face.wrapped = true;
        match body {
            _ if error => {
                face.sources.clear();
                face.status = Status::Error;
            }
            Some(Some(b)) => {
                face.sources.clear();
                face.body = Some(b);
                face.status = Status::Loaded;
            }
            Some(None) => {
                face.sources.clear();
                face.status = Status::Error;
            }
            None => {}
        }
        face
    }

    /// Набор граней изменился (Blink `FontSelector::FontFaceInvalidated`): подбор заново, версия
    /// раскладки растёт.
    fn invalidate(&mut self) {
        self.segments.get_mut().clear();
        self.version += 1;
        self.relayout = true;
    }

    /// Blink `FontFaceSet::addForBinding` (грань страницы): грань объекта (`own`) или грузящаяся
    /// вне набора — в конец набора; грузящаяся — в загрузки набора (`AddToLoadingFonts`).
    /// CSS-связанная или уже добавленная — без изменений.
    pub(crate) fn set_add(&mut self, id: u64, own: Option<Face>) {
        let mut face = match own {
            Some(f) => f,
            None => {
                let Some(i) = self.index(id).filter(|&i| !self.faces[i].in_set && !self.faces[i].is_css()) else { return };
                self.faces.remove(i)
            }
        };
        face.in_set = true;
        let loading = face.status == Status::Loading;
        self.faces.push(face);
        if loading {
            self.begin_font_loading(self.faces.len() - 1);
        }
        self.invalidate();
    }

    /// Грань страницы вне набора начинает загрузку (`FontFace::load`): в реестре до исхода
    /// (Blink `FontFace::HasPendingActivity`), затем снова у объекта ([`Registry::eject_detached`]).
    pub(crate) fn attach(&mut self, face: Face) -> usize {
        self.faces.push(face);
        self.faces.len() - 1
    }

    /// Грани вне набора без идущей загрузки уходят к своим объектам (у снятой грани `@font-face`
    /// объекта может не быть).
    pub(crate) fn eject_detached(&mut self) {
        let idle = |f: &Face| !f.in_set && f.status != Status::Loading;
        if !self.faces.iter().any(idle) {
            return;
        }
        let (out, keep): (Vec<Face>, Vec<Face>) = std::mem::take(&mut self.faces).into_iter().partition(idle);
        self.faces = keep;
        self.ejected.extend(out.into_iter().filter(|f| f.wrapped));
        self.segments.get_mut().clear();
    }

    /// Blink `FontFaceSet::deleteForBinding`: только грань страницы из набора; грузящаяся уходит из
    /// загрузок набора (`RemoveFromLoadingFonts`).
    pub(crate) fn set_delete(&mut self, id: u64) -> bool {
        let Some(i) = self.index(id).filter(|&i| self.faces[i].in_set && !self.faces[i].is_css()) else { return false };
        self.faces[i].in_set = false;
        if self.faces[i].status == Status::Loading {
            self.remove_from_loading(id);
        }
        self.invalidate();
        true
    }

    /// Blink `FontFaceSet::clearForBinding`: все грани страницы из набора.
    pub(crate) fn set_clear(&mut self) {
        let mut any = false;
        let mut loading = Vec::new();
        for f in self.faces.iter_mut().filter(|f| f.in_set && !f.is_css()) {
            f.in_set = false;
            any = true;
            if f.status == Status::Loading {
                loading.push(f.id);
            }
        }
        for id in loading {
            self.remove_from_loading(id);
        }
        if any {
            self.invalidate();
        }
    }

    /// Дескрипторы грани реестра заменены ([`Face::set_rule`]).
    pub(crate) fn set_rule(&mut self, id: u64, rule: css::FontFaceRule, env: &css::FontFaceEnv) {
        let Some(i) = self.index(id) else { return };
        self.faces[i].set_rule(rule, env);
        if self.faces[i].in_set {
            self.invalidate();
        }
    }

    /// Грани набора страницы (`non_css_connected_faces_`).
    pub(crate) fn page_set_len(&self) -> usize {
        self.faces.iter().filter(|f| f.in_set && !f.is_css()).count()
    }

    /// Грани в порядке набора (Blink `CSSConnectedFontFaceList`).
    pub(crate) fn face_mut(&mut self, i: usize) -> &mut Face {
        &mut self.faces[i]
    }

    pub(crate) fn faces(&self) -> &[Face] {
        &self.faces
    }

    /// Blink `FontFaceCache::Get` + `CSSSegmentedFontFace::CheckFont`: `None` — граней
    /// семейства нет; иначе — нет ли незагруженной грани, чей `unicode-range` содержит `c`.
    pub(crate) fn check_font(&self, family: &str, request: &FontSelectionRequest, c: char) -> Option<bool> {
        let segment = self.segmented(family, request);
        if segment.is_empty() {
            return None;
        }
        Some(!segment.iter().any(|&i| self.faces[i].status != Status::Loaded && self.faces[i].contains(c)))
    }

    /// Blink `FontFaceCache::Get` + `CSSSegmentedFontFace::Match`: номера и состояния граней
    /// семейства, чей `unicode-range` пересекается с текстом (`IntersectsWith`: у пустого текста
    /// пересечений нет), по порядку набора.
    pub(crate) fn match_text(&self, family: &str, request: &FontSelectionRequest, text: &str) -> Vec<(u64, Status)> {
        let segment = self.segmented(family, request);
        segment.iter().map(|&i| &self.faces[i]).filter(|f| text.chars().any(|c| f.contains(c))).map(|f| (f.id, f.status)).collect()
    }
}

/// Запросы и готовые ответы — после заёма реестра.
pub(crate) fn run<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, actions: Vec<Action>) {
    for a in actions {
        match a {
            Action::Fetch(f) => {
                let key = subresources::key(Subresource::Font, Some(f.cross_origin), &f.url);
                if !crate::sheets::claim(&w, &key) {
                    // Уже запрошен (другой гранью или предзагрузкой): ждём его исхода.
                    if matches!(w.with_subresources(|m| m.get(&key).copied()), Some(subresources::Entry::Done(_))) {
                        let body = w.with_fonts(|r| r.bodies.get(&key).cloned()).flatten();
                        settle(cx, w, &key, body);
                    }
                    continue;
                }
                let fetch = Fetch {
                    url: f.url,
                    cross_origin: Some(f.cross_origin),
                    referrer_policy: f.referrer_policy,
                    referrer: f.referrer,
                    initiator: "css",
                    render_blocking: false,
                    untimed: f.untimed,
                };
                if fetch.url.scheme() == "data" {
                    let allowed = crate::csp::allow_data(cx, w, Subresource::Font, &fetch.url);
                    let delivery = subresources::data_url(&fetch.url).filter(|_| allowed).map(|(_, body)| Delivery { status: 200, body, ..Delivery::default() });
                    subresources::subresource_done(cx, w, Subresource::Font, fetch.cross_origin, &fetch.url, delivery);
                    continue;
                }
                match subresources::host() {
                    Some(host) => host.font(cx, w, fetch),
                    None => subresources::subresource_done(cx, w, Subresource::Font, fetch.cross_origin, &fetch.url, None),
                }
            }
            Action::Ready(key) => {
                let body = w.with_fonts(|r| r.bodies.get(&key).cloned()).flatten();
                settle(cx, w, &key, body);
            }
        }
    }
    // `CSSFontFace::Load`: задача `loading` (`BeginFontLoading`) ставится раньше задач исхода, даже
    // если исход наступил сразу (`local()` без шрифта).
    crate::font_face_set::handle_soon(cx, w);
    let outcomes = w.with_fonts(|r| std::mem::take(&mut r.outcomes));
    crate::font_face_set::announce(cx, w, outcomes);
    crate::font_face_set::sync(cx, w);
    crate::font_face_set::handle_soon(cx, w);
}

/// Шрифт окна пришёл ([`subresources::subresource_done`] с [`Subresource::Font`]; `None` —
/// ошибка): тело запоминается (его берут и грани, и предзагрузка `as=font`), ждущие грани
/// обрабатывают его.
pub(crate) fn arrived<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, key: &str, delivery: Option<Delivery>) {
    let body: Option<Arc<[u8]>> = delivery.map(|d| d.body.into());
    w.with_fonts(|r| r.bodies.insert(key.to_owned(), body.clone()));
    settle(cx, w, key, body);
}

/// Blink `RemoteFontFaceSource::NotifyFinished` → `CSSFontFace::FontLoaded` для граней, чей
/// первый источник — ресурс `key`: гарнитура собралась — `loaded`, иначе источник снят и грузится
/// следующий (`CSSFontFace::Load`).
fn settle<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, key: &str, body: Option<Arc<[u8]>>) {
    // Одна гарнитура на ресурс: её делят все грани с этим источником.
    let body = body.filter(|b| decode(&w, b));
    let mut actions = Vec::new();
    let touched = w.with_fonts(|r| {
        let mut touched = false;
        for i in 0..r.faces.len() {
            let face = &mut r.faces[i];
            let front = matches!(face.sources.front(), Some(Source::Remote { key: k, .. }) if k == key);
            if !front || face.status != Status::Loading {
                continue;
            }
            touched = true;
            match &body {
                Some(body) => {
                    face.body = Some(body.clone());
                    r.set_outcome(i, true);
                }
                None => {
                    if let Some(Source::Remote { failed, .. }) = face.sources.front_mut() {
                        *failed = true;
                    }
                    face.sources.pop_front();
                    r.load(i, &mut actions);
                }
            }
        }
        if touched {
            r.version += 1;
            r.relayout = true;
        }
        touched
    });
    // Blink: пришедшая грань инвалидирует шрифты документа (`FontFaceCache` → перемер текста) и
    // заказывает кадр.
    if touched {
        untra_js::event_loop::request_frame(cx);
    }
    // Исходы граней — их объектам (`run` → [`crate::font_face_set::sync`]).
    run(cx, w, actions);
}

/// Тело шрифта (слабая ссылка — ключ) и его гарнитура.
type BodyFace = (std::sync::Weak<[u8]>, Rc<WebFace>);

thread_local! {
    /// Описатели граней по адресу `Arc` в реестре (`Weak` держит адрес занятым).
    static DESCS: RefCell<Descs> = RefCell::new(HashMap::new());
    /// Сколько раз [`Registry::segmented`] считал подбор, а не взял готовый (для тестов).
    static SEGMENTED_COMPUTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Описатели граней для раскладки (`Rc` — не `Send`, в реестре окна не живёт): один `Rc` на
/// описатели грани, пока она жива.
fn shared_desc(d: &Arc<FaceDescriptors>) -> Rc<FaceDescriptors> {
    DESCS.with(|t| {
        let mut t = t.borrow_mut();
        let key = Arc::as_ptr(d) as usize;
        if let Some((_, rc)) = t.get(&key) {
            return rc.clone();
        }
        t.retain(|_, (w, _)| w.strong_count() > 0);
        let rc = Rc::new(FaceDescriptors::clone(d));
        t.insert(key, (Arc::downgrade(d), rc.clone()));
        rc
    })
}

/// Число вычислений подбора граней семейства на потоке: повтор запроса при том же наборе граней
/// берёт готовый.
pub fn segmented_count_for_testing() -> u64 {
    SEGMENTED_COMPUTED.with(std::cell::Cell::get)
}

thread_local! {
    /// Гарнитуры пришедших тел шрифтов: `WebFace` не `Send` и в окне (GC) жить не может. Ключ —
    /// тело из реестра окна (`Weak` держит адрес занятым); запись снимается, когда тело ушло.
    static WEB_FACES: RefCell<HashMap<usize, BodyFace>> = RefCell::new(HashMap::new());
}

/// Гарнитура из тела ответа (Blink `FontCustomPlatformData::Create`: WOFF/WOFF2/sfnt, проверка
/// как OTS) менеджером шрифтов раскладки страницы (`GfxText::fonts`) — в [`WEB_FACES`]; `false` —
/// тело негодно или Skia недоступна.
pub(crate) fn decode(w: &Window, body: &Arc<[u8]>) -> bool {
    if web_face(body).is_some() {
        return true;
    }
    let Some(profile) = w.profile() else { return false };
    let text = crate::style::text_measure(profile);
    let Some(face) = (*text).as_ref().and_then(|t| t.fonts().web_typeface(body).ok()) else { return false };
    WEB_FACES.with(|t| {
        let mut t = t.borrow_mut();
        t.retain(|_, (b, _)| b.strong_count() > 0);
        t.insert(Arc::as_ptr(body).cast::<u8>() as usize, (Arc::downgrade(body), Rc::new(face)));
    });
    true
}

/// Гарнитура тела `body` ([`decode`]).
fn web_face(body: &Arc<[u8]>) -> Option<Rc<WebFace>> {
    WEB_FACES.with(|t| t.borrow().get(&(Arc::as_ptr(body).cast::<u8>() as usize)).map(|(_, f)| f.clone()))
}

/// Загрузки, которые начала раскладка документа окна `w`: запросы после неё (раскладка идёт без
/// `Scope`).
pub(crate) fn layout_done<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    crate::frame_view::laid_out(cx, w);
    let actions = w.with_fonts(|r| std::mem::take(&mut r.pending));
    run(cx, w, actions);
    crate::font_face_set::did_layout(cx, w);
}

/// Шрифты документа для раскладки (Blink `CSSFontSelector` над `FontFaceCache`): грани реестра
/// окна.
pub(crate) struct DocFonts<'s> {
    w: Gc<'s, Window>,
}

impl<'s> DocFonts<'s> {
    pub(crate) fn new(w: Gc<'s, Window>) -> Self {
        DocFonts { w }
    }
}

impl FontSelector for DocFonts<'_> {
    /// `FontFaceCache::Get` + `CSSSegmentedFontFace::GetFontData`: грани с конца, кроме граней в
    /// ошибке и тех, чей `unicode-range` не содержит `c`; незагруженная — заглушка загрузки.
    fn faces(&self, family: &str, request: &FontSelectionRequest, c: char) -> Vec<FaceLookup> {
        self.w.with_fonts(|r| {
            r.segmented(family, request)
                .iter()
                .rev()
                .copied()
                .filter_map(|i| {
                    let f = &r.faces[i];
                    if f.status == Status::Error || !f.contains(c) {
                        return None;
                    }
                    Some(match (f.body.as_ref().and_then(web_face), f.status) {
                        (Some(web), Status::Loaded) => FaceLookup::Ready(web, shared_desc(&f.desc)),
                        _ => FaceLookup::Loading,
                    })
                })
                .collect()
        })
    }

    fn loaded_face(&self, family: &str, request: &FontSelectionRequest) -> Option<(Rc<WebFace>, Rc<FaceDescriptors>)> {
        self.w.with_fonts(|r| {
            r.segmented(family, request).iter().rev().copied().find_map(|i| {
                let f = &r.faces[i];
                let web = f.body.as_ref().filter(|_| f.status == Status::Loaded).and_then(web_face)?;
                Some((web, shared_desc(&f.desc)))
            })
        })
    }

    fn will_use_range(&self, family: &str, request: &FontSelectionRequest, text: &str) {
        self.w.with_fonts(|r| r.begin_loads(family, request, text, &mut Vec::new()));
    }

    fn will_use_range_in_run(&self, family: &str, request: &FontSelectionRequest, text: &str, loading: &mut Vec<Vec<(u32, u32)>>) {
        self.w.with_fonts(|r| r.begin_loads(family, request, text, loading));
    }

    fn is_loading(&self, family: &str, request: &FontSelectionRequest) -> bool {
        self.w.with_fonts(|r| r.is_loading(family, request))
    }

    /// `CSSSegmentedFontFace::GetFontData` пуст, когда все грани семейства в ошибке.
    fn has_family(&self, family: &str) -> bool {
        let family = lowercase(family);
        self.w.with_fonts(|r| r.faces.iter().any(|f| f.in_set && f.status != Status::Error && f.family_key == family))
    }
}

/// [`DocFonts`] кадра зрителя ([`crate::style::window_view`]): те же грани, но загрузок раскладка и
/// отрисовка кадра не начинают.
pub(crate) struct ViewedFonts<'s>(DocFonts<'s>);

impl<'s> ViewedFonts<'s> {
    pub(crate) fn new(w: Gc<'s, Window>) -> Self {
        ViewedFonts(DocFonts::new(w))
    }

    /// Наибольший `size-adjust` граней документа, не меньше 1.
    pub(crate) fn size_adjust(&self) -> f32 {
        self.0.w.with_fonts(|r| r.faces.iter().filter_map(|f| f.desc.size_adjust).fold(1.0, f32::max))
    }
}

impl FontSelector for ViewedFonts<'_> {
    fn faces(&self, family: &str, request: &FontSelectionRequest, c: char) -> Vec<FaceLookup> {
        self.0.faces(family, request, c)
    }

    fn loaded_face(&self, family: &str, request: &FontSelectionRequest) -> Option<(Rc<WebFace>, Rc<FaceDescriptors>)> {
        self.0.loaded_face(family, request)
    }

    fn will_use_range(&self, _family: &str, _request: &FontSelectionRequest, _text: &str) {}

    fn will_use_range_in_run(&self, _family: &str, _request: &FontSelectionRequest, _text: &str, _loading: &mut Vec<Vec<(u32, u32)>>) {}

    fn is_loading(&self, family: &str, request: &FontSelectionRequest) -> bool {
        self.0.is_loading(family, request)
    }

    fn has_family(&self, family: &str) -> bool {
        self.0.has_family(family)
    }
}
