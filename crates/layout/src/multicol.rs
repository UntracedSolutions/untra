// Copyright 2017 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/layout/:
//   column_layout_algorithm.cc (`Layout`, `LayoutRow`, `LayoutSpanner`,
//   `ResolveColumnAutoBlockSizeInternal`, `ConstrainColumnBlockSize`, `ComputeMinMaxSizes`,
//   `CombinedColumnGapSize`), length_utils.cc (`ResolveUsedColumnCount`,
//   `ResolveColumnGapForMulticol`), fragmentation_utils.cc (`IsForcedBreakValue`,
//   `IsAvoidBreakValue`, `CalculateBreakAppealBefore`, `FinishFragmentation`),
//   block_layout_algorithm.cc (orphans/widows), geometry/layout_unit_diffuser.h.

//! Многоколоночная раскладка (CSS Multicol 1) по `ColumnLayoutAlgorithm` Blink. Содержимое
//! контейнера раскладывается одной полосой шириной колонки (поток), затем режется на колонки
//! по точкам разрыва: между соседними блоками и между строками. Высота колонок — балансировка
//! (`column-fill: balance`) или вся доступная высота (`auto` при заданной высоте). Боксы,
//! пересекающие разрыв, получают фрагменты (`Node::fragments` от своей рамки); строчное
//! содержимое сдвигается построчно. `column-span: all` у детей контейнера закрывает ряд колонок.
//! Остаток — в `SPEC.md`.

use taffy::{
    AvailableSpace, BoxSizing, CacheTree, CollapsibleMarginSet, Dimension, Display, Layout,
    LayoutInput, LayoutOutput, Line, MaybeMath, MaybeResolve, NodeId, OofPositioningArea, Point,
    Rect, RequestedAxis, ResolveOrZero, RunMode, Size, SizingMode, compute_block_layout,
};
use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind, Level};
use crate::calc::{Lp, resolve};
use crate::{LayoutTree, LayoutUnit as L, PhysicalOffset, PhysicalRect, PhysicalSize};

/// `column-gap`: `normal` — 1em (`ComputedPixelSize` шрифта).
#[derive(Clone, Copy)]
enum Gap {
    Normal(f32),
    Len(Lp),
}

/// Свойства многоколоночного контейнера из стиля.
#[derive(Clone, Copy)]
pub(crate) struct Params {
    /// `column-count`, `None` — `auto`.
    count: Option<i32>,
    /// `column-width` в px, `None` — `auto`.
    width: Option<f32>,
    gap: Gap,
    /// `column-fill: auto`.
    fill_auto: bool,
}

/// Многоколоночный контейнер: свойства и боксы, которым последняя раскладка дала фрагменты.
pub(crate) struct Multicol {
    params: Params,
    fragmented: Vec<usize>,
    /// Ответы на запросы размера (`ComputeSize`) по входным данным: замер раскладывает поток
    /// целиком, повторять его на каждый запрос незачем.
    measured: Vec<(String, LayoutOutput)>,
}

impl Multicol {
    /// Содержимое изменилось: прошлые замеры неверны.
    pub(crate) fn forget_measured(&mut self) {
        self.measured.clear();
    }
}

/// Наибольшее число пробных нарезок при балансировке: у Blink цикл кончается, когда высота
/// перестаёт расти; предел — только защита от зацикливания.
const MAX_PASSES: usize = 1 << 12;

/// `BreakAppeal` Blink.
// `kLastResort` = 0 — не нужен: низшая оценка не отличается от отсутствия.
const VIOLATING_AVOID: u8 = 1;
const VIOLATING_ORPHANS_WIDOWS: u8 = 2;
const PERFECT: u8 = 3;

fn ident(cs: &ComputedStyle, p: P) -> Option<K> {
    match cs.get(p) {
        Some(Value::Ident(k)) => Some(*k),
        _ => None,
    }
}

fn integer(cs: &ComputedStyle, p: P) -> Option<i32> {
    match cs.get(p) {
        Some(Value::Numeric(n, Unit::Integer | Unit::Number)) => Some(*n as i32),
        _ => None,
    }
}

/// Свойства, если элемент — многоколоночный контейнер (Blink `ComputedStyle::SpecifiesColumns`).
fn params(cs: &ComputedStyle) -> Option<Params> {
    // `ClampTo<uint16_t>` Blink при записи `column-count`.
    let count = integer(cs, P::ColumnCount)
        .filter(|&c| c > 0)
        .map(|c| c.min(i32::from(u16::MAX)));
    let width = match cs.get(P::ColumnWidth) {
        Some(Value::Numeric(n, Unit::Length("px"))) => Some(*n as f32),
        _ => None,
    };
    if count.is_none() && width.is_none() {
        return None;
    }
    let gap = match cs.get(P::ColumnGap).and_then(crate::calc::lp) {
        Some(lp) => Gap::Len(lp),
        None => Gap::Normal(crate::convert::font_size(cs)),
    };
    Some(Params {
        count,
        width,
        gap,
        fill_auto: ident(cs, P::ColumnFill) == Some(K::Auto),
    })
}

/// Сделать бокс `n` многоколоночным контейнером, если его стиль задаёт колонки: блочный
/// контейнер (не замещаемый, не поле формы, не таблица, не `fieldset`). Контейнер создаёт свой
/// контекст блочного форматирования (CSS Multicol 1 §2): `display` Taffy — `flow-root`.
pub(crate) fn attach<T: LayoutTree>(t: &mut BoxTree<'_, T>, n: usize) {
    let node = &t.nodes[n];
    let Kind::Element { level, cs, .. } = &node.kind else {
        return;
    };
    if *level == Level::Inline
        || node.replaced.is_some()
        || node.form.is_some()
        || node.table.is_some()
        || node.fieldset
        || !matches!(node.style.display, Display::Block | Display::FlowRoot)
    {
        return;
    }
    let Some(params) = params(cs) else {
        return;
    };
    let node = &mut t.nodes[n];
    node.style.display = Display::FlowRoot;
    node.multicol = Some(Box::new(Multicol {
        params,
        fragmented: Vec::new(),
        measured: Vec::new(),
    }));
}

impl Params {
    /// `ResolveColumnGapForMulticol`.
    fn gap(&self, avail: L) -> L {
        match self.gap {
            Gap::Normal(font) => L::from_f32(font),
            Gap::Len(Lp::Px(v)) => L::from_f32(v),
            Gap::Len(Lp::Calc(p)) => L::from_f32(resolve(p, avail.to_f32())),
        }
    }

    /// `CombinedColumnGapSize`: `count` промежутков (длина умножается до перевода в
    /// `LayoutUnit`).
    fn gaps(&self, avail: L, count: i32) -> L {
        if count < 1 {
            return L::ZERO;
        }
        let k = count as f32;
        match self.gap {
            Gap::Normal(font) => L::from_f32(font * k),
            Gap::Len(Lp::Px(v)) => L::from_f32(v * k),
            Gap::Len(Lp::Calc(p)) => L::from_f32(resolve(p, avail.to_f32()) * k),
        }
    }

    /// `ResolveUsedColumnCount`.
    fn used_count(&self, avail: L) -> i32 {
        let Some(width) = self.width else {
            return self.count.unwrap_or(1);
        };
        let gap = self.gap(avail);
        let width = L::from_f32(width).max(L::from_int(1));
        let from_width = ((avail + gap) / (width + gap)).to_int().max(1);
        self.count.map_or(from_width, |c| c.min(from_width).max(1))
    }
}

/// `LayoutUnitDiffuser`: `size` на `buckets` частей, остаток — по `1/64` равномерно.
struct Diffuser {
    base: L,
    dx: u64,
    dy: u64,
    x: u64,
    y: u64,
    count: u64,
}

impl Diffuser {
    fn new(size: L, buckets: i32) -> Self {
        let b = buckets.max(1) as u64;
        Diffuser {
            base: size / buckets.max(1),
            dx: (size.raw().max(0) as u64 % b) * 2,
            dy: b * 2,
            x: 0,
            y: b,
            count: b,
        }
    }

    fn next(&mut self) -> L {
        if self.count == 0 {
            return L::ZERO;
        }
        self.count -= 1;
        self.x += self.dx;
        if self.x >= self.y {
            self.y += self.dy;
            return self.base + L::from_raw(1);
        }
        self.base
    }
}

/// Возможность разрыва в потоке: следующая колонка начинается с `pos`, содержимое до разрыва
/// кончается на `end`. `hi` — разрыв «по размеру» внутри бокса (Blink режет блок на границе
/// колонки): колонка может кончаться в любом месте `pos..hi`; ряды не пересекаются.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Break {
    pub pos: L,
    pub end: L,
    pub appeal: u8,
    pub forced: bool,
    pub hi: Option<L>,
    /// Низ последней строки блока — только у разрыва между строками при нехватке `widows`
    /// (`block_layout_algorithm.cc:3174-3195`): он идеален, если колонку переполняет хоть одна
    /// строка после разрыва, то есть последняя.
    pub next_end: Option<L>,
    /// Замыкающее поле перед принудительным разрывом — от `end` до конца потока с полем: входит в
    /// высоту участка (`forced_runs`), а колонка известной высоты его усекает. У схлопнутого бокса
    /// `end` уже содержит поле над ним, поэтому здесь только остаток (может быть отрицательным).
    pub margin: L,
}

/// Нарезка потока `[start, end)` на колонки высотой `h`: начала колонок, наименьшая нехватка
/// места (`minimal_space_shortage`), был ли разрыв хуже идеального, сколько разрывов
/// принудительные.
#[derive(Debug, PartialEq)]
pub(crate) struct Fill {
    pub starts: Vec<L>,
    pub shortage: Option<L>,
    pub violating: bool,
    pub forced: usize,
}

/// Заполнение колонок по очереди: из помещающихся разрывов — с лучшей оценкой, при равной —
/// самый поздний; принудительный — сразу; ничего не поместилось — первый (переполнение).
pub(crate) fn fill(breaks: &[Break], start: L, end: L, h: L) -> Fill {
    let mut f = Fill {
        starts: vec![start],
        shortage: None,
        violating: false,
        forced: 0,
    };
    let mut s = start;
    loop {
        let limit = s + h;
        let (mut best, mut first, mut chosen, mut over) = (None::<Break>, None, None, None);
        // Разрывы отсортированы по `pos`; единственный ряд, начатый до `s`, — прямо перед ним.
        let mut from = breaks.partition_point(|b| b.pos <= s);
        if from > 0 && breaks[from - 1].hi.is_some_and(|hi| hi > s) {
            from -= 1;
        }
        for b in &breaks[from..] {
            let mut b = *b;
            if let Some(hi) = b.hi {
                // Колонка кончается ровно на пределе, если он внутри ряда.
                if b.pos <= limit && limit < hi && limit > s {
                    b.pos = limit;
                    b.end = limit;
                } else if b.pos > s && b.pos > limit {
                    first.get_or_insert(b);
                    over = Some(b.pos - limit);
                    break;
                } else {
                    continue;
                }
            }
            if b.pos <= s {
                continue;
            }
            if let Some(ne) = b.next_end {
                // Раскладка закончится ранним разрывом `kBreakAppealPerfect` (`:3193`), если
                // строки после разрыва не влезают; иначе это разрыв «на всякий случай» (`:3367`).
                b.appeal = if ne > limit { PERFECT } else { VIOLATING_ORPHANS_WIDOWS };
            }
            first.get_or_insert(b);
            if b.end > limit {
                over = Some(b.end - limit);
                break;
            }
            if b.forced {
                chosen = Some(b);
                break;
            }
            if best.is_none_or(|x| b.appeal >= x.appeal) {
                best = Some(b);
            }
        }
        if chosen.is_none() {
            if over.is_none() {
                if end <= limit {
                    break;
                }
                over = Some(end - limit);
            }
            chosen = best.or(first);
        }
        if let Some(o) = over.filter(|&o| o > L::ZERO) {
            f.shortage = Some(f.shortage.map_or(o, |m| m.min(o)));
        }
        let Some(c) = chosen else {
            break;
        };
        if c.forced {
            f.forced += 1;
        } else if c.appeal != PERFECT {
            f.violating = true;
        }
        s = c.pos;
        f.starts.push(s);
    }
    f
}

/// Участки между принудительными разрывами (не больше `count`; остальное переполняет) вместе с
/// замыкающими полями: в пробном проходе высота колонки неизвестна, и поля не усекаются
/// (`column_layout_algorithm.cc:1703-1722`, `block_layout_algorithm.cc:1350`). `end` — конец
/// потока с полем.
fn forced_runs(breaks: &[Break], start: L, end: L, count: i32) -> Vec<(L, i32)> {
    let mut runs: Vec<(L, i32)> = Vec::new();
    let mut s = start;
    for b in breaks.iter().filter(|b| b.forced && b.pos > start) {
        if (runs.len() as i32) < count {
            runs.push((b.end + b.margin - s, 0));
        }
        s = b.pos;
    }
    if (runs.len() as i32) < count {
        runs.push((end - s, 0));
    }
    runs
}

/// Высота колонки при `column-fill: auto` без `height`: самый высокий участок между
/// принудительными разрывами, без распределения неявных (`ResolveColumnAutoBlockSizeInternal`).
pub(crate) fn tallest_run(breaks: &[Break], start: L, end: L, count: i32, unbreakable: L) -> L {
    let tallest = forced_runs(breaks, start, end, count)
        .iter()
        .map(|r| r.0)
        .max()
        .unwrap_or(L::ZERO);
    tallest.max(unbreakable)
}

/// Начальная высота колонок (`ResolveColumnAutoBlockSizeInternal`): участки между
/// принудительными разрывами, неявные разрывы — самому высокому; не ниже самого высокого
/// неделимого куска.
pub(crate) fn initial_height(breaks: &[Break], start: L, end: L, count: i32, unbreakable: L) -> L {
    let mut runs = forced_runs(breaks, start, end, count);
    let size = |r: &(L, i32)| L::from_f32_ceil(r.0.to_f32() / (r.1 + 1) as f32);
    let tallest = runs.iter().map(|r| r.0).max().unwrap_or(L::ZERO);
    if unbreakable >= tallest {
        return unbreakable;
    }
    for _ in runs.len() as i32..count {
        let i = (0..runs.len())
            .rev()
            .max_by_key(|&i| size(&runs[i]))
            .expect("участок есть");
        runs[i].1 += 1;
    }
    runs.iter().map(size).max().unwrap_or(L::ZERO)
}

/// Высота колонок ряда: балансировка (`LayoutRow`) — пробные нарезки, пока колонок больше
/// `count` или разрыв нежелателен, с ростом на наименьшую нехватку; `limit` — предел высоты
/// (`ConstrainColumnBlockSize`). Начальная высота — по концу потока с замыкающим полем
/// (`flow_end`), нарезка — по концу без него (`end`).
pub(crate) fn balance(
    breaks: &[Break],
    start: L,
    end: L,
    flow_end: L,
    count: i32,
    unbreakable: L,
    limit: Option<L>,
) -> L {
    let constrain = |h: L| {
        let h = h.max(unbreakable);
        limit.map_or(h, |m| h.min(m.clamp_negative_to_zero()))
    };
    let mut h = constrain(initial_height(breaks, start, flow_end, count, unbreakable));
    for _ in 0..MAX_PASSES {
        let f = fill(breaks, start, end, h);
        if !f.violating && f.starts.len() as i32 <= count {
            break;
        }
        if count as usize <= f.forced + 1 {
            break;
        }
        let new = constrain(h + f.shortage.unwrap_or(L::ZERO));
        if new <= h {
            break;
        }
        h = new;
    }
    h
}

/// Колонки ряда: начала в потоке и сдвиг содержимого колонки от места в потоке.
struct Row {
    starts: Vec<L>,
    shift: Vec<(L, L)>,
    h: L,
}

impl Row {
    /// Колонка, в которой лежит место потока `p`.
    fn at(&self, p: L) -> usize {
        self.starts.partition_point(|&s| s <= p).saturating_sub(1)
    }

    /// Колонка, в которой кончается содержимое до `p`.
    fn ending(&self, p: L) -> usize {
        self.starts.partition_point(|&s| s < p).saturating_sub(1)
    }
}

fn lu(v: f32) -> L {
    L::from_f32(v)
}

/// Собственный стиль элемента (у анонимного блока свойств разрыва нет).
fn own_cs<'s, T: LayoutTree>(t: &'s BoxTree<'_, T>, c: usize) -> Option<&'s ComputedStyle> {
    match &t.nodes[c].kind {
        Kind::Element { cs, .. } => Some(cs),
        _ => None,
    }
}

/// `break-before`/`break-after` в контексте колонок: принудительный (`column`) и нежелательный
/// (`avoid`, `avoid-column`) (`IsForcedBreakValue`, `IsAvoidBreakValue`). Значение первого
/// (последнего) ребёнка поднимается к родителю (`BoxFragmentBuilder::PropagateBreakBetweenValues`,
/// `InitialBreakBefore`/`FinalBreakAfter`): побеждает сильнейшее (принудительный, затем
/// нежелательный).
fn between<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize, p: P) -> (bool, bool) {
    let own = match own_cs(t, c).and_then(|cs| ident(cs, p)) {
        Some(K::Column) => (true, false),
        Some(K::Avoid | K::AvoidColumn) => (false, true),
        _ => (false, false),
    };
    // Из бокса со сдерживанием раскладки разрывы не поднимаются (Blink layout_result.cc:98).
    let contained = t.nodes[c].style.contain.contains(taffy::Contain::LAYOUT);
    if monolithic(t, c) || t.nodes[c].ifc || contained {
        return own;
    }
    let mut flow = t.nodes[c].children.iter().copied().filter(|&k| in_flow(t, k));
    let edge = if p == P::BreakBefore {
        flow.next()
    } else {
        flow.next_back()
    };
    match edge {
        Some(k) => {
            let (f, a) = between(t, k, p);
            (own.0 || f, own.1 || a)
        }
        None => own,
    }
}

fn avoid_inside<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> bool {
    own_cs(t, c)
        .and_then(|cs| ident(cs, P::BreakInside))
        .is_some_and(|k| matches!(k, K::Avoid | K::AvoidColumn))
}

/// Монолитный бокс (Blink `LayoutBox::IsMonolithic` и не перенесённая фрагментация): замещаемые,
/// поля форм, атомарные строчные, контейнеры прокрутки, flex, grid и таблицы.
fn monolithic<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> bool {
    let node = &t.nodes[c];
    let o = node.style.overflow;
    node.replaced.is_some()
        || node.form.is_some()
        || node.table.is_some()
        || node.fieldset
        || node.multicol.is_some()
        || matches!(
            node.kind,
            Kind::Element {
                level: Level::Atomic,
                ..
            }
        )
        || o.x.is_scroll_container()
        || o.y.is_scroll_container()
        || !matches!(node.style.display, Display::Block | Display::FlowRoot)
}

/// Бокс в потоке блочного контейнера.
fn in_flow<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> bool {
    !t.is_out_of_flow(c) && t.nodes[c].style.float == taffy::Float::None
}

/// Точки разрыва и самый высокий неделимый кусок потока.
#[derive(Default)]
struct Flow {
    breaks: Vec<Break>,
    unbreakable: L,
}

/// Разрывы между строками корня строчного контекста `n`, рамка которого в потоке на `base`.
fn line_breaks<T: LayoutTree>(t: &BoxTree<'_, T>, n: usize, base: L, avoid: bool, f: &mut Flow) {
    let cs = t.cs(n);
    let orphans = integer(cs, P::Orphans).unwrap_or(2);
    let widows = integer(cs, P::Widows).unwrap_or(2);
    let lines = &t.nodes[n].lines;
    let k = lines.len() as i32;
    for (i, w) in lines.windows(2).enumerate() {
        let before = i as i32 + 1;
        let appeal = if avoid {
            VIOLATING_AVOID
        } else if before < orphans || k - before < widows {
            VIOLATING_ORPHANS_WIDOWS
        } else {
            PERFECT
        };
        // Ранний разрыв Blink — после `max(k - widows, min(k, orphans))` строк (`:3189`): при
        // нехватке widows это ровно `orphans` строк.
        let next_end = (!avoid && before == orphans && k - before < widows)
            .then(|| base + lines[k as usize - 1].0 + lines[k as usize - 1].1);
        f.breaks.push(Break {
            pos: base + w[1].0,
            end: base + w[0].0 + w[0].1,
            appeal,
            forced: false,
            hi: None,
            next_end,
            margin: L::ZERO,
        });
    }
}

/// Блок в контексте форматирования родителя: поля и плавающие у них общие.
fn same_bfc<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> bool {
    let s = &t.nodes[c].style;
    !monolithic(t, c)
        && s.display == Display::Block
        && !s.contain.establishes_independent_formatting_context()
}

/// Блок, сквозь который схлопываются поля (`IsSelfCollapsing`).
fn self_collapsing<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> bool {
    let node = &t.nodes[c];
    if node.layout.size.height != 0.0 || !same_bfc(t, c) {
        return false;
    }
    if node.ifc {
        return node.lines.last().is_none_or(|&(top, h)| top + h == L::ZERO);
    }
    node.children
        .iter()
        .all(|&k| !in_flow(t, k) || self_collapsing(t, k))
}

/// Самый нижний край плавающих (с полями) среди `kids` и в их потомках из того же контекста
/// форматирования, не выше `end` (`ClearanceOffset` в `FinishLayout`).
fn floats_end<T: LayoutTree>(t: &BoxTree<'_, T>, kids: &[usize], base: L, end: L) -> L {
    kids.iter().filter(|&&k| !t.is_out_of_flow(k)).fold(end, |end, &k| {
        let node = &t.nodes[k];
        let y = base + lu(node.layout.location.y);
        if !in_flow(t, k) {
            return end.max(y + lu(node.layout.size.height) + lu(node.layout.margin.bottom));
        }
        match node.kind {
            // Плавающие внутри строчного бокса стоят относительно корня строчного контекста.
            Kind::Element { inline_box: true, .. } => floats_end(t, &node.children, base, end),
            Kind::Element { .. } | Kind::Anonymous { .. } if same_bfc(t, k) => {
                floats_end(t, &node.children, y, end)
            }
            _ => end,
        }
    })
}

/// Замыкающее поле бокса `c` вместе с полями его последних потомков (`EndMarginStrut`).
fn end_margins<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> CollapsibleMarginSet {
    let node = &t.nodes[c];
    node.end_margin.collapse_with_margin(node.layout.margin.bottom)
}

fn end_strut<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> L {
    lu(end_margins(t, c).resolve())
}

/// Бокс перед местом разрыва: `bottom` — его низ, `from` — низ последнего несхлопнутого бокса,
/// `strut` — общее поле после `from` (`PreviousInflowPosition`).
#[derive(Clone, Copy)]
struct Prev {
    c: usize,
    bottom: L,
    from: L,
    strut: CollapsibleMarginSet,
}

/// Поток после бокса `c` с рамкой `y..bottom` (`ComputeInflowPosition`): схлопнутый бокс конец
/// потока не двигает, его поля сливаются с полем перед ним. `prev` — предыдущий бокс той же
/// колонки, `forced` — `c` открывает колонку после принудительного разрыва.
fn advance<T: LayoutTree>(
    t: &BoxTree<'_, T>,
    prev: Option<Prev>,
    c: usize,
    y: L,
    bottom: L,
    forced: bool,
) -> Prev {
    let end = end_margins(t, c);
    if !self_collapsing(t, c) {
        return Prev { c, bottom, from: bottom, strut: end };
    }
    // У схлопнутого бокса `end_margin` — поля всех его потомков.
    let top = t.nodes[c]
        .end_margin
        .collapse_with_margin(t.nodes[c].layout.margin.top);
    let (from, before) = match prev {
        _ if forced => (y, CollapsibleMarginSet::ZERO),
        Some(p)
            if (p.from + lu(p.strut.collapse_with_set(top).resolve()) - y).raw().abs() <= 1 =>
        {
            (p.from, p.strut)
        }
        // Первый бокс контейнера или clearance: прежние поля с этим не схлопываются.
        _ => (y - lu(top.resolve()), CollapsibleMarginSet::ZERO),
    };
    let strut = before.collapse_with_set(top).collapse_with_set(end);
    Prev { c, bottom, from, strut }
}

/// Разрывы между боксами `kids` блочного контейнера (рамка в потоке на `base`) и внутри них.
/// `seals` — замыкающее поле остаётся внутри контейнера (колонка, свой BFC, нижние рамка или
/// отступ; `FinishLayout`); иначе поле разорванного контейнера отбрасывается
/// (`ComputeInflowPosition`, `block_layout_algorithm.cc:3074-3091`). `escapes` — поля первых
/// детей выходят из контейнера наружу (нет своего BFC, верхних рамки и отступа).
fn block_breaks<T: LayoutTree>(
    t: &BoxTree<'_, T>,
    kids: &[usize],
    base: L,
    avoid: bool,
    seals: bool,
    escapes: bool,
    f: &mut Flow,
) {
    let mut prev: Option<Prev> = None;
    let mut leading = escapes;
    for &c in kids.iter().filter(|&&c| in_flow(t, c)) {
        let l = &t.nodes[c].layout;
        let (y, h) = (base + lu(l.location.y), lu(l.size.height));
        let mut forced = false;
        if let Some(p) = prev {
            let (forced_after, avoid_after) = between(t, p.c, P::BreakAfter);
            let (forced_before, avoid_before) = between(t, c, P::BreakBefore);
            forced = forced_after || forced_before;
            let appeal = if forced {
                PERFECT
            } else if avoid || avoid_after || avoid_before {
                VIOLATING_AVOID
            } else {
                PERFECT
            };
            let strut = if seals { lu(p.strut.resolve()) } else { L::ZERO };
            f.breaks.push(Break {
                pos: y,
                end: p.bottom,
                appeal,
                forced,
                hi: None,
                next_end: None,
                margin: p.from + strut - p.bottom,
            });
        }
        // Поля схлопнутых блоков в начале такого контейнера уже вошли в его место: поле после них
        // сбрасывается (`ResolveBfcBlockOffset`).
        leading = leading && !forced && y == base && self_collapsing(t, c);
        prev = Some(if leading {
            Prev { c, bottom: y, from: y, strut: CollapsibleMarginSet::ZERO }
        } else {
            advance(t, prev, c, y, y + h, forced)
        });
        let mono = monolithic(t, c);
        let own = avoid_inside(t, c);
        // `FinishFragmentation`: рамка и поля начала и конца бокса неделимы.
        let edges = [
            l.border.top + l.padding.top,
            l.border.bottom + l.padding.bottom,
        ];
        for e in edges {
            f.unbreakable = f.unbreakable.max(lu(e));
        }
        if mono || own {
            f.unbreakable = f.unbreakable.max(h);
        }
        if mono {
            continue;
        }
        let content_top = y + lu(l.border.top + l.padding.top);
        let content_bottom = y + h - lu(l.border.bottom + l.padding.bottom);
        let appeal = if avoid || own { VIOLATING_AVOID } else { PERFECT };
        let ifc = t.nodes[c].ifc;
        let used = if ifc {
            line_breaks(t, c, y, avoid || own, f);
            t.nodes[c].lines.last().map(|&(top, lh)| y + top + lh)
        } else {
            let kids = t.nodes[c].children.clone();
            let seals = edges[1] > 0.0 || t.nodes[c].style.display == Display::FlowRoot;
            let escapes = edges[0] <= 0.0 && same_bfc(t, c);
            block_breaks(t, &kids, y, avoid || own, seals, escapes, f);
            kids.iter()
                .rev()
                .find(|&&k| in_flow(t, k))
                .map(|&k| y + lu(t.nodes[k].layout.location.y + t.nodes[k].layout.size.height))
        };
        // Остаток высоты бокса за содержимым (`height`, пустой бокс) режется по размеру:
        // `FinishFragmentation` обрезает блок по концу колонки.
        let lo = used.map_or(content_top, |u| u.max(content_top));
        if lo < content_bottom {
            f.breaks.push(Break {
                pos: lo,
                end: lo,
                appeal,
                forced: false,
                hi: Some(content_bottom),
                next_end: None,
                margin: L::ZERO,
            });
        }
    }
}

/// Раскладка потока контейнера `n` шириной `width` (рамка с полями) без высоты: только дети
/// `kids` (у корня строчного контекста — все).
fn flow<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    kids: Option<Vec<usize>>,
    width: f32,
    inputs: LayoutInput,
) -> LayoutOutput {
    let saved_kids = kids.map(|k| std::mem::replace(&mut t.nodes[n].children, k));
    let s = &mut t.nodes[n].style;
    let saved = (s.size, s.min_size, s.max_size, s.aspect_ratio);
    s.size = Size {
        width: Dimension::auto(),
        height: Dimension::auto(),
    };
    s.min_size = Size {
        width: taffy::LengthPercentageAuto::auto(),
        height: taffy::LengthPercentageAuto::auto(),
    };
    s.max_size = s.min_size;
    s.aspect_ratio = None;
    let input = LayoutInput {
        run_mode: RunMode::PerformLayout,
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        known_dimensions: Size {
            width: Some(width),
            height: None,
        },
        known_dimensions_are_definite: Size {
            width: true,
            height: false,
        },
        parent_size: inputs.parent_size,
        available_space: Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    };
    let out = if t.nodes[n].ifc {
        t.ifc(n, input, None)
    } else {
        compute_block_layout(t, NodeId::from(n), input, None)
    };
    let s = &mut t.nodes[n].style;
    (s.size, s.min_size, s.max_size, s.aspect_ratio) = saved;
    if let Some(k) = saved_kids {
        t.nodes[n].children = k;
    }
    out
}

/// Собственная ширина потока (рамка с полями) в режиме `mode` (`MinContent`/`MaxContent`) и
/// ширина контейнера по `ComputeMinMaxSizes`.
fn intrinsic<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    p: &Params,
    inputs: LayoutInput,
    mode: AvailableSpace,
    inset: f32,
) -> f32 {
    let input = LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_mode: SizingMode::ContentSize,
        axis: RequestedAxis::Horizontal,
        known_dimensions: Size::NONE,
        known_dimensions_are_definite: Size {
            width: false,
            height: false,
        },
        available_space: Size {
            width: mode,
            height: AvailableSpace::MaxContent,
        },
        ..inputs
    };
    let out = if t.nodes[n].ifc {
        t.ifc(n, input, None)
    } else {
        compute_block_layout(t, NodeId::from(n), input, None)
    };
    let column = lu((out.size.width - inset).max(0.0));
    let count = p.count.unwrap_or(1);
    let extra = p.gap(L::ZERO) * (count - 1);
    let min = mode == AvailableSpace::MinContent;
    let size = match p.width.map(lu) {
        Some(w) if min => column.min(w),
        Some(w) => column.max(w) * count + extra,
        None => column * count + extra,
    };
    size.to_f32() + inset
}

/// Ряд колонок или `column-span: all` в порядке детей.
enum Part {
    Row(Vec<usize>),
    Spanner(usize),
}

fn spanner<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> bool {
    in_flow(t, c)
        && matches!(
            t.nodes[c].kind,
            Kind::Element {
                level: Level::Block,
                ..
            }
        )
        && own_cs(t, c).is_some_and(|cs| ident(cs, P::ColumnSpan) == Some(K::All))
}

/// Схлопнутое поле из положительной и отрицательной частей.
fn collapse(a: f32, b: f32) -> f32 {
    a.max(b).max(0.0) + a.min(b).min(0.0)
}

pub(crate) fn compute<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    inputs: LayoutInput,
) -> LayoutOutput {
    let measure = inputs.run_mode == RunMode::ComputeSize;
    let key = format!(
        "{:?}",
        (
            inputs.known_dimensions,
            inputs.available_space,
            inputs.parent_size,
            inputs.axis,
            inputs.sizing_mode,
            inputs.known_dimensions_are_definite,
            inputs.vertical_margins_are_collapsible,
            t.flex_min_key(n)
        )
    );
    if measure
        && let Some(m) = t.nodes[n].multicol.as_ref()
        && let Some((_, out)) = m.measured.iter().find(|(k, _)| *k == key)
    {
        return out.clone();
    }
    t.in_multicol += 1;
    let out = compute_inner(t, n, inputs);
    t.in_multicol -= 1;
    if measure && let Some(m) = t.nodes[n].multicol.as_mut() {
        m.measured.push((key, out.clone()));
    }
    out
}

fn compute_inner<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    inputs: LayoutInput,
) -> LayoutOutput {
    let Some(p) = t.nodes[n].multicol.as_ref().map(|m| m.params) else {
        return LayoutOutput::HIDDEN;
    };
    let LayoutInput {
        known_dimensions: known,
        parent_size,
        sizing_mode,
        run_mode,
        axis,
        ..
    } = inputs;
    let s = &t.nodes[n].style;
    let padding = s.padding.resolve_or_zero(parent_size.width, resolve);
    let border = s.border.resolve_or_zero(parent_size.width, resolve);
    let inset = padding + border;
    // Место полос (`BorderScrollbarPadding`): у потока в колонке его вычитает сам Taffy.
    let bar = crate::scrollbar::taken(s);
    let ih = inset.left + inset.right + bar.width;
    let iv = inset.top + inset.bottom + bar.height;
    let adjust = if s.box_sizing == BoxSizing::ContentBox {
        Size {
            width: inset.left + inset.right,
            height: inset.top + inset.bottom,
        }
    } else {
        Size::ZERO
    };
    let (size, min, max) = match sizing_mode {
        SizingMode::ContentSize => (Size::NONE, Size::NONE, Size::NONE),
        SizingMode::InherentSize => (
            s.size.maybe_resolve(parent_size, resolve).maybe_add(adjust),
            s.min_size
                .maybe_resolve(parent_size, resolve)
                .maybe_add(adjust),
            s.max_size
                .maybe_resolve(parent_size, resolve)
                .maybe_add(adjust),
        ),
    };
    let rtl = s.direction == taffy::Direction::Rtl;
    let bar_left = if rtl { bar.width } else { 0.0 };
    let width = match known
        .width
        .or(size.width.maybe_clamp(min.width, max.width))
    {
        Some(w) => w,
        None => {
            let w = match inputs.available_space.width {
                AvailableSpace::Definite(av) => {
                    let lo = intrinsic(t, n, &p, inputs, AvailableSpace::MinContent, ih);
                    let hi = intrinsic(t, n, &p, inputs, AvailableSpace::MaxContent, ih);
                    hi.min(av.max(lo))
                }
                mode => intrinsic(t, n, &p, inputs, mode, ih),
            };
            w.maybe_clamp(min.width, max.width)
        }
    }
    .max(ih);
    if run_mode == RunMode::ComputeSize {
        if let Some(h) = known.height {
            return LayoutOutput::from_outer_size(Size { width, height: h });
        }
        if axis == RequestedAxis::Horizontal {
            return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
        }
    }
    let perform = run_mode == RunMode::PerformLayout;
    // Фрагменты прошлой раскладки.
    let old = t.nodes[n]
        .multicol
        .as_mut()
        .map(|m| std::mem::take(&mut m.fragmented))
        .unwrap_or_default();
    for c in old {
        t.nodes[c].fragments.clear();
    }

    // Колонки (`ColumnLayoutAlgorithm::Layout`).
    let avail = lu((width - ih).max(0.0));
    let count = p.used_count(avail);
    let within = p.gaps(avail, count - 1);
    let until = p.gaps(avail, count);
    let combined = (avail - within).clamp_negative_to_zero();
    let cw = combined / count;
    let stride = combined + until;
    let flow_w = cw.to_f32() + ih;
    let offsets = |k: usize| {
        let mut d = Diffuser::new(stride, count);
        let mut x = vec![L::ZERO];
        for i in 1..k.max(1) {
            x.push(x[i - 1] + d.next());
            if i as i32 % count == 0 {
                d = Diffuser::new(stride, count);
            }
        }
        x
    };

    // Предел высоты содержимого (`ConstrainColumnBlockSize`).
    let extent = known.height.or(size.height);
    let limit = match (max.height, extent) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
    .map(|m| m.maybe_max(min.height))
    .map(|m| lu(m - iv));
    // Определённая высота контейнера (`remaining_content_block_size_`): только `height`.
    let definite = extent.is_some();

    let kids = t.nodes[n].children.clone();
    let mut parts = Vec::new();
    if t.nodes[n].ifc {
        parts.push(Part::Row(kids));
    } else {
        let mut row = Vec::new();
        for c in kids {
            if spanner(t, c) {
                if !row.is_empty() {
                    parts.push(Part::Row(std::mem::take(&mut row)));
                }
                parts.push(Part::Spanner(c));
            } else {
                row.push(c);
            }
        }
        if !row.is_empty() {
            parts.push(Part::Row(row));
        }
    }

    let ct = lu(inset.top);
    let mut cursor = ct;
    let mut strut = 0.0f32;
    let mut after_spanner = false;
    let mut overflow = Rect::ZERO;
    let mut candidates = taffy::OofCandidates::NONE;
    let (mut first_baseline, mut last_baseline) = (None, None);
    let mut fragmented = Vec::new();
    let last = parts.len().saturating_sub(1);
    for (i, part) in parts.into_iter().enumerate() {
        match part {
            Part::Row(kids) => {
                let ifc = t.nodes[n].ifc;
                let mut out = flow(t, n, (!ifc).then(|| kids.clone()), flow_w, inputs);
                let mut fl = Flow::default();
                let content: Vec<usize> = kids.iter().copied().filter(|&c| in_flow(t, c)).collect();
                if ifc {
                    line_breaks(t, n, -ct, false, &mut fl);
                } else {
                    block_breaks(t, &kids, -ct, false, true, false, &mut fl);
                }
                fl.breaks.sort_by_key(|b| b.pos);
                let border_top = |c: usize| lu(t.nodes[c].layout.location.y) - ct;
                let bottom = |c: usize| {
                    let l = &t.nodes[c].layout;
                    lu(l.location.y + l.size.height) - ct
                };
                // После `column-span: all` поле первого бокса усекается.
                let start = match content.first() {
                    Some(&c) if after_spanner && !ifc => border_top(c),
                    _ => L::ZERO,
                };
                // Конец потока с замыкающим полем — для начальной высоты: в пробном проходе
                // `HasKnownFragmentainerBlockSize()` ложно, поле не усекается.
                let flow_end = lu(out.size.height - iv);
                // Конец без поля — для нарезки: у колонки известной высоты поле усекается
                // (`AdjustedMarginAfterFinalChildFragment`). Плавающие ниже потока остаются.
                let end = match content.last() {
                    Some(&c) if !ifc => {
                        // Запас в 1/64 — на округление слагаемых до `LayoutUnit`.
                        if flow_end > bottom(c) + end_strut(t, c) + L::from_raw(1) {
                            flow_end
                        } else {
                            floats_end(t, &kids, -ct, bottom(c))
                        }
                    }
                    _ => flow_end,
                };
                let row_top = cursor + lu(strut.max(0.0));
                let row_limit = limit.map(|m| m - (row_top - ct));
                // `column-fill: auto` (`column_layout_algorithm.cc:1118`: ряд перед
                // `column-span: all` балансируется всегда): только у ряда без spanner после него.
                // При заданной `height` ряд заполняет остаток высоты; иначе колонка — самый
                // высокий участок между принудительными разрывами, не выше предела
                // (`ConstrainColumnBlockSize`, `max-height`).
                let h = if p.fill_auto && i == last {
                    match (definite, row_limit) {
                        (true, Some(m)) => m.clamp_negative_to_zero(),
                        _ => {
                            let h = tallest_run(&fl.breaks, start, flow_end, count, fl.unbreakable);
                            row_limit.map_or(h, |m| h.min(m.clamp_negative_to_zero()))
                        }
                    }
                } else {
                    balance(&fl.breaks, start, end, flow_end, count, fl.unbreakable, row_limit)
                };
                let f = fill(&fl.breaks, start, end, h);
                let x = offsets(f.starts.len());
                let shift: Vec<(L, L)> = f
                    .starts
                    .iter()
                    .zip(&x)
                    .map(|(&s, &x)| {
                        let dx = if rtl { avail - cw - x } else { x };
                        (dx, row_top - ct - s)
                    })
                    .collect();
                let row = Row {
                    starts: f.starts,
                    shift,
                    h,
                };
                for &(dx, _) in &row.shift {
                    let r = Rect {
                        left: inset.left + bar_left + dx.to_f32(),
                        right: inset.left + bar_left + (dx + cw).to_f32(),
                        top: row_top.to_f32(),
                        bottom: (row_top + h).to_f32(),
                    };
                    overflow = unite(overflow, r);
                }
                let at = |b: Option<f32>| {
                    b.map(|b| {
                        let k = row.at(lu(b) - ct);
                        b + row.shift[k].1.to_f32()
                    })
                };
                if first_baseline.is_none() {
                    first_baseline = at(out.baselines.first);
                }
                last_baseline = at(out.baselines.last).or(last_baseline);
                out.oof_candidates.translate(Point {
                    x: 0.0,
                    y: row.shift[0].1.to_f32(),
                });
                candidates.append(&mut out.oof_candidates);
                if perform {
                    if ifc {
                        shift_inline(t, n, -ct, (L::ZERO, L::ZERO), &row);
                    } else {
                        let in_flow: Vec<_> =
                            kids.iter().copied().filter(|&c| !t.is_out_of_flow(c)).collect();
                        for c in in_flow {
                            let y = lu(t.nodes[c].layout.location.y) - ct;
                            place(t, c, y, (L::ZERO, L::ZERO), &row, &mut fragmented);
                        }
                    }
                }
                cursor = row_top + h;
                strut = 0.0;
                after_spanner = false;
            }
            Part::Spanner(c) => {
                let mut out = flow(t, n, Some(vec![c]), width, inputs);
                let l = t.nodes[c].layout;
                let top = cursor.to_f32() + collapse(strut, l.margin.top);
                let dy = top - l.location.y;
                t.nodes[c].layout.location.y = top;
                out.oof_candidates.translate(Point { x: 0.0, y: dy });
                candidates.append(&mut out.oof_candidates);
                if first_baseline.is_none() {
                    first_baseline = out.baselines.first.map(|b| b + dy);
                }
                last_baseline = out.baselines.last.map(|b| b + dy).or(last_baseline);
                overflow = unite(
                    overflow,
                    Rect {
                        left: l.location.x,
                        right: l.location.x + l.size.width,
                        top,
                        bottom: top + l.size.height,
                    },
                );
                cursor = lu(top + l.size.height);
                strut = l.margin.bottom;
                after_spanner = true;
            }
        }
    }
    let content_h = (cursor - ct).to_f32() + strut.max(0.0);
    let height = extent
        .unwrap_or(content_h + iv)
        .maybe_clamp(min.height, max.height)
        .max(iv);
    if let Some(m) = t.nodes[n].multicol.as_mut() {
        m.fragmented = fragmented;
    }
    if !perform {
        // Замер раскладывал поток без нарезки поверх прошлой раскладки потомков: запомненная
        // раскладка контейнера и его предков им больше не соответствует.
        t.cache_clear(NodeId::from(n));
        t.count_perform(n);
    }
    LayoutOutput {
        size: Size { width, height },
        scrollable_overflow_rect: overflow,
        baselines: taffy::Baselines {
            first: first_baseline,
            last: last_baseline,
        },
        top_margin: CollapsibleMarginSet::ZERO,
        bottom_margin: CollapsibleMarginSet::ZERO,
        margins_can_collapse_through: false,
        oof_candidates: candidates,
        oof_positioning_area: Some(OofPositioningArea {
            size: Size {
                width: width - border.left - border.right - bar.width,
                height: height - border.top - border.bottom - bar.height,
            },
            offset: Point {
                x: border.left + bar_left,
                y: border.top,
            },
        }),
    }
}

fn unite(a: Rect<f32>, b: Rect<f32>) -> Rect<f32> {
    if a == Rect::ZERO {
        return b;
    }
    Rect {
        left: a.left.min(b.left),
        right: a.right.max(b.right),
        top: a.top.min(b.top),
        bottom: a.bottom.max(b.bottom),
    }
}

fn shift_location(l: &mut Layout, d: (L, L)) {
    l.location.x = (lu(l.location.x) + d.0).to_f32();
    l.location.y = (lu(l.location.y) + d.1).to_f32();
}

/// Поставить бокс `c` (рамка в потоке на `p`, к нему уже применён сдвиг `applied`) в его
/// колонку; пересекающий разрыв — фрагменты по колонкам (`FinishFragmentation`: не последний
/// фрагмент занимает колонку до конца) и потомки по своим колонкам.
fn place<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    c: usize,
    p: L,
    applied: (L, L),
    row: &Row,
    fragmented: &mut Vec<usize>,
) {
    let size = t.nodes[c].layout.size;
    let h = lu(size.height);
    let k0 = row.at(p);
    let k1 = if h > L::ZERO {
        row.ending(p + h).max(k0)
    } else {
        k0
    };
    let s0 = row.shift[k0];
    shift_location(&mut t.nodes[c].layout, (s0.0 - applied.0, s0.1 - applied.1));
    if k1 == k0 {
        return;
    }
    let mut frags = Vec::new();
    for k in k0..=k1 {
        let top = p.max(row.starts[k]);
        let bottom = if k == k1 {
            p + h
        } else {
            row.starts[k] + row.h
        };
        frags.push(PhysicalRect {
            offset: PhysicalOffset {
                left: row.shift[k].0 - s0.0,
                top: top - row.starts[k] - p + row.starts[k0],
            },
            size: PhysicalSize {
                width: lu(size.width),
                height: (bottom - top).clamp_negative_to_zero(),
            },
        });
    }
    t.nodes[c].fragments = frags;
    fragmented.push(c);
    // Потомки сдвинуты мимо раскладки бокса: кэш его раскладки больше не верен.
    t.cache_clear(NodeId::from(c));
    if t.nodes[c].ifc {
        shift_inline(t, c, p, s0, row);
        return;
    }
    let kids = t.nodes[c].children.clone();
    for k in kids {
        if t.is_out_of_flow(k) {
            continue;
        }
        let y = p + lu(t.nodes[k].layout.location.y);
        place(t, k, y, s0, row, fragmented);
    }
}

/// Сдвинуть строчное содержимое корня `root` (рамка в потоке на `p`, сдвиг `applied` уже
/// применён) по колонкам его строк: фрагменты строчных боксов и текста — по середине,
/// отрезки текста — по базовой линии, атомарные и плавающие — по середине рамки.
fn shift_inline<T: LayoutTree>(t: &mut BoxTree<'_, T>, root: usize, p: L, applied: (L, L), row: &Row) {
    let delta = |y: L| {
        let s = row.shift[row.at(p + y)];
        (s.0 - applied.0, s.1 - applied.1)
    };
    let mut stack = t.nodes[root].children.clone();
    while let Some(c) = stack.pop() {
        let inline_box = match t.nodes[c].kind {
            Kind::Text { .. } | Kind::Break { .. } => true,
            Kind::Element { inline_box, .. } => inline_box,
            Kind::Anonymous { .. } | Kind::View => false,
        };
        if !inline_box {
            if t.is_out_of_flow(c) {
                continue;
            }
            let l = &t.nodes[c].layout;
            let d = delta(lu(l.location.y + l.size.height / 2.0));
            shift_location(&mut t.nodes[c].layout, d);
            continue;
        }
        let mut frags = std::mem::take(&mut t.nodes[c].fragments);
        for f in &mut frags {
            let d = delta(f.offset.top + f.size.height / 2);
            f.offset.left += d.0;
            f.offset.top += d.1;
        }
        t.nodes[c].fragments = frags;
        if let Some(nr) = t.runs.get_mut(&c) {
            for r in &mut nr.runs {
                let s = row.shift[row.at(p + r.baseline)];
                r.x += s.0 - applied.0;
                r.baseline += s.1 - applied.1;
            }
        }
        stack.extend(t.nodes[c].children.iter().copied());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(count: i32, width: i32, gap: f32) -> Params {
        Params {
            count: (count > 0).then_some(count),
            width: (width > 0).then_some(width as f32),
            gap: Gap::Len(Lp::Px(gap)),
            fill_auto: false,
        }
    }

    /// `LengthUtilsTest.TestColumnWidthAndCount` (length_utils_test.cc).
    #[test]
    fn used_column_count() {
        let cases = [
            (3, 0, 100, 0, 300),
            (2, 0, 101, 0, 300),
            (1, 0, 151, 0, 300),
            (1, 0, 1000, 0, 300),
            (3, 0, 100, 10, 320),
            (2, 0, 101, 10, 310),
            (1, 0, 151, 10, 300),
            (1, 0, 1000, 10, 300),
            (4, 4, 0, 0, 500),
            (4, 4, 100, 0, 500),
            (5, 6, 100, 0, 500),
            (5, 0, 100, 0, 500),
            (4, 4, 0, 10, 530),
            (4, 4, 100, 10, 530),
            (5, 6, 100, 10, 540),
            (5, 0, 100, 10, 540),
            (3, 3, 0, 10, 10),
        ];
        for (want, count, width, gap, avail) in cases {
            let p = params(count, width, gap as f32);
            assert_eq!(
                p.used_count(L::from_int(avail)),
                want,
                "{count} {width} {gap} {avail}"
            );
        }
    }

    #[test]
    fn diffuser_spreads_remainder() {
        let mut d = Diffuser::new(L::from_raw(10), 4);
        let steps: Vec<i32> = (0..4).map(|_| d.next().raw()).collect();
        assert_eq!(steps.iter().sum::<i32>(), 10);
        assert_eq!(steps, vec![3, 2, 3, 2]);
    }

    fn brk(pos: f32, end: f32, appeal: u8, forced: bool) -> Break {
        Break {
            pos: L::from_f32(pos),
            end: L::from_f32(end),
            appeal,
            forced,
            hi: None,
            next_end: None,
            margin: L::ZERO,
        }
    }

    /// Семь неделимых блоков по 60 px с полем 6 px в четырёх колонках: начальная высота
    /// 462 / 4 = 115.5 даёт семь колонок, нехватка 10.5 — высота 126 и четыре колонки.
    #[test]
    fn balance_grows_by_shortage() {
        let breaks: Vec<Break> = (1..7)
            .map(|i| brk(66.0 * i as f32, 66.0 * i as f32 - 6.0, PERFECT, false))
            .collect();
        let end = L::from_int(462);
        let h = balance(&breaks, L::ZERO, end, end, 4, L::from_int(60), None);
        assert_eq!(h, L::from_int(126));
        let f = fill(&breaks, L::ZERO, end, h);
        assert_eq!(f.starts, [0, 132, 264, 396].map(L::from_int).to_vec());
    }

    /// Принудительный разрыв начинает колонку; высота — по самому высокому участку.
    #[test]
    fn forced_break_splits_runs() {
        let breaks = [brk(20.0, 20.0, PERFECT, true), brk(40.0, 40.0, PERFECT, false)];
        let end = L::from_int(100);
        assert_eq!(
            initial_height(&breaks, L::ZERO, end, 2, L::ZERO),
            L::from_int(80)
        );
        let f = fill(&breaks, L::ZERO, end, L::from_int(80));
        assert_eq!(f.starts, [0, 20].map(L::from_int).to_vec());
        assert_eq!(f.forced, 1);
    }

    /// Нежелательный разрыв (сироты/вдовы) уступает идеальному в той же колонке.
    #[test]
    fn prefers_perfect_break() {
        let breaks = [
            brk(20.0, 20.0, VIOLATING_ORPHANS_WIDOWS, false),
            brk(40.0, 40.0, PERFECT, false),
            brk(60.0, 60.0, VIOLATING_ORPHANS_WIDOWS, false),
        ];
        let f = fill(&breaks, L::ZERO, L::from_int(80), L::from_int(70));
        assert_eq!(f.starts, [0, 40].map(L::from_int).to_vec());
        assert!(!f.violating);
    }

    /// Блок 0..60 без детей: колонка кончается ровно на пределе внутри него.
    #[test]
    fn range_break_cuts_at_limit() {
        let breaks = [Break {
            pos: L::ZERO,
            end: L::ZERO,
            appeal: PERFECT,
            forced: false,
            hi: Some(L::from_int(60)),
            next_end: None,
            margin: L::ZERO,
        }];
        let end = L::from_int(60);
        assert_eq!(balance(&breaks, L::ZERO, end, end, 2, L::ZERO, None), L::from_int(30));
        let f = fill(&breaks, L::ZERO, end, L::from_int(30));
        assert_eq!(f.starts, [0, 30].map(L::from_int).to_vec());
        assert!(!f.violating);
    }

    fn line_brk(pos: f32, appeal: u8, next_end: Option<f32>) -> Break {
        Break {
            next_end: next_end.map(L::from_f32),
            ..brk(pos, pos, appeal, false)
        }
    }

    /// Строка 20, поле 8, `orphans: 2; widows: 2`: p из 3 строк и Final p (68..88) в трёх
    /// колонках. Разрыв после 2 строк идеален, когда третья переполняет колонку.
    #[test]
    fn widows_shortage_is_perfect_when_next_line_overflows() {
        let breaks = [
            line_brk(20.0, VIOLATING_ORPHANS_WIDOWS, None),
            line_brk(40.0, VIOLATING_ORPHANS_WIDOWS, Some(60.0)),
            brk(68.0, 60.0, PERFECT, false),
        ];
        let end = L::from_int(88);
        let h = balance(&breaks, L::ZERO, end, end, 3, L::ZERO, None);
        assert_eq!(h, L::from_int(40));
        let f = fill(&breaks, L::ZERO, end, h);
        assert_eq!(f.starts, [0, 40, 68].map(L::from_int).to_vec());
        assert!(!f.violating);
    }

    /// 5 строк по 20, `orphans: 2; widows: 4`, в колонку влезают 3: переполняет последняя строка,
    /// поэтому разрыв после 2 строк идеален и колонка не растёт.
    #[test]
    fn widows_shortage_is_perfect_when_last_line_overflows() {
        let breaks = [
            line_brk(20.0, VIOLATING_ORPHANS_WIDOWS, None),
            line_brk(40.0, VIOLATING_ORPHANS_WIDOWS, Some(100.0)),
            line_brk(60.0, VIOLATING_ORPHANS_WIDOWS, None),
            line_brk(80.0, VIOLATING_ORPHANS_WIDOWS, None),
        ];
        let f = fill(&breaks, L::ZERO, L::from_int(100), L::from_int(70));
        assert_eq!(f.starts, [0, 40].map(L::from_int).to_vec());
        assert!(!f.violating);
    }

    /// Нехватка widows, но следующая строка влезает: разрыв остаётся нарушением.
    #[test]
    fn widows_shortage_violates_when_next_line_fits() {
        let breaks = [line_brk(40.0, VIOLATING_ORPHANS_WIDOWS, Some(60.0))];
        let f = fill(&breaks, L::ZERO, L::from_int(100), L::from_int(70));
        assert_eq!(f.starts, [0, 40].map(L::from_int).to_vec());
        assert!(f.violating);
    }

    /// Нехватка orphans (p из 2 строк, колонка 30): разрыв после 1 строки — нарушение.
    #[test]
    fn orphans_shortage_violates() {
        let breaks = [line_brk(20.0, VIOLATING_ORPHANS_WIDOWS, None)];
        let f = fill(&breaks, L::ZERO, L::from_int(40), L::from_int(30));
        assert!(f.violating);
    }

    /// Четыре строки, колонка 60: колонка кончается после 2 строк (`k - widows`), не после 3.
    #[test]
    fn four_lines_break_after_two() {
        let breaks = [
            line_brk(20.0, VIOLATING_ORPHANS_WIDOWS, None),
            brk(40.0, 40.0, PERFECT, false),
            line_brk(60.0, VIOLATING_ORPHANS_WIDOWS, None),
        ];
        let f = fill(&breaks, L::ZERO, L::from_int(80), L::from_int(60));
        assert_eq!(f.starts, [0, 40].map(L::from_int).to_vec());
        assert!(!f.violating);
    }
}
