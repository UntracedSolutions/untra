//! `@scope` при каскаде (CSS Cascade 6 §2.5): активации области у элемента и близость корня
//! (`SelectorChecker::CalculateActivations`, selector_checker.cc:3970–4100).

use std::collections::HashMap;

use css::SelectorImpl;
use selectors::context::MatchingContext;
use selectors::matching::matches_selector;
use selectors::parser::{Component, Selector};
use selectors::{Element, OpaqueElement, SelectorList};

use crate::cascade::StyleTree;
use crate::state::Stateful;

/// Правило `@scope` набора: границы (`&` уже заменён) и внешняя область.
pub(crate) struct Scope {
    pub parent: Option<u32>,
    /// `<scope-start>`; `None` — неявный корень (`implicit_root`).
    pub from: Option<SelectorList<SelectorImpl>>,
    /// `<scope-end>`: предел исключается вместе с поддеревом.
    pub to: Option<SelectorList<SelectorImpl>>,
    /// Родитель владельца таблицы (`StyleScopeData` неявной области), номер `StyleTree::key`.
    pub implicit_root: Option<u32>,
}

/// Активация (`StyleScopeActivation`): корень (`None` — документ) и близость.
type Act = (Option<u32>, u32);

/// Активации областей у одного элемента (кэш на время его каскада).
pub(crate) struct Activations<'a, T: StyleTree> {
    tree: &'a T,
    scopes: &'a [Scope],
    subject: u32,
    cache: HashMap<u32, Vec<Act>>,
}

impl<'a, T: StyleTree> Activations<'a, T> {
    pub(crate) fn new(tree: &'a T, scopes: &'a [Scope], subject: u32) -> Self {
        Activations {
            tree,
            scopes,
            subject,
            cache: HashMap::new(),
        }
    }

    fn opaque(&self, root: Option<u32>) -> Option<OpaqueElement> {
        root.map(|r| self.tree.element(r).opaque())
    }

    /// Совпадает ли элемент со списком при корне `:scope` = `root` (`MatchesWithScope`).
    fn matches_with_scope(
        &self,
        list: &SelectorList<SelectorImpl>,
        el: u32,
        root: Option<u32>,
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        let scope = self.opaque(root);
        let outer = std::mem::replace(&mut cx.scope_element, scope);
        let e = Stateful::new(self.tree, el);
        let r = list
            .slice()
            .iter()
            .any(|s| matches_selector(s, 0, None, e, cx));
        cx.scope_element = outer;
        r
    }

    /// `ElementIsScopingLimit`.
    fn is_limit(
        &self,
        s: &Scope,
        root: Option<u32>,
        el: u32,
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        s.to.as_ref()
            .is_some_and(|to| self.matches_with_scope(to, el, root, cx))
    }

    /// Активации области `scope` у субъекта (`EnsureActivations`): внешние — активации внешней
    /// области у того же субъекта, без неё — одна активация документа (`DefaultActivations`).
    fn of(&mut self, scope: u32, cx: &mut MatchingContext<'_, SelectorImpl>) -> Vec<Act> {
        if let Some(a) = self.cache.get(&scope) {
            return a.clone();
        }
        let scopes = self.scopes;
        let s = &scopes[scope as usize];
        let outer = match s.parent {
            Some(p) => self.of(p, cx),
            None => vec![(None, u32::MAX)],
        };
        let acts = self.calculate(s, &outer, cx);
        self.cache.insert(scope, acts.clone());
        acts
    }

    /// `CalculateActivations` без рекурсии: цепочка от субъекта вверх до потолка (самого
    /// верхнего корня внешних активаций), затем сверху вниз — активации родителя переходят к
    /// ребёнку с близостью +1, если он не предел; новая активация — у элемента, совпавшего с
    /// `<scope-start>` при `:scope` = корню внешней активации (или неявного корня).
    fn calculate(
        &self,
        s: &Scope,
        outer: &[Act],
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> Vec<Act> {
        let Some(&(ceiling, _)) = outer.first() else {
            return Vec::new();
        };
        let mut chain = vec![self.subject];
        while let Some(&e) = chain.last() {
            if Some(e) == ceiling {
                break;
            }
            match self.tree.parent(e) {
                Some(p) => chain.push(p),
                None => break,
            }
        }
        let mut acts: Vec<Act> = Vec::new();
        for (i, &el) in chain.iter().rev().enumerate() {
            let parent = std::mem::take(&mut acts);
            if i > 0 {
                for (root, prox) in parent {
                    if !self.is_limit(s, root, el, cx) {
                        acts.push((root, prox.saturating_add(1)));
                    }
                }
            }
            for &(root, _) in outer {
                let starts = match &s.from {
                    Some(from) => self.matches_with_scope(from, el, root, cx),
                    None => s.implicit_root == Some(self.tree.key(el)),
                };
                if starts {
                    if !self.is_limit(s, Some(el), el, cx) {
                        acts.push((Some(el), 0));
                    }
                    break;
                }
            }
        }
        acts
    }

    /// Близость самой близкой активации, при которой селектор совпал с субъектом
    /// (`MatchForScopeActivation`: от ближнего корня к дальнему); `None` — не совпал.
    pub(crate) fn matches(
        &mut self,
        scope: u32,
        (selector, offset): (&Selector<SelectorImpl>, usize),
        cx: &mut MatchingContext<'_, SelectorImpl>,
    ) -> Option<u32> {
        let acts = self.of(scope, cx);
        let el = Stateful::new(self.tree, self.subject);
        let outer = cx.scope_element;
        let found = acts.iter().rev().find_map(|&(root, prox)| {
            cx.scope_element = self.opaque(root);
            matches_selector(selector, offset, None, el, cx).then_some(prox)
        });
        cx.scope_element = outer;
        found
    }
}

/// Тело `@scope` разбирается как вложенное (`css`: неявный `& ` у селектора без `&`), а у Blink
/// неявная приставка `:scope ` не ставится селектору, где уже есть `:scope`
/// (`MaybeCreateImplicitDescendantAnchor`, css_selector_parser.cc:817–844). Такому селектору
/// приставка `& ` снимается: `:scope .b` остаётся `:scope .b`, а не `:where(:scope) :scope .b`.
/// Остаток разбирается с картой `@namespace` таблицы (`ns`): префиксы разрешаются, а неявное
/// пространство по умолчанию возвращается типовому селектору.
pub(crate) fn without_implicit_anchor(
    list: &SelectorList<SelectorImpl>,
    ns: &css::Namespaces,
) -> SelectorList<SelectorImpl> {
    let mut changed = false;
    let out: Vec<Selector<SelectorImpl>> = list
        .slice()
        .iter()
        .map(|s| match strip(s, ns) {
            Some(n) => {
                changed = true;
                n
            }
            None => s.clone(),
        })
        .collect();
    if changed {
        SelectorList::from_iter(out.into_iter())
    } else {
        list.clone()
    }
}

/// Селектор без ведущих `& ` (последние в порядке сопоставления — потомковый комбинатор и `&`),
/// если в остальном есть `:scope` и нет `&`.
fn strip(s: &Selector<SelectorImpl>, ns: &css::Namespaces) -> Option<Selector<SelectorImpl>> {
    if !s.has_scope_selector() {
        return None;
    }
    let mut tail = s.iter_raw_match_order().rev();
    if !matches!(tail.next(), Some(Component::ParentSelector))
        || !matches!(
            tail.next(),
            Some(Component::Combinator(
                selectors::parser::Combinator::Descendant
            ))
        )
    {
        return None;
    }
    let mut text = String::new();
    cssparser::ToCss::to_css(s, &mut text).ok()?;
    let rest = text.strip_prefix("& ")?;
    let parsed = css::parse_selector_list_in(rest, ns)?;
    match parsed.slice() {
        [one] if !one.has_parent_selector() => Some(one.clone()),
        _ => None,
    }
}
