//! CSSOM таблиц стилей (CSSOM §6.1–6.4; перенос Blink 157 `css_style_sheet.cc`,
//! `style_sheet_list.cc`, `style_sheet_contents.cc` (`WrapperInsertRule`/`WrapperDeleteRule`),
//! `css_rule_list.cc`, `css_style_rule.cc`, `css_grouping_rule.cc`, `css_media_rule.cc`,
//! `css_import_rule.cc`, `css_namespace_rule.cc`, `css_layer_*_rule.cc`, `css_markup.cc`;
//! BSD, ADR 010 п. 5).
//!
//! Содержимое таблицы — разобранная таблица окна ([`Parsed`]: ответ `link` или текст `<style>`,
//! общий кэш, как Blink `StyleSheetContents` из кэша ресурса или `text_to_sheet_cache_`).
//! Изменение через CSSOM — копия при записи (Blink `CSSStyleSheet::WillMutateRules`): новое
//! содержимое хранит объект таблицы, каскад берёт его через [`overlay`] (у конструируемых —
//! `adoptedStyleSheets`), затем набор таблиц пересобирается
//! (`style::sheets_changed`, Blink `RuleMutationScope` → `DidMutate`); содержимое, которым больше
//! никто не владеет, правится на месте. Объекты правил (`CSSRule`) — по одному на правило, пока
//! оно в таблице, создаются по обращению ([`RuleWrappers`], Blink `child_rule_cssom_wrappers_`);
//! удалённое правило хранит свои данные и теряет родителя.

use crate::Dom;
use crate::node::{self, Node, Quirks, dom_err};
use crate::sheets::Parsed;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use untra_bindings::{
    CSSConditionRuleMethods, CSSContainerRuleMethods, CSSCounterStyleRuleMethods, CSSFontFaceRuleMethods,
    CSSGroupingRuleMethods, CSSImportRuleMethods, CSSKeyframeRuleMethods, CSSKeyframesRuleMethods,
    CSSLayerBlockRuleMethods,
    CSSLayerStatementRuleMethods, CSSMediaRuleMethods, CSSNamespaceRuleMethods, CSSNestedDeclarationsMethods,
    CSSPageRuleMethods, CSSPropertyRuleMethods, CSSRuleListMethods, CSSRuleMethods, CSSScopeRuleMethods,
    CSSStyleRuleMethods, CSSStyleSheetInit, CSSStyleSheetMethods, CSSSupportsRuleMethods, HTMLStyleElementMethods, NodeMethods,
    StyleSheetListMethods, StyleSheetMethods,
};
use untra_css as css;
use untra_js::{Fallible, Gc, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};

/// Источник таблицы элемента (Blink: таблица элемента меняется, когда меняется его ресурс или
/// текст `<style>`): текст и базовый адрес `<style>` или ключ ответа `<link>`.
#[derive(PartialEq, Eq, Clone, Debug)]
pub(crate) enum SheetKey {
    Inline { text: String, base: Arc<str> },
    Link(String),
}

/// Таблица элемента для каскада (`style::rebuild`).
pub(crate) enum Overlay {
    /// Таблица не менялась через CSSOM — исходная.
    Source,
    /// `disabled` — не действует (Blink: выключенная таблица не входит в активные).
    Disabled,
    /// Изменённое через CSSOM содержимое.
    Contents(Arc<Parsed>),
}

/// Таблица CSSOM элемента `n` для каскада: изменённое содержимое или выключение, только пока
/// объект таблицы относится к тому же источнику (`same` — сравнение с источником каскада; у
/// `<style>` не нужно: со сменой источника объект снимается, [`tree_changed`]).
pub(crate) fn overlay<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, same: impl FnOnce(&SheetKey) -> bool) -> Overlay {
    let Some(s) = n.rare(cx).and_then(|r| r.cssom_sheet.get(cx)) else { return Overlay::Source };
    if !(s.mutated.get() || s.disabled.get()) || !s.key.as_ref().is_some_and(|k| matches!(k, SheetKey::Inline { .. }) || same(k)) {
        return Overlay::Source;
    }
    if s.disabled.get() {
        return Overlay::Disabled;
    }
    if s.mutated.get() { Overlay::Contents(s.contents()) } else { Overlay::Source }
}

thread_local! {
    /// Копии списков правил и шаги поиска места правила ([`cssom_rule_work_for_testing`]).
    static WORK: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

fn count_copy() {
    WORK.with(|w| w.set((w.get().0 + 1, w.get().1)));
}

fn count_steps(n: usize) {
    WORK.with(|w| w.set((w.get().0, w.get().1 + n as u64)));
}

/// Работа CSSOM таблиц на потоке: число копий списков правил и число объектов, пройденных в
/// поисках места правила. Чтение `cssRules` не копирует; правки копируют содержимое один раз
/// между пересборками стилей: после пересборки им владеет и каскад, и копия снимается снова.
pub fn cssom_rule_work_for_testing() -> (u64, u64) {
    WORK.with(Cell::get)
}

// ---------- Объекты правил ----------

/// Объекты правил одного родителя — таблицы или правила (Blink `child_rule_cssom_wrappers_`):
/// объект создаётся при первом обращении к индексу.
#[derive(Trace)]
struct RuleWrappers {
    /// Созданные объекты в порядке создания.
    list: MemberVec<CssRule>,
    /// По индексу правила — место объекта в `list` плюс один, 0 — ещё не создан. Пусто — ни один
    /// не создан, иначе длина равна числу правил.
    #[no_trace]
    slots: RefCell<Vec<u32>>,
}

impl RuleWrappers {
    fn new() -> Self {
        RuleWrappers { list: MemberVec::new(), slots: RefCell::new(Vec::new()) }
    }

    /// Созданный объект правила `i`.
    fn get<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, CssRule>> {
        let slot = *self.slots.borrow().get(i)?;
        let r = self.list.get(cx, (slot as usize).checked_sub(1)?)?;
        r.index.set(i);
        Some(r)
    }

    /// Объект `rule` правила `i` из `len` правил.
    fn add<'s>(&self, cx: &mut Scope<'s, '_>, i: usize, len: usize, rule: Gc<'s, CssRule>) {
        self.list.push(cx, rule);
        rule.index.set(i);
        let mut slots = self.slots.borrow_mut();
        if slots.is_empty() {
            slots.resize(len, 0);
        }
        slots[i] = u32::try_from(self.list.len(cx)).expect("число правил");
    }

    /// Вставлено правило на место `i`.
    fn insert(&self, i: usize) {
        let mut slots = self.slots.borrow_mut();
        if !slots.is_empty() {
            slots.insert(i, 0);
        }
    }

    /// Правило `i` удалено: его объект, если создан.
    fn remove<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, CssRule>> {
        let mut slots = self.slots.borrow_mut();
        if slots.is_empty() {
            return None;
        }
        let slot = slots.remove(i);
        let at = (slot as usize).checked_sub(1)?;
        let r = self.list.get(cx, at);
        self.list.remove(cx, at);
        for s in slots.iter_mut() {
            *s -= u32::from(*s > slot);
        }
        r
    }

    /// Содержимое заменяется целиком: созданные объекты получают свои данные из прежних правил
    /// `rules` и теряют родителя, список становится пустым.
    fn detach_all(&self, cx: &mut Scope<'_, '_>, rules: &[css::Rule]) {
        let slots = self.slots.take();
        for (slot, rule) in slots.into_iter().zip(rules) {
            if let Some(r) = (slot as usize).checked_sub(1).and_then(|at| self.list.get(cx, at)) {
                r.detach(cx, rule.clone());
            }
        }
        clear(cx, &self.list);
    }

    fn is_at<'s>(&self, cx: &mut Scope<'s, '_>, i: usize, rule: &CssRule) -> bool {
        let slot = self.slots.borrow().get(i).copied().unwrap_or(0);
        (slot as usize).checked_sub(1).and_then(|at| self.list.get(cx, at)).is_some_and(|r| std::ptr::eq(&*r, rule))
    }

    /// Индекс правила объекта `rule`. Запомненный индекс устаревает от вставки или удаления перед
    /// правилом — тогда индексы всех объектов пересчитываются за один проход.
    fn index_of<'s>(&self, cx: &mut Scope<'s, '_>, rule: &CssRule) -> Option<usize> {
        count_steps(1);
        if self.is_at(cx, rule.index.get(), rule) {
            return Some(rule.index.get());
        }
        let slots = self.slots.borrow();
        count_steps(slots.len());
        for (i, &slot) in slots.iter().enumerate() {
            if let Some(r) = (slot as usize).checked_sub(1).and_then(|at| self.list.get(cx, at)) {
                r.index.set(i);
            }
        }
        self.is_at(cx, rule.index.get(), rule).then(|| rule.index.get())
    }
}

// ---------- CSSStyleSheet ----------

#[derive(Trace)]
pub struct CssStyleSheet {
    wrapper: WrapperSlot,
    /// `ownerNode`: элемент `link`/`style`; у созданной скриптом — нет.
    owner: Member<Node>,
    /// `cssRules` (`[SameObject]`).
    rule_list: Member<CssRuleList>,
    /// Объекты правил верхнего уровня.
    wrappers: RuleWrappers,
    /// Источник (нет — у созданной скриптом).
    #[no_trace]
    key: Option<SheetKey>,
    /// Содержимое: исходная разобранная таблица, после изменения через CSSOM — своя копия
    /// (Blink `CSSStyleSheet::WillMutateRules`: общее содержимое копируется).
    #[no_trace]
    contents: RefCell<Arc<Parsed>>,
    #[no_trace]
    mutated: Cell<bool>,
    /// Таблицу принимало хоть одно дерево (`adoptedStyleSheets`; Blink `adopted_tree_scopes_`).
    #[no_trace]
    adopted: Cell<bool>,
    #[no_trace]
    href: Option<String>,
    #[no_trace]
    title: Option<String>,
    /// Blink `StyleSheetContents::IsOriginClean`: ответ того же происхождения или CORS.
    #[no_trace]
    origin_clean: bool,
    #[no_trace]
    constructed: bool,
    #[no_trace]
    disabled: Cell<bool>,
    /// Документ конструктора (Blink `constructor_document_`): у созданной скриптом.
    constructor_doc: Member<Node>,
    /// `media` конструктора (Blink `MediaQuerySet` из строки; пусто — нет).
    #[no_trace]
    media: Option<String>,
    /// `alternate` конструктора (Blink `alternate_from_constructor_`).
    #[no_trace]
    alternate: bool,
}

impl Wrappable for CssStyleSheet {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CSSStyleSheet"
    }
}

impl CssStyleSheet {
    fn new<'s>(
        cx: &mut Scope<'s, '_>,
        owner: Option<Gc<'s, Node>>,
        key: Option<SheetKey>,
        original: Arc<Parsed>,
        href: Option<String>,
        title: Option<String>,
        origin_clean: bool,
    ) -> Gc<'s, CssStyleSheet> {
        let s = Gc::new(
            cx,
            CssStyleSheet {
                wrapper: WrapperSlot::new(),
                owner: Member::empty(),
                rule_list: Member::empty(),
                wrappers: RuleWrappers::new(),
                key,
                contents: RefCell::new(original),
                mutated: Cell::new(false),
                adopted: Cell::new(false),
                href,
                title,
                origin_clean,
                constructed: owner.is_none(),
                disabled: Cell::new(false),
                constructor_doc: Member::empty(),
                media: None,
                alternate: false,
            },
        );
        s.owner.set(cx, owner);
        s
    }

    /// Текущее содержимое (с изменениями CSSOM).
    fn contents(&self) -> Arc<Parsed> {
        self.contents.borrow().clone()
    }

    fn rules(&self) -> Vec<css::Rule> {
        count_copy();
        self.contents().sheet.rules.clone()
    }

    fn len(&self) -> usize {
        self.contents().sheet.rules.len()
    }

    /// Новое содержимое (Blink `RuleMutationScope`): правила `rules`, импорты — `imports`.
    fn commit(&self, cx: &mut Scope<'_, '_>, rules: Vec<css::Rule>, imports: Vec<Option<crate::sheets::Import>>) {
        let old = self.contents();
        let parsed = Arc::new(Parsed {
            url: old.url.clone(),
            sheet: Arc::new(css::StyleSheet { rules }),
            imports,
            bad_import: old.bad_import,
            referrer_policy: old.referrer_policy.clone(),
            isolated: old.isolated,
        });
        *self.contents.borrow_mut() = parsed;
        self.mutated.set(true);
        self.changed(cx);
    }

    /// Документ, в набор которого входит таблица.
    fn cascade_doc<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        if self.constructed && !self.adopted.get() {
            return None;
        }
        self.owner.get(cx).and_then(|n| node::doc_of(cx, n)).or_else(|| self.constructor_doc.get(cx))
    }

    /// Смена содержимого или `disabled` — пересборка набора таблиц; созданная скриптом и никем не
    /// принятая в набор не входит (Blink `CSSStyleSheet::DidMutate`).
    fn changed(&self, cx: &mut Scope<'_, '_>) {
        if !self.constructed || self.adopted.get() {
            let doc = self.cascade_doc(cx);
            crate::rendering::sheets_changed(cx, doc);
        }
    }

    /// Содержимое таблицы вошло в набор: с первыми `@keyframes` нужен кадр.
    fn entered(&self, cx: &mut Scope<'_, '_>) {
        if let Some(doc) = self.cascade_doc(cx) {
            crate::rendering::sheet_added(cx, doc, &self.contents());
        }
    }

    /// Правка содержимого (Blink `RuleMutationScope` → `CSSStyleSheet::WillMutateRules`): если им
    /// владеет ещё кто-то (кэш окна, каскад), сначала делается своя копия, иначе — на месте.
    /// Каскад держит содержимое, которое видел, поэтому правка на месте ему не попадается. `at` —
    /// правило, которое `f` вставляет или меняет.
    fn edit<R>(&self, cx: &mut Scope<'_, '_>, at: Option<usize>, f: impl FnOnce(&mut Vec<css::Rule>, &mut Vec<Option<crate::sheets::Import>>) -> R) -> R {
        let own = Arc::get_mut(&mut self.contents.borrow_mut()).is_some_and(|p| Arc::get_mut(&mut p.sheet).is_some());
        if own {
            self.mutated.set(true);
            self.changed(cx);
        } else {
            let imports = self.contents().imports.clone();
            self.commit(cx, self.rules(), imports);
        }
        let mut contents = self.contents.borrow_mut();
        let parsed = Arc::get_mut(&mut contents).expect("содержимое своё");
        let sheet = Arc::get_mut(&mut parsed.sheet).expect("правила свои");
        let r = f(&mut sheet.rules, &mut parsed.imports);
        let keyframes = at.and_then(|i| sheet.rules.get(i)).is_some_and(crate::animation::css::has_keyframes);
        drop(contents);
        if keyframes && let Some(doc) = self.cascade_doc(cx) {
            crate::style::note_keyframes(cx, doc);
        }
        r
    }

    /// Объект правила `i` (Blink `CSSStyleSheet::item`).
    fn rule_at<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, CssRule>> {
        if let Some(r) = this.wrappers.get(cx, i) {
            return Some(r);
        }
        let contents = this.contents();
        let rules = &contents.sheet.rules;
        let (interface, type_) = interface_of(rules.get(i)?);
        let r = CssRule::build(cx, Some(this), None, interface, type_);
        this.wrappers.add(cx, i, rules.len(), r);
        Some(r)
    }

    /// Blink `CSSStyleSheet::CanBeActivated` для таблицы без владельца: не `disabled` и не
    /// `alternate` без заголовка.
    fn can_be_activated(&self) -> bool {
        !self.disabled.get() && !(self.alternate && self.title.as_deref().is_none_or(str::is_empty))
    }

    /// Blink `CSSStyleSheet::SetText` (`replace`/`replaceSync`): правила текста без `@import`.
    fn set_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: &str) {
        let doc = this.constructor_doc.get(cx);
        let (platform, quirks) = platform_ctx(cx, doc);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks };
        let mut sheet = css::parse_stylesheet(text, &ctx);
        sheet.rules.retain(|r| !matches!(r, css::Rule::Import(_)));
        let before = this.contents();
        this.wrappers.detach_all(cx, &before.sheet.rules);
        this.commit(cx, sheet.rules, Vec::new());
        this.entered(cx);
    }

    fn can_access(&self) -> Fallible<()> {
        if self.origin_clean { Ok(()) } else { Err(security("Cannot access rules")) }
    }
}

fn security(msg: &str) -> untra_js::Error {
    dom_err("SecurityError", msg)
}

/// Очистить список объектов.
fn clear<T: Trace + 'static>(cx: &mut Scope<'_, '_>, v: &MemberVec<T>) {
    for i in (0..v.len(cx)).rev() {
        v.remove(cx, i);
    }
}

/// Вставка объекта `item` в список `v` на место `at`.
fn insert_at<'s, T: Trace + 'static>(cx: &mut Scope<'s, '_>, v: &MemberVec<T>, at: usize, item: Gc<'s, T>) {
    let n = v.len(cx);
    v.push(cx, item);
    // Хвост после `at` — по одному в конец, за `item`.
    for _ in at.min(n)..n {
        let Some(x) = v.get(cx, at) else { break };
        v.remove(cx, at);
        v.push(cx, x);
    }
}

/// Вид правила верхнего уровня для порядка `WrapperInsertRule`.
#[derive(PartialEq, Clone, Copy)]
enum Top {
    Layer,
    Import,
    Namespace,
    Other,
}

fn top_kind(r: &css::Rule) -> Top {
    match r {
        css::Rule::LayerStatement(_) => Top::Layer,
        css::Rule::Import(_) => Top::Import,
        css::Rule::Namespace(_) => Top::Namespace,
        _ => Top::Other,
    }
}

/// Blink `StyleSheetContents::WrapperInsertRule`: группы правил верхнего уровня — инструкции
/// `@layer` до импортов, `@import`, `@namespace`, прочие. `Err(namespace)` — вставка недопустима.
fn insert_allowed(rules: &[css::Rule], index: usize, rule: &css::Rule) -> bool {
    let run = |from: usize, kind: Top| rules[from..].iter().take_while(|r| top_kind(r) == kind).count();
    let mut pre = run(0, Top::Layer);
    let imports = run(pre, Top::Import);
    let namespaces = run(pre + imports, Top::Namespace);
    // Инструкции `@layer` без импортов и `@namespace` — обычные правила.
    if pre > 0 && imports == 0 && namespaces == 0 {
        pre = 0;
    }
    let kind = top_kind(rule);
    if index < pre || (index == pre && kind == Top::Layer && pre > 0) {
        return kind == Top::Layer;
    }
    let mut i = index - pre;
    if i < imports || (i == imports && kind == Top::Import) {
        return kind == Top::Import;
    }
    if kind == Top::Import {
        return false;
    }
    i -= imports;
    if i < namespaces || (i == namespaces && kind == Top::Namespace) {
        return kind == Top::Namespace && pre + imports + namespaces == rules.len();
    }
    kind != Top::Namespace
}

/// Число правил `@import` перед местом `at`.
fn imports_before(rules: &[css::Rule], at: usize) -> usize {
    rules[..at].iter().filter(|r| matches!(r, css::Rule::Import(_))).count()
}

/// Blink `StyleSheetContents::WrapperDeleteRule`: `@namespace` удаляется, только когда нет
/// прочих правил.
fn delete_allowed(rules: &[css::Rule], index: usize) -> bool {
    top_kind(&rules[index]) != Top::Namespace || rules.iter().all(|r| top_kind(r) != Top::Other)
}

/// Blink `CSSParser::ParseRule`: ровно одно правило без хвоста. Границы правила — по токенам
/// (at-правило — до `;` или блока, иначе — до блока), разбор — `parse_stylesheet`.
fn parse_rule(text: &str, ctx: &css::Context) -> Option<css::Rule> {
    let mut p = cssparser::Parser::new(text);
    let first = p.next().ok()?.clone();
    let at = matches!(first, cssparser::Token::AtKeyword(_));
    let mut ended = matches!(first, cssparser::Token::CurlyBracketBlock);
    let nest = |p: &mut cssparser::Parser| {
        let _ = p.parse_nested_block(|p| {
            while p.next_including_whitespace_and_comments().is_ok() {}
            Ok::<_, cssparser::ParseError<()>>(())
        });
    };
    if ended {
        return None;
    }
    if matches!(first, cssparser::Token::Function(_) | cssparser::Token::ParenthesisBlock | cssparser::Token::SquareBracketBlock) {
        nest(&mut p);
    }
    while !ended {
        let t = p.next().ok()?.clone();
        match t {
            cssparser::Token::CurlyBracketBlock => {
                nest(&mut p);
                ended = true;
            }
            cssparser::Token::Semicolon if at => ended = true,
            cssparser::Token::Function(_) | cssparser::Token::ParenthesisBlock | cssparser::Token::SquareBracketBlock => {
                nest(&mut p)
            }
            _ => {}
        }
    }
    if !p.is_exhausted() {
        return None;
    }
    let mut sheet = css::parse_stylesheet(text, ctx);
    if sheet.rules.len() != 1 {
        return None;
    }
    sheet.rules.pop()
}

fn platform_ctx<'s>(cx: &mut Scope<'s, '_>, owner: Option<Gc<'s, Node>>) -> (untra_bindings::Platform, bool) {
    let win = owner.and_then(|o| node::doc_of(cx, o)).and_then(|d| node::window_of(cx, d)).or_else(|| node::current_window(cx));
    let platform = win.and_then(|w| w.profile().map(|p| crate::style::platform_of(p))).unwrap_or_else(untra_bindings::Platform::host);
    let quirks = owner.and_then(|o| node::doc_of(cx, o)).is_some_and(|d| d.quirks(cx) == Quirks::Full);
    (platform, quirks)
}

impl StyleSheetMethods<Dom> for CssStyleSheet {
    fn type_<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "text/css".to_owned()
    }
    fn href<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.href.clone()
    }
    fn owner_node<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.owner.get(cx)
    }
    fn parent_style_sheet<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, CssStyleSheet>> {
        None
    }
    fn title<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.title.clone()
    }
    fn disabled<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.disabled.get()
    }
    /// Blink `CSSStyleSheet::setDisabled`: смена — пересборка набора таблиц.
    fn set_disabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        if this.disabled.replace(value) != value {
            this.changed(cx);
            if !value {
                this.entered(cx);
            }
        }
    }
}

impl CSSStyleSheetMethods<Dom> for CssStyleSheet {
    fn owner_rule<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, CssRule>> {
        None
    }
    fn css_rules<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, CssRuleList>> {
        this.can_access()?;
        if let Some(l) = this.rule_list.get(cx) {
            return Ok(l);
        }
        let l = Gc::new(cx, CssRuleList { wrapper: WrapperSlot::new(), sheet: Member::empty(), rule: Member::empty() });
        l.sheet.set(cx, Some(this));
        this.rule_list.set(cx, Some(l));
        Ok(l)
    }
    fn rules<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, CssRuleList>> {
        Self::css_rules(this, cx)
    }
    fn insert_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, rule: String, index: u32) -> Fallible<u32> {
        if !this.origin_clean {
            return Err(security("Cannot access StyleSheet to insertRule"));
        }
        let len = this.len();
        if index as usize > len {
            return Err(dom_err(
                "IndexSizeError",
                format!("The index provided ({index}) is larger than the maximum index ({len})."),
            ));
        }
        let owner = this.owner.get(cx);
        let (platform, quirks) = platform_ctx(cx, owner);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks };
        let Some(parsed) = parse_rule(&rule, &ctx) else {
            return Err(dom_err("SyntaxError", format!("Failed to parse the rule '{rule}'.")));
        };
        let is_import = matches!(parsed, css::Rule::Import(_));
        if is_import && this.constructed {
            return Err(dom_err("SyntaxError", "Can't insert @import rules into a constructed stylesheet."));
        }
        let at = index as usize;
        if !insert_allowed(&this.contents().sheet.rules, at, &parsed) {
            return Err(if matches!(parsed, css::Rule::Namespace(_)) {
                dom_err("InvalidStateError", "Failed to insert the rule")
            } else {
                dom_err("HierarchyRequestError", "Failed to insert the rule.")
            });
        }
        this.edit(cx, Some(at), |rules, imports| {
            // Импорты — по порядку правил `@import`; вставленный не запрашивается (долг SPEC).
            if is_import {
                let k = imports_before(rules, at);
                imports.insert(k.min(imports.len()), None);
            }
            rules.insert(at, parsed);
        });
        this.wrappers.insert(at);
        Ok(index)
    }
    fn delete_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<()> {
        if !this.origin_clean {
            return Err(security("Cannot access StyleSheet to deleteRule"));
        }
        let len = this.len();
        if index as usize >= len {
            return Err(dom_err(
                "IndexSizeError",
                if len > 0 {
                    format!("The index provided ({index}) is larger than the maximum index ({}).", len - 1)
                } else {
                    "Style sheet is empty (length 0).".to_owned()
                },
            ));
        }
        let at = index as usize;
        if !delete_allowed(&this.contents().sheet.rules, at) {
            return Err(dom_err("InvalidStateError", "Failed to delete rule"));
        }
        let removed = this.edit(cx, None, |rules, imports| {
            if matches!(rules[at], css::Rule::Import(_)) {
                let k = imports_before(rules, at);
                if k < imports.len() {
                    imports.remove(k);
                }
            }
            rules.remove(at)
        });
        if let Some(w) = this.wrappers.remove(cx, at) {
            w.detach(cx, removed);
        }
        Ok(())
    }
    /// Blink `CSSStyleSheet::addRule`: `selector { style }`, исход всегда -1.
    fn add_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, selector: String, style: String, index: Option<u32>) -> Fallible<i32> {
        let text = if style.is_empty() { format!("{selector} {{ }}") } else { format!("{selector} {{ {style} }}") };
        let index = index.unwrap_or_else(|| u32::try_from(this.len()).unwrap_or(u32::MAX));
        Self::insert_rule(this, cx, text, index)?;
        Ok(-1)
    }
    fn remove_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<()> {
        Self::delete_rule(this, cx, index)
    }
    /// Blink `CSSStyleSheet::replaceSync`: только у созданной скриптом; `@import` отбрасываются.
    fn replace_sync<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: String) -> Fallible<()> {
        if !this.constructed {
            return Err(dom_err("NotAllowedError", "Can't call replaceSync on non-constructed CSSStyleSheets."));
        }
        Self::set_text(this, cx, &text);
        Ok(())
    }
    /// Blink `CSSStyleSheet::replace`: как `replaceSync`, промис исполнен этой же таблицей.
    fn replace<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: String) -> Fallible<Gc<'s, Self>> {
        if !this.constructed {
            return Err(dom_err("NotAllowedError", "Can't call replace on non-constructed CSSStyleSheets."));
        }
        Self::set_text(this, cx, &text);
        Ok(this)
    }
    /// Blink `CSSStyleSheet::Create(Document&, CSSStyleSheetInit*)`: пустая таблица документа
    /// текущего окна, база — базовый адрес документа; `media`, `alternate`, `disabled` из словаря.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, options: CSSStyleSheetInit) -> Fallible<Gc<'s, Self>> {
        let doc = crate::document::current_document(cx).expect("у окна есть документ");
        let base = <Node as NodeMethods<Dom>>::base_uri(doc, cx);
        let empty = Arc::new(Parsed {
            url: base,
            sheet: Arc::new(css::StyleSheet { rules: Vec::new() }),
            imports: Vec::new(),
            bad_import: false,
            referrer_policy: None,
            isolated: !untra_js::current_world(cx).is_main(),
        });
        let s = Gc::new(
            cx,
            CssStyleSheet {
                wrapper: WrapperSlot::new(),
                owner: Member::empty(),
                rule_list: Member::empty(),
                wrappers: RuleWrappers::new(),
                key: None,
                contents: RefCell::new(empty),
                mutated: Cell::new(false),
                adopted: Cell::new(false),
                href: None,
                title: None,
                origin_clean: true,
                constructed: true,
                disabled: Cell::new(options.disabled),
                constructor_doc: Member::empty(),
                media: Some(options.media).filter(|m| !m.is_empty()),
                alternate: options.alternate,
            },
        );
        s.constructor_doc.set(cx, Some(doc));
        Ok(s)
    }
}

// ---------- adoptedStyleSheets ----------

/// Действующие принятые таблицы корня `root` для каскада (`style::rebuild`), по порядку:
/// содержимое и `media` (Blink `ActiveStyleSheetsForScope` + `CanBeActivated`).
pub(crate) fn adopted_for_cascade<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Vec<(Arc<Parsed>, Option<String>)> {
    let Some(r) = root.rare(cx) else { return Vec::new() };
    (0..r.adopted.len(cx))
        .filter_map(|i| r.adopted.get(cx, i))
        .filter(|s| s.can_be_activated())
        .map(|s| (s.contents(), s.media.clone()))
        .collect()
}

/// Перенос теневого корня `root` из документа `old` в `new` (Blink
/// `TreeScopeAdopter::MoveShadowTreeToNewDocument`): принятые таблицы снимаются, кроме переноса
/// между документом и документом его `<template>`.
pub(crate) fn root_moved<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, old: Option<Gc<'s, Node>>, new: Gc<'s, Node>) {
    let host_of = |cx: &mut Scope<'s, '_>, d: Gc<'s, Node>| d.rare(cx).and_then(|r| r.template_doc.get(cx));
    if let Some(old) = old
        && (host_of(cx, old).is_some_and(|t| Gc::ptr_eq(t, new)) || host_of(cx, new).is_some_and(|t| Gc::ptr_eq(t, old)))
    {
        return;
    }
    let Some(r) = root.rare(cx) else { return };
    if r.adopted.len(cx) > 0 {
        clear(cx, &r.adopted);
        crate::style::sheets_changed().silent("корень переносят вне дерева: о кадре решит вставка");
    }
}

pub(crate) fn adopted_len<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> u32 {
    root.rare(cx).map_or(0, |r| u32::try_from(r.adopted.len(cx)).unwrap_or(u32::MAX))
}

pub(crate) fn adopted_item<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, index: u32) -> Option<Gc<'s, CssStyleSheet>> {
    root.rare(cx)?.adopted.get(cx, index as usize)
}

/// Blink `TreeScope::OnAdoptedStyleSheetSet` (после удаления заменяемого — `…Delete`):
/// только созданная скриптом таблица документа этого дерева.
pub(crate) fn adopted_set<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, index: u32, sheet: Gc<'s, CssStyleSheet>) -> Fallible<()> {
    if !sheet.constructed {
        return Err(dom_err("NotAllowedError", "Can't adopt non-constructed stylesheets."));
    }
    let doc = node::doc_of(cx, root);
    if let Some(c) = sheet.constructor_doc.get(cx)
        && !doc.is_some_and(|d| Gc::ptr_eq(c, d))
    {
        return Err(dom_err("NotAllowedError", "Sharing constructed stylesheets in multiple documents is not allowed"));
    }
    // Ошибка установки оставляет прежний элемент в списке (WebIDL «set the indexed value»).
    let r = root.ensure_rare(cx);
    let i = index as usize;
    if i < r.adopted.len(cx) {
        r.adopted.remove(cx, i);
    }
    sheet.adopted.set(true);
    ADOPTED.set(true);
    insert_at(cx, &r.adopted, i, sheet);
    adopted_changed(cx, root);
    if crate::shadow::is_connected(cx, root) {
        sheet.entered(cx);
    }
    Ok(())
}

/// Смена `adoptedStyleSheets` дерева `root`: отсоединённый теневой корень в наборе не участвует
/// (Blink `StyleEngine::AdoptedStyleSheetAdded` — только `isConnected`), его таблицы войдут в
/// набор со вставкой хозяина.
fn adopted_changed<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) {
    if crate::shadow::is_connected(cx, root) {
        let doc = node::doc_of(cx, root);
        crate::rendering::sheets_changed(cx, doc);
    }
}

pub(crate) fn adopted_pop<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Fallible<()> {
    if let Some(r) = root.rare(cx) {
        let n = r.adopted.len(cx);
        if n > 0 {
            r.adopted.remove(cx, n - 1);
            adopted_changed(cx, root);
        }
    }
    Ok(())
}

/// Члены `adoptedStyleSheets` трейтов `DocumentMethods` и `ShadowRootMethods` (у обоих
/// получатель — корень дерева).
macro_rules! adopted_methods {
    () => {
        fn adopted_style_sheets_len<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
            crate::cssom_sheets::adopted_len(cx, this)
        }
        fn adopted_style_sheets_item<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            index: u32,
        ) -> Option<Gc<'s, crate::cssom_sheets::CssStyleSheet>> {
            crate::cssom_sheets::adopted_item(cx, this, index)
        }
        fn adopted_style_sheets_set<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            index: u32,
            value: Gc<'s, crate::cssom_sheets::CssStyleSheet>,
        ) -> Fallible<()> {
            crate::cssom_sheets::adopted_set(cx, this, index, value)
        }
        fn adopted_style_sheets_pop<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
            crate::cssom_sheets::adopted_pop(cx, this)
        }
    };
}
pub(crate) use adopted_methods;

// ---------- link.sheet, style.sheet ----------

thread_local! {
    /// На потоке создавалась таблица элемента: до этого снимать при мутациях нечего.
    static SEEN: Cell<bool> = const { Cell::new(false) };
    /// На потоке есть документы, потерявшие контекст исполнения ([`context_lost`]).
    static LOST: Cell<bool> = const { Cell::new(false) };
    /// На потоке ставились отметки `style_denied` или `style_csp` ([`process`]).
    static MARKED: Cell<bool> = const { Cell::new(false) };
    /// На потоке принималась таблица, созданная скриптом: без них вставка хозяев тени набор не меняет.
    static ADOPTED: Cell<bool> = const { Cell::new(false) };
}

/// Подключено поддерево `first`: таблицы, принятые его теневыми корнями, вошли в набор.
pub(crate) fn roots_inserted<'s>(cx: &mut Scope<'s, '_>, first: Gc<'s, Node>) {
    if !ADOPTED.get() || !crate::shadow::is_connected(cx, first) {
        return;
    }
    let mut cur = Some(first);
    while let Some(n) = cur {
        if let Some(root) = crate::shadow::root_at(cx, n) {
            for i in 0..adopted_len(cx, root) {
                if let Some(s) = adopted_item(cx, root, i) {
                    s.entered(cx);
                }
            }
        }
        cur = crate::shadow::next_including(cx, n, first);
    }
}

/// Документ кадра остался без окна (кадр снят или сменил документ). Имеющиеся таблицы его
/// `<style>` живут дальше, а вставленный или изменённый после этого `<style>` таблицы не получает
/// (Blink `StyleElement::CreateSheetOrModule` без `ExecutionContext`).
pub(crate) fn context_lost() {
    LOST.set(true);
}

/// Что решает о таблице `<style>`, вставленного или изменённого в документе (Blink
/// `StyleElement::CreateSheetOrModule`).
#[derive(Clone, Copy)]
enum Gate<'s> {
    /// Контекста исполнения нет — таблицы нет.
    Lost,
    /// Документ без окна: политики CSP окна-создателя.
    Creator(Gc<'s, crate::Window>),
}

/// Мутация `<style>` на потоке может оставить его без таблицы.
fn gated() -> bool {
    LOST.get() || crate::csp::any_inline_style()
}

/// Условие документа, к которому подключён `n`; `None` — таблица есть. Документ с окном под CSP
/// таблицы получает (долг ADR 106, часть 2).
fn gate_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gate<'s>> {
    if !gated() {
        return None;
    }
    let doc = node::doc_of(cx, n)?;
    let gate = match node::execution_window(cx, doc) {
        None => Gate::Lost,
        Some(_) if node::window_of(cx, doc).is_some() => return None,
        Some(w) => Gate::Creator(w),
    };
    <Node as NodeMethods<Dom>>::is_connected(n, cx).then_some(gate)
}

/// Blink `StyleElement::Process` подключённого `<style>` `n`: отметка, что таблицы нет, или
/// условия CSP на этот момент. Текст сверяет с ними первое чтение ([`key_of`]): до следующей
/// мутации он тот же.
fn process<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, gate: Gate<'s>) {
    if !owns_sheet(&n) || n.is_html_element("link") {
        return;
    }
    let (denied, csp) = match gate {
        Gate::Lost => (true, None),
        Gate::Creator(w) => (false, crate::csp::InlineStyle::new(cx, w, n).map(Box::new)),
    };
    if denied || csp.is_some() {
        MARKED.set(true);
    }
    n.ensure_rare(cx).image.with(cx, |s| (s.style_denied, s.style_csp) = (denied, csp));
}

/// Blink `StyleElement::ClearSheet` / `LinkStyle::ClearSheet`: таблица `s` элемента `n` теряет
/// владельца; изменённая или выключенная уходит и из каскада.
fn clear_sheet<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, s: Gc<'s, CssStyleSheet>) {
    s.owner.set(cx, None);
    n.ensure_rare(cx).cssom_sheet.set(cx, None);
    if s.mutated.get() || s.disabled.get() {
        let doc = if crate::shadow::is_connected(cx, n) { node::doc_of(cx, n) } else { None };
        crate::rendering::sheets_changed(cx, doc);
    }
}

/// Дети `n`, данные его ребёнка или атрибут `type` записаны, в том числе прежним значением
/// (Blink `StyleElement::ChildrenChanged` → `Process`): таблица `<style>` будет новой.
pub(crate) fn source_changed<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    if let Some(g) = gate_of(cx, n) {
        process(cx, n, g);
    }
    if n.is_html_element("style") && <Node as NodeMethods<Dom>>::is_connected(n, cx) {
        note_base(cx, n);
    }
    clear_inline(cx, n);
}

/// Подключённый HTML-элемент `style` `n` получает новую таблицу: её база — базовый адрес документа
/// в этот момент (Blink `StyleEngine::CreateSheet`, `InlineParserContext`). Смена адреса документа
/// и `<base>` таблиц не пересоздаёт (`StyleEngine::BaseURLChanged`).
pub(crate) fn note_base<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Arc<str> {
    let base: Arc<str> = <Node as NodeMethods<Dom>>::base_uri(n, cx).into();
    n.ensure_rare(cx).image.with(cx, |s| s.style_base = Some(base.clone()));
    base
}

/// База таблицы `<style>` `n` ([`note_base`]); не запомненная (`style` из SVG) — текущий базовый
/// адрес.
pub(crate) fn style_base<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Arc<str> {
    match n.rare(cx).and_then(|r| r.image.with(cx, |s| s.style_base.clone())) {
        Some(base) => base,
        None => <Node as NodeMethods<Dom>>::base_uri(n, cx).into(),
    }
}

fn clear_inline<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    if SEEN.get()
        && let Some(s) = n.rare(cx).and_then(|r| r.cssom_sheet.get(cx))
        && matches!(s.key, Some(SheetKey::Inline { .. }))
    {
        clear_sheet(cx, n, s);
    }
}

/// Ребёнок `child` вставляется в `parent` или снимается с него (`detached`): кроме таблицы
/// `parent`, теряют свои таблицы элементы снятого поддерева с тенями (Blink `RemovedFrom`).
/// Отметки бывают только у подключённых `<style>` документов без окна, поэтому снятое поддерево
/// документа с окном обходится лишь ради таблиц.
pub(crate) fn tree_changed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>, detached: bool) {
    if !SEEN.get() && !gated() {
        return;
    }
    let gate = gate_of(cx, parent);
    if let Some(g) = gate {
        process(cx, parent, g);
    }
    clear_inline(cx, parent);
    let walk = if detached { SEEN.get() || (gate.is_some() && MARKED.get()) } else { gate.is_some() };
    let mut cur = walk.then_some(child);
    while let Some(n) = cur {
        if let (Some(g), false) = (gate, detached) {
            process(cx, n, g);
        } else if let Some(r) = n.rare(cx) {
            r.image.with(cx, |s| (s.style_denied, s.style_csp) = (false, None));
            if let Some(s) = r.cssom_sheet.get(cx) {
                clear_sheet(cx, n, s);
            }
        }
        cur = crate::shadow::next_including(cx, n, child);
    }
}

/// Элемент, у которого бывает таблица: `link` или `style` (HTML, SVG).
pub(crate) fn owns_sheet(n: &Node) -> bool {
    n.qual_name().is_some_and(|q| match &*q.local {
        "link" => q.ns == html5ever::ns!(html),
        "style" => q.ns == html5ever::ns!(html) || q.ns == html5ever::ns!(svg),
        _ => false,
    })
}

/// Элемент `style` (HTML, SVG).
pub(crate) fn is_style(n: &Gc<'_, Node>) -> bool {
    owns_sheet(n) && !n.is_html_element("link")
}

/// Источник таблицы элемента `n` (`link` с полученным ответом или `style` в документе) и окно
/// документа; у `<style>`, не закрытого разборщиком, нет (Blink `has_finished_parsing_children_`).
/// Документу без окна (`DOMParser`, `createHTMLDocument`, содержимое `template`) для `<style>`
/// хватает контекста создателя (Blink `CreateSheetOrModule`), `link` там не загружается. Документ
/// без контекста (снятый кадр) хранит таблицы, которые были при нём (`style_denied` — остальные);
/// под CSP создателя решают условия последней вставки или правки (`style_csp`).
fn key_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<(SheetKey, Option<Gc<'s, crate::Window>>)> {
    if !<Node as NodeMethods<Dom>>::is_connected(n, cx) {
        return None;
    }
    let doc = node::doc_of(cx, n)?;
    let w = node::window_of(cx, doc);
    if n.is_html_element("link") {
        w?;
        let key = n.rare(cx)?.image.with(cx, |s| s.sheet.clone())?;
        return Some((SheetKey::Link(key), w));
    }
    if (!LOST.get() && node::execution_window(cx, doc).is_none())
        || n.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.style_parsing || s.style_denied))
    {
        return None;
    }
    let (text, _) = crate::style::style_sheet_of(cx, n)?;
    if let Some(r) = n.rare(cx)
        && let Some(csp) = r.image.with(cx, |s| s.style_csp.take())
        && !csp.allows(&text)
    {
        r.image.with(cx, |s| s.style_denied = true);
        return None;
    }
    let base = style_base(cx, n);
    Some((SheetKey::Inline { text, base }, w))
}

/// Таблица `<style>` документа без окна: мимо таблиц окна (их ключ — без режима quirks) и без
/// запросов `@import`.
fn windowless_sheet<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, text: &str, base: &str) -> Arc<Parsed> {
    let (platform, quirks) = platform_ctx(cx, Some(n));
    let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
    let sheet = css::parse_stylesheet(text, &css::Context { enabled: &enabled, ua_sheet: false, quirks });
    let imports = sheet.rules.iter().filter(|r| matches!(r, css::Rule::Import(_))).map(|_| None).collect();
    let isolated = !untra_js::current_world(cx).is_main();
    Arc::new(Parsed { url: base.to_owned(), sheet: Arc::new(sheet), imports, bad_import: false, referrer_policy: None, isolated })
}

/// Таблица `<style>` документа без окна загружена с ошибкой: любой её `@import` не загружается
/// (Blink: у документа без кадра запросы отклоняются), кроме ложного `supports()` и адреса самой
/// таблицы.
pub(crate) fn windowless_fails<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, text: &str, base: &str) -> bool {
    if !crate::sheets::may_have_import(text) {
        return false;
    }
    let parsed = windowless_sheet(cx, n, text, base);
    crate::sheets::starts_import(&parsed.sheet, base)
}

/// Содержимое таблицы `<style>` `n`, изменённое через CSSOM.
pub(crate) fn mutated_contents<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Arc<Parsed>> {
    let s = n.rare(cx)?.cssom_sheet.get(cx)?;
    (s.mutated.get() && matches!(s.key, Some(SheetKey::Inline { .. }))).then(|| s.contents())
}

/// `LinkStyle.sheet` (Blink `LinkStyle::sheet_`, `StyleElement::sheet_`): один объект, пока
/// источник тот же; нет таблицы — `null`. Объект `<style>` снимают сами мутации
/// ([`source_changed`], [`tree_changed`]), поэтому имеющийся отдаётся без чтения текста; у
/// `<link>` сверяется ключ ответа.
pub(crate) fn sheet_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, CssStyleSheet>> {
    if let Some((r, s)) = n.rare(cx).and_then(|r| Some((r, r.cssom_sheet.get(cx)?))) {
        let current = match &s.key {
            Some(SheetKey::Link(k)) => r.image.with(cx, |i| i.sheet.as_ref() == Some(k)),
            _ => true,
        };
        if current {
            return Some(s);
        }
        clear_sheet(cx, n, s);
    }
    let (key, w) = key_of(cx, n)?;
    let original = match &key {
        SheetKey::Link(k) => w?.with_sheets(|s| s.parsed(k))?,
        SheetKey::Inline { text, base } => match w {
            Some(w) => {
                let quirks = node::doc_of(cx, n).is_some_and(|d| d.quirks(cx) == Quirks::Full);
                crate::sheets::inline_sheet(cx, w, text, base, quirks)
            }
            None => windowless_sheet(cx, n, text, base),
        },
    };
    let link = n.is_html_element("link");
    let href = link
        .then(|| n.attribute(cx, "href"))
        .flatten()
        .and_then(|h| node::encoding_parse_url(cx, n, h.trim_matches(crate::hints::is_html_space)).ok())
        .map(|u| u.as_str().to_owned());
    // Blink `Response::IsCorsSameOrigin`: режим CORS (ответ получен — проверка прошла) или
    // адрес ответа того же происхождения, что документ; `data:` — того же.
    let origin_clean = !link
        || n.attribute(cx, "crossorigin").is_some()
        || {
            let u = untra_url::Url::parse(&original.url);
            u.as_str().starts_with("data:") || { let o = untra_url::Origin::from_url(&u); !o.is_opaque() && w.is_some_and(|w| o == untra_url::Origin::from_url(&w.origin_url(cx))) }
        };
    let title = n.attribute(cx, "title");
    let s = CssStyleSheet::new(cx, Some(n), Some(key), original, href, title, origin_clean);
    n.ensure_rare(cx).cssom_sheet.set(cx, Some(s));
    SEEN.set(true);
    Some(s)
}

impl HTMLStyleElementMethods<Dom> for Node {
    fn blocking<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::blocking(cx, this)
    }
    fn sheet<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, CssStyleSheet>> {
        sheet_of(cx, this)
    }
    /// Blink `HTMLStyleElement::disabled`: признак таблицы; без неё `false`, запись — ничего.
    fn disabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        sheet_of(cx, this).is_some_and(|s| s.disabled.get())
    }
    fn set_disabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        if let Some(s) = sheet_of(cx, this) {
            <CssStyleSheet as StyleSheetMethods<Dom>>::set_disabled(s, cx, value);
        }
    }
}

// ---------- StyleSheetList ----------

#[derive(Trace)]
pub struct StyleSheetList {
    wrapper: WrapperSlot,
    doc: Member<Node>,
}

impl Wrappable for StyleSheetList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "StyleSheetList"
    }
}

/// `DocumentOrShadowRoot.styleSheets` документа (`[SameObject]`).
pub(crate) fn style_sheets<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, StyleSheetList> {
    let rare = doc.ensure_rare(cx);
    if let Some(l) = rare.style_sheets.get(cx) {
        return l;
    }
    let l = Gc::new(cx, StyleSheetList { wrapper: WrapperSlot::new(), doc: Member::empty() });
    l.doc.set(cx, Some(doc));
    rare.style_sheets.set(cx, Some(l));
    l
}

impl StyleSheetList {
    /// Blink `StyleEngine::StyleSheetsForStyleSheetList`: таблицы `link`/`style` документа в
    /// порядке дерева (в том числе выключенные и альтернативные), без теневых деревьев.
    /// Возвращает таблицу номер `want` (`None` — дальше конца) и число пройденных таблиц.
    fn nth<'s>(&self, cx: &mut Scope<'s, '_>, want: usize) -> (Option<Gc<'s, CssStyleSheet>>, usize) {
        let Some(doc) = self.doc.get(cx) else { return (None, 0) };
        let mut count = 0;
        let mut cur = node::next_in_tree(cx, doc, doc);
        while let Some(n) = cur {
            if owns_sheet(&n)
                && let Some(s) = sheet_of(cx, n)
            {
                if count == want {
                    return (Some(s), count);
                }
                count += 1;
            }
            cur = node::next_in_tree(cx, n, doc);
        }
        (None, count)
    }
}

impl StyleSheetListMethods<Dom> for StyleSheetList {
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, CssStyleSheet>> {
        this.nth(cx, index as usize).0
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.nth(cx, usize::MAX).1).unwrap_or(u32::MAX)
    }
    /// Blink `StyleSheetList::GetNamedItem`: таблица элемента `style` с этим `id`.
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, CssStyleSheet>> {
        let doc = this.doc.get(cx)?;
        let el = crate::document::element_by_id(cx, doc, &name)?;
        if !el.is_html_element("style") {
            return None;
        }
        sheet_of(cx, el)
    }
    fn supported_names<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<String> {
        Vec::new()
    }
}

// ---------- CSSRuleList ----------

#[derive(Trace)]
pub struct CssRuleList {
    wrapper: WrapperSlot,
    sheet: Member<CssStyleSheet>,
    rule: Member<CssRule>,
}

impl Wrappable for CssRuleList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CSSRuleList"
    }
}

impl CSSRuleListMethods<Dom> for CssRuleList {
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, CssRule>> {
        if let Some(s) = this.sheet.get(cx) {
            return CssStyleSheet::rule_at(s, cx, index as usize);
        }
        let r = this.rule.get(cx)?;
        CssRule::child_at(r, cx, index as usize)
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let n = if let Some(s) = this.sheet.get(cx) {
            s.len()
        } else {
            this.rule
                .get(cx)
                .and_then(|r| r.with_rule(cx, |c| keyframes_of(c).map_or_else(|| children_of(c).len(), |k| k.keyframes().len())))
                .unwrap_or(0)
        };
        u32::try_from(n).unwrap_or(u32::MAX)
    }
}

// ---------- CSSRule ----------

#[derive(Trace)]
pub struct CssRule {
    wrapper: WrapperSlot,
    /// `parentStyleSheet` (у правила верхнего уровня — пока оно в таблице).
    sheet: Member<CssStyleSheet>,
    /// `parentRule`.
    parent: Member<CssRule>,
    /// Индекс у родителя; действует, только если на этом месте сам объект
    /// ([`RuleWrappers::index_of`]).
    #[no_trace]
    index: Cell<usize>,
    /// Объекты вложенных правил или кадров `@keyframes`.
    children: RuleWrappers,
    child_list: Member<CssRuleList>,
    /// `style` (`CSSStyleRule`, `CSSFontFaceRule`, `CSSNestedDeclarations`).
    style: Member<crate::cssom::CssStyleDeclaration>,
    #[no_trace]
    interface: &'static str,
    #[no_trace]
    type_: u16,
    /// Данные удалённого правила (Blink: объект хранит свой `StyleRuleBase`).
    #[no_trace]
    detached: RefCell<Option<css::Rule>>,
    /// Данные удалённого кадра `CSSKeyframeRule` (Blink: объект хранит свой `StyleRuleKeyframe`).
    #[no_trace]
    detached_keyframe: RefCell<Option<css::KeyframeRule>>,
}

impl Wrappable for CssRule {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.interface
    }
}

/// Интерфейс и `CSSRule.type` правила (Blink `StyleRuleBase::CreateCSSOMWrapper`).
fn interface_of(r: &css::Rule) -> (&'static str, u16) {
    match r {
        css::Rule::Style(_) => ("CSSStyleRule", 1),
        css::Rule::NestedDeclarations(_) => ("CSSNestedDeclarations", 0),
        css::Rule::Media(_) => ("CSSMediaRule", 4),
        css::Rule::Supports(_) => ("CSSSupportsRule", 12),
        css::Rule::Import(_) => ("CSSImportRule", 3),
        css::Rule::Namespace(_) => ("CSSNamespaceRule", 10),
        css::Rule::LayerStatement(_) => ("CSSLayerStatementRule", 0),
        css::Rule::LayerBlock(_) => ("CSSLayerBlockRule", 0),
        css::Rule::Unparsed(u) => match u.name.as_str() {
            "font-face" => ("CSSFontFaceRule", 5),
            "page" => ("CSSPageRule", 6),
            "keyframes" | "-webkit-keyframes" => ("CSSKeyframesRule", 7),
            "counter-style" => ("CSSCounterStyleRule", 11),
            "property" => ("CSSPropertyRule", 0),
            "container" => ("CSSContainerRule", 0),
            "scope" => ("CSSScopeRule", 0),
            _ => ("CSSRule", 0),
        },
    }
}

fn keyframes_of(r: &css::Rule) -> Option<&css::KeyframesRule> {
    match r {
        css::Rule::Unparsed(u) => u.keyframes(),
        _ => None,
    }
}

/// Вложенные правила (Blink `CSSGroupingRule`, `CSSStyleRule.cssRules`).
fn children_of(r: &css::Rule) -> &[css::Rule] {
    match r {
        css::Rule::Style(s) => &s.rules,
        css::Rule::Media(m) => &m.rules,
        css::Rule::Supports(s) => &s.rules,
        css::Rule::LayerBlock(l) => &l.rules,
        css::Rule::Unparsed(u) => u.container().map(|c| c.rules.as_slice()).or(u.scope().map(|s| s.rules.as_slice())).unwrap_or(&[]),
        _ => &[],
    }
}

impl CssRule {
    fn build<'s>(
        cx: &mut Scope<'s, '_>,
        sheet: Option<Gc<'s, CssStyleSheet>>,
        parent: Option<Gc<'s, CssRule>>,
        interface: &'static str,
        type_: u16,
    ) -> Gc<'s, CssRule> {
        let r = Gc::new(
            cx,
            CssRule {
                wrapper: WrapperSlot::new(),
                sheet: Member::empty(),
                parent: Member::empty(),
                index: Cell::new(0),
                children: RuleWrappers::new(),
                child_list: Member::empty(),
                style: Member::empty(),
                interface,
                type_,
                detached: RefCell::new(None),
                detached_keyframe: RefCell::new(None),
            },
        );
        r.sheet.set(cx, sheet);
        r.parent.set(cx, parent);
        r
    }

    /// Правило удалено из таблицы (Blink `SetParentStyleSheet(nullptr)`): хранит свои данные.
    fn detach<'s>(&self, cx: &mut Scope<'s, '_>, rule: css::Rule) {
        *self.detached.borrow_mut() = Some(rule);
        self.sheet.set(cx, None);
    }

    /// Правило `@property`.
    fn with_property<'s, R>(&self, cx: &mut Scope<'s, '_>, f: impl FnOnce(&css::PropertyRule) -> R) -> Option<R> {
        self.with_rule(cx, |r| match r {
            css::Rule::Unparsed(u) => u.property().map(f),
            _ => None,
        })
        .flatten()
    }

    /// Данные правила: путь индексов от таблицы или удалённого предка.
    fn with_rule<'s, R>(&self, cx: &mut Scope<'s, '_>, f: impl FnOnce(&css::Rule) -> R) -> Option<R> {
        if let Some(r) = &*self.detached.borrow() {
            return Some(f(r));
        }
        let mut path = vec![self.index_in_parent(cx)?];
        let mut sheet = self.sheet.get(cx);
        let mut cur = self.parent.get(cx);
        while let Some(p) = cur {
            if let Some(r) = &*p.detached.borrow() {
                return descend(r, &path).map(f);
            }
            path.push(p.index_in_parent(cx)?);
            sheet = p.sheet.get(cx);
            cur = p.parent.get(cx);
        }
        let contents = sheet?.contents();
        let (&top, rest) = path.split_last()?;
        descend(contents.sheet.rules.get(top)?, rest).map(f)
    }

    /// Объект вложенного правила или кадра `i` (Blink `CSSGroupingRule::Item`,
    /// `CSSKeyframesRule::Item`).
    fn child_at<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, CssRule>> {
        if let Some(r) = this.children.get(cx, i) {
            return Some(r);
        }
        let (len, (interface, type_)) = this
            .with_rule(cx, |r| match keyframes_of(r) {
                Some(k) => k.keyframes().get(i).map(|_| (k.keyframes().len(), ("CSSKeyframeRule", 8))),
                None => children_of(r).get(i).map(|c| (children_of(r).len(), interface_of(c))),
            })
            .flatten()?;
        let r = CssRule::build(cx, None, Some(this), interface, type_);
        this.children.add(cx, i, len, r);
        Some(r)
    }

    /// Таблица правила: у вложенного — таблица верхнего предка, у удалённого — нет.
    fn parent_sheet<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, CssStyleSheet>> {
        if self.detached.borrow().is_some() {
            return None;
        }
        let mut cur = self.parent.get(cx);
        let mut sheet = self.sheet.get(cx);
        while let Some(p) = cur {
            if p.detached.borrow().is_some() {
                return None;
            }
            sheet = p.sheet.get(cx);
            cur = p.parent.get(cx);
        }
        sheet
    }

    /// Число кадров `@keyframes` (Blink `CSSKeyframesRule::length`).
    fn keyframes_len<'s>(&self, cx: &mut Scope<'s, '_>) -> usize {
        self.with_rule(cx, |r| keyframes_of(r).map_or(0, |k| k.keyframes().len())).unwrap_or(0)
    }

    /// Данные кадра: своя копия у удалённого, иначе кадр по индексу в правиле `@keyframes`.
    fn with_keyframe<'s, R>(&self, cx: &mut Scope<'s, '_>, f: impl FnOnce(&css::KeyframeRule) -> R) -> Option<R> {
        if let Some(k) = &*self.detached_keyframe.borrow() {
            return Some(f(k));
        }
        let parent = self.parent.get(cx)?;
        let i = self.index_in_parent(cx)?;
        parent.with_rule(cx, |r| keyframes_of(r).and_then(|k| k.keyframes().get(i)).map(f)).flatten()
    }

    /// Изменение кадра (Blink `RuleMutationScope` правила кадра).
    fn mutate_keyframe<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut css::KeyframeRule)) {
        if let Some(k) = this.detached_keyframe.borrow_mut().as_mut() {
            f(k);
            return;
        }
        let Some(parent) = this.parent.get(cx) else { return };
        let Some(i) = this.index_in_parent(cx) else { return };
        CssRule::mutate(parent, cx, |r| {
            if let css::Rule::Unparsed(u) = r
                && let Some(mut k) = u.keyframes_mut()
                && let Some(frame) = k.keyframes_mut().get_mut(i)
            {
                f(frame);
            }
        });
    }

    fn text<'s>(&self, cx: &mut Scope<'s, '_>) -> String {
        let platform = node::current_window(cx).and_then(|w| w.profile().map(|p| crate::style::platform_of(p))).unwrap_or_else(untra_bindings::Platform::host);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        if self.interface == "CSSKeyframeRule" {
            return self.with_keyframe(cx, |k| k.css_text(&enabled)).unwrap_or_default();
        }
        self.with_rule(cx, |r| css_text(r, &enabled)).unwrap_or_default()
    }
}

/// Blink `CSSGroupingRule::AppendCSSTextForItems`.
fn append_items(out: &mut String, rules: &[css::Rule], enabled: &dyn Fn(&str) -> bool) {
    out.push_str(" {\n");
    for r in rules {
        let t = css_text(r, enabled);
        if !t.is_empty() {
            out.push_str("  ");
            out.push_str(&t);
            out.push('\n');
        }
    }
    out.push('}');
}

fn selector_text(s: &css::StyleRule) -> String {
    use cssparser::ToCss;
    s.selectors.to_css_string()
}

fn layer_name(n: &css::LayerName) -> String {
    n.iter()
        .map(|p| {
            let mut s = String::new();
            let _ = cssparser::serialize_identifier(p, &mut s);
            s
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// `CSSRule.cssText` (CSSOM §6.4.1 «serialize a CSS rule», Blink `*Rule::cssText`).
fn css_text(r: &css::Rule, enabled: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::new();
    match r {
        css::Rule::Style(s) => {
            out.push_str(&selector_text(s));
            out.push_str(" {");
            let decls = s.declarations.css_text(enabled);
            let rules: String = s
                .rules
                .iter()
                .map(|c| css_text(c, enabled))
                .filter(|t| !t.is_empty())
                .map(|t| format!("\n  {t}"))
                .collect();
            if decls.is_empty() && rules.is_empty() {
                out.push_str(" }");
            } else if rules.is_empty() {
                out.push(' ');
                out.push_str(&decls);
                out.push_str(" }");
            } else {
                if !decls.is_empty() {
                    out.push_str("\n  ");
                    out.push_str(&decls);
                }
                out.push_str(&rules);
                out.push_str("\n}");
            }
        }
        css::Rule::NestedDeclarations(d) => out.push_str(&d.css_text(enabled)),
        css::Rule::Media(m) => {
            out.push_str("@media");
            let text = m.media.media_text();
            if !text.is_empty() {
                out.push(' ');
                out.push_str(&text);
            }
            append_items(&mut out, &m.rules, enabled);
        }
        css::Rule::Supports(s) => {
            out.push_str("@supports ");
            out.push_str(&s.condition);
            append_items(&mut out, &s.rules, enabled);
        }
        css::Rule::Import(i) => {
            out.push_str("@import url(");
            let _ = cssparser::serialize_string(&i.href, &mut out);
            out.push(')');
            if let Some(l) = &i.layer {
                out.push_str(" layer");
                if !l.is_empty() {
                    out.push('(');
                    out.push_str(&layer_name(l));
                    out.push(')');
                }
            }
            if let Some(s) = &i.supports {
                out.push_str(" supports(");
                out.push_str(s);
                out.push(')');
            }
            let media = i.media.media_text();
            if !media.is_empty() {
                out.push(' ');
                out.push_str(&media);
            }
            out.push(';');
        }
        css::Rule::Namespace(n) => {
            out.push_str("@namespace ");
            if let Some(p) = n.prefix.as_deref().filter(|p| !p.is_empty()) {
                let _ = cssparser::serialize_identifier(p, &mut out);
                out.push(' ');
            }
            out.push_str("url(");
            let _ = cssparser::serialize_string(&n.uri, &mut out);
            out.push_str(");");
        }
        css::Rule::LayerStatement(names) => {
            out.push_str("@layer ");
            out.push_str(&names.iter().map(layer_name).collect::<Vec<_>>().join(", "));
            out.push(';');
        }
        css::Rule::LayerBlock(l) => {
            out.push_str("@layer");
            if !l.name.is_empty() {
                out.push(' ');
                out.push_str(&layer_name(&l.name));
            }
            append_items(&mut out, &l.rules, enabled);
        }
        // Blink `CSSPropertyRule::cssText`.
        css::Rule::Unparsed(u) if u.property().is_some() => {
            out.push_str(&u.property().map(|p| p.css_text()).unwrap_or_default());
        }
        // Blink `CSSFontFaceRule::cssText`: дескрипторы, разобранные как у `StyleRuleFontFace`.
        css::Rule::Unparsed(u) if u.name == "font-face" => {
            let ctx = css::Context { enabled, ua_sheet: false, quirks: false };
            out.push_str(&css::FontFaceRule::rule_css_text(u.block.as_deref().unwrap_or_default(), &ctx));
        }
        // Blink `CSSKeyframesRule::cssText`.
        css::Rule::Unparsed(u) if u.keyframes().is_some() => {
            return u.keyframes().map(|k| k.css_text(enabled)).unwrap_or_default();
        }
        // Правила, которые `untra-css` не разбирает: текст исходника (долг SPEC — сериализация Blink).
        css::Rule::Unparsed(u) => {
            out.push('@');
            out.push_str(&u.name);
            if !u.prelude.trim().is_empty() {
                out.push(' ');
                out.push_str(u.prelude.trim());
            }
            match &u.block {
                Some(b) if b.trim().is_empty() => out.push_str(" { }"),
                Some(b) => {
                    out.push_str(" { ");
                    out.push_str(b.trim());
                    out.push_str(" }");
                }
                None => out.push(';'),
            }
        }
    }
    out
}

/// Правило по пути индексов от `r` (путь — от листа к корню).
fn descend<'a>(mut r: &'a css::Rule, path: &[usize]) -> Option<&'a css::Rule> {
    for &i in path.iter().rev() {
        r = children_of(r).get(i)?;
    }
    Some(r)
}

/// Вложенные правила для записи (те же, что [`children_of`], кроме `@container`/`@scope`).
fn children_of_mut(r: &mut css::Rule) -> Option<&mut Vec<css::Rule>> {
    match r {
        css::Rule::Style(s) => Some(&mut s.rules),
        css::Rule::Media(m) => Some(&mut m.rules),
        css::Rule::Supports(s) => Some(&mut s.rules),
        css::Rule::LayerBlock(l) => Some(&mut l.rules),
        _ => None,
    }
}

/// Путь `path` от правила `r` проходит через [`children_of_mut`]: иначе правки нет и содержимое
/// таблицы не меняется.
fn writable(mut r: &css::Rule, path: &[usize]) -> bool {
    for &i in path.iter().rev() {
        if !matches!(r, css::Rule::Style(_) | css::Rule::Media(_) | css::Rule::Supports(_) | css::Rule::LayerBlock(_)) {
            return false;
        }
        let Some(c) = children_of(r).get(i) else { return false };
        r = c;
    }
    true
}

/// Объявления правила для `CSSStyleDeclaration` правила (`style`).
pub(crate) enum RuleDecls {
    /// `CSSStyleRule`, `CSSNestedDeclarations`: блок свойств.
    Style(css::DeclarationBlock),
    /// `CSSFontFaceRule`: тело `@font-face` (дескрипторы).
    FontFace(String),
}

impl CssRule {
    /// Индекс объекта правила среди детей родителя (или правил таблицы).
    fn index_in_parent<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<usize> {
        match self.parent.get(cx) {
            Some(p) => p.children.index_of(cx, self),
            None => self.sheet.get(cx)?.wrappers.index_of(cx, self),
        }
    }

    /// Изменение данных правила (Blink `CSSStyleSheet::RuleMutationScope`): правило в таблице —
    /// новое содержимое таблицы; удалённое — своя копия.
    fn mutate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: impl FnOnce(&mut css::Rule)) {
        let mut path = Vec::new();
        let mut cur = this;
        loop {
            if let Some(r) = cur.detached.borrow_mut().as_mut() {
                let mut target = Some(r);
                for &i in path.iter().rev() {
                    target = target.and_then(children_of_mut).and_then(|c| c.get_mut(i));
                }
                if let Some(t) = target {
                    f(t);
                }
                return;
            }
            let Some(i) = cur.index_in_parent(cx) else { return };
            path.push(i);
            match cur.parent.get(cx) {
                Some(p) => cur = p,
                None => break,
            }
        }
        let Some(sheet) = cur.sheet.get(cx) else { return };
        let Some((&top, rest)) = path.split_last() else { return };
        if !sheet.contents().sheet.rules.get(top).is_some_and(|r| writable(r, rest)) {
            return;
        }
        sheet.edit(cx, Some(top), |rules, _| {
            let mut target = rules.get_mut(top);
            for &i in rest.iter().rev() {
                target = target.and_then(children_of_mut).and_then(|c| c.get_mut(i));
            }
            if let Some(t) = target {
                f(t);
            }
        });
    }
}

/// Правило — кадр `CSSKeyframeRule`.
pub(crate) fn is_keyframe(rule: Gc<'_, CssRule>) -> bool {
    rule.interface == "CSSKeyframeRule"
}

/// Объявления правила `rule` (`None` — у правила нет `style`).
pub(crate) fn rule_decls<'s>(cx: &mut Scope<'s, '_>, rule: Gc<'s, CssRule>) -> Option<RuleDecls> {
    if rule.interface == "CSSKeyframeRule" {
        return rule.with_keyframe(cx, |k| RuleDecls::Style(k.declarations().clone()));
    }
    rule.with_rule(cx, |r| match r {
        css::Rule::Style(s) => Some(RuleDecls::Style(s.declarations.clone())),
        css::Rule::NestedDeclarations(d) => Some(RuleDecls::Style(d.clone())),
        css::Rule::Unparsed(u) if u.name == "font-face" => Some(RuleDecls::FontFace(u.block.clone().unwrap_or_default())),
        _ => None,
    })
    .flatten()
}

/// Запись объявлений правила `rule` (`CSSStyleDeclaration` правила).
pub(crate) fn set_rule_decls<'s>(cx: &mut Scope<'s, '_>, rule: Gc<'s, CssRule>, decls: RuleDecls) {
    if rule.interface == "CSSKeyframeRule" {
        if let RuleDecls::Style(b) = decls {
            CssRule::mutate_keyframe(rule, cx, |k| *k.declarations_mut() = b);
        }
        return;
    }
    CssRule::mutate(rule, cx, |r| match (r, decls) {
        (css::Rule::Style(s), RuleDecls::Style(b)) => s.declarations = b,
        (css::Rule::NestedDeclarations(d), RuleDecls::Style(b)) => *d = b,
        (css::Rule::Unparsed(u), RuleDecls::FontFace(b)) => u.block = Some(b),
        _ => {}
    });
}

/// `style` правила (`[SameObject, PutForwards=cssText]`).
fn rule_style<'s>(this: Gc<'s, CssRule>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
    if let Some(d) = this.style.get(cx) {
        return d;
    }
    let d = crate::cssom::CssStyleDeclaration::of_rule(cx, this);
    this.style.set(cx, Some(d));
    d
}

impl CSSRuleMethods<Dom> for CssRule {
    fn type_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        this.type_
    }
    fn css_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.text(cx)
    }
    /// Blink `CSSRule::setCSSText`: ничего не делает.
    fn set_css_text<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _value: String) {}
    fn parent_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, CssRule>> {
        this.parent.get(cx)
    }
    fn parent_style_sheet<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, CssStyleSheet>> {
        let mut cur = this;
        while let Some(p) = cur.parent.get(cx) {
            cur = p;
        }
        if cur.detached.borrow().is_some() {
            return None;
        }
        cur.sheet.get(cx)
    }
}

/// `cssRules` правила (`[SameObject]`).
fn child_list<'s>(this: Gc<'s, CssRule>, cx: &mut Scope<'s, '_>) -> Gc<'s, CssRuleList> {
    if let Some(l) = this.child_list.get(cx) {
        return l;
    }
    let l = Gc::new(cx, CssRuleList { wrapper: WrapperSlot::new(), sheet: Member::empty(), rule: Member::empty() });
    l.rule.set(cx, Some(this));
    this.child_list.set(cx, Some(l));
    l
}

impl CSSStyleRuleMethods<Dom> for CssRule {
    fn selector_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_rule(cx, |r| match r {
            css::Rule::Style(s) => selector_text(s),
            _ => String::new(),
        })
        .unwrap_or_default()
    }
    /// Blink `CSSStyleRule::setSelectorText`: неверный список не меняет правило. Вложенное
    /// правило (разбор относительно `&`) — долг: не меняется.
    fn set_selector_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        if this.parent.get(cx).is_some_and(|p| p.type_ == 1) {
            return;
        }
        let Some(list) = css::parse_selector_list(&value) else { return };
        CssRule::mutate(this, cx, |r| {
            if let css::Rule::Style(s) = r {
                s.selectors = list;
            }
        });
    }
    fn css_rules<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, CssRuleList> {
        child_list(this, cx)
    }
    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        rule_style(this, cx)
    }
}

impl CSSGroupingRuleMethods<Dom> for CssRule {
    fn css_rules<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, CssRuleList> {
        child_list(this, cx)
    }
}

impl CSSConditionRuleMethods<Dom> for CssRule {
    fn condition_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_rule(cx, |r| match r {
            css::Rule::Media(m) => m.media.media_text(),
            css::Rule::Supports(s) => s.condition.clone(),
            _ => String::new(),
        })
        .unwrap_or_default()
    }
}

impl CSSImportRuleMethods<Dom> for CssRule {
    fn href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_rule(cx, |r| match r {
            css::Rule::Import(i) => i.href.clone(),
            _ => String::new(),
        })
        .unwrap_or_default()
    }
}

impl CSSNamespaceRuleMethods<Dom> for CssRule {
    fn namespace_uri<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_rule(cx, |r| match r {
            css::Rule::Namespace(n) => n.uri.clone(),
            _ => String::new(),
        })
        .unwrap_or_default()
    }
    fn prefix<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_rule(cx, |r| match r {
            css::Rule::Namespace(n) => n.prefix.clone().unwrap_or_default(),
            _ => String::new(),
        })
        .unwrap_or_default()
    }
}

impl CSSMediaRuleMethods<Dom> for CssRule {}
impl CSSSupportsRuleMethods<Dom> for CssRule {}
impl CSSLayerBlockRuleMethods<Dom> for CssRule {}
impl CSSLayerStatementRuleMethods<Dom> for CssRule {}
impl CSSNestedDeclarationsMethods<Dom> for CssRule {
    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        rule_style(this, cx)
    }
}
impl CSSFontFaceRuleMethods<Dom> for CssRule {
    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        rule_style(this, cx)
    }
}
impl CSSPageRuleMethods<Dom> for CssRule {}
impl CSSKeyframesRuleMethods<Dom> for CssRule {
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_rule(cx, |r| keyframes_of(r).map(|k| k.name().to_owned())).flatten().unwrap_or_default()
    }
    fn set_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        CssRule::mutate(this, cx, |r| {
            if let css::Rule::Unparsed(u) = r
                && let Some(mut k) = u.keyframes_mut()
            {
                k.set_name(&value);
            }
        });
    }
    fn css_rules<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, CssRuleList> {
        child_list(this, cx)
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.keyframes_len(cx)).unwrap_or(u32::MAX)
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, CssRule>> {
        CssRule::child_at(this, cx, index as usize)
    }
    /// Blink `CSSKeyframesRule::appendRule`: не разобранное правило молча отбрасывается.
    fn append_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, rule: String) {
        let owner = this.parent_sheet(cx).and_then(|s| s.owner.get(cx));
        let (platform, quirks) = platform_ctx(cx, owner);
        let enabled = move |name: &str| untra_bindings::runtime_enabled(name, platform);
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks };
        let Some(frame) = css::KeyframeRule::parse(&rule, &ctx) else { return };
        let before = this.keyframes_len(cx);
        CssRule::mutate(this, cx, |r| {
            if let css::Rule::Unparsed(u) = r
                && let Some(mut k) = u.keyframes_mut()
            {
                k.keyframes_mut().push(frame);
            }
        });
        if this.keyframes_len(cx) == before + 1 {
            this.children.insert(before);
        }
    }
    /// Blink `CSSKeyframesRule::deleteRule`: последний кадр с этими ключами; объект кадра теряет
    /// родителя, но хранит свои данные.
    fn delete_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, select: String) {
        let Some(i) = this.with_rule(cx, |r| keyframes_of(r).and_then(|k| k.find_keyframe_index(&select))).flatten() else {
            return;
        };
        let before = this.keyframes_len(cx);
        let frame = this.with_rule(cx, |r| keyframes_of(r).and_then(|k| k.keyframes().get(i).cloned())).flatten();
        CssRule::mutate(this, cx, |r| {
            if let css::Rule::Unparsed(u) = r
                && let Some(mut k) = u.keyframes_mut()
            {
                k.keyframes_mut().remove(i);
            }
        });
        if this.keyframes_len(cx) < before
            && let Some(w) = this.children.remove(cx, i)
        {
            *w.detached_keyframe.borrow_mut() = frame;
            w.parent.set(cx, None);
        }
    }
    fn find_rule<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, select: String) -> Option<Gc<'s, CssRule>> {
        let i = this.with_rule(cx, |r| keyframes_of(r).and_then(|k| k.find_keyframe_index(&select))).flatten()?;
        Self::indexed_get(this, cx, u32::try_from(i).ok()?)
    }
}

impl CSSKeyframeRuleMethods<Dom> for CssRule {
    fn key_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_keyframe(cx, |k| k.key_text()).unwrap_or_default()
    }
    /// Blink `CSSKeyframeRule::setKeyText`: неверный список — `SyntaxError`.
    fn set_key_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let mut ok = true;
        CssRule::mutate_keyframe(this, cx, |k| ok = k.set_key_text(&value));
        if ok {
            Ok(())
        } else {
            Err(dom_err("SyntaxError", format!("The key '{value}' is invalid and cannot be parsed")))
        }
    }
    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        rule_style(this, cx)
    }
}
impl CSSCounterStyleRuleMethods<Dom> for CssRule {}
impl CSSPropertyRuleMethods<Dom> for CssRule {
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_property(cx, |p| p.name().to_owned()).unwrap_or_default()
    }
    fn syntax<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_property(cx, |p| p.syntax_text().to_owned()).unwrap_or_default()
    }
    fn inherits<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.with_property(cx, |p| p.inherits()).unwrap_or_default()
    }
    /// `null` — дескриптора нет.
    fn initial_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        this.with_property(cx, |p| p.initial_text().map(str::to_owned)).flatten()
    }
}
impl CSSContainerRuleMethods<Dom> for CssRule {}
impl CSSScopeRuleMethods<Dom> for CssRule {}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_parse(text: &str) -> Option<css::Rule> {
        let enabled = |_: &str| true;
        parse_rule(text, &css::Context { enabled: &enabled, ua_sheet: false, quirks: false })
    }

    #[test]
    fn one_rule_only() {
        assert!(ctx_parse("a { color: red }").is_some());
        assert!(ctx_parse("  @media screen { a { } }  ").is_some());
        assert!(ctx_parse("@import url(a.css);").is_some());
        assert!(ctx_parse("a { } b { }").is_none());
        assert!(ctx_parse("a { } garbage").is_none());
        assert!(ctx_parse("").is_none());
        assert!(ctx_parse("@charset \"utf-8\";").is_none());
    }

    #[test]
    fn insert_order() {
        let r = |t: &str| ctx_parse(t).unwrap();
        let rules = vec![r("@import url(a.css);"), r("@namespace svg url(x);"), r("a { }")];
        assert!(insert_allowed(&rules, 0, &r("@import url(b.css);")));
        assert!(!insert_allowed(&rules, 0, &r("b { }")));
        assert!(!insert_allowed(&rules, 3, &r("@import url(b.css);")));
        // `@namespace` при обычных правилах — нельзя.
        assert!(!insert_allowed(&rules, 2, &r("@namespace url(y);")));
        assert!(insert_allowed(&rules, 3, &r("b { }")));
        assert!(!delete_allowed(&rules, 1));
    }

    #[test]
    fn serialization() {
        let enabled = |_: &str| true;
        let t = |s: &str| css_text(&ctx_parse(s).unwrap(), &enabled);
        assert_eq!(t("a{}"), "a { }");
        assert_eq!(t("a{color:red}"), "a { color: red; }");
        assert_eq!(t("@media screen{a{color:red}}"), "@media screen {\n  a { color: red; }\n}");
        assert_eq!(t("@import 'x.css' screen;"), "@import url(\"x.css\") screen;");
        assert_eq!(t("@namespace svg 'http://x';"), "@namespace svg url(\"http://x\");");
        assert_eq!(t("@layer a,b.c;"), "@layer a, b.c;");
    }
}
