// Copyright (C) 2006 Apple Computer, Inc.  All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1.  Redistributions of source code must retain the above copyright
//     notice, this list of conditions and the following disclaimer.
// 2.  Redistributions in binary form must reproduce the above copyright
//     notice, this list of conditions and the following disclaimer in the
//     documentation and/or other materials provided with the distribution.
// 3.  Neither the name of Apple Computer, Inc. ("Apple") nor the names of
//     its contributors may be used to endorse or promote products derived
//     from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY APPLE AND ITS CONTRIBUTORS "AS IS" AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL APPLE OR ITS CONTRIBUTORS BE LIABLE FOR ANY
// DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
// (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
// LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
// ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Copyright (c) 2012 Google Inc. All rights reserved.
// Copyright (C) 2013 BlackBerry Limited. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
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
// Copyright 2015 The Chromium Authors (font_fallback_iterator.cc): BSD-style license,
// third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/platform/fonts):
//   font_fallback_list.cc (`GetFontData`, `FontDataAt`, `DeterminePrimarySimpleFontDataCore`),
//   font_fallback_iterator.cc (`Next`, `RangeSetContributesForHint`, `UniqueOrNext`,
//   `NeedsHintList`), segmented_font_data.cc (`FontDataForCharacter`, `ContainsCharacter`),
//   shaping/harfbuzz_shaper.cc (`ShapeSegment`, `ExtractShapeResults`: очередь «дыр»).

//! Выбор шрифта текста: шрифты документа (`@font-face`, трейт [`FontSelector`]) и посимвольный
//! запасной по списку `font-family` и `unicode-range`.
//!
//! Список шрифтов стиля (`FontFallbackList`): по семействам `font-family` — грани документа
//! (не для родовых имён, как `CSSFontSelector::GetFontData`), иначе шрифт профиля с этим именем;
//! в конце всегда `-webkit-standard`. Прогон текста режется на отрезки по шрифтам, как
//! `HarfBuzzShaper::ShapeSegment`: шрифт итератора (`FontFallbackIterator`) берёт кластеры, у
//! которых есть глифы, остальные («дыры») идут следующему; первый выданный шрифт
//! (`kFirstCandidateForNotdefGlyph`) берёт то, что не покрыл никто. Покрытие грани документа —
//! `unicode-range` (его считает `FontSelector::faces`, как `CSSSegmentedFontFace::GetFontData`)
//! и глифы `cmap` (`WebFace::has_glyph`). Грузящаяся грань пропускается: её символы меряет
//! следующее семейство (метрики запасного). Дыры шрифта профиля — кластеры с глифом 0
//! после формирования (`Font::notdef_ranges`). Что не покрыл список — системному запасному по
//! символу (`Fonts::fallback_for_char`, `FontCache::FallbackFontForCharacter`), затем последнему
//! запасному (`Fonts::last_resort`). Первичный шрифт (метрики строки) — первый шрифт списка с пробелом,
//! не грузящийся (`DeterminePrimarySimpleFontDataCore`, глиф пробела не обязателен).

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use untra_css::{PropertyId, Unit, Value, ValueId};
use untra_gfx::{FaceDescriptors, Font, FontQuery, FontSelectionRequest, Fonts, Spacing, WebFace, WebFontQuery};
use untra_style::ComputedStyle;

use crate::script_run::script_runs;
use crate::{FontMetrics, TextMeasure};

/// Стандартный шрифт настроек: последний в списке (`font_family_names::kWebkitStandard`).
const STANDARD: &str = "-webkit-standard";

/// Родовые семейства описания шрифта (`ConvertFontFamily`), кроме `-webkit-body`.
const GENERIC: [&str; 5] = ["serif", "sans-serif", "monospace", "cursive", "fantasy"];

/// Источник шрифтов документа (Blink `FontSelector`/`CSSFontSelector`); реализует `dom`.
/// Вызывается при замере и шейпинге, без `Scope`: изменчивость — внутри реализации.
pub trait FontSelector {
    /// Грани семейства `family` (без кавычек, регистр не важен) для стиля `request`, у которых
    /// `c` входит в `unicode-range`, в порядке приоритета (Blink `FontFaceCache::Get` +
    /// `CSSSegmentedFontFace::GetFontData`: грани с конца) — как их перебирает
    /// `FontFallbackIterator` (font_fallback_iterator.cc:203-224). Грани в ошибке не входят;
    /// грузящиеся входят как [`FaceLookup::Loading`]. Раскладка берёт первую загруженную грань,
    /// в которой есть глиф; грузящиеся пропускает. Загруженные грани ответа за один проход
    /// [`crate::layout`] не меняются (грань приходит между проходами): раскладка помнит их весь
    /// проход ([`Pass`]).
    fn faces(&self, family: &str, request: &FontSelectionRequest, c: char) -> Vec<FaceLookup>;
    /// Любая загруженная грань семейства (первая по приоритету, без учёта `unicode-range`) —
    /// метрики строки, когда грань для пробела грузится (`DeterminePrimarySimpleFontDataCore`,
    /// font_fallback_list.cc:128-134).
    fn loaded_face(&self, family: &str, request: &FontSelectionRequest) -> Option<(Rc<WebFace>, Rc<FaceDescriptors>)>;
    /// Грань семейства стоит в очереди загрузки (Blink `BeginLoadIfNeeded` грани, чей
    /// диапазон пересекает подсказку, font_fallback_iterator.cc:218-220; `WillUseRange` в Chrome
    /// 157 не вызывается): прогон `text` пойдёт через `family`. Зовётся до `faces` для того же
    /// семейства; повторы допустимы (идемпотентно).
    fn will_use_range(&self, family: &str, request: &FontSelectionRequest, text: &str);
    /// Есть ли у документа пригодные грани семейства: хоть одна не в ошибке. Если все грани в
    /// ошибке — `false`, и берётся шрифт профиля с этим именем (`FontFallbackList::GetFontData`,
    /// font_fallback_list.cc:169-171).
    fn has_family(&self, family: &str) -> bool;
    /// [`FontSelector::will_use_range`] в одном прогоне шейпинга (Blink `FontFallbackIterator`):
    /// `loading` — диапазоны грузящихся граней прогона, общие для всех его семейств
    /// (`tracked_loading_range_sets_`, font_fallback_iterator.cc:35-42, 220-223). Не загруженная
    /// грань, чьи символы подсказки уже грузит другая грань, загрузку не начинает
    /// (`RangeSetContributesForHint`, :44-56); грузящиеся грани дописывают свои диапазоны
    /// (`[начало, конец]` кодов).
    fn will_use_range_in_run(
        &self,
        family: &str,
        request: &FontSelectionRequest,
        text: &str,
        loading: &mut Vec<Vec<(u32, u32)>>,
    ) {
        let _ = loading;
        self.will_use_range(family, request, text);
    }
    /// Грузится ли хоть одна грань семейства для `request` (Blink `SegmentedFontData::IsLoading`,
    /// segmented_font_data.cc:56-63).
    fn is_loading(&self, family: &str, request: &FontSelectionRequest) -> bool {
        let _ = (family, request);
        false
    }
}

/// Грань из [`FontSelector::faces`].
pub enum FaceLookup {
    /// Загруженная грань: гарнитура и дескрипторы (`size-adjust`, переопределения метрик, оси).
    Ready(Rc<WebFace>, Rc<FaceDescriptors>),
    /// Грузится: символ меряет запасной шрифт (метрики запасного).
    Loading,
}

/// Документ без `@font-face`: только шрифты профиля.
pub struct NoFontFaces;

impl FontSelector for NoFontFaces {
    fn faces(&self, _: &str, _: &FontSelectionRequest, _: char) -> Vec<FaceLookup> {
        Vec::new()
    }

    fn loaded_face(&self, _: &str, _: &FontSelectionRequest) -> Option<(Rc<WebFace>, Rc<FaceDescriptors>)> {
        None
    }

    fn will_use_range(&self, _: &str, _: &FontSelectionRequest, _: &str) {}

    fn has_family(&self, _: &str) -> bool {
        false
    }
}

/// Описание шрифта без семейств (Blink `FontDescription`): по нему подбираются шрифты.
#[derive(PartialEq)]
struct Description {
    /// Вычисленный `font-size`, px.
    size_px: f32,
    /// `font-weight`, 1–1000.
    weight: u16,
    /// `font-style` не `normal` (запасной шрифт — наклонное начертание, в том числе у `oblique`).
    italic: bool,
    request: FontSelectionRequest,
    /// `font-style: italic` (ключевое слово, а не `oblique`).
    italic_keyword: bool,
    synthesis_weight: bool,
    synthesis_style: bool,
    optical_sizing: bool,
    /// Интервалы замера: в Blink — поля `FontDescription`, ключ ширин прохода. На выбор шрифта не
    /// влияют, [`Self::from_style`] их не читает.
    spacing: Spacing,
}

fn keyword(style: &ComputedStyle, id: PropertyId) -> Option<ValueId> {
    match style.get(id) {
        Some(Value::Ident(k)) => Some(*k),
        _ => None,
    }
}

impl Description {
    fn from_style(style: &ComputedStyle) -> Self {
        let size_px = match style.get(PropertyId::FontSize) {
            Some(Value::Numeric(n, Unit::Length("px"))) => *n as f32,
            _ => 16.0,
        };
        let weight = match style.get(PropertyId::FontWeight) {
            Some(Value::Numeric(n, _)) => n.round().clamp(1.0, 1000.0) as u16,
            _ => 400,
        };
        let width = match style.get(PropertyId::FontStretch) {
            Some(Value::Numeric(n, Unit::Percent)) => *n as f32,
            _ => untra_gfx::NORMAL_WIDTH,
        };
        // `ComputedStyle` хранит `oblique` с углом списком; без угла — `oblique` = 14°.
        let (slope, italic_keyword) = match style.get(PropertyId::FontStyle) {
            Some(Value::Ident(ValueId::Italic)) => (untra_gfx::ITALIC_SLOPE, true),
            Some(Value::Ident(ValueId::Oblique)) => (untra_gfx::ITALIC_SLOPE, false),
            Some(Value::List(_, items)) => {
                let angle = items.iter().find_map(|v| match v {
                    Value::Numeric(n, Unit::Angle(_)) => Some(*n as f32),
                    _ => None,
                });
                (angle.unwrap_or(untra_gfx::ITALIC_SLOPE), false)
            }
            _ => (0.0, false),
        };
        let none = |id| keyword(style, id) == Some(ValueId::None);
        Description {
            size_px,
            weight,
            italic: slope != 0.0,
            request: FontSelectionRequest::new(f32::from(weight), width, slope),
            italic_keyword,
            synthesis_weight: !none(PropertyId::FontSynthesisWeight),
            synthesis_style: !none(PropertyId::FontSynthesisStyle),
            optical_sizing: !none(PropertyId::FontOpticalSizing),
            spacing: Spacing::default(),
        }
    }

    /// Поля `FontDescription` для шрифта грани (`Fonts::web_font`). Указанный размер —
    /// вычисленный: минимального размера и зума раскладка не знает.
    fn web_query(&self) -> WebFontQuery<'_> {
        WebFontQuery {
            computed_size: self.size_px,
            specified_size: self.size_px,
            request: self.request,
            italic_keyword: self.italic_keyword,
            synthesis_weight: self.synthesis_weight,
            synthesis_style: self.synthesis_style,
            optical_sizing: self.optical_sizing,
            // `font-variation-settings` элемента css пока не разбирает (свойство не принимается).
            variation_settings: &[],
        }
    }
}

/// Семейство `font-family`: родовое (ключевое слово) или имя.
struct Family {
    name: String,
    generic: bool,
    /// Имя в кавычках (`Value::String`): родовым словом не бывает.
    quoted: bool,
}

fn font_families(style: &ComputedStyle) -> Vec<Family> {
    fn one(v: &Value, out: &mut Vec<Family>) {
        match v {
            Value::FamilyName(s) | Value::String(s) | Value::CustomIdent(s) => out.push(Family {
                name: s.clone(),
                generic: false,
                quoted: matches!(v, Value::String(_)),
            }),
            Value::Ident(id) => out.push(Family {
                name: id.name().to_string(),
                generic: true,
                quoted: false,
            }),
            Value::List(_, l) => l.iter().for_each(|v| one(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(v) = style.get(PropertyId::FontFamily) {
        one(v, &mut out);
    }
    out
}

/// Шрифт профиля с именем `name` (родовое — по настройкам, `FontCache::GetFontData`): вес и
/// наклон из описания.
fn profile_font<'f>(fonts: &'f Fonts, desc: &Description, name: &str) -> Option<Font<'f>> {
    let names = [name];
    fonts.font(&FontQuery { families: &names, size_px: desc.size_px, weight: desc.weight, italic: desc.italic })
}

/// Элемент списка шрифтов (`FontData`): шрифт профиля или семейство документа (его грани
/// выбирает [`FontSelector::faces`] по символу).
enum Entry<'f> {
    Simple(Font<'f>),
    Document(String),
}

/// Грань, покрывающая кластер.
type Face = (Rc<WebFace>, Rc<FaceDescriptors>);

/// Загруженные грани семейства по символам (ответы `FontSelector::faces`).
type Faces = HashMap<char, Rc<[Face]>>;

/// Ответы селектора для одного прогона: `run` — символы, спрошенные этим прогоном (по ним
/// выбирается `first_candidate_`), `pass` — запомненные за проход ([`Pass`]).
#[derive(Default)]
struct Memo {
    run: Faces,
    pass: Faces,
}

/// Семейство документа в памяти прохода: адрес селектора, имя, запрос. Адрес один не отличает
/// селекторы разных документов (освобождённый адрес занимает другой), поэтому память ещё и
/// помечена поколением прохода (`PassMemo::stack`).
type PassKey = (usize, FontSelectionRequest);

#[derive(Default)]
struct PassMemo {
    /// Поколение, которое получит следующий [`Pass`].
    next: u64,
    /// Поколения открытых проходов; вложенный проход (раскладка другого документа) начинает с
    /// пустой памяти, а память внешнего возвращается, когда он закрыт.
    stack: Vec<u64>,
    families: HashMap<(u64, PassKey), HashMap<String, Faces>>,
    /// Ширины текста прохода по набору шрифтов и селектору (адреса): [`pass_width`].
    widths: PassTable<f32>,
    /// Метрики использованных шрифтов текста прохода по замеру (адрес): [`pass_used_fonts`].
    used: PassTable<Vec<FontMetrics>>,
    /// Семейства списков шрифтов прохода и число первых, что шрифта не дают: [`FontList::new`].
    lists: PassTable<(Rc<[Family]>, usize)>,
}

/// Ответы по тексту за проход: списки шрифтов стилей (описание и `font-family`) по хешу и таблицы
/// по тексту, по одной на список.
struct PassTexts<V> {
    lists: HashMap<u64, Vec<(Description, Option<Value>, usize)>>,
    tables: Vec<HashMap<Box<str>, V>>,
    entries: usize,
    bytes: usize,
}

impl<V> Default for PassTexts<V> {
    fn default() -> Self {
        PassTexts { lists: HashMap::new(), tables: Vec::new(), entries: 0, bytes: 0 }
    }
}

/// Предел памяти ширин прохода: записи, байты текста; длиннее отрезки не запоминаются.
const PASS_WIDTHS: usize = 1 << 17;
const PASS_WIDTH_BYTES: usize = 8 << 20;
const PASS_WIDTH_TEXT: usize = 4096;

/// Хеш списка шрифтов стиля: описание и `font-family` (без копии значения).
fn list_hash(desc: &Description, family: Option<&Value>) -> u64 {
    use std::hash::{Hash, Hasher};
    fn one(v: &Value, h: &mut std::collections::hash_map::DefaultHasher) {
        match v {
            Value::FamilyName(s) | Value::String(s) | Value::CustomIdent(s) => s.hash(h),
            Value::Ident(id) => id.name().hash(h),
            Value::List(_, l) => l.iter().for_each(|v| one(v, h)),
            _ => {}
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    desc.size_px.to_bits().hash(&mut h);
    desc.weight.hash(&mut h);
    desc.request.hash(&mut h);
    (desc.italic, desc.italic_keyword, desc.synthesis_weight, desc.synthesis_style, desc.optical_sizing).hash(&mut h);
    // Без интервалов — ключ списка шрифтов: их сравнит `Description`.
    if !desc.spacing.is_zero() {
        desc.spacing.hash(&mut h);
    }
    if let Some(v) = family {
        one(v, &mut h);
    }
    h.finish()
}

/// Ширина `text` стилем `style` у набора `fonts` с селектором `selector` (сумма по отрезкам
/// шрифтов, [`FontList::runs`]) с интервалами `spacing`: за проход раскладки — один замер на текст,
/// список шрифтов стиля и интервалы, а не на каждый запрос (элемент строки, отрезок, повтор для полосы прокрутки окна). Как
/// `ShapeCache` Blink (shape_cache.h): набор загруженных граней за проход не меняется (контракт
/// [`FontSelector::faces`]), загрузки повторный текст уже начал. Вне прохода — `measure` всегда.
pub(crate) fn pass_width(
    fonts: &Fonts,
    selector: &dyn FontSelector,
    style: &ComputedStyle,
    spacing: Spacing,
    text: &str,
    measure: impl FnOnce() -> f32,
) -> f32 {
    let at = (std::ptr::from_ref(fonts) as usize, std::ptr::from_ref(selector).cast::<()>() as usize);
    pass_text(|p| &p.widths, |p| &mut p.widths, at, (style, spacing), text, measure)
}

/// Метрики шрифтов, которыми замерен `text` стилем `style` ([`TextMeasure::used_fonts`], Blink
/// `InlineBoxState::AccumulateUsedFonts` по `ShapeResult` текста): за проход раскладки — один
/// раз на текст и список шрифтов стиля, как [`pass_width`]; `measure` — замер (его адрес — ключ).
pub(crate) fn pass_used_fonts(
    measure: &dyn TextMeasure,
    style: &ComputedStyle,
    text: &str,
) -> Vec<FontMetrics> {
    let at = (std::ptr::from_ref(measure).cast::<()>() as usize, 0);
    pass_text(|p| &p.used, |p| &mut p.used, at, (style, Spacing::default()), text, || measure.used_fonts(text, style))
}

type PassTable<V> = HashMap<(u64, usize, usize), PassTexts<V>>;

/// Ответ `compute` для `text` стилем `style` из памяти прохода по ключу `at` (адреса набора
/// шрифтов, селектора или замера), иначе вычисленный и запомненный.
fn pass_text<V: Clone>(
    table: fn(&PassMemo) -> &PassTable<V>,
    table_mut: fn(&mut PassMemo) -> &mut PassTable<V>,
    at: (usize, usize),
    (style, spacing): (&ComputedStyle, Spacing),
    text: &str,
    compute: impl FnOnce() -> V,
) -> V {
    let desc = Description { spacing, ..Description::from_style(style) };
    let family = style.get(PropertyId::FontFamily);
    let hash = list_hash(&desc, family);
    let list = |w: &PassTexts<V>, desc: &Description| {
        w.lists.get(&hash)?.iter().find(|(d, f, _)| d == desc && f.as_ref() == family).map(|l| l.2)
    };
    let known = PASS.with_borrow(|p| {
        let w = table(p).get(&(*p.stack.last()?, at.0, at.1))?;
        w.tables[list(w, &desc)?].get(text).cloned()
    });
    if let Some(v) = known {
        return v;
    }
    // Замер — без заимствования памяти прохода: `runs` берёт из неё грани.
    let v = compute();
    PASS.with_borrow_mut(|p| {
        let Some(&g) = p.stack.last() else { return };
        let w = table_mut(p).entry((g, at.0, at.1)).or_default();
        if text.len() > PASS_WIDTH_TEXT || w.entries >= PASS_WIDTHS || w.bytes + text.len() > PASS_WIDTH_BYTES {
            return;
        }
        let id = match list(w, &desc) {
            Some(id) => id,
            None => {
                let id = w.tables.len();
                w.tables.push(HashMap::new());
                w.lists.entry(hash).or_default().push((desc, family.cloned(), id));
                id
            }
        };
        if w.tables[id].insert(Box::from(text), v.clone()).is_none() {
            w.entries += 1;
            w.bytes += text.len();
        }
    });
    v
}

thread_local! {
    static PASS: std::cell::RefCell<PassMemo> = std::cell::RefCell::new(PassMemo::default());
}

/// Проход раскладки ([`crate::layout`]): пока он открыт, загруженные грани по символам
/// (ответы [`FontSelector::faces`]) помнятся между замерами, а не на один прогон — прогонов на
/// проход сотни тысяч (каждое слово, каждый отрезок строки), символов — сотни. Ключ — поколение
/// прохода, семейство и запрос у того же селектора; набор загруженных граней за проход не
/// меняется (контракт [`FontSelector::faces`]), грань в ошибке среди загруженных не бывает.
/// Как `ShapeCache` Blink (shape_cache.h): пока версия селектора шрифтов та же, перебор граней
/// не повторяется.
pub(crate) struct Pass(u64);

impl Pass {
    pub(crate) fn begin() -> Pass {
        PASS.with_borrow_mut(|p| {
            let generation = p.next;
            p.next += 1;
            p.stack.push(generation);
            Pass(generation)
        })
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        PASS.with_borrow_mut(|p| {
            p.stack.retain(|g| *g != self.0);
            p.families.retain(|k, _| k.0 != self.0);
            p.widths.retain(|k, _| k.0 != self.0);
            p.used.retain(|k, _| k.0 != self.0);
            p.lists.retain(|k, _| k.0 != self.0);
        });
    }
}

/// Память семейства из текущего прохода (вне прохода — пустая); забирается, возвращается `pass_put`.
fn pass_take(key: &PassKey, name: &str) -> (Option<u64>, Faces) {
    PASS.with_borrow_mut(|p| {
        let generation = p.stack.last().copied();
        let faces = generation
            .and_then(|g| p.families.get_mut(&(g, *key)))
            .and_then(|m| m.get_mut(name))
            .map(std::mem::take)
            .unwrap_or_default();
        (generation, faces)
    })
}

/// Вернуть память семейства в проход, у которого она взята (вне прохода или закрытый — забыть).
fn pass_put(generation: Option<u64>, key: PassKey, name: &str, faces: Faces) {
    PASS.with_borrow_mut(|p| {
        let Some(g) = generation.filter(|g| p.stack.contains(g)) else { return };
        let m = p.families.entry((g, key)).or_default();
        match m.get_mut(name) {
            Some(slot) => *slot = faces,
            None => {
                m.insert(name.to_string(), faces);
            }
        }
    });
}

/// Чем шейпится кластер в семействе документа.
enum Cover {
    Face(Face),
    Hole,
    /// Только игнорируемые по умолчанию символы.
    Neutral,
}

/// Список шрифтов стиля, лениво (Blink `FontFallbackList`).
pub(crate) struct FontList<'s, 'f> {
    fonts: &'f Fonts,
    selector: &'s dyn FontSelector,
    desc: Description,
    families: Rc<[Family]>,
    /// `family_index_`: следующее непросмотренное семейство.
    family_index: usize,
    /// `kCAllFamiliesScanned`.
    all_scanned: bool,
    list: Vec<Entry<'f>>,
}

impl<'s, 'f> FontList<'s, 'f> {
    pub(crate) fn new(fonts: &'f Fonts, selector: &'s dyn FontSelector, style: &ComputedStyle) -> Self {
        let desc = Description::from_style(style);
        let (families, family_index) = Self::families(fonts, selector, style, &desc);
        FontList { fonts, selector, desc, families, family_index, all_scanned: false, list: Vec::new() }
    }

    /// Семейства `font-family` стиля и число первых из них, что шрифта не дают (имя пустое, не
    /// семейство документа и не шрифт профиля): с него [`Self::next_font_data`] и начинает. За
    /// проход раскладки — один раз на список шрифтов стиля, а не на каждый замер: как у Blink
    /// `FontFallbackList`, общий у стилей с одним описанием шрифта (`FontFallbackMap`), шрифты
    /// которого не подбираются заново. Ответы за проход не меняются: семейства документа — по
    /// контракту [`FontSelector::faces`], шрифты профиля — по набору `fonts`.
    fn families(
        fonts: &'f Fonts,
        selector: &'s dyn FontSelector,
        style: &ComputedStyle,
        desc: &Description,
    ) -> (Rc<[Family]>, usize) {
        if PASS.with_borrow(|p| p.stack.is_empty()) {
            return (font_families(style).into(), 0);
        }
        let at = (std::ptr::from_ref(fonts) as usize, std::ptr::from_ref(selector).cast::<()>() as usize);
        pass_text(|p| &p.lists, |p| &mut p.lists, at, (style, Spacing::default()), "", || {
            let families: Rc<[Family]> = font_families(style).into();
            let none = families
                .iter()
                .take_while(|f| {
                    f.name.is_empty()
                        || !(!f.generic && selector.has_family(&f.name) || profile_font(fonts, desc, &f.name).is_some())
                })
                .count();
            (families, none)
        })
    }

    /// Шрифт профиля с именем `name`: [`profile_font`].
    fn profile_font(&self, name: &str) -> Option<Font<'f>> {
        profile_font(self.fonts, &self.desc, name)
    }

    /// `FontFallbackList::GetFontData`: следующий шрифт по семействам, затем стандартный.
    fn next_font_data(&mut self) -> Option<Entry<'f>> {
        while self.family_index < self.families.len() {
            let family = &self.families[self.family_index];
            self.family_index += 1;
            // Don't query system fonts for empty font family name.
            if family.name.is_empty() {
                continue;
            }
            if !family.generic && self.selector.has_family(&family.name) {
                return Some(Entry::Document(family.name.clone()));
            }
            if let Some(f) = self.profile_font(&family.name) {
                return Some(Entry::Simple(f));
            }
        }
        if self.all_scanned {
            return None;
        }
        // Try the user's preferred standard font (родовое имя: мимо граней документа); нет —
        // «still no result»: последний запасной (`FontFallbackList::GetFontData`, :185-191).
        self.all_scanned = true;
        self.profile_font(STANDARD).or_else(|| self.last_resort()).map(Entry::Simple)
    }

    /// `FontCache::FallbackFontForCharacter`: системный запасной из семейств профиля.
    fn fallback_for_char(&self, c: char) -> Option<Font<'f>> {
        let key = self.fallback_key();
        let families: &[&str] = key.as_slice();
        self.fonts.fallback_for_char(
            c,
            &FontQuery { families, size_px: self.desc.size_px, weight: self.desc.weight, italic: self.desc.italic },
        )
    }

    /// `FontCache::GetLastResortFallbackFont` для описания списка.
    fn last_resort(&self) -> Option<Font<'f>> {
        let generic = self.generic_family();
        let names: &[&str] = match &generic {
            Some(g) => std::slice::from_ref(g),
            None => &[],
        };
        self.fonts.last_resort(&FontQuery {
            families: names,
            size_px: self.desc.size_px,
            weight: self.desc.weight,
            italic: self.desc.italic,
        })
    }

    /// `FontDescription::GenericFamily`: первое родовое семейство списка из serif, sans-serif,
    /// monospace, cursive, fantasy (`ConvertFontFamily`); прочие родовые (`system-ui`) — нет.
    fn generic_family(&self) -> Option<&'static str> {
        self.families
            .iter()
            .filter(|f| f.generic)
            .find_map(|f| GENERIC.into_iter().find(|g| f.name.eq_ignore_ascii_case(g)))
    }

    /// Ключ `font-family` узла в `fonts.fallback` профиля (`None` — `standard`). Родовое семейство
    /// описания — последнее родовое слово списка из serif, sans-serif, monospace, cursive, fantasy,
    /// `-webkit-body` (`StyleBuilderConverterBase::ConvertFontFamily`, style_builder_converter.cc:
    /// 530-575: список обходится с конца, `desc.generic_family` ставится первым найденным).
    /// `system-ui` и `math` Blink родовым типом описания не считает (`ConvertGenericFamily` :453,
    /// `kNoFamily`), `ui-*`, `emoji`, `fangsong` — обычные имена (`ConsumeGenericFamily` берёт
    /// `serif..math`, css_parsing_utils.cc:6398): без родового из пяти ключом служит первое из
    /// этих слов, как у пробы эталона `font-family: <слово>`.
    fn fallback_key(&self) -> Option<&str> {
        const PROBED: [&str; 8] =
            ["system-ui", "ui-serif", "ui-sans-serif", "ui-monospace", "ui-rounded", "math", "emoji", "fangsong"];
        let last_generic = self.families.iter().rev().filter(|f| f.generic).find_map(|f| {
            let n = f.name.to_ascii_lowercase();
            GENERIC.into_iter().find(|g| *g == n).map(Some).or((n == "-webkit-body").then_some(None))
        });
        if let Some(generic) = last_generic {
            return generic;
        }
        // `system-ui`, `math` — родовые слова (идентификаторы); `ui-*`, `emoji`, `fangsong` парсер
        // родовыми не знает (имя без кавычек); имя в кавычках ключом не служит.
        self.families.iter().filter(|f| !f.quoted).find_map(|f| {
            PROBED.into_iter().find(|p| {
                f.name.eq_ignore_ascii_case(p) && (f.generic || !matches!(*p, "system-ui" | "math"))
            })
        })
    }

    /// `FontFallbackList::FontDataAt`: есть ли `i`-й шрифт (досчитывается по порядку).
    fn realize(&mut self, i: usize) -> bool {
        while self.list.len() <= i {
            match self.next_font_data() {
                Some(e) => self.list.push(e),
                None => return false,
            }
        }
        true
    }

    fn web_font(&self, face: &Face) -> Font<'f> {
        self.fonts.web_font(&face.0, &face.1, &self.desc.web_query())
    }

    /// Первичный шрифт (`DeterminePrimarySimpleFontDataCore(' ', should_contain_glyph = false)`):
    /// его метрики — метрики строки. Грузящаяся грань пропускается; у семейства без грани для
    /// пробела (`unicode-range`) — следующее. `None` — шрифта нет ни одного.
    pub(crate) fn primary(&mut self) -> Option<Font<'f>> {
        // `should_load_custom_font` (font_fallback_list.cc:90, 135-142): загрузку грани пробела
        // начинает только первое семейство документа без загруженной грани, если ни одна его
        // грань ещё не грузится; дальше по списку — никто.
        let mut should_load = true;
        let mut i = 0;
        while self.realize(i) {
            match &self.list[i] {
                Entry::Simple(f) => return Some(f.clone()),
                Entry::Document(name) => {
                    let req = &self.desc.request;
                    let faces = self.selector.faces(name, req, ' ');
                    // `ContainsCharacter`: ни одна грань не берёт пробел — следующее семейство.
                    if !faces.is_empty() {
                        let ready = faces.into_iter().find_map(|l| match l {
                            FaceLookup::Ready(w, d) => Some((w, d)),
                            FaceLookup::Loading => None,
                        });
                        // Грань пробела грузится — любая загруженная грань семейства.
                        if let Some(face) = ready.or_else(|| self.selector.loaded_face(name, req)) {
                            return Some(self.web_font(&face));
                        }
                        if self.selector.is_loading(name, req) {
                            should_load = false;
                        }
                        if should_load {
                            should_load = false;
                            self.selector.will_use_range(name, req, " ");
                        }
                    }
                }
            }
            i += 1;
        }
        // `DeterminePrimarySimpleFontDataCore`: все грани грузятся — первый шрифт списка, иначе
        // последний запасной.
        self.last_resort()
    }

    /// Загруженные грани семейства для символа в порядке приоритета (грузящиеся пропущены).
    fn ready_faces(&self, family: &str, c: char, memo: &mut Memo) -> Rc<[Face]> {
        if let Some(v) = memo.run.get(&c) {
            return v.clone();
        }
        let v = memo
            .pass
            .entry(c)
            .or_insert_with(|| {
                let faces = self.selector.faces(family, &self.desc.request, c);
                faces
                    .into_iter()
                    .filter_map(|l| match l {
                        FaceLookup::Ready(w, d) => Some((w, d)),
                        FaceLookup::Loading => None,
                    })
                    .collect()
            })
            .clone();
        memo.run.insert(c, v.clone());
        v
    }

    /// Грань семейства `family`, которая шейпит весь кластер: первая загруженная, что есть у
    /// каждого символа (кроме игнорируемых по умолчанию) в `unicode-range` и имеет его глиф
    /// (`FontFallbackIterator` перебирает грани, дыры идут следующей). Иначе кластер — «дыра»
    /// для следующего шрифта.
    fn cover(&self, family: &str, cluster: &str, memo: &mut Memo) -> Cover {
        // HarfBuzz скрывает такие символы без глифа (`hb_ot_hide_default_ignorables`): ни
        // диапазон, ни глиф им не нужны.
        let mut chars = cluster.chars().filter(|&c| !default_ignorable(c));
        let Some(first) = chars.next() else {
            return Cover::Neutral;
        };
        let rest: Vec<char> = chars.collect();
        for face in self.ready_faces(family, first, memo).iter() {
            if !face.0.has_glyph(first) {
                continue;
            }
            let all = rest.iter().all(|&c| {
                face.0.has_glyph(c) && self.ready_faces(family, c, memo).iter().any(|f| Rc::ptr_eq(&f.0, &face.0))
            });
            if all {
                return Cover::Face(face.clone());
            }
        }
        Cover::Hole
    }

    /// Отрезки `text` по шрифтам (`HarfBuzzShaper::Shape`): диапазоны байт по возрастанию,
    /// покрывают текст целиком; пусто — шрифта нет ни одного. Текст сперва режется по
    /// письменности (`RunSegmenter`, [`script_runs`]), и шрифты каждого отрезка подбираются
    /// заново своим итератором запасных шрифтов (`ShapeSegment`): подсказка системному
    /// запасному — из этого отрезка, а не из всего текста.
    pub(crate) fn runs(&mut self, text: &str) -> Vec<(Range<usize>, Font<'f>)> {
        let mut segments = script_runs(text).into_iter();
        let first = segments.next().unwrap_or(0..0);
        let mut out = self.segment_runs(text, first);
        for segment in segments {
            let more = self.segment_runs(text, segment);
            out.extend(more);
        }
        out
    }

    /// Отрезки по шрифтам одного отрезка письменности `segment` (`HarfBuzzShaper::ShapeSegment`).
    fn segment_runs(&mut self, text: &str, segment: Range<usize>) -> Vec<(Range<usize>, Font<'f>)> {
        let mut out: Vec<(Range<usize>, Font<'f>)> = Vec::new();
        let mut pending: Vec<Range<usize>> = Vec::new();
        pending.push(segment);
        // `first_candidate_`: первый выданный итератором шрифт — для .notdef.
        let mut first: Option<Font<'f>> = None;
        // Номер шрифта профиля, ставшего `first`, и начала отрезков, которые шейпит именно он
        // (его покрытые кластеры и дыры, оставшиеся ему): Blink шейпит им весь отрезок целиком,
        // а следующим шрифтам отдаёт только .notdef, поэтому соседние отрезки сливаются.
        let mut first_simple: Option<usize> = None;
        let mut first_starts: std::collections::HashSet<usize> = std::collections::HashSet::new();
        // `tracked_loading_range_sets_`: грузящиеся грани прогона — общие для семейств.
        let mut loading: Vec<Vec<(u32, u32)>> = Vec::new();
        let mut i = 0;
        while !pending.is_empty() && self.realize(i) {
            let holes = match &self.list[i] {
                Entry::Simple(f) => {
                    if first.is_none() {
                        first = Some(f.clone());
                        first_simple = Some(i);
                    }
                    let from = out.len();
                    let mut holes = Vec::new();
                    for r in pending.drain(..) {
                        split_simple(f, text, r, &mut out, &mut holes);
                    }
                    if first_simple == Some(i) {
                        first_starts.extend(out[from..].iter().map(|(r, _)| r.start));
                    }
                    holes
                }
                Entry::Document(name) => {
                    let name = name.clone();
                    let hint: String = pending.iter().map(|r| &text[r.clone()]).collect();
                    let req = &self.desc.request;
                    self.selector.will_use_range_in_run(&name, req, &hint, &mut loading);
                    let key = (std::ptr::from_ref(self.selector).cast::<()>() as usize, *req);
                    let (generation, pass_faces) = pass_take(&key, &name);
                    let mut memo = Memo { run: HashMap::new(), pass: pass_faces };
                    let mut holes = Vec::new();
                    for r in pending.drain(..) {
                        self.split_document(&name, text, r, &mut memo, &mut first, &mut out, &mut holes);
                    }
                    pass_put(generation, key, &name, memo.pass);
                    holes
                }
            };
            pending = holes;
            i += 1;
        }
        // `FontFallbackIterator::Next`, стадия kSystemFonts (`UniqueSystemFontForHintList`): один
        // запрос на символ-подсказку (`previously_asked_for_hint_`); шрифт — из семейств профиля
        // (`Fonts::fallback_for_char`), берёт покрытые им кластеры, остальное — дальше.
        let mut asked: Vec<char> = Vec::new();
        while !pending.is_empty() {
            let hint = pending
                .iter()
                .flat_map(|r| text[r.clone()].chars())
                .filter(|&c| !default_ignorable(c))
                .find(|c| c.is_alphabetic())
                .or_else(|| pending.iter().flat_map(|r| text[r.clone()].chars()).find(|&c| !default_ignorable(c)));
            let Some(hint) = hint.filter(|c| !asked.contains(c)) else { break };
            asked.push(hint);
            let Some(f) = self.fallback_for_char(hint) else { continue };
            if first.is_none() {
                first = Some(f.clone());
            }
            let mut holes = Vec::new();
            for r in pending.drain(..) {
                split_simple(&f, text, r, &mut out, &mut holes);
            }
            pending = holes;
        }
        // Стадия kFirstCandidate: последний запасной шрифт
        // (`GetLastResortFallbackFont`; уже выданный шрифт `UniqueOrNext` пропускает, его дыры
        // остались бы дырами и так).
        if !pending.is_empty()
            && let Some(f) = self.last_resort()
        {
            if first.is_none() {
                first = Some(f.clone());
            }
            let mut holes = Vec::new();
            for r in pending.drain(..) {
                split_simple(&f, text, r, &mut out, &mut holes);
            }
            pending = holes;
        }
        if let Some(f) = first.filter(|_| !pending.is_empty()) {
            first_starts.extend(first_simple.is_some().then(|| pending.iter().map(|r| r.start)).into_iter().flatten());
            out.extend(pending.into_iter().map(|r| (r, f.clone())));
        }
        out.sort_by_key(|(r, _)| r.start);
        let mut merged: Vec<(Range<usize>, Font<'f>)> = Vec::with_capacity(out.len());
        for (r, f) in out {
            match merged.last_mut() {
                Some((p, _)) if p.end == r.start && first_starts.contains(&p.start) && first_starts.contains(&r.start) => p.end = r.end,
                _ => merged.push((r, f)),
            }
        }
        merged
    }

    /// `ExtractShapeResults` для семейства документа: кластеры отрезка `r`, которые покрывает
    /// грань, — ей, остальные — в очередь следующего шрифта; соседние кластеры одной грани —
    /// одним отрезком.
    #[allow(clippy::too_many_arguments)]
    fn split_document(
        &self,
        family: &str,
        text: &str,
        r: Range<usize>,
        memo: &mut Memo,
        first: &mut Option<Font<'f>>,
        out: &mut Vec<(Range<usize>, Font<'f>)>,
        holes: &mut Vec<Range<usize>>,
    ) {
        let mut flush = |range: Range<usize>, face: Option<Face>, first: &mut Option<Font<'f>>| match face {
            Some(face) => {
                let font = self.web_font(&face);
                first.get_or_insert_with(|| font.clone());
                out.push((range, font));
            }
            None => match holes.last_mut() {
                Some(h) if h.end == range.start => h.end = range.end,
                _ => holes.push(range),
            },
        };
        let mut current: Option<(usize, Option<Face>)> = None;
        // Начало нейтральных кластеров (только игнорируемые символы) до первого шрифта.
        let mut neutral: Option<usize> = None;
        for cluster in clusters(&text[r.clone()]) {
            let (a, b) = (r.start + cluster.start, r.start + cluster.end);
            let face = match self.cover(family, &text[a..b], memo) {
                // Нейтральный кластер остаётся в текущем отрезке (HarfBuzz не даёт ему .notdef).
                Cover::Neutral => {
                    if current.is_none() {
                        neutral.get_or_insert(a);
                    }
                    continue;
                }
                Cover::Face(f) => Some(f),
                Cover::Hole => None,
            };
            let same = match (&current, &face) {
                (Some((_, Some(p))), Some(f)) => Rc::ptr_eq(&p.0, &f.0),
                (Some((_, None)), None) => true,
                _ => false,
            };
            if !same {
                if let Some((start, prev)) = current.take() {
                    flush(start..a, prev, first);
                }
                current = Some((neutral.take().unwrap_or(a), face));
            }
        }
        if let Some((start, prev)) = current {
            flush(start..r.end, prev, first);
        } else if let Some(start) = neutral {
            flush(start..r.end, None, first);
        }
        // `first_candidate_`: первая загруженная грань, выданная итератором (даже без глифов).
        if first.is_none() {
            let face = text[r].chars().find_map(|c| memo.run.get(&c).and_then(|v| v.first().cloned()));
            *first = face.map(|f| self.web_font(&f));
        }
    }
}

/// `ExtractShapeResults` для шрифта профиля: дыры — кластеры с глифом `.notdef` после
/// формирования (`Font::notdef_ranges`), они уходят в очередь следующего шрифта; остальное —
/// этому шрифту (соседние кластеры одним отрезком). «e + U+0301», U+202F и U+2011 дырами не
/// становятся, если HarfBuzz собирает их сам.
fn split_simple<'f>(
    f: &Font<'f>,
    text: &str,
    r: Range<usize>,
    out: &mut Vec<(Range<usize>, Font<'f>)>,
    holes: &mut Vec<Range<usize>>,
) {
    let mut at = r.start;
    for h in f.notdef_ranges(&text[r.clone()]) {
        let (a, b) = (r.start + h.start, r.start + h.end);
        if a > at {
            out.push((at..a, f.clone()));
        }
        match holes.last_mut() {
            Some(l) if l.end == a => l.end = b,
            _ => holes.push(a..b),
        }
        at = b;
    }
    // Пустая строка — один пустой отрезок (контракт `GfxText::runs`).
    if at < r.end || r.is_empty() {
        out.push((at..r.end, f.clone()));
    }
}

/// Кластеры HarfBuzz (`HB_BUFFER_CLUSTER_LEVEL_MONOTONE_GRAPHEMES`), упрощённо как
/// `inline.rs` `grapheme_boundary`: комбинирующие знаки, селекторы варианта, модификаторы
/// эмодзи и символ после ZWJ — в кластере предыдущего. Диапазоны байт.
fn clusters(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, mut prev) = chars.next()?;
        let mut end = start + prev.len_utf8();
        while let Some(&(i, c)) = chars.peek() {
            if !joins_cluster(prev, c) {
                break;
            }
            chars.next();
            prev = c;
            end = i + c.len_utf8();
        }
        Some(start..end)
    })
}

fn joins_cluster(prev: char, c: char) -> bool {
    prev == '\u{200D}'
        || matches!(c as u32,
            0x200D
            | 0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF)
}

/// `Default_Ignorable_Code_Point` (Unicode `DerivedCoreProperties.txt`): HarfBuzz скрывает такие
/// символы без глифа (`hb_ot_hide_default_ignorables`), .notdef они не дают.
fn default_ignorable(c: char) -> bool {
    matches!(c as u32,
        0x00AD
        | 0x034F
        | 0x061C
        | 0x115F..=0x1160
        | 0x17B4..=0x17B5
        | 0x180B..=0x180F
        | 0x200B..=0x200F
        | 0x202A..=0x202E
        | 0x2060..=0x206F
        | 0x3164
        | 0xFE00..=0xFE0F
        | 0xFEFF
        | 0xFFA0
        | 0xFFF0..=0xFFF8
        | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A
        | 0xE0000..=0xE0FFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_keep_marks_and_zwj_sequences() {
        let t = "e\u{301}a\u{1F469}\u{200D}\u{1F4BB}b";
        let got: Vec<&str> = clusters(t).map(|r| &t[r]).collect();
        assert_eq!(got, ["e\u{301}", "a", "\u{1F469}\u{200D}\u{1F4BB}", "b"]);
    }

    #[test]
    fn default_ignorables() {
        assert!(default_ignorable('\u{200D}'));
        assert!(default_ignorable('\u{FE0F}'));
        assert!(!default_ignorable('a'));
        assert!(!default_ignorable(' '));
    }
}
