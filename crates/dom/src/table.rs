//! Члены таблиц HTML: `HTMLTableElement`, `HTMLTableSectionElement`, `HTMLTableRowElement`,
//! `HTMLTableCellElement`.
//!
//! Перенос из Blink 157 `core/html/html_table_{element,section_element,row_element,cell_element,
//! rows_collection}.cc`: Copyright (C) The Chromium Authors, Apple Inc. и другие; лицензия BSD
//! (ADR 010 п. 5).

use crate::Dom;
use crate::collections::{CollKind, HtmlCollection};
use crate::document::html_qual;
use crate::node::{Node, NodeKind, doc_of, dom_err, hierarchy};
use crate::tree;
use html5ever::ns;
use untra_bindings::{
    HTMLTableCellElementMethods, HTMLTableElementMethods, HTMLTableRowElementMethods,
    HTMLTableSectionElementMethods,
};
use untra_js::{Fallible, Gc, Scope};

/// Что отбирает коллекция таблицы. Все элементы — дети корня или его секций.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum TablePart {
    /// `table.rows`: строки всех `thead`, затем прямые и из `tbody`, затем всех `tfoot`.
    Rows,
    /// `table.tBodies`.
    Bodies,
    /// `section.rows`.
    SectionRows,
    /// `tr.cells`.
    Cells,
}

/// Локальное имя элемента HTML (у прочих узлов — пусто).
fn local(n: &Node) -> &str {
    match &n.kind {
        NodeKind::Element { name, .. } if name.ns == ns!(html) => &name.local,
        _ => "",
    }
}

fn is_cell(n: &Node) -> bool {
    matches!(local(n), "td" | "th")
}

/// Первый узел цепочки соседей, начиная с `from`, с именем из `tags`.
fn scan<'s>(
    cx: &mut Scope<'s, '_>,
    mut from: Option<Gc<'s, Node>>,
    tags: &[&str],
    back: bool,
) -> Option<Gc<'s, Node>> {
    while let Some(n) = from {
        if tags.contains(&local(&n)) {
            return Some(n);
        }
        from = if back { n.prev_sibling(cx) } else { n.next_sibling(cx) };
    }
    None
}

fn first<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, tags: &[&str]) -> Option<Gc<'s, Node>> {
    let c = parent.first_child(cx);
    scan(cx, c, tags, false)
}

fn last<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, tags: &[&str]) -> Option<Gc<'s, Node>> {
    let c = parent.last_child(cx);
    scan(cx, c, tags, true)
}

/// Первая строка в секциях `tag`, начиная с `section` и далее по соседям.
fn row_in_sections<'s>(
    cx: &mut Scope<'s, '_>,
    mut section: Option<Gc<'s, Node>>,
    tag: &str,
) -> Option<Gc<'s, Node>> {
    while let Some(s) = section {
        if local(&s) == tag
            && let Some(r) = first(cx, s, &["tr"])
        {
            return Some(r);
        }
        section = s.next_sibling(cx);
    }
    None
}

/// Blink `HTMLTableRowsCollection::RowAfter`.
fn row_after<'s>(
    cx: &mut Scope<'s, '_>,
    table: Gc<'s, Node>,
    previous: Option<Gc<'s, Node>>,
) -> Option<Gc<'s, Node>> {
    // Родитель прежней строки, если это секция, а не сама таблица.
    let section = previous.and_then(|p| p.parent(cx)).filter(|&s| !Gc::ptr_eq(s, table));
    let in_tag = section.map_or("", |s| match local(&s) {
        "thead" => "thead",
        "tbody" => "tbody",
        "tfoot" => "tfoot",
        _ => "",
    });
    if let (Some(p), Some(_)) = (previous, section) {
        let next = p.next_sibling(cx);
        if let Some(row) = scan(cx, next, &["tr"], false) {
            return Some(row);
        }
    }

    // Оставшиеся `thead`.
    let child = match (previous, section) {
        (None, _) => table.first_child(cx),
        (_, Some(s)) if in_tag == "thead" => s.next_sibling(cx),
        _ => None,
    };
    if let Some(row) = row_in_sections(cx, child, "thead") {
        return Some(row);
    }

    // Прямые строки и `tbody`.
    let mut child = match (previous, section) {
        (None, _) => table.first_child(cx),
        (_, Some(_)) if in_tag == "thead" => table.first_child(cx),
        (Some(p), None) => p.next_sibling(cx),
        (_, Some(s)) if in_tag == "tbody" => s.next_sibling(cx),
        _ => None,
    };
    while let Some(c) = child {
        match local(&c) {
            "tr" => return Some(c),
            "tbody" => {
                if let Some(r) = first(cx, c, &["tr"]) {
                    return Some(r);
                }
            }
            _ => {}
        }
        child = c.next_sibling(cx);
    }

    // `tfoot`.
    let child = match section {
        Some(s) if in_tag == "tfoot" => s.next_sibling(cx),
        _ => table.first_child(cx),
    };
    row_in_sections(cx, child, "tfoot")
}

/// Blink `HTMLTableRowsCollection::LastRow`.
fn last_row<'s>(cx: &mut Scope<'s, '_>, table: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut foot = last(cx, table, &["tfoot"]);
    while let Some(f) = foot {
        if let Some(r) = last(cx, f, &["tr"]) {
            return Some(r);
        }
        let p = f.prev_sibling(cx);
        foot = scan(cx, p, &["tfoot"], true);
    }
    let mut child = table.last_child(cx);
    while let Some(c) = child {
        match local(&c) {
            "tr" => return Some(c),
            "tbody" => {
                if let Some(r) = last(cx, c, &["tr"]) {
                    return Some(r);
                }
            }
            _ => {}
        }
        child = c.prev_sibling(cx);
    }
    let mut head = last(cx, table, &["thead"]);
    while let Some(h) = head {
        if let Some(r) = last(cx, h, &["tr"]) {
            return Some(r);
        }
        let p = h.prev_sibling(cx);
        head = scan(cx, p, &["thead"], true);
    }
    None
}

/// Следующий элемент коллекции `part` корня `root` после `cur`.
pub(crate) fn next<'s>(
    cx: &mut Scope<'s, '_>,
    root: Gc<'s, Node>,
    part: TablePart,
    cur: Option<Gc<'s, Node>>,
) -> Option<Gc<'s, Node>> {
    let tags: &[&str] = match part {
        TablePart::Rows => return row_after(cx, root, cur),
        TablePart::Bodies => &["tbody"],
        TablePart::SectionRows => &["tr"],
        TablePart::Cells => &["td", "th"],
    };
    let from = match cur {
        Some(c) => c.next_sibling(cx),
        None => root.first_child(cx),
    };
    scan(cx, from, tags, false)
}

/// Число элементов коллекции.
fn count<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, part: TablePart) -> i32 {
    let mut len = 0i32;
    let mut cur = next(cx, root, part, None);
    while let Some(n) = cur {
        len = len.saturating_add(1);
        cur = next(cx, root, part, Some(n));
    }
    len
}

/// Элемент коллекции по номеру.
fn nth<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, part: TablePart, index: i32) -> Option<Gc<'s, Node>> {
    let mut left = usize::try_from(index).ok()?;
    let mut cur = next(cx, root, part, None);
    while left > 0 {
        cur = next(cx, root, part, Some(cur?));
        left -= 1;
    }
    cur
}

/// Номер `n` в коллекции, -1 — нет в ней.
fn position<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, part: TablePart, n: Gc<'s, Node>) -> i32 {
    let mut i = 0i32;
    let mut cur = next(cx, root, part, None);
    while let Some(c) = cur {
        if Gc::ptr_eq(c, n) {
            return i;
        }
        i = i.saturating_add(1);
        cur = next(cx, root, part, Some(c));
    }
    -1
}

fn collection<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, part: TablePart) -> Gc<'s, HtmlCollection> {
    HtmlCollection::get(cx, root, CollKind::Table(part))
}

/// Новый элемент HTML в документе `near`.
fn create<'s>(cx: &mut Scope<'s, '_>, near: Gc<'s, Node>, tag: &str) -> Gc<'s, Node> {
    let n = Node::new_element(cx, html_qual(tag), Vec::new());
    let doc = doc_of(cx, near);
    n.set_owner(cx, doc);
    n
}

fn delete<'s>(cx: &mut Scope<'s, '_>, n: Option<Gc<'s, Node>>) -> Fallible<()> {
    match n {
        Some(n) => tree::remove(cx, n),
        None => Ok(()),
    }
}

fn index_error(msg: String) -> untra_js::Error {
    dom_err("IndexSizeError", msg)
}

/// Позиция для `insertCell`/`insertRow` секции: `None` — в конец. `head` — начало текста ошибки Blink
/// (у секции в нём нет закрывающей скобки после индекса).
fn child_slot<'s>(
    cx: &mut Scope<'s, '_>,
    root: Gc<'s, Node>,
    part: TablePart,
    index: i32,
    head: &str,
) -> Fallible<Option<Gc<'s, Node>>> {
    let len = count(cx, root, part);
    if index < -1 || index > len {
        return Err(index_error(format!("{head} is outside the range [-1, {len}].")));
    }
    Ok(nth(cx, root, part, index))
}

/// Ставит `tHead`/`tFoot` с проверкой имени.
fn check_section(n: Option<Gc<'_, Node>>, tag: &str) -> Fallible<()> {
    match n {
        Some(n) if local(&n) != tag => Err(hierarchy(&format!("Not a {tag} element."))),
        _ => Ok(()),
    }
}

impl HTMLTableElementMethods<Dom> for Node {
    fn caption<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        first(cx, this, &["caption"])
    }

    fn set_caption<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<Gc<'s, Node>>) -> Fallible<()> {
        let old = first(cx, this, &["caption"]);
        delete(cx, old)?;
        match value {
            Some(v) => {
                let head = this.first_child(cx);
                tree::pre_insert(cx, v, this, head)
            }
            None => Ok(()),
        }
    }

    fn create_caption<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        if let Some(c) = first(cx, this, &["caption"]) {
            return c;
        }
        let c = create(cx, this, "caption");
        let head = this.first_child(cx);
        let _ = tree::pre_insert(cx, c, this, head);
        c
    }

    fn delete_caption<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let c = first(cx, this, &["caption"]);
        let _ = delete(cx, c);
    }

    fn t_head<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        first(cx, this, &["thead"])
    }

    fn set_t_head<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<Gc<'s, Node>>) -> Fallible<()> {
        check_section(value, "thead")?;
        let old = first(cx, this, &["thead"]);
        delete(cx, old)?;
        let Some(v) = value else { return Ok(()) };
        // Перед первым элементом, кроме `caption` и `colgroup`.
        let mut child = this.first_child(cx);
        while let Some(c) = child {
            // Blink `Traversal<HTMLElement>`: не-HTML дети пропускаются.
            if c.qual_name().is_some_and(|q| q.ns == html5ever::ns!(html)) && !matches!(local(&c), "caption" | "colgroup") {
                break;
            }
            child = c.next_sibling(cx);
        }
        tree::pre_insert(cx, v, this, child)
    }

    fn create_t_head<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        if let Some(h) = first(cx, this, &["thead"]) {
            return h;
        }
        let h = create(cx, this, "thead");
        let _ = <Node as HTMLTableElementMethods<Dom>>::set_t_head(this, cx, Some(h));
        h
    }

    fn delete_t_head<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let h = first(cx, this, &["thead"]);
        let _ = delete(cx, h);
    }

    fn t_foot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        first(cx, this, &["tfoot"])
    }

    fn set_t_foot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<Gc<'s, Node>>) -> Fallible<()> {
        check_section(value, "tfoot")?;
        let old = first(cx, this, &["tfoot"]);
        delete(cx, old)?;
        match value {
            Some(v) => tree::pre_insert(cx, v, this, None),
            None => Ok(()),
        }
    }

    fn create_t_foot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        if let Some(f) = first(cx, this, &["tfoot"]) {
            return f;
        }
        let f = create(cx, this, "tfoot");
        let _ = tree::pre_insert(cx, f, this, None);
        f
    }

    fn delete_t_foot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let f = first(cx, this, &["tfoot"]);
        let _ = delete(cx, f);
    }

    fn t_bodies<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        collection(cx, this, TablePart::Bodies)
    }

    fn create_t_body<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        let body = create(cx, this, "tbody");
        let after = match last(cx, this, &["tbody"]) {
            Some(b) => b.next_sibling(cx),
            None => None,
        };
        let _ = tree::pre_insert(cx, body, this, after);
        body
    }

    fn rows<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        collection(cx, this, TablePart::Rows)
    }

    fn insert_row<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) -> Fallible<Gc<'s, Node>> {
        if index < -1 {
            return Err(index_error(format!("The index provided ({index}) is less than -1.")));
        }
        let mut previous = None;
        let mut before = None;
        if index == -1 {
            previous = last_row(cx, this);
        } else {
            for i in 0..=index {
                before = row_after(cx, this, previous);
                if before.is_none() {
                    if i != index {
                        return Err(index_error(format!(
                            "The index provided ({index}) is greater than the number of rows in the table ({i})."
                        )));
                    }
                    break;
                }
                previous = before;
            }
        }
        let parent = match previous {
            Some(p) => before.unwrap_or(p).parent(cx),
            None => last(cx, this, &["tbody"]),
        };
        let row = create(cx, this, "tr");
        match parent {
            Some(parent) => tree::pre_insert(cx, row, parent, before)?,
            None => {
                let body = create(cx, this, "tbody");
                tree::pre_insert(cx, row, body, None)?;
                tree::pre_insert(cx, body, this, None)?;
            }
        }
        Ok(row)
    }

    fn delete_row<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) -> Fallible<()> {
        if index < -1 {
            return Err(index_error(format!("The index provided ({index}) is less than -1.")));
        }
        let mut row = None;
        let mut count = 0;
        if index == -1 {
            row = last_row(cx, this);
            if row.is_none() {
                return Ok(());
            }
        } else {
            while count <= index {
                row = row_after(cx, this, row);
                if row.is_none() {
                    break;
                }
                count += 1;
            }
        }
        match row {
            Some(r) => tree::remove(cx, r),
            None => Err(index_error(format!(
                "The index provided ({index}) is greater than the number of rows in the table ({count})."
            ))),
        }
    }
}

impl HTMLTableSectionElementMethods<Dom> for Node {
    fn rows<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        collection(cx, this, TablePart::SectionRows)
    }

    fn insert_row<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) -> Fallible<Gc<'s, Node>> {
        let head = format!("The provided index ({index}");
        let before = child_slot(cx, this, TablePart::SectionRows, index, &head)?;
        let row = create(cx, this, "tr");
        tree::pre_insert(cx, row, this, before)?;
        Ok(row)
    }

    fn delete_row<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) -> Fallible<()> {
        let len = count(cx, this, TablePart::SectionRows);
        let row = if index == -1 {
            if len == 0 {
                return Ok(());
            }
            nth(cx, this, TablePart::SectionRows, len - 1)
        } else {
            nth(cx, this, TablePart::SectionRows, index)
        };
        match row {
            Some(r) => tree::remove(cx, r),
            None => Err(index_error(format!("The provided index ({index} is outside the range [-1, {len}]."))),
        }
    }
}

impl HTMLTableRowElementMethods<Dom> for Node {
    fn row_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        let mut table = this.parent(cx);
        if let Some(p) = table
            && matches!(local(&p), "thead" | "tbody" | "tfoot")
        {
            table = p.parent(cx);
        }
        match table {
            Some(t) if local(&t) == "table" => position(cx, t, TablePart::Rows, this),
            _ => -1,
        }
    }

    fn section_row_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        let Some(p) = this.parent(cx) else { return -1 };
        let part = match local(&p) {
            "thead" | "tbody" | "tfoot" => TablePart::SectionRows,
            "table" => TablePart::Rows,
            _ => return -1,
        };
        position(cx, p, part, this)
    }

    fn cells<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        collection(cx, this, TablePart::Cells)
    }

    fn insert_cell<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) -> Fallible<Gc<'s, Node>> {
        let head = format!("The value provided ({index})");
        let before = child_slot(cx, this, TablePart::Cells, index, &head)?;
        let cell = create(cx, this, "td");
        tree::pre_insert(cx, cell, this, before)?;
        Ok(cell)
    }

    fn delete_cell<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) -> Fallible<()> {
        let len = count(cx, this, TablePart::Cells);
        if index < -1 || index >= len {
            return Err(index_error(format!("The value provided ({index}) is outside the range [0, {len}).")));
        }
        let i = if index == -1 { len - 1 } else { index };
        let cell = nth(cx, this, TablePart::Cells, i);
        delete(cx, cell)
    }
}

impl HTMLTableCellElementMethods<Dom> for Node {
    fn cell_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        if !this.parent(cx).is_some_and(|p| local(&p) == "tr") {
            return -1;
        }
        let mut n = 0;
        let mut p = this.prev_sibling(cx);
        while let Some(c) = p {
            if is_cell(&c) {
                n += 1;
            }
            p = c.prev_sibling(cx);
        }
        n
    }
}
