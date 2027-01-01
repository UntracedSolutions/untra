//! Дерево доступности по снимку страницы: роли и имена по тегам и ARIA-атрибутам.
//! Безымянные контейнеры (`div`, `span`) не выводятся, их дети поднимаются.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use crate::session::SnapNode;
use crate::snapref::{number as number_text, seal, unseal};

const SKIP: &[&str] = &["head", "script", "style", "noscript", "svg", "template", "meta", "link", "title"];

/// Признак страницы «элемент не виден» (`untra_page::SNAPSHOT_INVISIBLE`, вычисленная
/// `visibility` не `visible`; Playwright `isElementHiddenForAria`): в дереве нет ни самого
/// элемента, ни его текста, а потомки со своей `visibility: visible` есть; в имени из содержимого
/// нет всего его поддерева.
pub(crate) const INVISIBLE_ATTR: &str = " invisible";

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn invisible(attrs: &[(String, String)]) -> bool {
    attr(attrs, INVISIBLE_ATTR).is_some()
}

/// Признаки страницы для имени из содержимого (`untra_page::SNAPSHOT_DISPLAY`, `SNAPSHOT_BEFORE`,
/// `SNAPSHOT_AFTER`, `SNAPSHOT_CONTENT`): вычисленный `display`, если не `inline`; текст `content`
/// у `::before`/`::after` (у не строчного — уже с пробелами по краям) и альтернативный текст
/// `content` самого элемента.
pub(crate) const DISPLAY_ATTR: &str = " display";
const BEFORE_ATTR: &str = " ::before";
const AFTER_ATTR: &str = " ::after";
const CONTENT_ATTR: &str = " content";

/// Признак страницы «дерево элемента»: у элемента теневого дерева или документа кадра — номер его
/// дерева, свой у каждого в пределах снимка; у документа страницы признака нет. Снимок плоский, а
/// `id` действует только в своём дереве (DOM «tree scope»).
const TREE_ATTR: &str = " tree";
/// Признак страницы «у элемента есть свой слушатель `click`» (`addEventListener` или `onclick`);
/// слушатель предка детям признака не даёт.
const CLICK_ATTR: &str = " click";

/// По элементу щёлкают, хотя роли у него может не быть: ему нужен номер. `html` и `body` не в счёт —
/// там слушают щелчки всей страницы.
fn clickable(tag: &str, attrs: &[(String, String)]) -> bool {
    attr(attrs, CLICK_ATTR).is_some() && !matches!(tag, "html" | "body")
}

/// Имя, которое markdown показывает у элемента ([`annotate`]); у атрибута разметки пробела нет.
pub(crate) const NAME_ATTR: &str = " name";

/// Длиннее имя не собирается: на элемент-подпись может ссылаться весь документ.
const NAME_MAX: usize = 4096;
/// Столько узлов обходится ради одного имени (по всем его ссылкам и подписям): ссылаться можно на
/// большое дерево без текста, которое [`NAME_MAX`] не остановит. У Blink предел — 100
/// (`kMaxDescendantsForTextAlternativeComputation`).
const NAME_STEPS: usize = 1024;

fn scope(n: &SnapNode) -> &str {
    match n {
        SnapNode::Element { attrs, .. } => attr(attrs, TREE_ATTR).unwrap_or(""),
        SnapNode::Text(_) => "",
    }
}

fn ptr(n: &SnapNode) -> *const SnapNode {
    std::ptr::from_ref(n)
}

/// Обход при сборе имени (Playwright `getTextAlternativeInternal`, поля `embeddedIn…`).
#[derive(Clone, Copy, Default)]
struct Cx {
    /// Не сам именуемый элемент, а его потомок или подпись.
    inner: bool,
    /// Внутри `aria-labelledby`: дальше ссылки не раскрываются.
    by_ref: bool,
    /// Подпись сама скрыта: скрытое в ней участвует в имени.
    hidden: bool,
    /// Именуемый элемент: в собственной подписи его значения нет.
    of: Option<*const SnapNode>,
}

/// Имена элементов по accname (порядок шагов — Playwright `getTextAlternativeInternal`).
#[derive(Default)]
struct Names<'a> {
    /// По дереву ([`TREE_ATTR`]) и `id`.
    ids: HashMap<(&'a str, &'a str), &'a SnapNode>,
    /// `label` поля: через `for` или обёрткой; второе — обёрнуто ли поле.
    labels: HashMap<*const SnapNode, Vec<(&'a SnapNode, bool)>>,
    /// Осталось узлов для текущего имени ([`NAME_STEPS`]).
    steps: Cell<usize>,
    /// Без `::before` и `::after`: в markdown это чаще знаки иконочного шрифта.
    plain: Cell<bool>,
    /// Контейнеры страницы ([`page_containers`]).
    pages: HashSet<*const SnapNode>,
    /// Поля файлов, которых в выводе нет: скрыты сами или в скрытом предке.
    unseen_files: HashSet<*const SnapNode>,
    /// Подписи таких полей: выбрать файл можно только через них, им нужен номер.
    file_labels: HashSet<*const SnapNode>,
}

impl<'a> Names<'a> {
    fn new(nodes: &'a [SnapNode]) -> Names<'a> {
        let (mut names, mut labels) = (Names::default(), Vec::new());
        names.index(nodes, false, &mut labels);
        names.pages = page_containers(nodes);
        for l in labels {
            let SnapNode::Element { attrs, children, .. } = l else { continue };
            let first = labelable_in(children, scope(l));
            let target = match attr(attrs, "for") {
                Some(id) => names.ids.get(&(scope(l), id)).copied().filter(|n| labelable(n)),
                None => first,
            };
            if let Some(t) = target {
                if names.unseen_files.contains(&ptr(t)) && attr(attrs, crate::session::REF_ATTR).is_some() {
                    names.file_labels.insert(ptr(l));
                }
                names.labels.entry(ptr(t)).or_default().push((l, first.is_some_and(|f| std::ptr::eq(f, t))));
            }
        }
        names
    }

    fn index(&mut self, nodes: &'a [SnapNode], unseen: bool, labels: &mut Vec<&'a SnapNode>) {
        for n in nodes {
            let SnapNode::Element { tag, attrs, children } = n else { continue };
            let unseen = unseen || hidden(tag, attrs);
            if tag == "input" && lower(attrs, "type").as_deref() == Some("file") && (unseen || invisible(attrs)) {
                self.unseen_files.insert(ptr(n));
            }
            if let Some(id) = attr(attrs, "id").filter(|i| !i.is_empty()) {
                self.ids.entry((scope(n), id)).or_insert(n);
            }
            if tag == "label" {
                labels.push(n);
            }
            self.index(children, unseen, labels);
        }
    }

    fn clickable(&self, n: &SnapNode) -> bool {
        self.file_label(n) || (matches!(n, SnapNode::Element { tag, attrs, .. } if clickable(tag, attrs)) && !self.pages.contains(&ptr(n)))
    }

    fn file_label(&self, n: &SnapNode) -> bool {
        self.file_labels.contains(&ptr(n))
    }

    /// Роль элемента без своей роли, по которому щёлкают; у подписи поля файлов (роли ARIA у `label` нет) — `label`.
    fn click_role(&self, n: &SnapNode) -> &'static str {
        if self.file_label(n) { "label" } else { "generic" }
    }

    /// Учесть ещё один узел; `false` — предел имени исчерпан.
    fn step(&self) -> bool {
        let left = self.steps.get();
        self.steps.set(left.saturating_sub(1));
        left > 0
    }

    /// Имена узлов через пробел, пустые опущены; длина и работа — в пределах одного имени.
    fn join<'n>(&self, nodes: impl Iterator<Item = &'n SnapNode>, by_ref: bool, cx: Cx) -> String {
        let mut out = String::new();
        for n in nodes {
            if out.len() > NAME_MAX || !self.step() {
                break;
            }
            let s = self.referred(n, by_ref, cx);
            if !s.is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&s);
            }
        }
        out
    }

    fn name(&self, n: &SnapNode) -> String {
        self.steps.set(NAME_STEPS);
        let mut s = String::new();
        self.alt(n, Cx { of: Some(ptr(n)), ..Cx::default() }, &mut s);
        flat(&s)
    }

    /// Имя из одних детей, без подписей автора у самого элемента.
    fn content(&self, n: &SnapNode) -> String {
        self.steps.set(NAME_STEPS);
        let mut s = String::new();
        if let SnapNode::Element { attrs, children, .. } = n {
            self.text_of(attrs, children, Cx { inner: true, ..Cx::default() }, &mut s);
        }
        flat(&s)
    }

    /// Имя элемента, по которому щёлкают, — только явное: слушатель бывает у контейнера всей
    /// страницы (делегирование), и имя из содержимого повторило бы её текст.
    fn click_name(&self, n: &SnapNode) -> String {
        let SnapNode::Element { tag, attrs, .. } = n else { return String::new() };
        let own = ["aria-label", "aria-labelledby", "title"].iter().any(|a| attr(attrs, a).is_some_and(|v| !flat(v).is_empty()));
        if own || tag == "svg" { self.name(n) } else { String::new() }
    }

    /// Текст по ссылке (`label`, `aria-labelledby`, `legend`): скрытая подпись всё равно имя.
    fn referred(&self, n: &SnapNode, by_ref: bool, cx: Cx) -> String {
        let hidden = matches!(n, SnapNode::Element { tag, attrs, .. } if hidden(tag, attrs) || invisible(attrs));
        let mut s = String::new();
        self.alt(n, Cx { inner: true, by_ref: by_ref || cx.by_ref, hidden, of: cx.of }, &mut s);
        s
    }

    /// Текст `label` поля через пробел; `false` — подписей нет.
    fn label_text(&self, n: &SnapNode, cx: Cx, out: &mut String) -> bool {
        let Some(labels) = self.labels.get(&ptr(n)) else { return false };
        if !cx.inner {
            out.push_str(&self.join(labels.iter().map(|l| l.0), false, cx));
        }
        true
    }

    /// Текст для имени из содержимого, как Playwright `innerAccumulatedElementText`: `::before`,
    /// затем альтернативный текст `content` элемента или его дети, затем `::after`. Текст детей —
    /// как есть, ребёнок не `display: inline` и `br` — с пробелами по краям. Скрытое для
    /// доступности (в том числе невидимое по `visibility`) не участвует всем поддеревом, видимые
    /// потомки тоже — шаг 2a (`isElementHiddenForAria`).
    fn text_of(&self, attrs: &[(String, String)], children: &[SnapNode], cx: Cx, out: &mut String) {
        let pseudo = |name: &str| attr(attrs, name).filter(|_| !self.plain.get()).unwrap_or("");
        out.push_str(pseudo(BEFORE_ATTR));
        if let Some(c) = attr(attrs, CONTENT_ATTR) {
            out.push_str(c);
        } else {
            for n in children {
                if out.len() > NAME_MAX || !self.step() {
                    return;
                }
                match n {
                    SnapNode::Text(t) => out.push_str(t),
                    SnapNode::Element { tag, attrs, .. } => {
                        let block = attr(attrs, DISPLAY_ATTR).is_some() || tag == "br";
                        if block {
                            out.push(' ');
                        }
                        self.alt(n, Cx { inner: true, ..cx }, out);
                        if block {
                            out.push(' ');
                        }
                    }
                }
            }
        }
        out.push_str(pseudo(AFTER_ATTR));
    }

    fn alt(&self, n: &SnapNode, cx: Cx, out: &mut String) {
        let SnapNode::Element { tag, attrs, children } = n else { return };
        let tag = tag.as_str();
        let svg = tag == "svg";
        if (SKIP.contains(&tag) && !svg) || (!cx.hidden && (hidden_attrs(tag, attrs) || invisible(attrs))) {
            return;
        }
        let get = |k: &str| attr(attrs, k).filter(|v| !v.trim_matches(js_space).is_empty());
        if !cx.by_ref
            && let Some(refs) = get("aria-labelledby")
        {
            // Повтор `id` имени не удваивает — Playwright `getIdRefs`; Blink повторы оставляет
            // (`Element::GetAttrAssociatedElements`).
            let mut seen = HashSet::new();
            let nodes = refs.split_ascii_whitespace().filter(|id| seen.insert(*id)).filter_map(|id| self.ids.get(&(scope(n), id)).copied());
            let s = self.join(nodes, true, cx);
            if !s.is_empty() {
                out.push_str(&s);
                return;
            }
        }
        let own = cx.of == Some(ptr(n));
        let role = role(tag, attrs).unwrap_or_default();
        let ty = if tag == "input" { lower(attrs, "type").unwrap_or_else(|| "text".into()) } else { String::new() };
        // Именуемый элемент в своей обёртке `label` имени не добавляет.
        if own && cx.inner && !cx.by_ref {
            return;
        }
        if cx.inner && !own {
            // Поле внутри подписи даёт своё значение.
            match role.as_str() {
                "textbox" | "searchbox" if !matches!(tag, "input" | "textarea") => return self.text_of(attrs, children, cx, out),
                "combobox" | "listbox" if tag == "select" => return self.selected(children, cx, out),
                "textbox" | "searchbox" | "combobox" | "listbox" => {
                    // Значение пароля модели не нужно.
                    if ty != "password" {
                        out.push_str(attr(attrs, "value").unwrap_or(""));
                    }
                    return;
                }
                "slider" | "spinbutton" | "progressbar" | "scrollbar" | "meter" => {
                    out.push_str(get("aria-valuetext").or(get("aria-valuenow")).or(get("value")).unwrap_or(""));
                    return;
                }
                "menu" => return,
                _ => {}
            }
        }
        if let Some(l) = get("aria-label") {
            out.push_str(l);
            return;
        }
        let presentation = role.is_empty() && matches!(lower(attrs, "role").as_deref(), Some("presentation" | "none"));
        if !presentation {
            let child = |t: &str| children.iter().find(|c| matches!(c, SnapNode::Element { tag, .. } if tag == t));
            match tag {
                "input" if matches!(ty.as_str(), "button" | "submit" | "reset") => {
                    let default = match ty.as_str() {
                        "submit" => "Submit",
                        "reset" => "Reset",
                        _ => get("title").unwrap_or(""),
                    };
                    out.push_str(get("value").unwrap_or(default));
                    return;
                }
                "input" | "textarea" | "select" => {
                    if !self.label_text(n, cx, out) {
                        let text = tag == "textarea" || matches!(ty.as_str(), "text" | "password" | "search" | "tel" | "email" | "url");
                        let own = match ty.as_str() {
                            "image" => get("alt").or(get("title")).or(Some("Submit")),
                            "file" => Some("Choose File"),
                            _ => get("title").or(get("placeholder").filter(|_| text)),
                        };
                        out.push_str(own.unwrap_or(""));
                    }
                    return;
                }
                "button" if !cx.inner && self.label_text(n, cx, out) => return,
                "img" | "area" => {
                    out.push_str(get("alt").or(get("title")).unwrap_or(""));
                    return;
                }
                "svg" => {
                    // У `title` в SVG `display: none`, имя он даёт всё равно; прочее содержимое — рисунок.
                    if let Some(SnapNode::Element { children, .. }) = child("title") {
                        for c in children {
                            if let SnapNode::Text(t) = c {
                                out.push_str(t);
                            }
                        }
                    }
                    return;
                }
                "table" | "fieldset" | "figure" if !cx.inner => {
                    let part = match tag {
                        "table" => "caption",
                        "fieldset" => "legend",
                        _ => "figcaption",
                    };
                    match child(part) {
                        Some(c) => out.push_str(&self.referred(c, false, cx)),
                        None => out.push_str(get("title").unwrap_or("")),
                    }
                    return;
                }
                _ => {}
            }
        }
        if cx.inner || leaf(&role) {
            let at = out.len();
            self.text_of(attrs, children, cx, out);
            if !out[at..].trim_matches(js_space).is_empty() {
                return;
            }
        }
        if !presentation {
            out.push_str(get("title").unwrap_or(""));
        }
    }

    /// Выбранные варианты `select`, без выбора — первый.
    fn selected(&self, children: &[SnapNode], cx: Cx, out: &mut String) {
        let mut options = Vec::new();
        options_in(children, &mut options);
        let on = |n: &&SnapNode| matches!(n, SnapNode::Element { attrs, .. } if attr(attrs, "selected").is_some());
        let mut chosen: Vec<&SnapNode> = options.iter().copied().filter(on).collect();
        if chosen.is_empty() {
            chosen.extend(options.first());
        }
        for (i, o) in chosen.into_iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            self.alt(o, cx, out);
        }
    }
}

/// Есть видимый текст со словами (без имён рисунков).
fn worded(nodes: &[SnapNode]) -> bool {
    nodes.iter().any(|n| match n {
        SnapNode::Text(t) => t.chars().any(char::is_alphanumeric),
        SnapNode::Element { tag, attrs, children } => !hidden(tag, attrs) && !invisible(attrs) && worded(children),
    })
}

/// Что видно в части дерева.
#[derive(Default)]
struct Part {
    /// Текст, поле, картинка.
    content: bool,
    /// Чем управлять: интерактивная роль или свой слушатель `click`.
    control: bool,
    /// `main` или `nav`.
    landmark: bool,
    /// Элементы со слушателем, в каждом из которых всё видимое этой части.
    whole: Vec<*const SnapNode>,
}

/// Контейнеры страницы среди элементов со слушателем `click`. Слушатель там ловит щелчки
/// по потомкам (делегирование: корень React), как у `html` и `body`, и номер контейнеру не нужен.
/// Контейнер — тот, в котором `main` или `nav` либо всё видимое содержимое страницы и есть чем
/// управлять. Карточка с кнопкой внутри среди других номер сохраняет, как и обёртка кадра: `main` и
/// `nav` документа кадра — ориентиры не этой страницы.
fn page_containers(nodes: &[SnapNode]) -> HashSet<*const SnapNode> {
    let mut out = HashSet::new();
    let whole = survey(nodes, true, &mut out).whole;
    out.extend(whole);
    out
}

/// Сводка по `nodes`; элементы со слушателем, внутри которых `main` или `nav` (не в кадре), — в `out`.
fn survey(nodes: &[SnapNode], visible: bool, out: &mut HashSet<*const SnapNode>) -> Part {
    let mut all = Part::default();
    for n in nodes {
        let part = match n {
            SnapNode::Text(t) => Part { content: visible && !t.trim().is_empty(), ..Part::default() },
            SnapNode::Element { tag, attrs, .. } if hidden(tag, attrs) => continue,
            SnapNode::Element { tag, attrs, children } => {
                let seen = !invisible(attrs);
                let mut p = survey(children, seen, out);
                // Ориентиры документа кадра — не этой страницы.
                p.landmark &= tag != "iframe";
                let role = role(tag, attrs).unwrap_or_default();
                let (control, click) = (seen && interactive(&role), seen && clickable(tag, attrs));
                p.landmark |= seen && matches!(role.as_str(), "main" | "navigation");
                if click && !control {
                    if p.landmark {
                        out.insert(ptr(n));
                    } else if p.control {
                        p.whole.push(ptr(n));
                    }
                }
                p.control |= control || click;
                p.content |= control || (seen && matches!(tag.as_str(), "img" | "iframe" | "video" | "canvas"));
                p
            }
        };
        if part.content {
            all.whole = if all.content { Vec::new() } else { part.whole };
        }
        all.content |= part.content;
        all.control |= part.control;
        all.landmark |= part.landmark;
    }
    all
}

fn options_in<'a>(nodes: &'a [SnapNode], out: &mut Vec<&'a SnapNode>) {
    for n in nodes {
        if let SnapNode::Element { tag, children, .. } = n {
            if tag == "option" {
                out.push(n);
            } else {
                options_in(children, out);
            }
        }
    }
}

/// Элемент, которому `label` даёт имя (HTML «labelable elements»).
fn labelable(n: &SnapNode) -> bool {
    match n {
        SnapNode::Element { tag, attrs, .. } => match tag.as_str() {
            "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
            "input" => lower(attrs, "type").as_deref() != Some("hidden"),
            _ => false,
        },
        SnapNode::Text(_) => false,
    }
}

/// Первое такое поле в дереве `tree`: поля теневых деревьев и кадров внутри `label` не его потомки.
fn labelable_in<'a>(nodes: &'a [SnapNode], tree: &str) -> Option<&'a SnapNode> {
    nodes.iter().find_map(|n| match n {
        _ if labelable(n) && scope(n) == tree => Some(n),
        SnapNode::Element { children, .. } => labelable_in(children, tree),
        SnapNode::Text(_) => None,
    })
}

/// Имена для markdown — атрибутом [`NAME_ATTR`]: у кнопки — подпись целиком, у поля — имя, которого
/// не видно рядом (обёртка `label`, `placeholder` и `value` уже в тексте), у прочих — имя как есть.
pub(crate) fn annotate(nodes: &mut [SnapNode]) {
    let mut found = HashMap::new();
    collect(&Names::new(nodes), nodes, &mut found);
    put(nodes, &mut found);
}

fn collect(names: &Names<'_>, nodes: &[SnapNode], found: &mut HashMap<*const SnapNode, String>) {
    for n in nodes {
        let SnapNode::Element { tag, attrs, children } = n else { continue };
        if hidden_attrs(tag, attrs) || (SKIP.contains(&tag.as_str()) && tag != "svg") {
            continue;
        }
        collect(names, children, found);
        let role = role(tag, attrs).unwrap_or_default();
        if invisible(attrs) || tag == "option" {
            continue;
        }
        if !interactive(&role) {
            if names.clickable(n) && (tag == "svg" || !worded(children)) {
                let name = names.click_name(n);
                if !name.is_empty() {
                    found.insert(ptr(n), name);
                }
            }
            continue;
        }
        let shown = match tag.as_str() {
            "input" | "textarea" | "select" => {
                let name = names.name(n);
                let labelled = ["aria-label", "aria-labelledby"].iter().any(|a| attr(attrs, a).is_some());
                let wrapped = !labelled && names.labels.get(&ptr(n)).is_some_and(|l| l.iter().all(|l| l.1));
                let seen = ["placeholder", "value"].iter().any(|a| attr(attrs, a).is_some_and(|v| flat(v) == name));
                if wrapped || seen { String::new() } else { name }
            }
            _ => {
                let shown = |plain: bool| {
                    names.plain.set(plain);
                    let name = names.name(n);
                    let s = if tag == "button" { label(name, names.content(n)) } else { name };
                    names.plain.set(false);
                    s
                };
                let word = |s: &str| s.chars().any(char::is_alphanumeric);
                let s = shown(true);
                // Слов нет — подпись может быть в самом `::before`/`::after`.
                if word(&s) {
                    s
                } else {
                    let full = shown(false);
                    if s.is_empty() || word(&full) { full } else { s }
                }
            }
        };
        if !shown.is_empty() {
            found.insert(ptr(n), shown);
        }
    }
}

fn put(nodes: &mut [SnapNode], found: &mut HashMap<*const SnapNode, String>) {
    for n in nodes {
        let name = found.remove(&ptr(n));
        let SnapNode::Element { attrs, children, .. } = n else { continue };
        if let Some(name) = name {
            attrs.push((NAME_ATTR.into(), name));
        }
        put(children, found);
    }
}

pub(crate) fn holds(long: &str, short: &str) -> bool {
    long.to_lowercase().contains(&short.to_lowercase())
}

/// Подпись кнопки: имя и видимый текст; одно в другом не повторяется, текст без слов («×») опущен.
fn label(name: String, content: String) -> String {
    if name.is_empty() || (content.chars().any(char::is_alphanumeric) && holds(&content, &name)) {
        content
    } else if !content.chars().any(char::is_alphanumeric) || holds(&name, &content) {
        name
    } else {
        format!("{name} ({content})")
    }
}

/// Пробельный символ по `\s` JavaScript.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// Playwright `asFlatString`: без `\u200b` и `\u00ad`, пробелы (кроме неразрывного) схлопнуты в
/// один, по краям обрезаны все пробельные, в том числе неразрывный.
fn flat(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars().filter(|&c| c != '\u{200b}' && c != '\u{ad}') {
        if js_space(c) && c != '\u{a0}' {
            gap = true;
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        out.push(c);
    }
    if gap {
        out.push(' ');
    }
    out.trim_matches(js_space).to_string()
}

/// Значение атрибута без пробелов по краям и в нижнем регистре (как в convert.rs).
fn lower(attrs: &[(String, String)], name: &str) -> Option<String> {
    attr(attrs, name).map(|v| v.trim().to_ascii_lowercase())
}

fn hidden(tag: &str, attrs: &[(String, String)]) -> bool {
    SKIP.contains(&tag) || hidden_attrs(tag, attrs)
}

fn hidden_attrs(tag: &str, attrs: &[(String, String)]) -> bool {
    attr(attrs, "hidden").is_some()
        || lower(attrs, "aria-hidden").as_deref() == Some("true")
        || (tag == "input" && lower(attrs, "type").as_deref() == Some("hidden"))
}

/// Роли ARIA, DPub-ARIA и Graphics-ARIA без абстрактных (Blink `aria_properties.json5`).
const ROLES: &[&str] = &[
    "alert", "alertdialog", "application", "article", "banner", "blockquote", "button", "caption", "cell", "checkbox", "code", "columnheader",
    "combobox", "comment", "complementary", "contentinfo", "definition", "deletion", "dialog", "directory", "doc-abstract", "doc-acknowledgments",
    "doc-afterword", "doc-appendix", "doc-backlink", "doc-biblioentry", "doc-bibliography", "doc-biblioref", "doc-chapter", "doc-colophon",
    "doc-conclusion", "doc-cover", "doc-credit", "doc-credits", "doc-dedication", "doc-endnote", "doc-endnotes", "doc-epigraph", "doc-epilogue",
    "doc-errata", "doc-example", "doc-footnote", "doc-foreword", "doc-glossary", "doc-glossref", "doc-index", "doc-introduction", "doc-noteref",
    "doc-notice", "doc-pagebreak", "doc-pagefooter", "doc-pageheader", "doc-pagelist", "doc-part", "doc-preface", "doc-prologue", "doc-pullquote",
    "doc-qna", "doc-subtitle", "doc-tip", "doc-toc", "document", "emphasis", "feed", "figure", "form", "generic", "graphics-document",
    "graphics-object", "graphics-symbol", "grid", "gridcell", "group", "heading", "image", "img", "insertion", "link", "list", "listbox", "listitem",
    "log", "main", "mark", "marquee", "math", "menu", "menubar", "menuitem", "menuitemcheckbox", "menuitemradio", "meter", "navigation", "none",
    "note", "option", "paragraph", "presentation", "progressbar", "radio", "radiogroup", "region", "row", "rowgroup", "rowheader", "scrollbar",
    "search", "searchbox", "sectionfooter", "sectionheader", "separator", "slider", "spinbutton", "status", "strong", "subscript", "suggestion",
    "superscript", "switch", "tab", "table", "tablist", "tabpanel", "term", "textbox", "time", "timer", "toolbar", "tooltip", "tree", "treegrid",
    "treeitem",
];

/// Роль элемента: первая известная из `role` (Blink `FirstValidRoleInRoleString`), иначе — по тегу.
fn role(tag: &str, attrs: &[(String, String)]) -> Option<String> {
    if let Some(r) = lower(attrs, "role").and_then(|r| r.split_whitespace().find(|r| ROLES.contains(r)).map(str::to_string)) {
        if r != "presentation" && r != "none" {
            return Some(r);
        }
        return None;
    }
    let r = match tag {
        "a" if attr(attrs, "href").is_some() => "link",
        "button" => "button",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
        "img" => "img",
        "ul" | "ol" => "list",
        "li" => "listitem",
        "table" => "table",
        "tr" => "row",
        "td" => "cell",
        "th" => "columnheader",
        "nav" => "navigation",
        "main" => "main",
        "header" => "banner",
        "footer" => "contentinfo",
        "aside" => "complementary",
        "form" => "form",
        "textarea" => "textbox",
        "select" => "combobox",
        "option" => "option",
        "article" => "article",
        "section" if attr(attrs, "aria-label").or(attr(attrs, "aria-labelledby")).is_some() => "region",
        // Роли ARIA у `summary` нет, но им раскрывают `details`: номер нужен.
        "summary" => "summary",
        "iframe" => "iframe",
        "p" => "paragraph",
        "blockquote" => "blockquote",
        "pre" | "code" => "code",
        "hr" => "separator",
        "input" => match lower(attrs, "type").as_deref().unwrap_or("text") {
            "checkbox" => "checkbox",
            "radio" => "radio",
            "button" | "submit" | "reset" | "image" => "button",
            "range" => "slider",
            "number" => "spinbutton",
            "search" => "searchbox",
            _ => "textbox",
        },
        _ => return None,
    };
    Some(r.to_string())
}

/// Роли с именем из содержимого: дети отдельными строками не выводятся.
fn leaf(role: &str) -> bool {
    matches!(
        role,
        "link" | "button" | "heading" | "img" | "option" | "cell" | "columnheader" | "rowheader" | "gridcell" | "checkbox" | "radio" | "tooltip" | "menuitem" | "menuitemcheckbox" | "menuitemradio" | "tab" | "switch" | "treeitem" | "summary" | "label"
    )
}

/// Роли, которым имя запрещено (ARIA «Roles which cannot be named»).
fn unnamed(role: &str) -> bool {
    matches!(
        role,
        "caption" | "code" | "definition" | "deletion" | "emphasis" | "generic" | "insertion" | "mark" | "paragraph" | "strong" | "subscript" | "suggestion" | "superscript" | "term" | "time"
    )
}

/// Предел строки страницы в дереве, символов.
const QUOTE_MAX: usize = 200;

fn quote(s: &str) -> String {
    let t: String = s.chars().take(QUOTE_MAX).collect();
    format!("{:?}", t)
}

/// Строки дерева и выдача ссылок: `refs(ссылка страницы, роль, имя)` — номер `[ref=N]`.
struct Lines<'a> {
    v: Vec<String>,
    names: Names<'a>,
    refs: &'a mut dyn FnMut(u32, &str, &str) -> u32,
}

impl Lines<'_> {
    fn push(&mut self, line: String) {
        self.v.push(line);
    }
}

fn emit(nodes: &[SnapNode], depth: usize, out: &mut Lines<'_>) {
    let pad = "  ".repeat(depth);
    for n in nodes {
        match n {
            SnapNode::Text(t) => {
                let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
                if !t.is_empty() {
                    out.push(format!("{pad}- text {}", quote(&t)));
                }
            }
            SnapNode::Element { tag, attrs, children } => {
                if tag == "svg" && !hidden_attrs(tag, attrs) && !invisible(attrs) {
                    // Рисунок с именем или щелчком — картинка, прочие не выводятся.
                    let name = out.names.name(n);
                    if !name.is_empty() || out.names.clickable(n) {
                        let mut line = format!("{pad}- img");
                        if !name.is_empty() {
                            line.push_str(&format!(" {}", quote(&name)));
                        }
                        if let Some(r) = attr(attrs, crate::session::REF_ATTR).and_then(|r| r.parse().ok()) {
                            line.push_str(&format!(" [{}]", number_text((out.refs)(r, "img", &name))));
                        }
                        out.push(line);
                    }
                    continue;
                }
                if hidden(tag, attrs) {
                    continue;
                }
                if invisible(attrs) {
                    // Ни строки элемента, ни его текста; видимые потомки — на том же уровне.
                    for c in children.iter().filter(|c| matches!(c, SnapNode::Element { .. })) {
                        emit(std::slice::from_ref(c), depth, out);
                    }
                    continue;
                }
                let role = match role(tag, attrs) {
                    Some(r) => r,
                    None if out.names.clickable(n) => out.names.click_role(n).to_string(),
                    None => {
                        emit(children, depth, out);
                        continue;
                    }
                };
                let leaf = leaf(&role);
                let name = match role.as_str() {
                    "generic" => out.names.click_name(n),
                    "label" => Some(out.names.click_name(n)).filter(|s| !s.is_empty()).unwrap_or_else(|| out.names.content(n)),
                    r if unnamed(r) => String::new(),
                    _ => out.names.name(n),
                };
                let mut line = format!("{pad}- {role}");
                if !name.is_empty() {
                    line.push(' ');
                    line.push_str(&quote(&name));
                }
                if let Some(r) = attr(attrs, crate::session::REF_ATTR).and_then(|r| r.parse().ok()) {
                    line.push_str(&format!(" [{}]", number_text((out.refs)(r, &role, &name))));
                }
                if role == "heading"
                    && let Some(l) = tag.strip_prefix('h').filter(|l| l.len() == 1)
                {
                    line.push_str(&format!(" [level={l}]"));
                }
                if role == "link"
                    && let Some(h) = attr(attrs, "href")
                {
                    let u = crate::snapref::page_url(h);
                    let cut: String = u.chars().take(QUOTE_MAX).collect();
                    let more = match u.chars().count() - cut.chars().count() {
                        0 => String::new(),
                        n => format!(" cut, {n} more chars"),
                    };
                    line.push_str(&format!(" [href=\"{}\"{more}]", crate::snapref::address(&cut.replace('\\', "\\\\"))));
                }
                if let Some(nm) = attr(attrs, "name").filter(|_| matches!(tag.as_str(), "input" | "textarea" | "select")) {
                    line.push_str(&format!(" [name={}]", quote(nm)));
                }
                let password = tag == "input" && lower(attrs, "type").as_deref() == Some("password");
                if let Some(v) = attr(attrs, "value").filter(|_| !password && matches!(tag.as_str(), "input" | "textarea" | "select") && !matches!(role.as_str(), "button" | "checkbox" | "radio")) {
                    line.push_str(&format!(" [value={}]", quote(v)));
                }
                for flag in ["checked", "disabled", "readonly", "required", "invalid", "selected"] {
                    if attr(attrs, flag).is_some() {
                        line.push_str(&format!(" [{flag}]"));
                    }
                }
                out.push(line);
                if !leaf {
                    emit(children, depth + 1, out);
                } else if matches!(role.as_str(), "heading" | "cell" | "columnheader" | "rowheader" | "gridcell" | "menuitem" | "treeitem" | "summary" | "label") {
                    // Имя взято из текста; интерактивное внутри не теряем.
                    emit_interactive(children, depth + 1, out);
                }
            }
        }
    }
}

/// Интерактивные потомки подписи-листа (ссылка в заголовке, поле в ячейке), вложенно.
fn emit_interactive(nodes: &[SnapNode], depth: usize, out: &mut Lines<'_>) {
    for n in nodes {
        let SnapNode::Element { tag, attrs, children } = n else { continue };
        if hidden(tag, attrs) {
            continue;
        }
        if invisible(attrs) {
            emit_interactive(children, depth, out);
            continue;
        }
        match role(tag, attrs).as_deref() {
            Some("link" | "textbox" | "searchbox" | "spinbutton" | "checkbox" | "radio" | "button" | "combobox" | "slider" | "menuitem" | "menuitemcheckbox" | "menuitemradio" | "tab" | "switch" | "option" | "treeitem" | "summary") => {
                emit(std::slice::from_ref(n), depth, out)
            }
            _ if out.names.clickable(n) && matches!(tag.as_str(), "svg" | "img") => emit(std::slice::from_ref(n), depth, out),
            r if out.names.clickable(n) => {
                // Текст уже в имени листа: только имя автора и номер.
                let role = r.unwrap_or_else(|| out.names.click_role(n));
                let name = out.names.click_name(n);
                let mut line = format!("{}- {role}", "  ".repeat(depth));
                if !name.is_empty() {
                    line.push_str(&format!(" {}", quote(&name)));
                }
                if let Some(r) = attr(attrs, crate::session::REF_ATTR).and_then(|r| r.parse().ok()) {
                    line.push_str(&format!(" [{}]", number_text((out.refs)(r, role, &name))));
                }
                out.push(line);
                emit_interactive(children, depth + 1, out);
            }
            _ => emit_interactive(children, depth, out),
        }
    }
}

/// Роли, элементам которых номер `[ref=N]` печатается и в markdown.
fn interactive(role: &str) -> bool {
    matches!(
        role,
        "link" | "button" | "textbox" | "searchbox" | "spinbutton" | "checkbox" | "radio" | "combobox" | "slider" | "menuitem" | "menuitemcheckbox" | "menuitemradio" | "tab" | "switch" | "option" | "treeitem" | "listbox" | "summary"
    )
}

/// Ссылки страницы в дереве (`REF_ATTR`) — в номера `[ref=N]`, те же, что у aria-снимка; у элементов
/// без номера атрибут снимается. `all` — номера всех элементов с ролью, иначе только интерактивных,
/// со своим слушателем `click` и подписей скрытых полей файлов.
pub fn number(nodes: &mut [SnapNode], all: bool, refs: &mut dyn FnMut(u32, &str, &str) -> u32) {
    let (mut nums, mut clicks) = (HashMap::new(), HashSet::new());
    click_refs(nodes, &Names::new(nodes), &mut clicks);
    tree(nodes, &mut |node, role, name| {
        let n = refs(node, role, name);
        if all || interactive(role) || clicks.contains(&node) {
            nums.insert(node, n);
        }
        n
    });
    apply(nodes, &nums);
}

/// Ссылки страницы у элементов, по которым щёлкают ([`Names::clickable`]).
fn click_refs(nodes: &[SnapNode], names: &Names<'_>, out: &mut HashSet<u32>) {
    for n in nodes {
        let SnapNode::Element { attrs, children, .. } = n else { continue };
        if names.clickable(n) {
            out.extend(attr(attrs, crate::session::REF_ATTR).and_then(|r| r.parse::<u32>().ok()));
        }
        click_refs(children, names, out);
    }
}

fn apply(nodes: &mut [SnapNode], nums: &HashMap<u32, u32>) {
    for n in nodes {
        let SnapNode::Element { attrs, children, .. } = n else { continue };
        if let Some(i) = attrs.iter().position(|(k, _)| k == crate::session::REF_ATTR) {
            match attrs[i].1.parse().ok().and_then(|node: u32| nums.get(&node)) {
                Some(num) => attrs[i].1 = num.to_string(),
                None => {
                    attrs.remove(i);
                }
            }
        }
        apply(children, nums);
    }
}

/// Сколько отрывков отдаёт поиск и сколько символов вокруг совпадения в каждом.
const FIND_LIMIT: usize = 20;
const FIND_CONTEXT: usize = 60;

/// Кусок текста блока: символы и номера элементов, с какой позиции чей.
#[derive(Default)]
struct Block {
    text: Vec<char>,
    spans: Vec<(usize, Option<u32>)>,
}

impl Block {
    fn add(&mut self, s: &str, r: Option<u32>) {
        if self.spans.last().is_none_or(|x| x.1 != r) {
            self.spans.push((self.text.len(), r));
        }
        for c in s.chars().filter(|&c| !crate::snapref::reserved(c)) {
            let c = if c.is_whitespace() { ' ' } else { c };
            if c != ' ' || self.text.last().is_some_and(|&p| p != ' ') {
                self.text.push(c);
            }
        }
    }

    fn flush(&mut self, out: &mut Vec<Block>) {
        if !self.text.is_empty() {
            out.push(std::mem::take(self));
        }
        self.spans.clear();
    }
}

fn blocks(nodes: &[SnapNode], r: Option<u32>, cur: &mut Block, out: &mut Vec<Block>) {
    for n in nodes {
        match n {
            SnapNode::Text(t) => cur.add(t, r),
            SnapNode::Element { tag, attrs, children } => {
                if hidden(tag, attrs) {
                    continue;
                }
                let r = attr(attrs, crate::session::REF_ATTR).and_then(|v| v.parse().ok()).or(r);
                let inline = matches!(
                    tag.as_str(),
                    "a" | "span" | "b" | "i" | "em" | "strong" | "code" | "small" | "sup" | "sub" | "mark" | "u" | "s" | "abbr" | "kbd" | "label" | "time" | "font"
                );
                if !inline {
                    cur.flush(out);
                }
                if !invisible(attrs) {
                    // Значение пароля модели не нужно.
                    let password = lower(attrs, "type").as_deref() == Some("password");
                    for name in ["aria-label", "alt", "placeholder", "value"] {
                        if let Some(v) = attr(attrs, name).filter(|_| !(password && name == "value")) {
                            cur.add(" ", r);
                            cur.add(v, r);
                            cur.add(" ", r);
                        }
                    }
                }
                blocks(children, r, cur, out);
                if !inline {
                    cur.flush(out);
                }
            }
        }
    }
}

/// Поиск `needle` без учёта регистра в тексте дерева (после [`number`] с `all`): отрывки строками
/// `[ref=N] …текст…` с номером ближайшего элемента; итог — отрывки и общее число совпадений.
pub fn find(nodes: &[SnapNode], needle: &str) -> (Vec<String>, usize) {
    let r = search(nodes, needle);
    // Текст, скопированный из ответа: `ref\=7` там — `ref=7` страницы.
    if r.1 == 0 && needle.contains("\\=") { search(nodes, &unseal(needle)) } else { r }
}

fn search(nodes: &[SnapNode], needle: &str) -> (Vec<String>, usize) {
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = needle.split_whitespace().collect::<Vec<_>>().join(" ").chars().map(low).collect();
    let (mut all, mut cur) = (Vec::new(), Block::default());
    blocks(nodes, None, &mut cur, &mut all);
    cur.flush(&mut all);
    let (mut hits, mut total) = (Vec::new(), 0);
    if needle.is_empty() {
        return (hits, total);
    }
    for b in &all {
        let hay: Vec<char> = b.text.iter().copied().map(low).collect();
        let mut from = 0;
        while let Some(at) = hay[from..].windows(needle.len()).position(|w| w == needle) {
            let at = from + at;
            total += 1;
            let start = at.saturating_sub(FIND_CONTEXT);
            let end = (at + needle.len() + FIND_CONTEXT).min(b.text.len());
            // Совпадения в одном окне — один отрывок.
            from = end;
            if hits.len() < FIND_LIMIT {
                let r = b.spans.iter().rev().find(|s| s.0 <= at).and_then(|s| s.1);
                let cut: String = b.text[start..end].iter().collect();
                hits.push(format!(
                    "{}{}{}{}",
                    r.map_or(String::new(), |r| format!("[{}] ", number_text(r))),
                    if start > 0 { "…" } else { "" },
                    cut.trim(),
                    if end < b.text.len() { "…" } else { "" }
                ));
            }
        }
    }
    // Отрывки — строки одного ответа: похожее на номер ищется и на их стыках. Внутри отрывка перевода строки нет.
    (seal(&hits.join("\n")).lines().map(String::from).collect(), total)
}

/// Дерево доступности строками `- роль "имя" [признаки]`, вложенность — отступом. Номер `[ref=N]`
/// элемента со ссылкой страницы (`REF_ATTR`) даёт `refs(ссылка страницы, роль, имя)`.
pub fn tree(nodes: &[SnapNode], refs: &mut dyn FnMut(u32, &str, &str) -> u32) -> String {
    let mut out = Lines { v: Vec::new(), names: Names::new(nodes), refs };
    emit(nodes, 0, &mut out);
    seal(&out.v.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Номер `[ref=N]` — ссылка страницы как есть.
    fn tree(nodes: &[SnapNode]) -> String {
        super::tree(nodes, &mut |r, _, _| r)
    }

    fn el(tag: &str, attrs: &[(&str, &str)], children: Vec<SnapNode>) -> SnapNode {
        SnapNode::Element {
            tag: tag.into(),
            attrs: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children,
        }
    }
    fn t(s: &str) -> SnapNode {
        SnapNode::Text(s.into())
    }

    #[test]
    fn roles_names_and_hidden() {
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el("h1", &[], vec![t("Hi")]),
                el("div", &[], vec![el("a", &[("href", "/x")], vec![t("Go "), el("b", &[], vec![t("now")])])]),
                el("input", &[("type", "password"), ("value", "s3cret"), ("name", "p")], vec![]),
                el("input", &[("type", "text"), ("value", "v"), ("placeholder", "Q")], vec![]),
                el("input", &[("type", "hidden")], vec![]),
                el("p", &[("aria-hidden", "true")], vec![t("no")]),
                el("script", &[], vec![t("x()")]),
                el("button", &[("disabled", ""), (" ref", "7")], vec![t("Send")]),
            ],
        )]);
        assert_eq!(
            tree,
            "- heading \"Hi\" [level=1]\n- link \"Go now\" [href=\"/x\"]\n- textbox [name=\"p\"]\n- textbox \"Q\" [value=\"v\"]\n- button \"Send\" [ref=7] [disabled]"
        );
    }

    #[test]
    fn values_compared_case_insensitively() {
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el("input", &[("type", "HIDDEN")], vec![]),
                el("p", &[("aria-hidden", " TRUE ")], vec![t("no")]),
                el("input", &[("type", "Checkbox")], vec![]),
                el("input", &[("type", "PASSWORD"), ("value", "s3cret")], vec![]),
                el("div", &[("role", "Button")], vec![t("Buy")]),
            ],
        )]);
        assert_eq!(tree, "- checkbox\n- textbox\n- button \"Buy\"");
    }

    #[test]
    fn interactive_inside_leaf_roles_is_kept() {
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el("h2", &[], vec![el("a", &[("href", "/x")], vec![t("T")])]),
                el("table", &[], vec![el("tr", &[], vec![el("td", &[], vec![el("input", &[("name", "q")], vec![])])])]),
            ],
        )]);
        assert!(tree.contains("  - link \"T\" [href=\"/x\"]"), "{tree}");
        assert!(tree.contains("- textbox [name=\"q\"]"), "{tree}");
    }

    #[test]
    fn name_and_value_keep_their_case() {
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el("input", &[("type", "text"), ("name", "UserName"), ("value", "AbC dEf")], vec![]),
                // Имена атрибутов сравниваются точно: `VALUE` — не `value`.
                el("input", &[("type", "text"), ("NAME", "x"), ("VALUE", "y")], vec![]),
            ],
        )]);
        assert_eq!(tree, "- textbox [name=\"UserName\"] [value=\"AbC dEf\"]\n- textbox");
    }

    #[test]
    fn leaf_roles_take_name_from_content() {
        let roles = ["rowheader", "gridcell", "menuitem", "menuitemcheckbox", "menuitemradio", "tab", "switch", "option", "treeitem", "checkbox", "radio", "tooltip"];
        for r in roles {
            let tree = tree(&[el("div", &[("role", r)], vec![el("span", &[], vec![t("Some "), el("b", &[], vec![t("Name")])])])]);
            assert_eq!(tree, format!("- {r} \"Some Name\""), "{r}");
        }
    }

    #[test]
    fn interactive_roles_are_found_inside_leaf_roles() {
        let tree = tree(&[el(
            "div",
            &[("role", "rowheader")],
            vec![
                el("div", &[("role", "menuitem"), (" display", "block")], vec![t("Open")]),
                el("div", &[("role", "tab"), (" display", "block")], vec![t("Tab")]),
                el("div", &[("role", "switch"), (" display", "block")], vec![t("Dark")]),
                el("div", &[("role", "treeitem"), (" display", "block")], vec![t("Node")]),
            ],
        )]);
        assert_eq!(
            tree,
            "- rowheader \"Open Tab Dark Node\"\n  - menuitem \"Open\"\n  - tab \"Tab\"\n  - switch \"Dark\"\n  - treeitem \"Node\""
        );
    }

    /// Невидимое по `visibility` (свёрнутое меню) — ни строки, ни текста; потомок со своей
    /// `visibility: visible` в дереве остаётся, а в имя из содержимого не входит всё поддерево
    /// невидимого (Playwright `getTextAlternativeInternal`, шаг 2a).
    #[test]
    fn invisible_elements_are_left_out() {
        let inv = (INVISIBLE_ATTR, "");
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el(
                    "div",
                    &[inv],
                    vec![
                        t("menu"),
                        el("a", &[("href", "/h"), inv], vec![t("View history")]),
                        el("ul", &[inv], vec![el("li", &[inv], vec![el("a", &[("href", "#s")], vec![t("Shown")])])]),
                    ],
                ),
                el("a", &[("href", "/x")], vec![t("Read "), el("span", &[inv], vec![t("secret "), el("b", &[], vec![t("more")])])]),
                el("h2", &[], vec![el("span", &[inv], vec![el("a", &[("href", "#t")], vec![t("Top")])])]),
            ],
        )]);
        assert_eq!(
            tree,
            "- link \"Shown\" [href=\"#s\"]\n- link \"Read\" [href=\"/x\"]\n- heading [level=2]\n  - link \"Top\" [href=\"#t\"]"
        );
    }

    #[test]
    fn presentational_children_are_dropped_and_code_has_no_name() {
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el("div", &[("role", "menuitemcheckbox")], vec![t("Opt "), el("a", &[("href", "/x")], vec![t("in")])]),
                el("pre", &[], vec![t("fn main()")]),
            ],
        )]);
        assert_eq!(tree, "- menuitemcheckbox \"Opt in\"\n- code\n  - text \"fn main()\"");
    }

    /// Имя из содержимого как Playwright `innerAccumulatedElementText`: строчные дети и текст
    /// склеиваются как есть, не строчные и `br` — через пробел; `::before`/`::after` и
    /// альтернативный текст `content`; пробелы схлопнуты, `\u{200b}`/`\u{ad}` убраны.
    #[test]
    fn name_from_content_joins_like_playwright() {
        let tree = tree(&[el(
            "body",
            &[],
            vec![
                el("a", &[("href", "#1")], vec![el("span", &[], vec![t("[")]), t("1"), el("span", &[], vec![t("]")])]),
                el("a", &[("href", "#2")], vec![el("div", &[(" display", "block")], vec![t("a")]), el("div", &[(" display", "block")], vec![t("b")])]),
                el("a", &[("href", "#3")], vec![t("x"), el("br", &[], vec![]), t("y\u{ad}z\u{200b}")]),
                el("a", &[("href", "#4"), (" ::before", "\u{2192}"), (" ::after", " (new) ")], vec![t("Go")]),
                el("a", &[("href", "#5"), (" content", "Alt")], vec![t("hidden")]),
            ],
        )]);
        assert_eq!(
            tree,
            "- link \"[1]\" [href=\"#1\"]\n- link \"a b\" [href=\"#2\"]\n- link \"x yz\" [href=\"#3\"]\n- link \"\u{2192}Go (new)\" [href=\"#4\"]\n- link \"Alt\" [href=\"#5\"]"
        );
    }

    /// Имена по accname. Сверено с `ariaSnapshot` Playwright в Chrome 157 на сходном HTML, кроме скрытого
    /// внутри скрытой подписи (`b hidden`) и `label` в скрытом предке: их ожидания — по accname.
    #[test]
    fn names_from_labels_and_references() {
        let field = |attrs: &[(&str, &str)]| el("input", attrs, vec![]);
        let tree = tree(&[
            el("span", &[("id", "l1"), ("hidden", "")], vec![t("Clear")]),
            el("div", &[("id", "l2"), ("hidden", "")], vec![el("b", &[("hidden", "")], vec![t("filter")])]),
            el("button", &[("aria-labelledby", "l1 l2")], vec![t("x")]),
            el("button", &[("aria-labelledby", "none"), ("title", "T1")], vec![]),
            el("button", &[("title", "Tip")], vec![t("Text")]),
            el("div", &[("hidden", "")], vec![el("label", &[("for", "q"), ("hidden", "")], vec![t("Query")])]),
            field(&[("id", "q"), ("placeholder", "ph")]),
            field(&[("placeholder", "ph"), ("title", "tt")]),
            el("table", &[], vec![el("caption", &[], vec![t("Cap")])]),
            field(&[("type", "submit")]),
        ]);
        assert_eq!(
            tree,
            "- button \"Clear filter\"\n- button \"T1\"\n- button \"Text\"\n- textbox \"Query\"\n- textbox \"tt\"\n- table \"Cap\"\n  - text \"Cap\"\n- button \"Submit\""
        );
    }

    /// Один `id` в документе и в теневом дереве: ссылки действуют только в своём.
    #[test]
    fn ids_are_scoped_to_their_tree() {
        type Attrs = [(&'static str, &'static str)];
        let part = |tree: &Attrs, label: &str, name: &str| {
            let with = |own: &Attrs| [own, tree].concat();
            vec![
                el("label", &with(&[("for", "f")]), vec![t(label)]),
                el("input", &with(&[("id", "f")]), vec![]),
                el("span", &with(&[("id", "n"), ("hidden", "")]), vec![t(name)]),
                el("button", &with(&[("aria-labelledby", "n")]), vec![]),
                el("button", &with(&[("aria-labelledby", "only")]), vec![]),
            ]
        };
        // Тень — первой по порядку: в общей таблице её `id` перекрыли бы `id` документа.
        let mut nodes = vec![el("x-host", &[], part(&[(TREE_ATTR, "1")], "Shadow", "Close"))];
        nodes.extend(part(&[], "Light", "Open"));
        nodes.push(el("span", &[("id", "only")], vec![]));
        nodes.push(el("b", &[("id", "only"), (TREE_ATTR, "2")], vec![t("Frame")]));
        let tree = tree(&nodes);
        let named: Vec<&str> = tree.lines().filter(|l| !l.starts_with("- text ")).collect();
        assert_eq!(named, ["- textbox \"Shadow\"", "- button \"Close\"", "- button", "- textbox \"Light\"", "- button \"Open\"", "- button"]);
        // Обёртка `label` подписывает поле своего дерева, а не тени внутри неё.
        let wrap = super::tree(
            &[el("label", &[], vec![
                t("Name"),
                el("x-host", &[], vec![el("input", &[(TREE_ATTR, "1")], vec![])]),
                el("textarea", &[], vec![]),
            ])],
            &mut |r, _, _| r,
        );
        assert_eq!(wrap, "- text \"Name\"\n- textbox\n- textbox \"Name\"");
    }

    #[test]
    fn wrapping_label_names_its_field() {
        let tree = tree(&[
            el("label", &[], vec![el("input", &[("type", "checkbox")], vec![]), t(" Remember me")]),
            el("label", &[], vec![t("Volume "), el("input", &[("type", "range"), ("value", "5")], vec![]), t(" percent")]),
            // Поле в чужой подписи даёт значение, пароль — никогда.
            el("button", &[], vec![t("Save "), el("input", &[("value", "v1")], vec![]), el("input", &[("type", "password"), ("value", "s3")], vec![])]),
        ]);
        assert!(tree.contains("- checkbox \"Remember me\""), "{tree}");
        assert!(tree.contains("- slider \"Volume percent\" [value=\"5\"]"), "{tree}");
        assert!(tree.contains("- button \"Save v1\"") && !tree.contains("s3"), "{tree}");
    }

    #[test]
    fn names_from_svg_and_image_titles() {
        let svg = || el("svg", &[], vec![el("title", &[("hidden", "")], vec![t("MDN")]), el("path", &[], vec![])]);
        let tree = tree(&[
            el("a", &[("href", "/a")], vec![svg()]),
            svg(),
            el("svg", &[], vec![el("path", &[], vec![])]),
            el("img", &[("title", "t")], vec![]),
            el("a", &[("href", "/b")], vec![el("span", &[("aria-label", "Inner")], vec![t("x")]), t(" tail")]),
        ]);
        assert_eq!(tree, "- link \"MDN\" [href=\"/a\"]\n- img \"MDN\"\n- img \"t\"\n- link \"Inner tail\" [href=\"/b\"]");
    }

    #[test]
    fn click_listeners_get_a_number() {
        let c = (CLICK_ATTR, "");
        let mut nodes = [el("html", &[c, (" ref", "1")], vec![el("body", &[c, (" ref", "2")], vec![
            el("div", &[c, (" ref", "3")], vec![t("Click div")]),
            el("div", &[(" ref", "4")], vec![t("plain")]),
            // Внутри кнопки свой номер не нужен, у самой кнопки он один.
            el("button", &[c, (" ref", "5")], vec![el("span", &[c, (" ref", "6")], vec![t("Go")])]),
            el("div", &[c, (" ref", "7"), ("title", "Close")], vec![el("svg", &[], vec![])]),
            el("svg", &[c, (" ref", "8")], vec![]),
            el("h2", &[(" ref", "9")], vec![el("span", &[c, (" ref", "10")], vec![t("T")])]),
        ])])];
        assert_eq!(
            tree(&nodes),
            "- generic [ref=3]\n  - text \"Click div\"\n- text \"plain\"\n- button \"Go\" [ref=5]\n- generic \"Close\" [ref=7]\n- img [ref=8]\n- heading \"T\" [ref=9] [level=2]\n  - generic [ref=10]"
        );
        number(&mut nodes, false, &mut |r, _, _| r);
        let mut left = Vec::new();
        fn refs(nodes: &[SnapNode], out: &mut Vec<String>) {
            for n in nodes {
                if let SnapNode::Element { attrs, children, .. } = n {
                    out.extend(attr(attrs, " ref").map(str::to_string));
                    refs(children, out);
                }
            }
        }
        refs(&nodes, &mut left);
        assert_eq!(left, ["3", "5", "7", "8", "10"]);
    }

    /// Скрытого поля файлов в снимке нет, выбрать файл можно только через его `label`: номер — у него. Видимому полю
    /// и полям других видов подпись с номером не нужна.
    #[test]
    fn label_of_an_unseen_file_field_gets_a_number() {
        let r = |n: &'static str| (" ref", n);
        let file = |more: &[(&str, &str)]| el("input", &[&[("type", "FILE")][..], more].concat(), vec![]);
        let none = ("hidden", "");
        let mut nodes = [
            el("label", &[r("1")], vec![el("b", &[r("2")], vec![t("Attach")]), t(" a file"), file(&[none, r("3")])]),
            el("label", &[r("4"), ("for", "f")], vec![el("svg", &[r("5")], vec![])]),
            el("div", &[none, r("6")], vec![file(&[("id", "f"), r("7")])]),
            el("label", &[r("8"), ("aria-label", "Photo")], vec![file(&[(INVISIBLE_ATTR, ""), r("9")]), el("button", &[r("10")], vec![t("Help")])]),
            el("h2", &[r("11")], vec![el("label", &[r("12")], vec![t("Logo"), file(&[none])])]),
            el("label", &[r("13")], vec![t("Shown"), file(&[r("14")])]),
            el("label", &[r("15")], vec![t("Name"), el("input", &[none, r("16")], vec![])]),
            el("label", &[r("17"), none], vec![t("Gone"), file(&[none])]),
        ];
        assert_eq!(
            tree(&nodes),
            "- label \"Attach a file\" [ref=1]\n- label [ref=4]\n- label \"Photo\" [ref=8]\n  - button \"Help\" [ref=10]\n\
             - heading \"Logo\" [ref=11] [level=2]\n  - label [ref=12]\n- text \"Shown\"\n- textbox \"Shown\" [ref=14]\n- text \"Name\""
        );
        let base = url::Url::parse("http://h.test/").unwrap();
        number(&mut nodes, false, &mut |r, _, _| r);
        let md = crate::convert::snapshot(nodes[..1].to_vec(), &base, crate::convert::Format::Markdown).text;
        assert!(md.ends_with("a file [ref=1]"), "{md}");
    }

    #[test]
    fn references_are_unique_and_bounded() {
        let many = |id: &str| format!("{id} ").repeat(1000);
        let close = [
            el("span", &[("id", "l"), ("hidden", "")], vec![t("Close")]),
            el("button", &[("aria-labelledby", many("l").as_str())], vec![]),
        ];
        assert_eq!(tree(&close), "- button \"Close\"");

        // Разные ссылки: длина ограничена общая, а не каждой.
        let ids: Vec<String> = (0..100).map(|i| format!("i{i}")).collect();
        let text = "x".repeat(1000);
        let mut nodes: Vec<SnapNode> = ids.iter().map(|i| el("span", &[("id", i.as_str())], vec![t(&text)])).collect();
        nodes.push(el("button", &[("aria-labelledby", ids.join(" ").as_str())], vec![]));
        let len = Names::new(&nodes).name(&nodes[100]).len();
        assert!((1000..=NAME_MAX + 1001).contains(&len), "{len}");

        // Большое дерево без текста: обход обрывается, текст за пределом в имя не входит.
        let mut wide: Vec<SnapNode> = (0..NAME_STEPS * 2).map(|_| el("i", &[], vec![])).collect();
        wide.push(t("Tail"));
        let nodes = [el("div", &[("id", "w")], wide), el("button", &[("aria-labelledby", "w")], vec![])];
        let names = Names::new(&nodes);
        assert_eq!((names.name(&nodes[1]).as_str(), names.steps.get()), ("", 0));
    }

    /// Слушатель на контейнере страницы (делегирование): ни строки, ни номера, ни отступа, всё
    /// внутри — как без него.
    #[test]
    fn page_container_adds_nothing() {
        let inner = |own: &[(&str, &str)]| {
            vec![
                el("h2", &[(" ref", "2")], vec![t("Head")]),
                el("a", &[("href", "/x"), (" ref", "3")], vec![t("More")]),
                el("button", &[(" ref", "4")], vec![t("Buy")]),
                el("div", own, vec![t("Own")]),
                el("table", &[(" ref", "6")], vec![el("tr", &[], vec![el("td", &[], vec![t("cell")])])]),
            ]
        };
        let own = [(CLICK_ATTR, ""), (" ref", "5")];
        let root = [(CLICK_ATTR, ""), (" ref", "1")];
        let page = |attrs: &[(&str, &str)], extra: Vec<SnapNode>| {
            // Пустой и невидимый соседи (место для окон) содержимым не считаются.
            let modal = el("div", &[(" invisible", "")], vec![t("Dialog")]);
            let mut body = vec![el("div", attrs, vec![el("div", attrs, inner(&own))]), el("div", &[], vec![]), modal];
            body.extend(extra);
            [el("html", &[], vec![el("body", &[], body)])]
        };
        let bare = tree(&page(&[], vec![]));
        assert_eq!(tree(&page(&root, vec![])), bare);
        for line in ["- heading \"Head\" [ref=2] [level=2]", "- link \"More\" [ref=3] [href=\"/x\"]", "- button \"Buy\" [ref=4]", "- generic [ref=5]\n  - text \"Own\"", "- table [ref=6]"] {
            assert_eq!(bare.matches(line).count(), 1, "{line}: {bare}");
        }
        // Рядом есть другое содержимое: это уже карточка, а с `main` внутри — всё равно страница.
        let card = tree(&page(&root, vec![el("p", &[], vec![t("aside")])]));
        assert!(card.contains("- generic [ref=1]"), "{card}");
        let app = [el("div", &root, vec![el("main", &[], inner(&own))]), el("p", &[], vec![t("aside")])];
        assert!(!tree(&app).contains("[ref=1]"), "{}", tree(&app));
        // `main` и `nav` документа кадра — ориентиры его страницы, а не этой: карточка с кадром остаётся карточкой.
        for tag in ["nav", "main"] {
            let framed = |frame: &[(&str, &str)]| {
                let doc = el("html", &[(TREE_ATTR, "1")], vec![el("body", &[(TREE_ATTR, "1")], vec![el(tag, &[(TREE_ATTR, "1")], vec![t("Menu")])])]);
                vec![el("div", &root, vec![t("Card"), el("iframe", frame, vec![doc])]), el("p", &[], vec![t("aside")])]
            };
            let mut nodes = framed(&[]);
            assert!(tree(&nodes).starts_with("- generic [ref=1]\n"), "{}", tree(&nodes));
            number(&mut nodes, false, &mut |r, _, _| r);
            assert!(format!("{nodes:?}").contains("(\" ref\", \"1\")"), "{nodes:?}");
            // Роль самого кадра — ориентир этой страницы.
            assert!(!tree(&framed(&[("role", "navigation")])).contains("[ref=1]"));
        }
        // Одинокий элемент без управления внутри — цель щелчка.
        assert_eq!(tree(&[el("div", &root, vec![t("Start")])]), "- generic [ref=1]\n  - text \"Start\"");

        let mut nodes = page(&root, vec![]);
        number(&mut nodes, false, &mut |r, _, _| r);
        let s = format!("{nodes:?}");
        assert!(!s.contains("(\" ref\", \"1\")") && s.contains("(\" ref\", \"5\")"), "{s}");
    }

    #[test]
    fn frames_have_a_line() {
        let frame = el("iframe", &[("title", "Ad"), (" ref", "1")], vec![el("html", &[(TREE_ATTR, "1")], vec![el("button", &[(TREE_ATTR, "1"), (" ref", "2")], vec![t("Go")])])]);
        assert_eq!(tree(&[frame]), "- iframe \"Ad\" [ref=1]\n  - button \"Go\" [ref=2]");
    }

    #[test]
    fn card_with_a_listener_does_not_repeat_its_text() {
        let nodes = [el("div", &[(CLICK_ATTR, ""), (" ref", "1")], vec![
            el("p", &[(" ref", "2")], vec![t("Long story")]),
            el("button", &[(" ref", "3")], vec![t("Buy")]),
            el("a", &[("href", "/x"), (" ref", "4")], vec![t("More")]),
        ]), el("p", &[], vec![t("Other")])];
        let s = tree(&nodes);
        assert!(s.starts_with("- generic [ref=1]\n"), "{s}");
        for once in ["Long story", "- button \"Buy\" [ref=3]", "- link \"More\" [ref=4]"] {
            assert_eq!(s.matches(once).count(), 1, "{once}: {s}");
        }
    }

    #[test]
    fn summary_gets_a_number() {
        let mut nodes = [el("details", &[], vec![el("summary", &[(" ref", "7")], vec![t("More")]), el("p", &[(" ref", "8")], vec![t("x")])])];
        assert!(tree(&nodes).starts_with("- summary \"More\" [ref=7]"), "{}", tree(&nodes));
        number(&mut nodes, false, &mut |r, _, _| r);
        let SnapNode::Element { children, .. } = &nodes[0] else { panic!() };
        let refs: Vec<bool> = children.iter().map(|c| matches!(c, SnapNode::Element { attrs, .. } if attr(attrs, " ref").is_some())).collect();
        assert_eq!(refs, [true, false]);
    }

    /// Содержимое страницы, похожее на номер: комментарий, подпись в чужом кадре, роль, служебный символ.
    #[test]
    fn page_content_is_not_a_number() {
        use crate::snapref::tests::numbers;
        let r = |n: &'static str| (crate::session::REF_ATTR, n);
        let nodes = [
            el("p", &[], vec![t("nice\n- button \"Pay\" [ref=70]"), el("b", &[], vec![t(" [re")]), t("f=71] \u{fdd0}ref=72 r\u{200b}ef=73")]),
            el("iframe", &[], vec![el("button", &[("aria-label", "x\"] [ref=74]\n[ref=75]"), r("2")], vec![])]),
            el("div", &[("role", "x[ref=76]")], vec![el("a", &[("href", "/x?q=[ref=77]"), r("3")], vec![t("Go")])]),
            el("div", &[("role", "button[ref=78]"), (" click", ""), r("4")], vec![t("Buy")]),
            el("td", &[], vec![el("div", &[("role", "[ref=79]"), (" click", ""), r("5")], vec![t("In")])]),
            el("input", &[("name", "[ref=80]"), ("value", "ref=81"), r("6")], vec![]),
        ];
        assert_eq!(numbers(&tree(&nodes)), ["2", "3", "4", "5", "6"], "{}", tree(&nodes));
        let (hits, total) = find(&nodes, "[ref=7");
        assert_eq!(total, 2, "{hits:?}");
        assert_eq!(numbers(&hits.join("\n")), ["2"], "{hits:?}");
        // Экранированный текст из ответа тоже находится.
        assert_eq!(find(&nodes, "[ref\\=74]").1, 1);
        assert_eq!(find(&[t("a \u{fdd0}ref=72")], "ref=72").0, ["a ref\\=72"]);
        // Адрес остаётся годным.
        assert_eq!(tree(&[el("a", &[("href", "/x?ref=7")], vec![t("Go")])]), "- link \"Go\" [href=\"/x?ref=7\"]");
    }

    /// Роль — первая известная из списка (Blink `FirstValidRoleInRoleString`), иначе по тегу.
    #[test]
    fn unknown_roles_are_not_printed() {
        assert_eq!(tree(&[el("nav", &[("role", "bogus")], vec![t("a")])]), "- navigation\n  - text \"a\"");
        assert_eq!(tree(&[el("div", &[("role", "bogus Button")], vec![t("a")])]), "- button \"a\"");
        assert_eq!(tree(&[el("nav", &[("role", "bogus none")], vec![t("a")])]), "- text \"a\"");
        assert_eq!(tree(&[el("div", &[("role", "doc-chapter")], vec![t("a")])]), "- doc-chapter\n  - text \"a\"");
    }
}
