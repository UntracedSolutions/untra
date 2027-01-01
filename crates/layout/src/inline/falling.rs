//! Разрыв текста, в котором есть знаки шириной меньше нуля (`letter-spacing` меньше минус ширины
//! знака, `word-spacing` — пробела). Позиции знаков такого текста не возрастают, и место разрыва
//! у Blink определяет не ширина строки, а двоичный поиск по позициям (`ShapingLineBreaker::ShapeLine`,
//! `ShapeResult::CachedOffsetForPosition`, shape_result.cc:2328; о порядке позиций — :2191).
//! Поэтому текстовый элемент разбирается целиком, как `LineBreaker::BreakText` (line_breaker.cc:1618)
//! и `HandleOverflow` (:4094). Прочий текст сюда не попадает: у него ответы совпадают.

use super::*;

/// Замеры текстовых элементов строки для [`next_line`].
pub(super) trait Runs {
    /// Ширина отрезков `a..=b` одним замером, не меньше нуля.
    fn width(&self, a: usize, b: usize) -> LayoutUnit;
    /// Текстовый элемент отрезка `i`, если в нём есть знаки шириной меньше нуля.
    fn falling(&self, i: usize) -> Option<Rc<Falling>>;
    /// Позиция знака `c` текста контекста от начала элемента (`CachedPositionForOffset`).
    fn position(&self, f: &Falling, c: usize) -> LayoutUnit;
    /// Текст отрезка `k` рвётся при переполнении где угодно (`break_anywhere_if_overflow_`).
    fn anywhere(&self, k: usize, min: bool) -> bool;
}

/// Текстовый элемент (`InlineItem`) со знаками шириной меньше нуля.
pub(super) struct Falling {
    /// Первый и последний отрезки.
    first: usize,
    last: usize,
    /// Начало в тексте контекста.
    start: usize,
    /// Номер знака от `start` у каждого кода UTF-16: поиск Blink делит пополам их, а не знаки.
    units: Vec<u32>,
    /// Опорные знаки и их позиции без округления: прочие меряются от ближайшей, а не от начала
    /// элемента. Вверх до 1/64 px округляется готовая позиция (`ComputePositionData`).
    anchors: Vec<(usize, f32)>,
    /// Ширина элемента; бывает меньше нуля.
    width: LayoutUnit,
}

/// Память контекста: элементы, о которых спрашивали, — диапазон отрезков и ответ.
pub(super) type Memo = RefCell<Vec<(std::ops::Range<usize>, Option<Rc<Falling>>)>>;

/// Опорные позиции — у пробелов не чаще чем через `ANCHOR` знаков, в слове — через `FAR`.
const ANCHOR: usize = 64;
const FAR: usize = 256;

pub(super) struct Measured<'r, 'a, T> {
    pub tree: &'r BoxTree<'a, T>,
    pub p: &'r Prepared,
}

impl<T: LayoutTree> Measured<'_, '_, T> {
    fn range(&self, i: usize, start: usize, end: usize) -> f32 {
        self.tree.range_advance(self.p.pieces[i].node, &self.p.text, start, end, self.p.keeps_spaces)
    }

    fn build(&self, first: usize, last: usize) -> Option<Rc<Falling>> {
        let pieces = &self.p.pieces;
        let (start, end) = (pieces[first].start, pieces[last].end);
        let text = &self.p.text[start..end];
        let distinct: std::collections::BTreeSet<char> = text.iter().copied().collect();
        let negative = |c: char| self.tree.text_width(pieces[first].node, c.encode_utf8(&mut [0; 4])) < ZERO;
        if !distinct.into_iter().any(negative) {
            return None;
        }
        let mut anchors = vec![(start, 0.0)];
        for pc in &pieces[first + 1..=last] {
            let &(at, x) = anchors.last().expect("первая опорная позиция");
            let far = pc.start - at;
            if far >= FAR || far >= ANCHOR && pc.kind == P::Space {
                anchors.push((pc.start, x + self.range(first, at, pc.start)));
            }
        }
        let &(at, x) = anchors.last().expect("первая опорная позиция");
        let units = text.iter().enumerate();
        Some(Rc::new(Falling {
            first,
            last,
            start,
            units: units.flat_map(|(k, c)| std::iter::repeat_n(k as u32, c.len_utf16())).collect(),
            width: LayoutUnit::from_f32_ceil(x + self.range(first, at, end)),
            anchors,
        }))
    }
}

impl<T: LayoutTree> Runs for Measured<'_, '_, T> {
    fn width(&self, a: usize, b: usize) -> LayoutUnit {
        self.tree.run_width(self.p, a, b)
    }

    fn falling(&self, i: usize) -> Option<Rc<Falling>> {
        let pieces = &self.p.pieces;
        if !pieces[i].tight {
            return None;
        }
        if let Some((_, f)) = self.p.falling.borrow().iter().find(|(r, _)| r.contains(&i)) {
            return f.clone();
        }
        let (mut first, mut last) = (i, i);
        while continues(pieces, first) {
            first -= 1;
        }
        while last + 1 < pieces.len() && continues(pieces, last + 1) {
            last += 1;
        }
        let f = self.build(first, last);
        self.p.falling.borrow_mut().push((first..last + 1, f.clone()));
        f
    }

    fn position(&self, f: &Falling, mut c: usize) -> LayoutUnit {
        // У знака без своего глифа — позиция начала кластера.
        while c > f.start && !grapheme_boundary(self.p.text[c - 1], self.p.text[c]) {
            c -= 1;
        }
        let (at, x) = f.anchors[f.anchors.partition_point(|a| a.0 <= c) - 1];
        LayoutUnit::from_f32_ceil(if at == c { x } else { x + self.range(f.first, at, c) })
    }

    fn anywhere(&self, k: usize, min: bool) -> bool {
        let pc = &self.p.pieces[k];
        pc.flags.wrap && Emergency::of(self.tree.cs(pc.node)).usable(min)
    }
}

/// Где разорван элемент (`InlineItemResult` после `BreakText`).
#[derive(Clone, Copy)]
struct Cut {
    /// Отрезок, перед которым разрыв; за последним — элемент вошёл целиком.
    end: usize,
    /// Конец в тексте без висячих пробелов.
    stop: usize,
    /// Ширина с дефисом.
    width: LayoutUnit,
    /// Возможности разрыва до предела не нашлось (`Result::is_overflow`): короче не сделать.
    overflow: bool,
}

/// Элемент, вошедший в строку целиком: с отрезка `i` от `x0`.
pub(super) struct Placed {
    f: Rc<Falling>,
    i: usize,
    x0: LayoutUnit,
    cut: Cut,
}

/// Ответ [`LineBreaker::place`].
pub(super) enum Place {
    /// Строка кончается перед отрезком.
    End(usize),
    /// Элемент в строке целиком: следующий отрезок, позиция после него и после его содержимого.
    Whole { next: usize, x: LayoutUnit, content_x: LayoutUnit },
}

/// Строка, в которой есть такие элементы.
pub(super) struct LineBreaker<'l> {
    pub p: &'l [Piece],
    pub runs: &'l dyn Runs,
    /// Первый отрезок строки.
    pub start: usize,
    /// Ширина строки с запасом 1/64 px (`AvailableWidthToFit`, line_breaker.h:312).
    pub limit: LayoutUnit,
    /// Строка для min-content.
    pub min: bool,
    /// Отступ строки.
    pub indent: LayoutUnit,
}

impl LineBreaker<'_> {
    /// Перед отрезком `k` элемента можно разорвать строку; `any` — и между графемами, где это
    /// разрешает `overflow-wrap` (`override_break_anywhere_`).
    fn usable(&self, k: usize, any: bool) -> bool {
        self.p[k].brk || any && self.p[k].emergency.usable(self.min)
    }

    /// Последняя возможность разрыва элемента с отрезка `i` не дальше знака `c`.
    fn previous(&self, f: &Falling, i: usize, c: usize, any: bool) -> Option<usize> {
        (i + 1..=f.last).rev().find(|&k| self.p[k].start <= c && self.usable(k, any))
    }

    /// Первая возможность не ближе знака `c`; конец элемента, если её нет.
    fn next(&self, f: &Falling, i: usize, c: usize, any: bool) -> usize {
        (i + 1..=f.last).find(|&k| self.p[k].start >= c && self.usable(k, any)).unwrap_or(f.last + 1)
    }

    /// `ShapeResult::CachedOffsetForPosition`: знак текста; `None` — за концом элемента.
    fn offset(&self, f: &Falling, x: LayoutUnit) -> Option<usize> {
        if x <= ZERO {
            return Some(f.start);
        }
        if x >= f.width {
            return None;
        }
        let char_at = |u: usize| f.start + f.units[u] as usize;
        let at = |u: usize| self.runs.position(f, char_at(u));
        let (mut low, mut high) = (0, f.units.len());
        while low < high {
            let mid = low + (high - 1 - low) / 2;
            let here = at(mid);
            if here <= x && (mid + 1 == f.units.len() || at(mid + 1) > x) {
                return Some(char_at(mid));
            }
            if x < here {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        Some(f.start)
    }

    /// `ShapingLineBreaker::ShapeLine`: отрезок, перед которым разрыв, и переполнение.
    fn shape_line(&self, f: &Falling, i: usize, avail: LayoutUnit, any: bool) -> (usize, bool) {
        let p = self.p;
        let start = p[i].start;
        let avail = avail.clamp_negative_to_zero();
        if start == f.start && avail >= f.width {
            return (f.last + 1, false);
        }
        let end = self.runs.position(f, start) + avail;
        let Some(c) = self.offset(f, end) else {
            return (f.last + 1, false);
        };
        let c = c.max(start);
        let at = (i..=f.last).rfind(|&k| p[k].start <= c).unwrap_or(i);
        let next = || self.next(f, i, c.max(start + 1), any);
        if p[at].kind == P::Space && p[at].flags.collapse != WhiteSpace::BreakSpaces {
            // Пробелы перед следующей возможностью начинаются не позже предела — висят.
            let k = next();
            if p[k - 1].kind == P::Space && p[k - 1].start <= c {
                return (k, false);
            }
            return self.previous(f, i, c, any).map_or((k, true), |k| (k, false));
        }
        self.previous(f, i, c, any).map_or_else(|| (next(), true), |k| (k, false))
    }

    /// `LineBreaker::BreakText`: `fit` — место с дефисом.
    fn break_text(&self, f: &Falling, i: usize, mut avail: LayoutUnit, fit: LayoutUnit, any: bool) -> Cut {
        let p = self.p;
        if !p[i].flags.wrap {
            let width = self.runs.width(i, f.last);
            return Cut { end: f.last + 1, stop: p[f.last].end, width, overflow: true };
        }
        loop {
            let (end, overflow) = self.shape_line(f, i, avail, any);
            // Весь остаток — с пробелами в конце: за элементом строка может продолжаться.
            let mut last = end - 1;
            if end <= f.last {
                while last > i && p[last].kind == P::Space && p[last].soft() {
                    last -= 1;
                }
                if p[last].kind == P::Space {
                    last = end - 1;
                }
            }
            let width = self.runs.width(i, last);
            let hyphen = p[last].hyphen;
            if hyphen > ZERO && !overflow && width <= avail && hyphen > fit - width {
                avail -= hyphen;
                continue;
            }
            return Cut { end, stop: p[last].end, width: width + hyphen, overflow };
        }
    }

    /// Укоротить элемент, после которого строка переполнена (`HandleOverflow`, line_breaker.cc:4147).
    fn shorten(&self, f: &Falling, i: usize, x0: LayoutUnit, cut: Cut, any: bool) -> Option<usize> {
        let avail = self.limit - x0;
        if cut.overflow || avail <= ZERO {
            return None;
        }
        let less = cut.width - LayoutUnit::from_int(1);
        if less <= ZERO {
            // `BreakTextAtPreviousBreakOpportunity`: ширина уже нулевая, место не проверяется.
            return self.previous(f, i, cut.stop - 1, any);
        }
        let new = self.break_text(f, i, avail.min(less), avail, any);
        (new.width <= avail && new.stop < cut.stop && new.end <= f.last).then_some(new.end)
    }

    /// После закрывающего тега перед схлопываемым пробелом, с которого начинается элемент, строку
    /// можно разорвать (`HandleCloseTag`).
    pub(super) fn after_close(&self, f: &Falling, i: usize) -> bool {
        let p = self.p;
        let text = |q: &&Piece| matches!(q.kind, P::Word | P::Space);
        i > 0
            && i < f.last
            && p[i].collapsible_space()
            && p[i - 1].kind == P::Close
            && p[..i].iter().rev().find(text).is_some_and(|q| q.flags.wrap)
    }

    /// Строка переполнена до элемента, который начинается с пробелов: они остаются в ней, и за ними
    /// она кончается (`HandleText`, line_breaker.cc:1364). После переполнившего текста — только если
    /// он рвётся где угодно, в том числе перед пробелом (`kBreakCharacter`); иначе строка ждёт
    /// первой возможности разрыва (`kOverflow`). При `break-spaces` висячих пробелов нет: после
    /// атомарного бокса строка кончается перед ними (`HandleOverflow`).
    fn trailing(&self, f: &Falling, i: usize) -> Option<usize> {
        let p = self.p;
        let tag = |k: &usize| !matches!(p[*k].kind, P::Open | P::Close | P::Float | P::Oof | P::Control);
        if i == f.last || p[i].kind != P::Space || !p[i].flags.wrap {
            return None;
        }
        let k = (self.start..i).rev().find(tag)?;
        let atom = !matches!(p[k].kind, P::Word | P::Space);
        if p[i].soft() {
            (atom || self.runs.anywhere(k, false)).then_some(i + 1)
        } else {
            atom.then_some(i)
        }
    }

    /// Элемент `f` с отрезка `i` от `x0`; `earlier` — разрыв раньше него ([`LineBreaker::rewind`]).
    pub(super) fn place(
        &self,
        f: Rc<Falling>,
        i: usize,
        x0: LayoutUnit,
        placed: &mut Vec<Placed>,
        earlier: &dyn Fn(&[Placed], bool) -> Option<usize>,
    ) -> Place {
        let avail = self.limit - x0;
        if (self.min || avail < ZERO) && self.after_close(&f, i) {
            return Place::End(i + 1);
        }
        if !self.min && avail < ZERO && let Some(k) = self.trailing(&f, i) {
            return Place::End(k);
        }
        if self.min && self.p[i].flags.wrap && (self.indent > ZERO || self.indent == ZERO && x0 >= ZERO) {
            // `HandleTextForFastMinContent`: строка — одно слово.
            let k = self.next(&f, i, self.p[i].start + 1, true);
            if k <= f.last {
                return Place::End(k);
            }
        }
        // Строка min-content переполнена с начала (`kOverflow`, line_breaker.cc:1029) и к прежним
        // возможностям разрыва не возвращается; `anywhere` действует в ней сразу (:4636).
        let mut cut = self.break_text(&f, i, avail, avail, self.min);
        // Текст, который рвётся где угодно, при переполнении сразу повторяется с такими разрывами,
        // даже если его ширина обрезана до нуля (`SetNoResultIfOverflow`).
        let retry = cut.overflow && (i + 1..=f.last).any(|k| self.p[k].emergency.usable(false));
        if !self.min && (cut.width > avail || retry) {
            if let Some(k) = self.shorten(&f, i, x0, cut, false).or_else(|| earlier(placed, false)) {
                return Place::End(k);
            }
            let any = self.break_text(&f, i, avail, avail, true);
            if any.width <= avail {
                cut = any;
            } else {
                if let Some(k) = self.shorten(&f, i, x0, any, true).or_else(|| earlier(placed, true)) {
                    return Place::End(k);
                }
                if (i + 1..=f.last).any(|k| self.p[k].emergency.usable(self.min)) {
                    cut = any;
                }
            }
        }
        if cut.end <= f.last {
            return Place::End(cut.end);
        }
        let content = (i..=f.last).rfind(|&k| !self.p[k].soft());
        let x = x0 + cut.width;
        let content_x = match content {
            // Пробелы в конце бывают шириной меньше нуля: место в строке — после них (`position_`).
            Some(k) if k < f.last => x.min(x0 + self.runs.width(i, k)),
            Some(_) => x,
            None => x0,
        };
        let next = f.last + 1;
        placed.push(Placed { f, i, x0, cut });
        Place::Whole { next, x, content_x }
    }

    /// Разрыв до переполнения в строке с такими элементами: от конца — после элемента (`after`:
    /// последняя возможность между отрезками `from..to`), затем внутри него.
    pub(super) fn rewind(
        &self,
        placed: &[Placed],
        any: bool,
        after: &dyn Fn(usize, usize) -> Option<usize>,
    ) -> Option<usize> {
        let mut to = self.p.len() + 1;
        for e in placed.iter().rev() {
            let found = after(e.f.last + 1, to).or_else(|| self.shorten(&e.f, e.i, e.x0, e.cut, any));
            if found.is_some() {
                return found;
            }
            // Возможность перед `e.i + 1` — после закрывающего тега ([`LineBreaker::after_close`]).
            to = e.i + 2;
        }
        after(0, to)
    }
}
