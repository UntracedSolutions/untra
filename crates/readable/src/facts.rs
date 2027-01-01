//! Плоское представление дерева в прямом порядке и факты об узлах: что выброшено (шаг 0),
//! роль и шаблон страницы (шаг 1), длины видимого текста. Все проходы — циклы по массивам:
//! предки идут раньше потомков, обратный порядок — потомки раньше предков.

use std::collections::HashSet;

use crate::{FIXED, INVISIBLE, Mode, SIZE, Selection, Tree, UNSEEN};

/// Нет родителя (корень).
pub(crate) const NONE: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tag {
    Text,
    Doc,
    Html,
    Body,
    Main,
    Article,
    Aside,
    Nav,
    Section,
    Header,
    Footer,
    Search,
    Form,
    Dialog,
    Img,
    Iframe,
    A,
    P,
    Pre,
    Td,
    Th,
    Blockquote,
    Div,
    H,
    Address,
    /// `ol ul dl`
    List,
    /// `li dd dt`
    Item,
    Input,
    Textarea,
    /// `head script style noscript template svg` — не отрисовываются как текст.
    Unrendered,
    /// Прочие блоки, которые не дают `div` считаться абзацем.
    Block,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Main,
    Article,
    Navigation,
    Banner,
    ContentInfo,
    Complementary,
    Search,
    Dialog,
    Region,
    Other,
}

fn classify(name: &str) -> Tag {
    match name {
        "html" => Tag::Html,
        "body" => Tag::Body,
        "main" => Tag::Main,
        "article" => Tag::Article,
        "aside" => Tag::Aside,
        "nav" => Tag::Nav,
        "section" => Tag::Section,
        "header" => Tag::Header,
        "footer" => Tag::Footer,
        "search" => Tag::Search,
        "form" => Tag::Form,
        "dialog" => Tag::Dialog,
        "img" => Tag::Img,
        "iframe" => Tag::Iframe,
        "a" => Tag::A,
        "p" => Tag::P,
        "pre" => Tag::Pre,
        "td" => Tag::Td,
        "th" => Tag::Th,
        "blockquote" => Tag::Blockquote,
        "div" => Tag::Div,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Tag::H,
        "address" => Tag::Address,
        "ol" | "ul" | "dl" => Tag::List,
        "li" | "dd" | "dt" => Tag::Item,
        "input" => Tag::Input,
        "textarea" => Tag::Textarea,
        "head" | "script" | "style" | "noscript" | "template" | "svg" => Tag::Unrendered,
        "details" | "fieldset" | "figure" | "figcaption" | "hr" | "table" | "menu" | "center"
        | "hgroup" => Tag::Block,
        _ => Tag::Other,
    }
}

/// Блок: ребёнок-блок лишает `div`/`section` статуса абзаца.
pub(crate) fn is_block(t: Tag) -> bool {
    matches!(
        t,
        Tag::Address
            | Tag::Article
            | Tag::Aside
            | Tag::Blockquote
            | Tag::Dialog
            | Tag::Div
            | Tag::Footer
            | Tag::Form
            | Tag::H
            | Tag::Header
            | Tag::List
            | Tag::Item
            | Tag::Main
            | Tag::Nav
            | Tag::P
            | Tag::Pre
            | Tag::Section
            | Tag::Search
            | Tag::Block
    )
}

/// Роли WAI-ARIA 1.2 (и графические): явный `role` берёт первый распознанный токен.
const ARIA_ROLES: &[&str] = &[
    "alert", "alertdialog", "application", "article", "banner", "blockquote", "button", "caption",
    "cell", "checkbox", "code", "columnheader", "combobox", "comment", "complementary",
    "contentinfo", "definition", "deletion", "dialog", "directory", "document", "emphasis",
    "feed", "figure", "form", "generic", "graphics-document", "graphics-object",
    "graphics-symbol", "grid", "gridcell", "group", "heading", "image", "img", "insertion",
    "link", "list", "listbox", "listitem", "log", "main", "mark", "marquee", "math", "menu",
    "menubar", "menuitem", "menuitemcheckbox", "menuitemradio", "meter", "navigation", "none",
    "note", "option", "paragraph", "presentation", "progressbar", "radio", "radiogroup",
    "region", "row", "rowgroup", "rowheader", "scrollbar", "search", "searchbox",
    "sectionfooter", "sectionheader", "separator", "slider", "spinbutton", "status", "strong",
    "subscript", "suggestion", "superscript", "switch", "tab", "table", "tablist", "tabpanel",
    "term", "textbox", "time", "timer", "toolbar", "tooltip", "tree", "treegrid", "treeitem",
];

fn explicit_role(v: &str) -> Option<Role> {
    let tok = v
        .split_ascii_whitespace()
        .find(|t| ARIA_ROLES.iter().any(|r| r.eq_ignore_ascii_case(t)))?;
    let is = |r: &str| tok.eq_ignore_ascii_case(r);
    Some(if is("main") {
        Role::Main
    } else if is("article") {
        Role::Article
    } else if is("navigation") {
        Role::Navigation
    } else if is("banner") {
        Role::Banner
    } else if is("contentinfo") {
        Role::ContentInfo
    } else if is("complementary") {
        Role::Complementary
    } else if is("search") {
        Role::Search
    } else if is("dialog") || is("alertdialog") {
        Role::Dialog
    } else if is("region") {
        Role::Region
    } else {
        Role::Other
    })
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r')
}

/// Запятые разных письменностей: число предложений-перечислений не зависит от языка.
const COMMAS: &[char] = &[
    ',', '\u{060C}', '\u{FF0C}', '\u{3001}', '\u{FE50}', '\u{FE51}', '\u{FF64}', '\u{2E41}',
    '\u{2E34}', '\u{2E32}',
];

/// Длина текста после схлопывания пробелов (серия внутри — один символ, края не в счёт)
/// и число запятых.
fn measure(s: &str) -> (u64, u64) {
    let (mut len, mut commas, mut gap, mut any) = (0, 0, false, false);
    for c in s.chars() {
        if is_ws(c) {
            gap = any;
        } else {
            len += 1 + u64::from(gap);
            gap = false;
            any = true;
            commas += u64::from(COMMAS.contains(&c));
        }
    }
    (len, commas)
}

/// Значение размера по правилам HTML для `width`/`height`: ведущее число, проценты — неизвестно.
fn dimension(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(is_ws);
    let int = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if int == 0 {
        return None;
    }
    let mut end = int;
    if let Some(frac) = s[int..].strip_prefix('.') {
        let n = frac.find(|c: char| !c.is_ascii_digit()).unwrap_or(frac.len());
        if n > 0 {
            end = int + 1 + n;
        }
    }
    if s[end..].starts_with('%') {
        return None;
    }
    s[..end].parse().ok()
}

fn number(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Пиксель слежения: `img`/`iframe` с известной стороной не больше 1. Живой `" size"` важнее
/// атрибутов разметки.
fn pixel<T: Tree>(t: &T, id: T::Id) -> bool {
    if let Some((w, h)) = t.attr(id, SIZE).and_then(|s| s.split_once('x'))
        && let (Some(w), Some(h)) = (number(w), number(h))
    {
        return w <= 1.0 || h <= 1.0;
    }
    let side = |name| t.attr(id, name).and_then(dimension).is_some_and(|v| v <= 1.0);
    side("width") || side("height")
}

/// Свой признак невидимости элемента (шаг 0), без предков.
fn out<T: Tree>(t: &T, id: T::Id, tag: Tag) -> bool {
    tag == Tag::Unrendered
        || t.attr(id, "hidden").is_some()
        || t.attr(id, "aria-hidden").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
        || t.attr(id, UNSEEN).is_some()
        || (tag == Tag::Dialog && t.attr(id, "open").is_none())
        || (matches!(tag, Tag::Img | Tag::Iframe) && pixel(t, id))
}

/// Текстовое поле: `textarea` и `input` текстовых типов (неизвестный тип — текст).
fn text_input(ty: &str) -> bool {
    const NOT_TEXT: &[&str] = &[
        "hidden", "checkbox", "radio", "submit", "button", "reset", "image", "file", "color",
        "date", "datetime-local", "month", "week", "time", "range",
    ];
    !NOT_TEXT.iter().any(|n| n.eq_ignore_ascii_case(ty))
}

fn named<T: Tree>(t: &T, id: T::Id) -> bool {
    ["aria-label", "aria-labelledby", "title"]
        .iter()
        .any(|a| t.attr(id, a).is_some_and(|v| !v.trim().is_empty()))
}

pub(crate) struct Facts<I> {
    pub ids: Vec<I>,
    pub parent: Vec<usize>,
    /// Конец поддерева в прямом порядке (исключая).
    pub end: Vec<usize>,
    pub tag: Vec<Tag>,
    pub role: Vec<Role>,
    /// Шаг 0: узел выброшен вместе с поддеревом.
    pub gone: Vec<bool>,
    /// Узел — шаблон страницы (шаг 1).
    pub tmpl_self: Vec<bool>,
    /// Узел в поддереве шаблона (включая сам шаблон).
    pub tmpl: Vec<bool>,
    /// Видимый текст поддерева без шаблонов строго ниже узла.
    pub len: Vec<u64>,
    /// Из `len` — текст внутри `a[href]`.
    pub links: Vec<u64>,
    /// Запятые в том же тексте.
    pub commas: Vec<u64>,
    /// Весь видимый текст документа, с шаблоном.
    pub seen: u64,
}

impl<I: Copy + Eq + std::hash::Hash> Facts<I> {
    pub(crate) fn build<T: Tree<Id = I>>(t: &T) -> Self {
        // Прямой порядок явным стеком.
        let (mut ids, mut parent) = (Vec::new(), Vec::new());
        let mut stack = vec![(t.root(), NONE)];
        let mut kids = Vec::new();
        while let Some((id, p)) = stack.pop() {
            let i = ids.len();
            ids.push(id);
            parent.push(p);
            kids.clear();
            kids.extend(t.children(id));
            stack.extend(kids.iter().rev().map(|&c| (c, i)));
        }
        let n = ids.len();
        let mut end: Vec<usize> = (1..=n).collect();
        for i in (1..n).rev() {
            let p = parent[i];
            end[p] = end[p].max(end[i]);
        }
        let tag: Vec<Tag> = ids
            .iter()
            .map(|&id| match t.tag(id) {
                Some(name) => classify(name),
                None if t.text(id).is_some() => Tag::Text,
                None => Tag::Doc,
            })
            .collect();
        let el = |i: usize| !matches!(tag[i], Tag::Text | Tag::Doc);

        // Шаг 0: свои признаки, затем «есть ли в поддереве видимый элемент» (снизу вверх) —
        // элемент `" invisible"` без видимых потомков выбрасывается целиком.
        let mut own_out = vec![false; n];
        let mut inv = vec![false; n];
        for i in (0..n).filter(|&i| el(i)) {
            inv[i] = t.attr(ids[i], INVISIBLE).is_some();
            own_out[i] = out(t, ids[i], tag[i]);
        }
        let mut has_vis = vec![false; n];
        for i in (0..n).rev() {
            if own_out[i] {
                has_vis[i] = false;
                continue;
            }
            has_vis[i] |= el(i) && !inv[i];
            if has_vis[i] && i > 0 {
                has_vis[parent[i]] = true;
            }
        }
        let mut gone = vec![false; n];
        for i in 0..n {
            let p = parent[i];
            gone[i] = (p != NONE && gone[p])
                || match tag[i] {
                    Tag::Text => p != NONE && inv[p],
                    Tag::Doc => false,
                    _ => own_out[i] || (inv[i] && !has_vis[i]),
                };
        }

        // Текстовые и поисковые поля под формой (снизу вверх).
        let mut fields = vec![(0usize, 0usize); n];
        for i in (1..n).rev() {
            if gone[i] {
                continue;
            }
            let ty = || t.attr(ids[i], "type").unwrap_or("").trim();
            match tag[i] {
                Tag::Input if text_input(ty()) => {
                    fields[i].0 += 1;
                    fields[i].1 += usize::from(ty().eq_ignore_ascii_case("search"));
                }
                Tag::Textarea => fields[i].0 += 1,
                _ => {}
            }
            let (a, b) = fields[i];
            fields[parent[i]].0 += a;
            fields[parent[i]].1 += b;
        }

        // Шаг 1: роли (явная или неявная по HTML-AAM) и шаблон (сверху вниз).
        let mut role = vec![Role::Other; n];
        // Предок — article|aside|main|nav|section (для header/footer) и то же без main (aside).
        let mut sect = vec![false; n];
        let mut sect2 = vec![false; n];
        let mut tmpl_self = vec![false; n];
        let mut tmpl = vec![false; n];
        for i in 1..n {
            if gone[i] {
                continue;
            }
            let p = parent[i];
            tmpl[i] = tmpl[p];
            if !el(i) {
                continue;
            }
            let (pt, pr) = (tag[p], role[p]);
            sect[i] = sect[p]
                || matches!(pt, Tag::Article | Tag::Aside | Tag::Main | Tag::Nav | Tag::Section)
                || matches!(
                    pr,
                    Role::Article | Role::Complementary | Role::Main | Role::Navigation | Role::Region
                );
            sect2[i] = sect2[p]
                || matches!(pt, Tag::Article | Tag::Aside | Tag::Nav | Tag::Section)
                || matches!(pr, Role::Article | Role::Complementary | Role::Navigation | Role::Region);
            let id = ids[i];
            role[i] = t.attr(id, "role").and_then(explicit_role).unwrap_or_else(|| match tag[i] {
                Tag::Main => Role::Main,
                Tag::Article => Role::Article,
                Tag::Nav => Role::Navigation,
                Tag::Search => Role::Search,
                Tag::Dialog => Role::Dialog,
                Tag::Header if !sect[i] => Role::Banner,
                Tag::Footer if !sect[i] => Role::ContentInfo,
                Tag::Aside if !sect2[i] || named(t, id) => Role::Complementary,
                Tag::Section if named(t, id) => Role::Region,
                Tag::Form if fields[i] == (1, 1) => Role::Search,
                _ => Role::Other,
            });
            tmpl_self[i] = matches!(
                role[i],
                Role::Navigation
                    | Role::Banner
                    | Role::ContentInfo
                    | Role::Complementary
                    | Role::Search
                    | Role::Dialog
            ) || t.attr(id, FIXED).is_some();
            tmpl[i] |= tmpl_self[i];
        }

        // Длины (снизу вверх); ссылка — предок `a[href]` (сверху вниз).
        let mut link = vec![false; n];
        for i in 1..n {
            let p = parent[i];
            link[i] = link[p] || (tag[p] == Tag::A && t.attr(ids[p], "href").is_some());
        }
        let (mut len, mut links, mut commas) = (vec![0; n], vec![0; n], vec![0; n]);
        let mut seen = 0;
        for i in (0..n).rev() {
            if gone[i] {
                continue;
            }
            if tag[i] == Tag::Text {
                let (l, c) = measure(t.text(ids[i]).unwrap_or(""));
                len[i] = l;
                commas[i] = c;
                links[i] = if link[i] { l } else { 0 };
                seen += l;
            }
            if i > 0 && !tmpl_self[i] {
                let p = parent[i];
                len[p] += len[i];
                links[p] += links[i];
                commas[p] += commas[i];
            }
        }
        Facts { ids, parent, end, tag, role, gone, tmpl_self, tmpl, len, links, commas, seen }
    }

    pub(crate) fn is_el(&self, i: usize) -> bool {
        !matches!(self.tag[i], Tag::Text | Tag::Doc)
    }

    /// Дети узла по порядку.
    pub(crate) fn children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.end[i];
        let mut j = i + 1;
        std::iter::from_fn(move || {
            (j < end).then(|| {
                let c = j;
                j = self.end[j];
                c
            })
        })
    }

    /// `a` — собственный предок `d`.
    pub(crate) fn above(&self, a: usize, d: usize) -> bool {
        a < d && d < self.end[a]
    }

    /// Верхние видимые узлы, подходящие под `pred`, по порядку (вложенные в найденный — нет).
    pub(crate) fn tops(&self, pred: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut v = Vec::new();
        let mut i = 0;
        while i < self.ids.len() {
            if self.gone[i] {
                i = self.end[i];
            } else if self.is_el(i) && pred(i) {
                v.push(i);
                i = self.end[i];
            } else {
                i += 1;
            }
        }
        v
    }

    pub(crate) fn sum(&self, roots: &[usize]) -> u64 {
        roots.iter().map(|&r| self.len[r]).sum()
    }

    /// Итог: корни и верхушки выброшенного внутри них (невидимое, при `template` — и шаблон).
    pub(crate) fn selection(&self, roots: Vec<usize>, mode: Mode, template: bool) -> Selection<I> {
        let mut dropped = HashSet::new();
        for &r in &roots {
            let mut j = r + 1;
            while j < self.end[r] {
                if self.gone[j] || (template && self.tmpl_self[j]) {
                    dropped.insert(self.ids[j]);
                    j = self.end[j];
                } else {
                    j += 1;
                }
            }
        }
        Selection { roots: roots.iter().map(|&r| self.ids[r]).collect(), dropped, mode }
    }
}
