//! Готовые имена целей ссылок (`aria-labelledby`, `aria-describedby`, подпись поля).
//!
//! Имя цели нужно каждому, кто доходит до неё по цепочке ссылок; считать его заново — пройти цепочку на
//! каждый узел. Поэтому имена целей считаются заранее, от конца цепочек к началу
//! ([`Ax::learn_names`]), и обход берёт их готовыми ([`Ax::ready_text`]). Одно имя считается не больше
//! [`TRIES`] раз, при разном остатке вложенности; каждый раз — ещё однажды без готовых имён, если их
//! точности не хватило.
//!
//! Имя зависит от того, кто его спрашивает, через два состояния обхода ([`Walk`]):
//! - остаток вложенности: готовое имя хранится с промежутком остатков, на котором оно верно;
//! - набор посещённых: готовое берётся, только если его узлы и посещённые лежат в разных отрезках
//!   мест ([`Ax::place`]), а предел числа посещённых им не достигнут. Что посетило взятое имя, обход
//!   знает лишь отрезком; понадобилось точнее — он повторяется без готовых имён.

use super::{Ax, Id, MAX_DEPTH, MAX_VISITED, Mode, NONE, own};
use std::collections::HashSet;

/// Сколько раз считать одно имя при разном остатке вложенности. У конца цепочки значений два: полное и
/// обрезанное пределом.
const TRIES: usize = 4;

/// Пределы обхода имён.
#[derive(Clone, Copy, Debug)]
pub(super) struct Limits {
    pub(super) depth: usize,
    pub(super) visited: usize,
    /// Брать готовые имена.
    pub(super) ready: bool,
}

impl Limits {
    pub(super) const DEFAULT: Limits = Limits {
        depth: MAX_DEPTH,
        visited: MAX_VISITED,
        ready: true,
    };
}

/// Отрезок мест.
#[derive(Clone, Copy, Debug)]
struct Span {
    lo: usize,
    hi: usize,
}

impl Span {
    const EMPTY: Span = Span { lo: NONE, hi: 0 };

    fn join(self, o: Span) -> Span {
        Span {
            lo: self.lo.min(o.lo),
            hi: self.hi.max(o.hi),
        }
    }

    fn meets(self, o: Span) -> bool {
        self.lo <= o.hi && o.lo <= self.hi
    }
}

/// Готовое имя цели.
#[derive(Debug)]
pub(super) struct Ready {
    text: String,
    /// Остатки вложенности, при которых имя такое.
    from: usize,
    to: usize,
    /// Где лежат узлы, о которых спрашивал обход.
    span: Span,
    /// Сколько узлов он посещает: не меньше и не больше.
    seen: (usize, usize),
    /// Наибольшее число посещённых, при котором обход шёл дальше; `None` — числа не проверял.
    passed: Option<usize>,
}

/// Обход имени: посещённые узлы и вложенность.
pub(super) struct Walk<'p> {
    /// Места узлов.
    place: &'p [usize],
    seen: HashSet<Id>,
    pub(super) depth: usize,
    /// Без готовых имён.
    plain: bool,
    /// Нужен точный набор посещённых, а он известен отрезком: итог негоден.
    torn: bool,
    /// Цель, готового имени которой не нашлось, пройдена заново.
    missed: bool,
    /// Узлы, о которых обход спрашивал сам.
    span: Span,
    /// Отрезки и число узлов взятых имён.
    taken: Vec<Span>,
    taken_seen: (usize, usize),
    passed: Option<usize>,
    /// На сколько можно уменьшить остаток вложенности, не изменив итога.
    spare: usize,
}

impl<'p> Walk<'p> {
    fn new(place: &'p [usize], depth: usize, plain: bool) -> Walk<'p> {
        Walk {
            place,
            seen: HashSet::new(),
            depth,
            plain,
            torn: false,
            missed: false,
            span: Span::EMPTY,
            taken: Vec::new(),
            taken_seen: (0, 0),
            passed: None,
            spare: usize::MAX,
        }
    }

    fn touch(&mut self, n: usize) {
        let n = self.place[n];
        let at = Span { lo: n, hi: n };
        self.torn |= self.taken.iter().any(|s| s.meets(at));
        self.span = self.span.join(at);
    }

    pub(super) fn has(&mut self, id: Id) -> bool {
        self.touch(id.n);
        self.seen.contains(&id)
    }

    pub(super) fn add(&mut self, id: Id) {
        self.touch(id.n);
        self.seen.insert(id);
    }

    /// Сколько узлов посещено: не меньше и не больше.
    fn count(&self) -> (usize, usize) {
        let n = self.seen.len();
        (n + self.taken_seen.0, n + self.taken_seen.1)
    }

    /// Посещено больше `limit` узлов.
    pub(super) fn full(&mut self, limit: usize) -> bool {
        let (least, most) = self.count();
        if least > limit {
            return true;
        }
        if most > limit {
            self.torn = true;
            return true;
        }
        self.passed = self.passed.max(Some(most));
        false
    }

    /// Можно ли войти в имя ещё одного узла при пределе вложенности `limit`.
    pub(super) fn goes_deeper(&mut self, limit: usize) -> bool {
        let left = limit - self.depth;
        self.spare = self.spare.min(left.saturating_sub(1));
        left > 0 && !self.torn
    }

    /// Готовое имя верно и с посещёнными этого обхода.
    fn fits(&self, r: &Ready, visited: usize) -> bool {
        let most = self.count().1;
        !r.span.meets(self.span)
            && !self.taken.iter().any(|s| s.meets(r.span))
            && r.passed.is_none_or(|n| most + n <= visited)
    }

    /// Взять имя `r` при остатке вложенности `left`.
    fn take(&mut self, r: &Ready, left: usize) {
        if let Some(n) = r.passed {
            self.passed = self.passed.max(Some(self.count().1 + n));
        }
        self.taken.push(r.span);
        self.taken_seen.0 += r.seen.0;
        self.taken_seen.1 += r.seen.1;
        self.spare = self.spare.min(left - r.from);
    }
}

/// Непустые имена через пробел. Отдельно от обхода: его кадр повторяется на каждом витке.
pub(super) fn joined(related: &[(usize, String)]) -> String {
    let texts = related.iter().map(|r| r.1.as_str());
    texts
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Ax<'_> {
    /// Обход с начала. Не хватило точности готовых имён — ещё раз, без них.
    pub(super) fn walk<T>(&self, f: impl Fn(&mut Walk<'_>) -> T) -> T {
        self.walk_at(0, f).0
    }

    fn walk_at<T>(&self, depth: usize, f: impl Fn(&mut Walk<'_>) -> T) -> (T, Walk<'_>) {
        let mut w = Walk::new(&self.place, depth, !self.limits.ready);
        let out = f(&mut w);
        if !w.torn {
            return (out, w);
        }
        let mut w = Walk::new(&self.place, depth, true);
        (f(&mut w), w)
    }

    /// Как считать имя цели `t`: по ссылке `aria-*` (`by_ref`) или по разметке.
    pub(super) fn ref_mode(&self, t: usize, by_ref: bool) -> Mode {
        Mode {
            by_ref,
            root_hidden: by_ref && (self.hidden[t] != NONE || self.hidden_by_style(t).is_some()),
        }
    }

    /// Готовое имя цели `t`, как его дал бы обход; `None` — считать.
    pub(super) fn ready_text(&self, t: usize, by_ref: bool, w: &mut Walk<'_>) -> Option<String> {
        let left = self.limits.depth - w.depth;
        if w.plain || w.torn || left == 0 {
            return None;
        }
        let known = self.ready.get(&(t, by_ref)).into_iter().flatten();
        let hit = known
            .filter(|r| r.from <= left && left <= r.to)
            .find(|r| w.fits(r, self.limits.visited));
        match hit {
            Some(r) => w.take(r, left),
            None => w.missed = true,
        }
        hit.map(|r| r.text.clone())
    }

    /// Места узлов и имена всех целей. Место — номер в порядке, где всё, на что узел ссылается и что
    /// содержит, стоит раньше него самого (кроме кругов): у непересекающихся имён отрезки мест разные,
    /// а конец цепочки считается до начала. От порядка зависит только число шагов: чего ещё нет, обход
    /// считает сам.
    pub(super) fn learn_names(&mut self) {
        if !self.limits.ready || self.s.is_empty() {
            return;
        }
        let mut met = vec![false; self.s.len()];
        let mut order = Vec::with_capacity(self.s.len());
        let mut stack = vec![(0, false)];
        while let Some((i, done)) = stack.pop() {
            if done {
                self.place[i] = order.len();
                order.push(i);
                continue;
            }
            if std::mem::replace(&mut met[i], true) {
                continue;
            }
            stack.push((i, true));
            let owned = self.owns.get(&i).into_iter().flatten();
            let below = self.s[i].kids.iter().chain(&self.labels[i]).chain(owned);
            stack.extend(below.map(|k| (*k, false)));
            let cited = self.refs(i, self.labelledby(i));
            stack.extend(cited.into_iter().map(|t| (t, false)));
        }
        for i in order {
            let e = &self.s[i];
            // Имени `legend` здесь нет: `fieldset` сперва спрашивает, посещён ли он, и готовое не подошло бы.
            if e.control != NONE || e.html("caption") {
                self.learn(i, false);
            }
            if self.cited[i] {
                self.learn(i, true);
            }
        }
    }

    /// Имя цели `t` при всех остатках вложенности, начиная с полного.
    fn learn(&mut self, t: usize, by_ref: bool) {
        let mut out: Vec<Ready> = Vec::new();
        let mut left = self.limits.depth;
        for _ in 0..TRIES {
            let mode = self.ref_mode(t, by_ref);
            let (text, w) = self.walk_at(self.limits.depth - left, |w| {
                let (text, _) = self.recursive_alternative(own(t), mode, w);
                w.add(own(t));
                text
            });
            let from = left - w.spare.min(left);
            let span = w.taken.iter().fold(w.span, |a, b| a.join(*b));
            let seen = w.count();
            match out.last_mut().filter(|r| r.text == text) {
                Some(r) => {
                    r.from = from;
                    r.span = r.span.join(span);
                    r.seen = (r.seen.0.min(seen.0), r.seen.1.max(seen.1));
                    r.passed = r.passed.max(w.passed);
                }
                None => out.push(Ready {
                    text,
                    from,
                    to: left,
                    span,
                    seen,
                    passed: w.passed,
                }),
            }
            // Имя, посчитанное в обход готовых, дорого: при другом остатке его посчитает тот, кому нужно.
            if from <= 1 || w.missed || w.plain {
                break;
            }
            left = from - 1;
        }
        self.ready.insert((t, by_ref), out);
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::sync::Arc;

    use untra_js_core::glue;

    use super::super::{AxNode, AxRole, AxRoot, collect};
    use super::{Ax, Limits};
    use crate::{LoadOptions, Page};

    fn page() -> Page {
        let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
        let profile = Some(Arc::new(untra_profile::load(text).expect("пример профиля")));
        let opts = LoadOptions {
            virtual_time: true,
            profile,
            ..LoadOptions::DEFAULT
        };
        Page::load_with(b"<body></body>", opts).expect("загрузка")
    }

    /// На стеке потока движка (`cli/src/engine.rs`): без готовых имён обход уходит на весь предел вложенности.
    fn deep(run: fn()) {
        let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(run);
        thread.expect("поток").join().expect("тест на своём стеке");
    }

    /// Деревья документа при пределах `limits`: узлы и сколько раз считалось имя.
    fn trees(p: &mut Page, limits: &[Limits]) -> Vec<(Vec<AxNode>, usize)> {
        p.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let doc = window.get(cx).document(cx);
            let (src, _) = collect(cx, doc);
            let tree = |limits: &Limits| {
                let ax = Ax::new(&src, "", *limits);
                (
                    ax.build(|n| u32::try_from(n).expect("номер")),
                    ax.steps.get(),
                )
            };
            limits.iter().map(tree).collect()
        })
    }

    /// Дерево с готовыми именами равно дереву без них.
    fn same(p: &mut Page, limits: Limits) -> Result<(), String> {
        let got = trees(
            p,
            &[
                limits,
                Limits {
                    ready: false,
                    ..limits
                },
            ],
        );
        let (ready, plain) = (&got[0].0, &got[1].0);
        match ready.iter().zip(plain).find(|(a, b)| a != b) {
            Some(pair) => Err(format!("{limits:?}: {pair:#?}")),
            None if ready.len() == plain.len() => Ok(()),
            None => Err(format!("{limits:?}: {} и {}", ready.len(), plain.len())),
        }
    }

    /// То же при всех тесных пределах: вложенность до `depth`.
    fn small(p: &mut Page, depth: usize) {
        for depth in 1..=depth {
            for visited in (1..=24).chain([100]) {
                let limits = Limits {
                    depth,
                    visited,
                    ready: true,
                };
                same(p, limits).expect("то же дерево");
            }
        }
    }

    fn fill(p: &mut Page, html: &str) {
        p.evaluate(&format!("document.body.innerHTML = `{html}`; 0"))
            .expect("разметка");
    }

    /// Кнопка `k` названа подписью, подпись — кнопкой `k + 1`; имя есть только у последней.
    fn chain(n: usize, back: bool) -> String {
        let mut parts: Vec<String> = (0..n)
            .map(|k| {
                format!(
                    "<button id=b{k}></button><label for=b{k} aria-labelledby=b{}></label>",
                    k + 1
                )
            })
            .collect();
        parts.push(format!("<button id=b{n} aria-label=End></button>"));
        if back {
            parts.reverse();
        }
        parts.concat()
    }

    fn buttons(nodes: &[AxNode]) -> Vec<&str> {
        nodes
            .iter()
            .filter(|n| n.role == AxRole::Button)
            .map(|n| n.name.as_str())
            .collect()
    }

    /// Работа над цепочкой подписей растёт как число узлов, а не как узлы на предел вложенности.
    #[test]
    fn label_chain_takes_linear_steps() {
        deep(|| {
            let mut p = page();
            for back in [false, true] {
                for n in [500, 2000] {
                    fill(&mut p, &chain(n, back));
                    let (nodes, steps) = trees(&mut p, &[Limits::DEFAULT]).remove(0);
                    let mut names = buttons(&nodes);
                    if back {
                        names.reverse();
                    }
                    assert_eq!((names.len(), names[0], names[n - 200]), (n + 1, "", "End"));
                    assert!(
                        steps <= 6 * nodes.len(),
                        "{n} {back}: {steps} на {} узлов",
                        nodes.len()
                    );
                }
            }
        });
    }

    /// Готовые имена не меняют дерева: цепочка длиннее предела вложенности.
    #[test]
    fn ready_names_keep_the_chain() {
        deep(|| {
            let mut p = page();
            for back in [false, true] {
                fill(&mut p, &chain(300, back));
                same(&mut p, Limits::DEFAULT).expect("то же дерево");
            }
        });
    }

    /// Цепочка длиннее предела вложенности посещает тем меньше узлов, чем глубже начата: дошёл ли обход подписи
    /// до предела посещённых, готовое имя точно не знает.
    #[test]
    fn ready_names_keep_the_visited_limit() {
        let mut p = page();
        let label =
            "<label for=y><span aria-labelledby=b0>a</span><b>c</b><i>d</i></label><input id=y>";
        fill(
            &mut p,
            &format!("{}{label}", chain(40, false).replace(" aria-label=End", "")),
        );
        for visited in 1..60 {
            same(
                &mut p,
                Limits {
                    depth: 24,
                    visited,
                    ready: true,
                },
            )
            .expect("то же дерево");
        }
    }

    /// Цепочка обрезана пределом вложенности — подпись берёт то же имя из содержимого: при одном имени
    /// другие узлы, другое их число и предел посещённых.
    #[test]
    fn ready_names_keep_the_fallback() {
        let mut p = page();
        let html = "<label id=t for=y aria-labelledby=b0><i id=x>End</i></label><button id=y></button>\
            <label for=u><span aria-labelledby=y>r</span></label><input id=u>\
            <label for=v><span aria-labelledby=y>r</span><i>s</i></label><input id=v>\
            <label for=w><span aria-labelledby=x>q</span><span aria-labelledby=y>r</span></label><input id=w>\
            <p aria-labelledby=x></p>";
        fill(&mut p, &format!("{}{html}", chain(4, false)));
        small(&mut p, 14);
    }

    /// Имя цели зависит не только от ссылок: список, псевдоэлемент, `summary`, подпись вокруг своего поля,
    /// поле, на которое ссылается его же подпись, цель за пределом вложенности.
    #[test]
    fn ready_names_keep_the_fields() {
        let mut p = page();
        fill(
            &mut p,
            r#"<style>#p::before{content:"pre"}#p::after{content:"post"}</style>
            <span id=p>mid</span><select id=s><option>One<option selected>Two</select>
            <label id=l>Own <input id=q value=val> end</label>
            <details open><summary id=m>Sum <b>mary</b></summary>body</details>
            <button aria-labelledby="s p l m" aria-describedby="m l p"></button>
            <label for=w1><span aria-labelledby=s>r</span><i>tail</i></label><input id=w1>
            <label for=w2><span aria-labelledby=e>r</span><input id=e value=val></label><input id=w2>
            <label for=y aria-labelledby=u></label><button id=y></button>
            <label for=w3><span aria-labelledby=y>r</span><button id=u aria-label=U></button></label><input id=w3>"#,
        );
        let nodes = trees(&mut p, &[Limits::DEFAULT]).remove(0).0;
        let name = buttons(&nodes)[0];
        for part in [
            "Two", "pre", "mid", "post", "Own", "val", "end", "Sum", "mary",
        ] {
            assert!(name.contains(part), "{part}: {name}");
        }
        small(&mut p, 10);
    }

    /// В круге готовые имена не подходят никому, и каждое считается один раз: шагов вдвое больше, чем без
    /// них, а не впятеро.
    #[test]
    fn label_ring_is_learned_once() {
        deep(|| {
            let mut p = page();
            let ring = chain(100, false).replace("aria-labelledby=b100", "aria-labelledby=b0");
            fill(&mut p, &ring);
            let plain = Limits {
                ready: false,
                ..Limits::DEFAULT
            };
            let got = trees(&mut p, &[Limits::DEFAULT, plain]);
            assert!(got[0].0 == got[1].0, "то же дерево");
            let (ready, plain) = (got[0].1, got[1].1);
            assert!(ready <= 3 * plain, "{ready} против {plain}");
        });
    }

    /// Скрытая цель ссылки даёт всё своё содержимое, скрытая часть видимой — ничего
    /// (`AXObject::IsHiddenForTextAlternativeCalculation`, шаг 2A; WPT `accname/name/comp_hidden_not_referenced.html`).
    #[test]
    fn hidden_target_gives_its_name() {
        let mut p = page();
        fill(
            &mut p,
            "<span aria-hidden=true id=a>hidden but referenced</span><span hidden id=c>hidden from all</span>\
            <div hidden id=d>Hid <b hidden>den</b></div><span id=v>A<i hidden>B</i></span>\
            <button aria-labelledby=a></button><button aria-labelledby=c></button>\
            <button aria-labelledby=d></button><button aria-labelledby=v></button>",
        );
        let nodes = p.ax_tree(AxRoot::Main).expect("дерево");
        let names = ["hidden but referenced", "hidden from all", "Hid den", "A"];
        assert_eq!(buttons(&nodes), names);
    }

    /// Стиль, значение поля и фокус меняются без правки разметки: следующий запрос видит их.
    #[test]
    fn ready_names_follow_state() {
        let mut p = page();
        fill(
            &mut p,
            "<span id=s>A<i id=k>B</i></span><label id=l>Own <input id=q value=one></label>\
            <p id=f tabindex=0>Par</p><button aria-labelledby='s l'></button>\
            <label for=c aria-labelledby=s></label><button id=c></button>",
        );
        for (edit, names, par) in [
            ("0", ["AB Own one", "AB"], ""),
            ("k.style.display = 'none'; 0", ["A Own one", "A"], ""),
            ("q.value = 'two'; 0", ["A Own two", "A"], ""),
            ("f.focus(); 0", ["A Own two", "A"], "Par"),
            (
                "k.style.display = ''; f.blur(); 0",
                ["AB Own two", "AB"],
                "",
            ),
        ] {
            p.evaluate(edit).expect("правка");
            let nodes = p.ax_tree(AxRoot::Main).expect("дерево");
            assert_eq!(buttons(&nodes), names, "{edit}");
            let text = nodes.iter().find(|n| n.role == AxRole::Paragraph);
            assert_eq!(text.expect("абзац").name, par, "{edit}");
            same(&mut p, Limits::DEFAULT).expect("то же дерево");
        }
    }

    /// Готовые имена живут один запрос: правка между двумя видна всей цепочке.
    #[test]
    fn ready_names_follow_edits() {
        let mut p = page();
        fill(&mut p, &chain(40, false));
        for (edit, name) in [
            ("0", "End"),
            ("b40.setAttribute('aria-label', 'New'); 0", "New"),
            (
                "b40.removeAttribute('aria-label'); b40.textContent = 'Text'; 0",
                "Text",
            ),
            ("b40.remove(); 0", ""),
        ] {
            p.evaluate(edit).expect("правка");
            let nodes = p.ax_tree(AxRoot::Main).expect("дерево");
            assert!(
                buttons(&nodes)[..40].iter().all(|n| *n == name),
                "{edit}: {:?}",
                buttons(&nodes)
            );
        }
    }

    /// Разметка из ссылок наугад; `seed` задаёт её целиком.
    struct Maze {
        seed: u64,
        left: usize,
        ids: usize,
        html: String,
    }

    impl Maze {
        fn pick(&mut self, n: usize) -> usize {
            self.seed = self
                .seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.seed >> 33).expect("номер") % n
        }

        /// Ссылка чаще вперёд: цепочки получаются длиннее, но бывают и круги.
        fn refs(&mut self, at: usize) -> String {
            let mut out = String::new();
            for _ in 0..=self.pick(2) {
                let t = if self.pick(4) == 0 {
                    self.pick(self.ids)
                } else {
                    at + 1 + self.pick(4)
                };
                write!(out, "e{t} ").expect("строка");
            }
            out
        }

        fn element(&mut self, depth: usize) {
            const TAGS: [&str; 14] = [
                "button", "button", "label", "label", "label", "span", "span", "div", "fieldset",
                "legend", "table", "caption", "a", "input",
            ];
            if self.left == 0 {
                return;
            }
            self.left -= 1;
            let at = self.ids - self.left;
            let tag = TAGS[self.pick(TAGS.len())];
            write!(self.html, "<{tag} id=e{at}").expect("строка");
            if tag == "label" {
                let t = self.refs(at);
                write!(self.html, " for={}", t.split(' ').next().unwrap_or("")).expect("строка");
            }
            for (name, odds) in [
                ("aria-labelledby", 2),
                ("aria-describedby", 6),
                ("aria-owns", 12),
            ] {
                if self.pick(odds) == 0 {
                    let t = self.refs(at);
                    write!(self.html, " {name}='{t}'").expect("строка");
                }
            }
            for (text, odds) in [
                (" aria-label=L", 9),
                (" title=T", 9),
                (" aria-hidden=true", 12),
                (" role=combobox", 9),
                (" hidden", 14),
            ] {
                if self.pick(odds) == 0 {
                    self.html.push_str(text);
                }
            }
            self.html.push('>');
            if tag == "input" {
                return;
            }
            if self.pick(3) == 0 {
                write!(self.html, "t{at} ").expect("строка");
            }
            if depth < 5 {
                for _ in 0..self.pick(4) {
                    self.element(depth + 1);
                }
            }
            write!(self.html, "</{tag}>").expect("строка");
        }
    }

    /// Готовые имена не меняют дерева: круги, общие цели, вложенные подписи, тесные пределы.
    #[test]
    fn ready_names_change_nothing() {
        deep(|| {
            let mut p = page();
            for seed in 0..150 {
                let mut m = Maze {
                    seed,
                    left: 60,
                    ids: 60,
                    html: String::new(),
                };
                while m.left > 0 {
                    m.element(0);
                }
                fill(&mut p, &m.html);
                for (depth, visited) in [(512, 100), (512, 12), (24, 100), (9, 6), (4, 100), (3, 3)]
                {
                    same(
                        &mut p,
                        Limits {
                            depth,
                            visited,
                            ready: true,
                        },
                    )
                    .unwrap_or_else(|e| panic!("{seed} {e}\n{}", m.html));
                }
            }
        });
    }
}
