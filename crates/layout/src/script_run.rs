// Copyright 2015 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/platform/fonts/script_run_iterator.cc).

//! Разрез текста по письменности перед подбором шрифта (Blink `ScriptRunIterator`,
//! platform/fonts/script_run_iterator.cc): `HarfBuzzShaper::Shape` режет текст `RunSegmenter`
//! (shaping/run_segmenter.cc) и каждый отрезок шейпит своим `FontFallbackIterator`. Общие
//! (Common) и унаследованные (Inherited) знаки примыкают к соседнему отрезку, катакана считается
//! хираганой (одна письменность OpenType `kana`), парные скобки получают письменность открывающей.
//! Данные — свойства ICU ([`data`], генератор `crates/layout/gen/script_data.py`).

mod data;

use std::collections::VecDeque;
use std::ops::Range;

use data::{BOPOMOFO, BRACKETS, COMMON, EXTENSIONS, HAN, HIRAGANA, INHERITED, KATAKANA, KATAKANA_OR_HIRAGANA, KEEP_ALL, LATIN, SCRIPTS, UNKNOWN};

/// `UScriptCodeList`: письменности символа, первая — приоритетная.
type Scripts = Vec<u8>;

/// `uscript_getScript`.
fn script(c: char) -> u8 {
    entry(c).map_or(UNKNOWN, |e| e.2)
}

fn entry(c: char) -> Option<&'static (u32, u32, u8, u8)> {
    let c = c as u32;
    let i = SCRIPTS.partition_point(|e| e.1 < c);
    SCRIPTS.get(i).filter(|e| e.0 <= c)
}

/// `uscript_getScriptExtensions`: Script_Extensions по возрастанию номера письменности.
fn extensions(c: char, dst: &mut Scripts) {
    dst.clear();
    match entry(c) {
        Some(&(_, _, sc, 0)) => dst.push(sc),
        Some(&(_, _, _, e)) => dst.extend_from_slice(EXTENSIONS[e as usize]),
        None => dst.push(UNKNOWN),
    }
}

/// `GetScriptForOpenType`: катакана и «катакана или хирагана» — хирагана.
fn script_for_open_type(c: char) -> u8 {
    match script(c) {
        KATAKANA | KATAKANA_OR_HIRAGANA => HIRAGANA,
        s => s,
    }
}

fn is_han_script(script: u8) -> bool {
    matches!(script, HAN | HIRAGANA | BOPOMOFO)
}

/// `FirstHanScript`.
fn first_han_script(list: &[u8]) -> Option<u8> {
    list.iter().copied().find(|&s| is_han_script(s))
}

/// `ICUScriptData::GetScripts`: письменности символа в порядке приоритета.
fn get_scripts(c: char, dst: &mut Scripts) {
    let primary = script_for_open_type(c);
    if primary == HIRAGANA {
        // Вся кана — одна категория, у неё одно расширение — она сама.
        dst.clear();
        dst.push(primary);
        return;
    }
    extensions(c, dst);
    if primary == dst[0] {
        // Одна письменность (общая или унаследованная бывает в расширениях только одна) либо
        // расширения уже начинаются с приоритетной.
        return;
    }
    if primary != INHERITED && primary != COMMON {
        // Не общая и не унаследованная: приоритетную — вперёд, прежнюю первую — на её место.
        match dst[1..].iter().position(|&s| s == primary) {
            None => {
                dst.push(primary);
                let last = dst.len() - 1;
                dst.swap(0, last);
            }
            Some(i) => dst.swap(0, i + 1),
        }
        return;
    }
    if primary == COMMON {
        if dst.len() == 1 {
            // Общая с предпочтительной письменностью: общая остаётся первой.
            dst.insert(0, primary);
            return;
        }
        // Общая не учитывается; предпочтительную из оставшихся — вперёд.
        for i in 1..dst.len() {
            if dst[0] == LATIN || dst[i] < dst[0] {
                dst.swap(0, i);
            }
        }
        return;
    }
    // Унаследованная с другими письменностями: она первой, следующей — приоритетная из остальных.
    dst.push(dst[0]);
    dst[0] = primary;
    for i in 2..dst.len() {
        if dst[1] == LATIN || dst[i] < dst[1] {
            dst.swap(1, i);
        }
    }
}

/// `ScriptData::PairedBracketType`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bracket {
    None,
    Open,
    Close,
}

fn bracket(c: char) -> Option<&'static (u32, u32, bool, bool)> {
    let c = c as u32;
    BRACKETS.binary_search_by_key(&c, |b| b.0).ok().map(|i| &BRACKETS[i])
}

/// `ICUScriptData::GetPairedBracketType`.
fn bracket_type(c: char) -> Bracket {
    match bracket(c) {
        Some(&(_, _, true, _)) => Bracket::Open,
        Some(_) => Bracket::Close,
        None => Bracket::None,
    }
}

/// `ICUScriptData::GetPairedBracket` (`u_getBidiPairedBracket`).
fn paired_bracket(c: char) -> char {
    bracket(c).and_then(|b| char::from_u32(b.1)).unwrap_or(c)
}

/// `FixScriptsByEastAsianWidth`: открывающая скобка из одних общих, но восточноазиатской ширины
/// (W, F, H) получает письменности иероглифов — расширения U+300C LEFT CORNER BRACKET.
fn fix_scripts_by_east_asian_width(c: char, set: &mut Scripts) {
    if set.len() > 1 || set[0] != COMMON {
        return;
    }
    if bracket(c).is_some_and(|b| b.3) {
        extensions('\u{300C}', set);
    }
}

/// `kMaxBrackets`: предел стека скобок.
const MAX_BRACKETS: usize = 32;

/// `BracketRec`.
struct BracketRec {
    ch: char,
    script: u8,
}

/// `ScriptRunIterator`: отрезки текста одной письменности по порядку.
struct ScriptRunIterator<'a> {
    text: &'a str,
    brackets: VecDeque<BracketRec>,
    brackets_fixup_depth: usize,
    current_set: Scripts,
    next_set: Scripts,
    ahead_set: Scripts,
    ahead_character: char,
    /// Байт после `ahead_character`; `len + 1` — последний символ уже выдан.
    ahead_pos: usize,
    common_preferred: u8,
}

impl<'a> ScriptRunIterator<'a> {
    fn new(text: &'a str) -> Self {
        let mut it = ScriptRunIterator {
            text,
            brackets: VecDeque::new(),
            brackets_fixup_depth: 0,
            current_set: Vec::new(),
            next_set: Vec::new(),
            ahead_set: Vec::new(),
            ahead_character: '\0',
            ahead_pos: 0,
            common_preferred: COMMON,
        };
        if let Some(c) = text.chars().next() {
            // Общая в начале: первое слияние берёт письменность первого символа.
            it.current_set.push(COMMON);
            it.ahead_character = c;
            it.ahead_pos = c.len_utf8();
            get_scripts(c, &mut it.ahead_set);
        }
        it
    }

    /// `Consume`: конец следующего отрезка (байт) и его письменность.
    fn consume(&mut self) -> Option<(usize, u8)> {
        if self.current_set.is_empty() {
            return None;
        }
        while let Some((pos, ch)) = self.fetch() {
            let paired_type = bracket_type(ch);
            match paired_type {
                Bracket::Open => self.open_bracket(ch),
                Bracket::Close => self.close_bracket(ch),
                Bracket::None => {}
            }
            if !self.merge_sets() {
                let script = self.resolve_current_script();
                // Открывающая скобка на стыке относится уже к следующему отрезку.
                self.fixup_stack(script, paired_type == Bracket::Open);
                self.current_set.clone_from(&self.next_set);
                return Some((pos, script));
            }
        }
        let script = self.resolve_current_script();
        self.current_set.clear();
        Some((self.text.len(), script))
    }

    fn open_bracket(&mut self, ch: char) {
        if self.brackets.len() == MAX_BRACKETS {
            self.brackets.pop_front();
            if self.brackets_fixup_depth == MAX_BRACKETS {
                self.brackets_fixup_depth -= 1;
            }
        }
        fix_scripts_by_east_asian_width(ch, &mut self.next_set);
        self.brackets.push_back(BracketRec { ch, script: COMMON });
        self.brackets_fixup_depth += 1;
    }

    fn close_bracket(&mut self, ch: char) {
        let target = paired_bracket(ch);
        let Some(depth) = self.brackets.iter().rev().position(|b| b.ch == target) else {
            // Пары нет — стек не трогаем.
            return;
        };
        let mut script = self.brackets[self.brackets.len() - 1 - depth].script;
        // У иероглифических письменностей есть признаки шрифта для подряд идущей пунктуации:
        // закрывающая скобка не рвёт отрезок, если текущий набор допускает другую из них.
        if is_han_script(script)
            && let Some(han) = first_han_script(&self.current_set)
        {
            script = han;
        }
        if script != COMMON {
            self.next_set.clear();
            self.next_set.push(script);
        }
        self.brackets.truncate(self.brackets.len() - depth);
        self.brackets_fixup_depth = self.brackets_fixup_depth.saturating_sub(depth);
    }

    /// `MergeSets`: оставляет в текущем наборе письменности, что есть и в следующем. Наборы не
    /// пересекаются — `false`, текущий не меняется. Приоритетной остаётся текущая приоритетная,
    /// если она есть в следующем, иначе — приоритетная следующего, если она есть в текущем.
    fn merge_sets(&mut self) -> bool {
        if self.next_set.is_empty() || self.current_set.is_empty() {
            return false;
        }
        let mut priority_script = self.current_set[0];
        // Следующий — общий или унаследованный: меняется разве что предпочтительная общих.
        if self.next_set[0] <= INHERITED {
            if self.next_set.len() == 2 && priority_script <= INHERITED && self.common_preferred == COMMON {
                self.common_preferred = self.next_set[1];
            }
            return true;
        }
        // Текущий — общий или унаследованный: берётся следующий набор.
        if priority_script <= INHERITED {
            self.current_set.clone_from(&self.next_set);
            return true;
        }
        let mut have_priority = self.next_set.contains(&priority_script);
        if self.current_set.len() == 1 {
            return have_priority;
        }
        let mut next_from = 0;
        if !have_priority {
            priority_script = self.next_set[0];
            next_from = 1;
            have_priority = self.current_set[1..].contains(&priority_script);
        }
        let mut merged: Scripts = Vec::with_capacity(self.current_set.len());
        if have_priority {
            merged.push(priority_script);
        }
        if next_from < self.next_set.len() {
            let next = &self.next_set[next_from..];
            merged.extend(self.current_set[1..].iter().copied().filter(|s| next.contains(s)));
        }
        if merged.is_empty() {
            return false;
        }
        self.current_set = merged;
        true
    }

    /// `FixupStack`: открывающим скобкам этого отрезка — его письменность (кроме последней,
    /// если она открыла следующий отрезок).
    fn fixup_stack(&mut self, resolved_script: u8, exclude_last: bool) {
        let mut count = self.brackets_fixup_depth.min(self.brackets.len());
        if count == 0 {
            return;
        }
        let mut skip = 0;
        if exclude_last {
            skip = 1;
            count -= 1;
            self.brackets_fixup_depth = 1;
        } else {
            self.brackets_fixup_depth = 0;
        }
        for b in self.brackets.iter_mut().rev().skip(skip).take(count) {
            b.script = resolved_script;
        }
    }

    /// `Fetch`: начало и сам очередной символ; его набор письменностей — в `next_set`.
    fn fetch(&mut self) -> Option<(usize, char)> {
        let len = self.text.len();
        if self.ahead_pos > len {
            return None;
        }
        let pos = self.ahead_pos - self.ahead_character.len_utf8();
        let ch = self.ahead_character;
        std::mem::swap(&mut self.next_set, &mut self.ahead_set);
        if self.ahead_pos == len {
            // Данных больше нет, но последний символ ещё не обработан.
            self.ahead_pos += 1;
            return Some((pos, ch));
        }
        self.fetch_next_character();
        Some((pos, ch))
    }

    /// `FetchNextCharacter`.
    fn fetch_next_character(&mut self) {
        let Some(c) = self.text[self.ahead_pos..].chars().next() else { return };
        self.ahead_character = c;
        self.ahead_pos += c.len_utf8();
        get_scripts(c, &mut self.ahead_set);
        if self.ahead_set[0] == INHERITED && self.ahead_set.len() > 1 {
            if self.next_set[0] == COMMON {
                // Следующий набор — неунаследованная часть этого; сам символ наследует.
                self.next_set.clear();
                self.next_set.extend_from_slice(&self.ahead_set[1..]);
            }
            self.ahead_set.truncate(1);
        }
    }

    /// `ResolveCurrentScript`.
    fn resolve_current_script(&self) -> u8 {
        match self.current_set[0] {
            COMMON => self.common_preferred,
            s => s,
        }
    }
}

/// Отрезки `text` по письменности (байтовые диапазоны по порядку, без пропусков), как их
/// получает `HarfBuzzShaper::Shape` от `RunSegmenter`. Строка из одних символов Latin-1 у Blink
/// 8-битная и не режется (`RunSegmenterRange` целиком, `USCRIPT_LATIN`).
pub(crate) fn script_runs(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if text.chars().all(|c| (c as u32) < 0x100) {
        out.push(0..text.len());
        return out;
    }
    let mut start = 0;
    let mut it = ScriptRunIterator::new(text);
    while let Some((limit, _)) = it.consume() {
        if limit > start {
            out.push(start..limit);
            start = limit;
        }
    }
    out
}

/// Класс `word-break: keep-all` (1 — буква или цифра вне SA, 2 — метка); символ вне BMP в UTF-16
/// Blink — суррогаты (Cs), класс 0.
fn keep_all_class(c: char) -> u8 {
    let Ok(c) = u16::try_from(c as u32) else {
        return 0;
    };
    let i = KEEP_ALL.partition_point(|e| e.1 < c);
    KEEP_ALL.get(i).filter(|e| e.0 <= c).map_or(0, |e| e.2)
}

/// `word-break: keep-all` запрещает разрыв перед `text[t]` (Blink `ShouldKeepAfterKeepAll`,
/// platform/text/text_break_iterator.cc): слева буква или цифра (за меткой — символ перед ней),
/// справа буква или цифра, обе не сложного контекста (Line_Break SA).
pub(crate) fn keep_all_keeps(text: &[char], t: usize) -> bool {
    let last = text[t - 1];
    let pre = if keep_all_class(last) == 2 {
        if t >= 2 { text[t - 2] } else { '\0' }
    } else {
        last
    };
    keep_all_class(pre) == 1 && keep_all_class(text[t]) == 1
}

#[cfg(test)]
mod tests {
    //! Ожидания — из Blink script_run_iterator_test.cc (ICU, не макет данных).
    use super::data::{ARABIC, BENGALI, HANGUL, MALAYALAM, SYRIAC};
    use super::*;

    fn runs(text: &str) -> Vec<(usize, u8)> {
        let mut it = ScriptRunIterator::new(text);
        std::iter::from_fn(|| it.consume()).collect()
    }

    fn check(expected: &[(&str, u8)]) {
        let text: String = expected.iter().map(|(s, _)| *s).collect();
        let mut at = 0;
        let want: Vec<(usize, u8)> = expected
            .iter()
            .map(|&(s, script)| {
                at += s.len();
                (at, script)
            })
            .collect();
        assert_eq!(runs(&text), want, "{text}");
    }

    #[test]
    fn empty() {
        assert!(runs("").is_empty());
        let r = script_runs("");
        assert!(r.len() == 1 && r[0].is_empty());
    }

    #[test]
    fn simple() {
        check(&[(" \t ", COMMON)]);
        check(&[(" ... !?", COMMON)]);
        // ICU ≥ 76: U+25CC DOTTED CIRCLE — Script_Extensions с латиницей.
        check(&[("◌́◌̀◌̈◌̂◌̄◌̊", LATIN)]);
        check(&[("latin", LATIN)]);
        check(&[("萬國碼", HAN)]);
        check(&[("키스의 고유조건은", HANGUL)]);
        check(&[("いろはに.…¡ほへと", HIRAGANA)]);
        check(&[("ç̈", LATIN)]);
        check(&[("100-ാം", MALAYALAM)]);
        check(&[("百家姓🌱🌲🌳🌴", HAN)]);
    }

    #[test]
    fn japanese_mixed_script() {
        let cases = [("あ", HIRAGANA), ("ア", HIRAGANA), ("\u{30FC}", HIRAGANA), ("\u{303C}", HAN), ("\u{3003}", BOPOMOFO), ("\u{3001}", BOPOMOFO)];
        for (s, script) in cases {
            check(&[(s, script)]);
            for (a, b) in [("か", ""), ("", "か"), ("カ", ""), ("", "カ"), ("か", "カ"), ("カ", "か")] {
                assert_eq!(runs(&format!("{a}{s}{b}")), vec![(a.len() + s.len() + b.len(), HIRAGANA)], "{a}{s}{b}");
            }
        }
    }

    #[test]
    fn brackets() {
        check(&[("(萬", HAN), ("a]", LATIN), (")", HAN)]);
        check(&[("(萬", HAN), ("a[", LATIN), (")]", HAN)]);
        check(&[("Unicode ", LATIN), ("萬國碼", HAN)]);
        check(&[("萬國碼 ", HAN), ("Unicode", LATIN)]);
        check(&[("()", COMMON)]);
        check(&[("(萬國碼)", HAN)]);
        check(&[("(Unicode)", LATIN)]);
        check(&[("Unicode (", LATIN), ("萬國碼", HAN), (")", LATIN)]);
        check(&[("(萬國碼) ", HAN), ("Unicode", LATIN)]);
        check(&[("\"(萬國碼) ", HAN), ("Unicode\"", LATIN)]);
        check(&[("Unicode (", LATIN), ("萬國碼] ", HAN), (") Unicode\"", LATIN)]);
        check(&[
            ("[萬國碼 ", HAN),
            ("Unicode (((((((((((((((((((((((((((((((!)))))))))))))))))))))))))))))))", LATIN),
            ("]", HAN),
        ]);
        check(&[
            ("((([萬國碼 ", HAN),
            ("Unicode (((((((((((((((((((((((((((((((", LATIN),
            ("萬國碼!", HAN),
            (")))))))))))))))))))))))))))))))", LATIN),
            ("]", HAN),
            ("But )))", LATIN),
        ]);
    }

    #[test]
    fn cjk_consecutive_parens() {
        check(&[("「あ", HIRAGANA), ("国。」", HAN)]);
        check(&[("あ「あ", HIRAGANA), ("国（国）」", HAN)]);
        check(&[("国「国", HAN), ("ア（", HIRAGANA), ("A", LATIN), ("）」", HIRAGANA)]);
        check(&[("A", LATIN), ("「", BOPOMOFO), ("A", LATIN), ("あ（", HIRAGANA), ("国）」", HAN)]);
        check(&[("「あ", HIRAGANA), ("国", HAN), ("A", LATIN), ("」", HIRAGANA)]);
        check(&[
            ("A", LATIN),
            ("「", BOPOMOFO),
            ("A", LATIN),
            ("あ（", HIRAGANA),
            ("国）", HAN),
            ("A", LATIN),
            ("」", BOPOMOFO),
        ]);
        check(&[("「あ", HIRAGANA), ("国1」", HAN)]);
        check(&[("A", LATIN), ("「", BOPOMOFO), ("A", LATIN), ("あ（", HIRAGANA), ("国）1」", HAN)]);
        check(&[("「あ", HIRAGANA), ("国", HAN), ("A1", LATIN), ("」", HIRAGANA)]);
        check(&[
            ("A", LATIN),
            ("「", BOPOMOFO),
            ("A", LATIN),
            ("あ（", HIRAGANA),
            ("国）", HAN),
            ("A1", LATIN),
            ("」", BOPOMOFO),
        ]);
        check(&[("「", BOPOMOFO), ("A", LATIN), ("「", BOPOMOFO), ("A", LATIN), ("」」", BOPOMOFO)]);
        check(&[("「", BOPOMOFO), ("A", LATIN), ("（", BOPOMOFO), ("A", LATIN), ("）」", BOPOMOFO)]);
        check(&[("「", BOPOMOFO), ("A", LATIN), ("（国）」", HAN)]);
        check(&[("也：", HAN), ("ABC", LATIN), ("、", BOPOMOFO), ("DEF", LATIN)]);
    }

    #[test]
    fn inherited() {
        check(&[("Latin \u{25CC}\u{0951}", LATIN)]);
        check(&[("萬國碼 ", HAN), ("\u{25CC}\u{0951}", BENGALI)]);
        check(&[("Latin ", LATIN), ("\u{0640}\u{064B}", ARABIC)]);
        check(&[("\u{0722}\u{0640}\u{064B}", SYRIAC)]);
        check(&[("萬國碼\u{0951}", HAN)]);
        check(&[("萬國碼", HAN), (" \u{0951}", BENGALI)]);
        check(&[("\u{0951}萬國碼", HAN)]);
        check(&[("\u{0951}\u{064B}萬國碼", HAN)]);
    }

    #[test]
    fn segments() {
        // Латиница-1 у Blink не режется.
        assert_eq!(script_runs("keep-all: «x»").len(), 1);
        let t = "keep-all: 日本語のテキストの改行";
        let parts: Vec<&str> = script_runs(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(parts, ["keep-all: ", "日本語", "のテキストの", "改行"]);
    }

    #[test]
    fn keep_all() {
        let keeps = |s: &str| {
            let t: Vec<char> = s.chars().collect();
            (1..t.len()).filter(|&i| keep_all_keeps(&t, i)).count()
        };
        // Идеограммы, кана, латиница и цифры держатся вместе; пробел, пунктуация, тайский (SA) и
        // символы вне BMP — нет.
        assert_eq!(keeps("日本語のテキスト"), 7);
        assert_eq!(keeps("a日1"), 2);
        assert_eq!(keeps("日 本、語"), 0);
        assert_eq!(keeps("กข"), 0);
        assert_eq!(keeps("日\u{20000}"), 0);
        // За меткой (M) смотрится символ перед ней.
        assert_eq!(keeps("e\u{301}x"), 1);
    }
}
