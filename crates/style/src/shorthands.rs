//! Сериализация shorthand-ов в `getComputedStyle`: `CSSValueFromComputedStyleInternal`
//! shorthand-ов Blink 157 (`shorthands_custom.cc`, `ComputedStyleUtils::ValuesFor*`). Значение
//! собирается из разрешённых значений longhand-ов (`computed::longhand_text`); `None` — Blink
//! отдаёт `nullptr` (пустая строка) или shorthand ещё не перенесён.

use css::{PropertyId, Value, ValueId};

use crate::computed::{ComputedStyle, Used, longhand_text, writing_mode};

struct Ctx<'a> {
    style: &'a ComputedStyle,
    used: Used<'a>,
}

impl Ctx<'_> {
    /// Разрешённое значение свойства по имени (longhand или вложенный shorthand).
    fn get(&self, name: &str) -> Option<String> {
        let p = PropertyId::from_name(name)?;
        if p.resolve().is_longhand() {
            longhand_text(self.style, p, self.used)
        } else {
            text(self.style, p, self.used)
        }
    }

    /// Вычисленное значение longhand-а без используемого от раскладки.
    fn computed(&self, name: &str) -> Option<String> {
        longhand_text(self.style, PropertyId::from_name(name)?, &|_| None)
    }

    fn id(&self, p: PropertyId) -> Option<String> {
        self.get(p.name())
    }

    /// Вычисленное значение longhand-а до разрешения (`currentcolor`, `auto` и т. п.).
    fn raw(&self, name: &str) -> Option<&Value> {
        self.style.get(PropertyId::from_name(name)?)
    }

    /// `ValuesForShorthandProperty`: все longhand-ы через пробел.
    fn all(&self, lh: &[PropertyId]) -> Option<String> {
        let v: Option<Vec<_>> = lh.iter().map(|p| self.id(*p)).collect();
        Some(v?.join(" "))
    }

    /// `ValuesForSidesShorthand` (верх, право, низ, лево).
    fn sides(&self, names: [&str; 4]) -> Option<String> {
        let [t, r, b, l] = names.map(|n| self.get(n));
        let (t, r, b, l) = (t?, r?, b?, l?);
        let show_left = r != l;
        let show_bottom = t != b || show_left;
        let show_right = t != r || show_bottom;
        let mut out = vec![t];
        if show_right {
            out.push(r);
        }
        if show_bottom {
            out.push(b);
        }
        if show_left {
            out.push(l);
        }
        Some(out.join(" "))
    }

    /// `CSSValuePair::kDropIdenticalValues`.
    fn pair(&self, a: &str, b: &str) -> Option<String> {
        Some(pair(self.get(a)?, self.get(b)?))
    }

    /// Равные значения двух свойств — значение первого, иначе `nullptr`.
    fn same(&self, a: &str, b: &str) -> Option<String> {
        let a = self.get(a)?;
        (a == self.get(b)?).then_some(a)
    }
}

fn pair(a: String, b: String) -> String {
    if a == b { a } else { format!("{a} {b}") }
}

fn names(lh: &[PropertyId]) -> Vec<&'static str> {
    lh.iter().map(|p| p.name()).collect()
}

/// Делит текст по разделителю `sep` верхнего уровня (вне скобок и кавычек).
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, None, 0);
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, _) if c == sep && depth == 0 => {
                out.push(s[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out.retain(|x| !x.is_empty());
    out
}

/// Элементы списка через запятую (`CSSValueList` слоёв, анимаций, переходов).
fn items(s: &str) -> Vec<&str> {
    split_top(s, ',')
}

/// `CSSTimingData::GetRepeated`: значение по кругу.
fn at<'s>(l: &[&'s str], i: usize) -> &'s str {
    if l.is_empty() { "" } else { l[i % l.len()] }
}

/// Сериализация shorthand-а `prop` для `getComputedStyle`.
pub(crate) fn text(style: &ComputedStyle, prop: PropertyId, used: Used) -> Option<String> {
    let prop = prop.resolve();
    // Логический shorthand без своего метода (`border-inline-start`…) — физический
    // (`CSSDirectionAwareResolver`).
    let phys = crate::logical::physical(prop, writing_mode(style));
    if phys != prop {
        return text(style, phys, used);
    }
    let c = Ctx { style, used };
    let lh = prop.longhands();
    let n = names(lh);
    match prop.name() {
        "margin" | "padding" | "border-color" | "border-style" | "border-width" | "inset"
        | "scroll-margin" | "scroll-padding" => c.sides([n[0], n[1], n[2], n[3]]),
        "corner-shape" => c.sides([
            "corner-top-left-shape",
            "corner-top-right-shape",
            "corner-bottom-right-shape",
            "corner-bottom-left-shape",
        ]),
        "margin-block"
        | "margin-inline"
        | "padding-block"
        | "padding-inline"
        | "inset-block"
        | "inset-inline"
        | "scroll-margin-block"
        | "scroll-margin-inline"
        | "scroll-padding-block"
        | "scroll-padding-inline"
        | "border-block-color"
        | "border-block-style"
        | "border-block-width"
        | "border-inline-color"
        | "border-inline-style"
        | "border-inline-width"
        | "gap"
        | "place-content"
        | "place-items"
        | "place-self"
        | "interest-delay"
        | "overflow"
        | "overscroll-behavior"
        | "border-spacing" => c.pair(n[0], n[1]),
        // `ValueForCornerShapeEdgeShorthand`.
        "corner-top-shape"
        | "corner-right-shape"
        | "corner-bottom-shape"
        | "corner-left-shape"
        | "corner-block-start-shape"
        | "corner-block-end-shape"
        | "corner-inline-start-shape"
        | "corner-inline-end-shape" => c.pair(n[0], n[1]),
        "contain-intrinsic-size" => {
            let (w, h) = (c.get(n[0])?, c.get(n[1])?);
            Some(if w == h { w } else { format!("{w} {h}") })
        }
        "border-top"
        | "border-right"
        | "border-bottom"
        | "border-left"
        | "flex"
        | "flex-flow"
        | "list-style"
        | "outline"
        | "text-emphasis"
        | "-webkit-text-stroke" => c.all(lh),
        "border" => {
            let top = c.get("border-top")?;
            for side in ["border-right", "border-bottom", "border-left"] {
                if c.get(side)? != top {
                    return None;
                }
            }
            Some(top)
        }
        "border-block" => c.same("border-block-start", "border-block-end"),
        "border-inline" => c.same("border-inline-start", "border-inline-end"),
        "rule" => c.same("column-rule", "row-rule"),
        "rule-color" | "rule-width" | "rule-style" | "rule-visibility-items" | "rule-break" => {
            c.same(n[0], n[1])
        }
        "column-rule-inset" | "row-rule-inset" => rule_inset(&c, &n),
        // `ValuesForBidirectionalGapRuleInsetShorthand`: колонки и строки совпадают.
        "rule-inset" => {
            for i in 0..4 {
                if c.get(n[i])? != c.get(n[i + 4])? {
                    return None;
                }
            }
            rule_inset(&c, &n[..4])
        }
        "column-rule-inset-cap" | "column-rule-inset-junction" | "row-rule-inset-cap"
        | "row-rule-inset-junction" => c.pair(n[0], n[1]),
        "rule-inset-cap" | "rule-inset-junction" => {
            let (a, b) = (c.get(n[0])?, c.get(n[1])?);
            (a == c.get(n[2])? && b == c.get(n[3])?).then(|| pair(a, b))
        }
        // `ValuesForGapDecorationRuleInsetStartEndShorthand`: кромка и стык равны.
        "column-rule-inset-start" | "column-rule-inset-end" | "row-rule-inset-start"
        | "row-rule-inset-end" => c.same(n[0], n[1]),
        "rule-inset-start" | "rule-inset-end" => {
            let v = c.get(n[0])?;
            n[1..].iter().all(|x| c.get(x).as_deref() == Some(v.as_str())).then_some(v)
        }
        "marker" => {
            let s = c.get("marker-start")?;
            (s == c.get("marker-mid")? && s == c.get("marker-end")?).then_some(s)
        }
        "border-radius" => border_radius(&c),
        "column-rule" | "row-rule" => gap_rule(&c, &n),
        "columns" => columns(&c),
        "container" => {
            let name = c.get("container-name")?;
            let ty = c.get("container-type")?;
            Some(if ty == "normal" {
                name
            } else {
                format!("{name} / {ty}")
            })
        }
        "text-decoration" => text_decoration(&c, &n),
        "text-wrap" => {
            let (mode, st) = (c.get("text-wrap-mode")?, c.get("text-wrap-style")?);
            Some(if st == "auto" {
                mode
            } else if mode == "wrap" {
                st
            } else {
                format!("{mode} {st}")
            })
        }
        "white-space" => white_space(&c),
        "text-box" => text_box(&c),
        "text-spacing" => text_spacing(&c),
        "font" => font(&c),
        "font-variant" => font_variant(&c, &n),
        "font-synthesis" => font_synthesis(&c, &n),
        "background" => background(&c),
        "background-position" => {
            position_list(&c, "background-position-x", "background-position-y")
        }
        "mask-position" => position_list(&c, n[0], n[1]),
        "mask" => mask(&c, &n),
        "border-image" | "-webkit-mask-box-image" => nine_piece(&c, &n),
        "transition" => transition(&c),
        "animation" => animation(&c),
        "animation-range" => animation_range(&c),
        "timeline-trigger" => timeline_trigger(&c),
        "timeline-trigger-activation-range" => animation_range_of(&c, &n),
        "timeline-trigger-active-range" => trigger_exit_range(&c, &n),
        "scroll-timeline" => timeline(&c, "scroll-timeline", false),
        "view-timeline" => timeline(&c, "view-timeline", true),
        "grid" => grid(&c, &n),
        "grid-template" => grid_template(&c),
        "grid-area" => grid_area(&c),
        "grid-row" | "grid-column" => {
            let (s, e) = (c.get(n[0])?, c.get(n[1])?);
            Some(if include_line_end(&s, &e) {
                format!("{s} / {e}")
            } else {
                s
            })
        }
        "offset" => offset(&c),
        "position-try" => {
            let order = c.get("position-try-order")?;
            let fallbacks = c.get("position-try-fallbacks")?;
            Some(if order == "normal" {
                fallbacks
            } else {
                format!("{order} {fallbacks}")
            })
        }
        "page-break-before" => page_break_between(&c.get("break-before")?),
        "page-break-after" => page_break_between(&c.get("break-after")?),
        "page-break-inside" => match c.get("break-inside")?.as_str() {
            "avoid-column" => None,
            "avoid-page" => Some("avoid".to_owned()),
            v => Some(v.to_owned()),
        },
        "-webkit-column-break-before" => column_break_between(&c.get("break-before")?),
        "-webkit-column-break-after" => column_break_between(&c.get("break-after")?),
        "-webkit-column-break-inside" => match c.get("break-inside")?.as_str() {
            "avoid-page" => None,
            "avoid-column" => Some("avoid".to_owned()),
            v => Some(v.to_owned()),
        },
        _ => None,
    }
}

/// `ValuesForGapDecorationRuleInsetShorthand`: четыре longhand-а (кромка начала и конца, стык
/// начала и конца); равные — одно значение, иначе «кромки / стыки».
fn rule_inset(c: &Ctx, n: &[&str]) -> Option<String> {
    let (cs, ce) = (c.get(n[0])?, c.get(n[1])?);
    let (js, je) = (c.get(n[2])?, c.get(n[3])?);
    if cs == ce && cs == js && cs == je {
        return Some(cs);
    }
    Some(format!("{cs} {ce} / {js} {je}"))
}

/// `ComputedStyleUtils::ValueForPageBreakBetween`.
fn page_break_between(v: &str) -> Option<String> {
    match v {
        "avoid-column" | "column" | "recto" | "verso" | "avoid-page" => None,
        "page" => Some("always".to_owned()),
        v => Some(v.to_owned()),
    }
}

/// `ComputedStyleUtils::ValueForWebkitColumnBreakBetween`.
fn column_break_between(v: &str) -> Option<String> {
    match v {
        "avoid-page" | "left" | "page" | "recto" | "right" | "verso" => None,
        "column" => Some("always".to_owned()),
        "avoid-column" => Some("avoid".to_owned()),
        v => Some(v.to_owned()),
    }
}

/// `ValueForBorderRadiusShorthand`: горизонтальные радиусы, `/` и вертикальные, если они другие.
fn border_radius(c: &Ctx) -> Option<String> {
    let corner = |n: &str| -> Option<(String, String)> {
        let t = c.get(n)?;
        let p = split_top(&t, ' ');
        let w = p.first()?.to_string();
        let h = p.get(1).map_or_else(|| w.clone(), |h| h.to_string());
        Some((w, h))
    };
    let tl = corner("border-top-left-radius")?;
    let tr = corner("border-top-right-radius")?;
    let br = corner("border-bottom-right-radius")?;
    let bl = corner("border-bottom-left-radius")?;
    let axis = |f: fn(&(String, String)) -> &String| {
        let (tl, tr, br, bl) = (f(&tl), f(&tr), f(&br), f(&bl));
        let show_bl = tr != bl;
        let show_br = show_bl || br != tl;
        let show_tr = show_br || tr != tl;
        let mut v = vec![tl.as_str()];
        if show_tr {
            v.push(tr);
        }
        if show_br {
            v.push(br);
        }
        if show_bl {
            v.push(bl);
        }
        v.join(" ")
    };
    let h = axis(|x| &x.0);
    let v = axis(|x| &x.1);
    Some(if h == v { h } else { format!("{h} / {v}") })
}

/// `ValueForGapDecorationRuleShorthand` (ширина, стиль, цвет; списки правил).
fn gap_rule(c: &Ctx, n: &[&str]) -> Option<String> {
    let (w, s, col) = (c.get(n[0])?, c.get(n[1])?, c.get(n[2])?);
    let (w, s, col) = (items(&w), items(&s), items(&col));
    if w.len() != s.len() || w.len() != col.len() {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..w.len() {
        // `CSSRepeatValue` — `repeat()` одной длины во всех трёх списках (не перенесено).
        if [w[i], s[i], col[i]]
            .iter()
            .any(|x| x.starts_with("repeat("))
        {
            return None;
        }
        let mut r = Vec::new();
        if w[i] != "medium" {
            r.push(w[i]);
        }
        if s[i] != "none" {
            r.push(s[i]);
        }
        if col[i] != "currentcolor" {
            r.push(col[i]);
        }
        if r.is_empty() {
            r.push("medium");
        }
        out.push(r.join(" "));
    }
    Some(out.join(", "))
}

/// `Columns::CSSValueFromComputedStyleInternal`.
fn columns(c: &Ctx) -> Option<String> {
    let width = c.get("column-width")?;
    let count = c.get("column-count")?;
    // `column-height` за флагом: без свойства — `auto`.
    let height = c.get("column-height").unwrap_or_else(|| "auto".to_owned());
    let (wa, ca, ha) = (width == "auto", count == "auto", height == "auto");
    if wa && ca && ha {
        return Some("auto".to_owned());
    }
    let pre = match (wa, ca) {
        (true, true) => "auto".to_owned(),
        (true, false) => count,
        (false, true) => width,
        (false, false) => format!("{width} {count}"),
    };
    Some(if ha { pre } else { format!("{pre} / {height}") })
}

/// `TextDecoration::CSSValueFromComputedStyleInternal`: без значений по умолчанию.
fn text_decoration(c: &Ctx, n: &[&str]) -> Option<String> {
    let mut out = Vec::new();
    for name in n {
        let v = c.get(name)?;
        let skip = match *name {
            "text-decoration-thickness" => v == "auto",
            "text-decoration-line" => v == "none",
            "text-decoration-style" => v == "solid",
            "text-decoration-color" => {
                matches!(c.raw(name), Some(Value::Ident(ValueId::Currentcolor)))
            }
            _ => false,
        };
        if !skip {
            out.push(v);
        }
    }
    Some(if out.is_empty() {
        "none".to_owned()
    } else {
        out.join(" ")
    })
}

/// `WhiteSpace::CSSValueFromComputedStyleInternal`: имя сочетания или неначальные части.
fn white_space(c: &Ctx) -> Option<String> {
    let collapse = c.get("white-space-collapse")?;
    let wrap = c.get("text-wrap-mode")?;
    let named = match (collapse.as_str(), wrap.as_str()) {
        ("collapse", "wrap") => Some("normal"),
        ("collapse", "nowrap") => Some("nowrap"),
        ("preserve", "nowrap") => Some("pre"),
        ("preserve", "wrap") => Some("pre-wrap"),
        ("preserve-breaks", "wrap") => Some("pre-line"),
        ("break-spaces", "wrap") => Some("break-spaces"),
        _ => None,
    };
    if let Some(n) = named {
        return Some(n.to_owned());
    }
    let mut out = Vec::new();
    if collapse != "collapse" {
        out.push(collapse);
    }
    if wrap != "wrap" {
        out.push(wrap);
    }
    Some(out.join(" "))
}

/// `TextBox::CSSValueFromComputedStyleInternal`.
fn text_box(c: &Ctx) -> Option<String> {
    let trim = c.get("text-box-trim")?;
    let edge = c.get("text-box-edge")?;
    if edge == "auto" {
        return Some(if trim == "none" {
            "normal".to_owned()
        } else {
            trim
        });
    }
    Some(if trim == "trim-both" {
        edge
    } else {
        format!("{trim} {edge}")
    })
}

/// `TextSpacing::CSSValueFromComputedStyleInternal`.
fn text_spacing(c: &Ctx) -> Option<String> {
    let auto = c.get("text-autospace")?;
    let trim = c.get("text-spacing-trim")?;
    let (ai, ti) = (auto == "normal", trim == "normal");
    if ai && ti {
        return Some("normal".to_owned());
    }
    if auto == "no-autospace" && trim == "space-all" {
        return Some("none".to_owned());
    }
    Some(match (ai, ti) {
        (true, _) => trim,
        (_, true) => auto,
        _ => format!("{trim} {auto}"),
    })
}

/// `ValueForFontStretchAsKeyword`: процент ширины — ключевое слово, иначе `nullptr`.
fn stretch_keyword(v: &str) -> Option<&'static str> {
    const K: [(f64, &str); 9] = [
        (50.0, "ultra-condensed"),
        (62.5, "extra-condensed"),
        (75.0, "condensed"),
        (87.5, "semi-condensed"),
        (100.0, "normal"),
        (112.5, "semi-expanded"),
        (125.0, "expanded"),
        (150.0, "extra-expanded"),
        (200.0, "ultra-expanded"),
    ];
    if let Some(p) = v.strip_suffix('%') {
        let p: f64 = p.parse().ok()?;
        return K.iter().find(|(n, _)| *n == p).map(|(_, k)| *k);
    }
    K.iter().find(|(_, k)| *k == v).map(|(_, k)| *k)
}

/// `ComputedStyleUtils::ValueForFont`: `nullptr`, если часть шрифта не выразима в `font`.
fn font(c: &Ctx) -> Option<String> {
    for p in [
        "font-variant-ligatures",
        "font-variant-numeric",
        "font-variant-east-asian",
        "font-feature-settings",
        "font-variation-settings",
        "font-variant-alternates",
        "font-language-override",
        "font-variant-position",
        "font-variant-emoji",
    ] {
        // `font-language-override` за флагом: без свойства проверка пропускается.
        if PropertyId::from_name(p).is_some() && c.get(p)? != "normal" {
            return None;
        }
    }
    if c.get("font-kerning")? != "auto"
        || c.get("font-optical-sizing")? != "auto"
        || c.get("font-size-adjust")? != "none"
    {
        return None;
    }
    let stretch = stretch_keyword(&c.get("font-stretch")?)?;
    let caps = c.get("font-variant-caps")?;
    if caps != "normal" && caps != "small-caps" {
        return None;
    }
    let mut out = Vec::new();
    let style = c.get("font-style")?;
    if style != "normal" {
        out.push(style);
    }
    if caps != "normal" {
        out.push(caps);
    }
    let weight = c.get("font-weight")?;
    if weight.parse::<f64>().ok() != Some(400.0) {
        out.push(weight);
    }
    if stretch != "normal" {
        out.push(stretch.to_owned());
    }
    let size = c.get("font-size")?;
    let lh = c.get("line-height")?;
    out.push(if lh == "normal" {
        size
    } else {
        format!("{size} / {lh}")
    });
    out.push(c.get("font-family")?);
    Some(out.join(" "))
}

/// `ValuesForFontVariantProperty`.
fn font_variant(c: &Ctx, n: &[&str]) -> Option<String> {
    let vals: Option<Vec<(String, &str)>> = n.iter().map(|p| Some((c.get(p)?, *p))).collect();
    let vals = vals?;
    #[derive(PartialEq)]
    enum Case {
        AllNormal,
        NoneLigatures,
        Concat,
    }
    let mut case = Case::AllNormal;
    for (v, p) in &vals {
        if case == Case::AllNormal && v == "none" && *p == "font-variant-ligatures" {
            case = Case::NoneLigatures;
        } else if v != "normal" {
            if case == Case::NoneLigatures {
                return None;
            }
            case = Case::Concat;
            break;
        }
    }
    match case {
        Case::AllNormal => Some("normal".to_owned()),
        Case::NoneLigatures => Some("none".to_owned()),
        Case::Concat => {
            let out: Vec<&str> = vals
                .iter()
                .filter(|(v, _)| v != "normal")
                .map(|(v, _)| {
                    if v == "none" {
                        // `ExpandNoneLigaturesValue`.
                        "no-common-ligatures no-discretionary-ligatures no-historical-ligatures \
                         no-contextual"
                    } else {
                        v.as_str()
                    }
                })
                .collect();
            Some(out.join(" "))
        }
    }
}

/// `ValuesForFontSynthesisProperty`.
fn font_synthesis(c: &Ctx, n: &[&str]) -> Option<String> {
    let mut out = Vec::new();
    for p in n {
        if c.get(p)? == "auto" {
            out.push(match *p {
                "font-synthesis-weight" => "weight",
                "font-synthesis-style" => "style",
                _ => "small-caps",
            });
        }
    }
    Some(if out.is_empty() {
        "none".to_owned()
    } else {
        out.join(" ")
    })
}

/// Списки слоёв фона или маски по свойствам `names` (по кругу, `FillLayer::FillUnsetProperties`).
fn layer_lists(c: &Ctx, names: &[&str]) -> Option<Vec<Vec<String>>> {
    names
        .iter()
        .map(|n| Some(items(&c.get(n)?).into_iter().map(str::to_owned).collect()))
        .collect()
}

fn li(l: &[String], i: usize) -> &str {
    if l.is_empty() { "" } else { &l[i % l.len()] }
}

/// `ValuesForBackgroundShorthand`: слой за слоем, цвет — в последнем.
fn background(c: &Ctx) -> Option<String> {
    let l = layer_lists(
        c,
        &[
            "background-image",
            "background-repeat",
            "background-attachment",
            "background-position-x",
            "background-position-y",
            "background-size",
            "background-origin",
            "background-clip",
        ],
    )?;
    let color = c.get("background-color")?;
    let n = l[0].len().max(1);
    let layers: Vec<String> = (0..n)
        .map(|i| {
            let color = if i + 1 == n {
                format!("{color} ")
            } else {
                String::new()
            };
            format!(
                "{color}{} {} {} {} {} / {} {} {}",
                li(&l[0], i),
                li(&l[1], i),
                li(&l[2], i),
                li(&l[3], i),
                li(&l[4], i),
                li(&l[5], i),
                li(&l[6], i),
                li(&l[7], i)
            )
        })
        .collect();
    Some(layers.join(", "))
}

/// `BackgroundPositionOrMaskPosition`.
fn position_list(c: &Ctx, x: &str, y: &str) -> Option<String> {
    let l = layer_lists(c, &[x, y])?;
    let n = l[0].len().max(l[1].len());
    let v: Vec<String> = (0..n)
        .map(|i| format!("{} {}", li(&l[0], i), li(&l[1], i)))
        .collect();
    Some(v.join(", "))
}

/// `ValuesForMaskShorthand`: в слое — только неначальные части.
fn mask(c: &Ctx, n: &[&str]) -> Option<String> {
    let l = layer_lists(c, n)?;
    let count = l[0].len().max(1);
    let layers: Vec<String> = (0..count)
        .map(|i| {
            let g = |k: usize| li(&l[k], i);
            let mut v = Vec::new();
            if g(0) != "none" {
                v.push(g(0).to_owned());
            }
            let (pos, size) = (format!("{} {}", g(1), g(2)), g(3));
            if pos != "0% 0%" || size != "auto" {
                v.push(if size == "auto" {
                    pos
                } else {
                    format!("{pos} / {size}")
                });
            }
            if g(4) != "repeat" {
                v.push(g(4).to_owned());
            }
            // `AppendValuesForMaskClipAndOrigin`.
            let (origin, clip) = (g(5), g(6));
            if origin == clip {
                if origin != "border-box" {
                    v.push(origin.to_owned());
                }
            } else if origin == "border-box" && clip == "no-clip" {
                v.push(clip.to_owned());
            } else {
                v.push(format!("{origin} {clip}"));
            }
            if g(7) != "add" {
                v.push(g(7).to_owned());
            }
            if g(8) != "match-source" {
                v.push(g(8).to_owned());
            }
            if v.is_empty() {
                "none".to_owned()
            } else {
                v.join(" ")
            }
        })
        .collect();
    Some(layers.join(", "))
}

/// `ValueForNinePieceImage` → `CreateBorderImageValue`.
fn nine_piece(c: &Ctx, n: &[&str]) -> Option<String> {
    let src = c.get(n[0])?;
    if src == "none" {
        return Some(src);
    }
    let (slice, width, outset, repeat) = (c.get(n[1])?, c.get(n[2])?, c.get(n[3])?, c.get(n[4])?);
    Some(format!("{src} {slice} / {width} / {outset} {repeat}"))
}

/// `Transition::CSSValueFromComputedStyleInternal`.
fn transition(c: &Ctx) -> Option<String> {
    let prop = c.get("transition-property")?;
    let dur = c.get("transition-duration")?;
    let tf = c.get("transition-timing-function")?;
    let delay = c.get("transition-delay")?;
    let beh = c.get("transition-behavior")?;
    let (prop, dur, tf, delay, beh) = (
        items(&prop),
        items(&dur),
        items(&tf),
        items(&delay),
        items(&beh),
    );
    let out: Vec<String> = (0..prop.len().max(1))
        .map(|i| {
            let mut v = Vec::new();
            if at(&prop, i) != "all" {
                v.push(at(&prop, i));
            }
            let shows_delay = at(&delay, i) != "0s";
            if shows_delay || at(&dur, i) != "0s" {
                v.push(at(&dur, i));
            }
            if at(&tf, i) != "ease" {
                v.push(at(&tf, i));
            }
            if shows_delay {
                v.push(at(&delay, i));
            }
            if at(&beh, i) != "normal" {
                v.push(at(&beh, i));
            }
            if v.is_empty() {
                "all".to_owned()
            } else {
                v.join(" ")
            }
        })
        .collect();
    Some(out.join(", "))
}

/// `CSSValueFromComputedAnimation`.
fn animation(c: &Ctx) -> Option<String> {
    if c.get("animation-timeline")? != "auto"
        || c.get("animation-range-start")? != "normal"
        || c.get("animation-range-end")? != "normal"
    {
        return None;
    }
    let names = c.get("animation-name")?;
    let names = items(&names);
    // Длительность до разрешения: начальная — `auto` (`CSSAnimationData::InitialDuration`).
    let raw_dur: Vec<bool> = match c.raw("animation-duration")? {
        Value::List(css::Sep::Comma, l) => l
            .iter()
            .map(|v| matches!(v, Value::Ident(ValueId::Auto)))
            .collect(),
        v => vec![matches!(v, Value::Ident(ValueId::Auto))],
    };
    let get = |n: &str| {
        c.get(n)
            .map(|t| items(&t).into_iter().map(str::to_owned).collect::<Vec<_>>())
    };
    let dur = get("animation-duration")?;
    let tf = get("animation-timing-function")?;
    let delay = get("animation-delay")?;
    let count = get("animation-iteration-count")?;
    let dir = get("animation-direction")?;
    let fill = get("animation-fill-mode")?;
    let play = get("animation-play-state")?;
    let out: Vec<String> = (0..names.len().max(1))
        .map(|i| {
            let name = at(&names, i);
            let lower = name.to_ascii_lowercase();
            let conflict = |l: &[&str]| l.contains(&lower.as_str());
            let mut v: Vec<&str> = Vec::new();
            let dur_initial = raw_dur.is_empty() || raw_dur[i % raw_dur.len()];
            if !dur_initial {
                v.push(li(&dur, i));
            }
            const TF: [&str; 7] = [
                "linear",
                "ease",
                "ease-in",
                "ease-out",
                "ease-in-out",
                "step-start",
                "step-end",
            ];
            if li(&tf, i) != "ease" || conflict(&TF) {
                v.push(li(&tf, i));
            }
            if li(&delay, i) != "0s" {
                if dur_initial {
                    v.push("0s");
                }
                v.push(li(&delay, i));
            }
            if li(&count, i) != "1" {
                v.push(li(&count, i));
            }
            if li(&dir, i) != "normal"
                || conflict(&["normal", "reverse", "alternate", "alternate-reverse"])
            {
                v.push(li(&dir, i));
            }
            if li(&fill, i) != "none" || conflict(&["none", "forwards", "backwards", "both"]) {
                v.push(li(&fill, i));
            }
            if li(&play, i) != "running" || conflict(&["running", "paused"]) {
                v.push(li(&play, i));
            }
            if name != "none" {
                v.push(name);
            }
            if v.is_empty() {
                "none".to_owned()
            } else {
                v.join(" ")
            }
        })
        .collect();
    Some(out.join(", "))
}

/// Именованный диапазон и смещение границы `animation-range-*` (`TimelineOffset`).
fn range_offset<'s>(v: &'s str, default: &'s str) -> (&'s str, &'s str) {
    if v == "normal" {
        return ("", default);
    }
    let p = split_top(v, ' ');
    match p.as_slice() {
        [a] if a.starts_with(|c: char| c.is_ascii_alphabetic()) && !a.starts_with("calc(") => {
            (*a, default)
        }
        [a] => ("", *a),
        [a, b, ..] => (*a, *b),
        [] => ("", default),
    }
}

/// `SingleAnimationRangeCSSValueFromComputedStyle`: начало и конец одной пары.
fn single_range(s: &str, e: &str) -> String {
    let (sn, _) = range_offset(s, "0%");
    let (en, eo) = range_offset(e, "100%");
    if en == sn && eo == "100%" {
        s.to_owned()
    } else {
        format!("{s} {e}")
    }
}

/// `AnimationRangeCSSValueFromComputedStyle`.
fn animation_range(c: &Ctx) -> Option<String> {
    animation_range_of(c, &["animation-range-start", "animation-range-end"])
}

/// `AnimationRangeCSSValueFromComputedStyle` над парой longhand-ов начала и конца.
fn animation_range_of(c: &Ctx, n: &[&str]) -> Option<String> {
    let (s, e) = (c.get(n[0])?, c.get(n[1])?);
    let (s, e) = (items(&s), items(&e));
    if s.len() != e.len() {
        return None;
    }
    let out: Vec<String> = s.iter().zip(&e).map(|(s, e)| single_range(s, e)).collect();
    Some(out.join(", "))
}

/// `TimelineTriggerExitRangeCSSValueFromComputedStyle`.
fn trigger_exit_range(c: &Ctx, n: &[&str]) -> Option<String> {
    let (s, e) = (c.get(n[0])?, c.get(n[1])?);
    let (s, e) = (items(&s), items(&e));
    if s.len() != e.len() {
        return None;
    }
    let out: Vec<String> = s.iter().zip(&e).map(|(s, e)| exit_range(s, e)).collect();
    Some(out.join(", "))
}

/// `SingleTimelineTriggerExitRangeCSSValueFromComputedStyle`.
fn exit_range(start: &str, end: &str) -> String {
    match end {
        "auto" => start.to_owned(),
        "normal" => format!("{start} normal"),
        _ => single_range(start, end),
    }
}

/// `TimelineTrigger::CSSValueFromComputedStyleInternal`: «имя источник диапазон входа /
/// диапазон выхода» через запятую; значения по умолчанию опускаются, пустое — `none`.
fn timeline_trigger(c: &Ctx) -> Option<String> {
    let get = |n: &str| c.get(n);
    let (name, source) = (get("timeline-trigger-name")?, get("timeline-trigger-source")?);
    let (as_, ae) = (
        get("timeline-trigger-activation-range-start")?,
        get("timeline-trigger-activation-range-end")?,
    );
    let (xs, xe) = (
        get("timeline-trigger-active-range-start")?,
        get("timeline-trigger-active-range-end")?,
    );
    let (name, source) = (items(&name), items(&source));
    let (as_, ae, xs, xe) = (items(&as_), items(&ae), items(&xs), items(&xe));
    let out: Vec<String> = name
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let mut before = Vec::new();
            if *n != "none" {
                before.push((*n).to_owned());
            }
            let src = at(&source, i);
            if src != "auto" {
                before.push(src.to_owned());
            }
            let enter = single_range(at(&as_, i), at(&ae, i));
            if enter != "normal" {
                before.push(enter);
            }
            let (start, end) = (at(&xs, i), at(&xe, i));
            let exit = exit_range(start, end);
            let mut parts = Vec::new();
            if !before.is_empty() {
                parts.push(before.join(" "));
            }
            if exit != "auto" {
                parts.push(exit);
            }
            if parts.is_empty() { "none".to_owned() } else { parts.join(" / ") }
        })
        .collect();
    Some(if out.is_empty() { "none".to_owned() } else { out.join(", ") })
}

/// `CSSValueForTimelineShorthand`.
fn timeline(c: &Ctx, pre: &str, inset: bool) -> Option<String> {
    let names = c.get(&format!("{pre}-name"))?;
    let axis = c.get(&format!("{pre}-axis"))?;
    let insets = if inset {
        c.get(&format!("{pre}-inset"))?
    } else {
        String::new()
    };
    let names = items(&names);
    let (axis, insets) = (items(&axis), items(&insets));
    let len = if names == ["none"] {
        1
    } else {
        names.len().max(1)
    };
    let axis_initial = axis.is_empty() || axis == ["block"];
    let inset_initial = insets.is_empty() || insets == ["auto"];
    if (!axis_initial && axis.len() != len) || (inset && !inset_initial && insets.len() != len) {
        return Some(String::new());
    }
    let out: Vec<String> = (0..len)
        .map(|i| {
            let mut v = vec![names.get(i).copied().unwrap_or("none")];
            let a = if axis_initial { "block" } else { axis[i] };
            if a != "block" {
                v.push(a);
            }
            if inset && !insets.is_empty() {
                let x = insets[if inset_initial { 0 } else { i }];
                if x != "auto" {
                    v.push(x);
                }
            }
            v.join(" ")
        })
        .collect();
    Some(out.join(", "))
}

/// `ValuesForGridShorthand`: без хвостовых `none`.
fn grid(c: &Ctx, n: &[&str]) -> Option<String> {
    let v: Option<Vec<String>> = n.iter().map(|p| c.get(p)).collect();
    let mut v = v?;
    while v.len() > 1 && v.last().is_some_and(|x| x == "none") {
        v.pop();
    }
    Some(v.join(" / "))
}

/// `CSSOMUtils::ComputedValueForGridTemplateShorthand`; дорожки — вычисленные
/// (`ValueForGridTrackList(force_computed_values)`), не от раскладки.
fn grid_template(c: &Ctx) -> Option<String> {
    let rows = c.computed("grid-template-rows")?;
    let cols = c.computed("grid-template-columns")?;
    let areas = c.get("grid-template-areas")?;
    let (ri, ci, ai) = (rows == "none", cols == "none", areas == "none");
    if ai && ri && ci {
        return Some(rows);
    }
    if !ai && ri {
        return Some(String::new());
    }
    if ai {
        return Some(format!("{rows} / {cols}"));
    }
    if rows.contains("repeat(") || cols.contains("repeat(") {
        return Some(String::new());
    }
    let area_rows = split_top(&areas, ' ');
    let mut out = Vec::new();
    let mut row = 0;
    for t in split_top(&rows, ' ') {
        if t.starts_with('[') {
            out.push(t);
            continue;
        }
        out.push(*area_rows.get(row)?);
        row += 1;
        if t != "auto" {
            out.push(t);
        }
    }
    if row != area_rows.len() {
        return Some(String::new());
    }
    let rows = out.join(" ");
    Some(if ci { rows } else { format!("{rows} / {cols}") })
}

/// Вид значения линии сетки (`ValueForGridPosition`): `auto`, `<custom-ident>` или список.
fn line_kind(v: &str) -> u8 {
    if v == "auto" {
        0
    } else if !v.contains(' ') && v.parse::<f64>().is_err() {
        1
    } else {
        2
    }
}

/// `CSSOMUtils::IncludeDependentGridLineEndValue`.
fn include_line_end(start: &str, end: &str) -> bool {
    line_kind(end) == 2 || (end != start && (line_kind(start) == 1 || end != "auto"))
}

/// `ValuesForGridAreaShorthand`.
fn grid_area(c: &Ctx) -> Option<String> {
    let rs = c.get("grid-row-start")?;
    let cs = c.get("grid-column-start")?;
    let re = c.get("grid-row-end")?;
    let ce = c.get("grid-column-end")?;
    let inc_cs = include_line_end(&rs, &cs);
    let inc_re = include_line_end(&rs, &re);
    let inc_ce = include_line_end(&cs, &ce);
    let mut v = vec![rs.as_str()];
    if inc_cs || inc_re || inc_ce {
        v.push(&cs);
    }
    if inc_re || inc_ce {
        v.push(&re);
    }
    if inc_ce {
        v.push(&ce);
    }
    Some(v.join(" / "))
}

/// `ComputedStyleUtils::ValueForOffset`.
fn offset(c: &Ctx) -> Option<String> {
    let mut v = Vec::new();
    let pos = c.get("offset-position")?;
    if pos != "normal" {
        v.push(pos);
    }
    for p in ["offset-path", "offset-distance", "offset-rotate"] {
        v.push(c.get(p)?);
    }
    let list = v.join(" ");
    let anchor = c.get("offset-anchor")?;
    Some(if anchor == "auto" {
        list
    } else {
        format!("{list} / {anchor}")
    })
}
