//! Выбор основного содержимого страницы для markdown-выдачи (указание владельца №86 п. 1.4,
//! ADR 127): чистая функция над деревом через трейт [`Tree`] — один код для статического HTML
//! и живой страницы. Детерминирована, без рекурсии, линейна по числу узлов (кроме подъёма
//! победителя — не больше глубины дерева). Списков сайтов, классов и id нет.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::hash::Hash;

mod facts;
mod score;

use facts::{Facts, Role};

/// Живой факт: элемент не виден (значение — причина). Поддерево выбрасывается.
pub const UNSEEN: &str = " unseen";
/// Живой факт: отрисованный размер `img`/`iframe`, `"ШxВ"` в CSS-пикселях.
pub const SIZE: &str = " size";
/// Живой факт: `position: fixed|sticky` — шаблон страницы (липкие шапки, плашки, виджеты).
pub const FIXED: &str = " fixed";
/// Живой факт: вычисленная `visibility: hidden|collapse` — не виден свой текст элемента.
pub const INVISIBLE: &str = " invisible";

/// Дерево документа. Узел с `tag` — элемент; без `tag`, но с `text` — текст; без обоих —
/// прозрачный контейнер (документ). Комментарии и прочие узлы отдавать не нужно.
pub trait Tree {
    type Id: Copy + Eq + Hash;
    fn root(&self) -> Self::Id;
    fn children(&self, n: Self::Id) -> impl Iterator<Item = Self::Id> + '_;
    /// `None` — текст; имя в нижнем регистре.
    fn tag(&self, n: Self::Id) -> Option<&str>;
    fn text(&self, n: Self::Id) -> Option<&str>;
    fn attr(&self, n: Self::Id, name: &str) -> Option<&str>;
}

/// `Main` — основное содержимое; `Full` — только отсев невидимого и пикселей.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Main,
    Full,
}

/// Как выбрано: семантикой (`main`, `role=main`, единственный `article`), оценкой плотности
/// текста или отказом ко всему видимому.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Main,
    Scored,
    All,
}

/// Корни выбора по порядку документа и верхушки выброшенных поддеревьев внутри них:
/// отрисовка идёт от `roots` и пропускает узел из `dropped` вместе с потомками.
#[derive(Clone, Debug)]
pub struct Selection<Id> {
    pub roots: Vec<Id>,
    pub dropped: HashSet<Id>,
    pub mode: Mode,
}

impl<Id: Eq + Hash> PartialEq for Selection<Id> {
    fn eq(&self, o: &Self) -> bool {
        self.roots == o.roots && self.dropped == o.dropped && self.mode == o.mode
    }
}

impl<Id: Eq + Hash> Eq for Selection<Id> {}

/// Выбор основного содержимого (ADR 127): невидимое → шаблон по роли → `main` →
/// единственный `article` → оценка плотности → всё видимое без шаблона → всё видимое.
pub fn select<T: Tree>(t: &T, scope: Scope) -> Selection<T::Id> {
    let f = Facts::build(t);
    if scope == Scope::Full {
        return f.selection(vec![0], Mode::All, false);
    }
    let whole = f.len[0];
    let mains = f.tops(|i| f.role[i] == Role::Main);
    if !mains.is_empty() && enough(f.sum(&mains), whole) {
        return f.selection(mains, Mode::Main, true);
    }
    let articles = f.tops(|i| f.role[i] == Role::Article && !f.tmpl[i]);
    if articles.len() == 1 && enough(f.sum(&articles), whole) {
        return f.selection(articles, Mode::Main, true);
    }
    if let Some(roots) = score::pick(&f)
        && enough(f.sum(&roots), whole)
    {
        return f.selection(roots, Mode::Scored, true);
    }
    let template = enough(whole, f.seen);
    f.selection(vec![0], Mode::All, template)
}

/// Хватает ли части `part` символов от целого `whole`: не меньше пятой доли и либо 500
/// символов, либо половина целого (короткие страницы).
fn enough(part: u64, whole: u64) -> bool {
    part > 0 && part * 5 >= whole && (part >= 500 || part * 2 >= whole)
}
