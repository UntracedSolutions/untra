//! Блок объявлений (`MutableCSSPropertyValueSet`) и сериализация по CSSOM: значение
//! shorthand-а (`getPropertyValue`) и `cssText`. Правила сериализации shorthands — CSSOM
//! «serialize a CSS value» и поведение Chrome 157; код `style_property_serializer.cc`
//! (LGPL) не переносится. Shorthands шрифтов и сетки — в `serialize.rs`.

use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::parse::{Context, border_image_initial, custom_property_value, parse_value_fast};
use crate::serialize;
use crate::value::{Value, serialize_identifier};
use crate::variable::{self, is_valid_name};

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub property: Id,
    pub value: Value,
    pub important: bool,
}

/// Объявление пользовательского свойства `--*`: значение — CSS-wide слово (`Value::Ident`)
/// или исходный текст (`Value::Unparsed`).
#[derive(Clone, Debug, PartialEq)]
pub struct CustomDeclaration {
    pub name: String,
    pub value: Value,
    pub important: bool,
}

/// Элемент блока: обычное longhand или пользовательское свойство (`CSSPropertyName`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    Std(Declaration),
    Custom(CustomDeclaration),
}

impl Item {
    fn important(&self) -> bool {
        match self {
            Item::Std(d) => d.important,
            Item::Custom(d) => d.important,
        }
    }

    fn is_std(&self, prop: Id) -> bool {
        matches!(self, Item::Std(d) if d.property == prop)
    }

    fn is_custom(&self, name: &str) -> bool {
        matches!(self, Item::Custom(d) if d.name == name)
    }
}

/// Объявление блока: обычное или `--*`.
#[derive(Clone, Copy, Debug)]
pub enum Entry<'a> {
    Property(&'a Declaration),
    Custom(&'a CustomDeclaration),
}

/// Объявления в порядке установки; каждое longhand и каждое имя `--*` — не более одного раза.
#[derive(Clone, Debug, Default)]
pub struct DeclarationBlock {
    items: Vec<Item>,
}

impl DeclarationBlock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Блок из объявлений правила в порядке разбора (`FilterProperties`): важные — после
    /// обычных, из повторов свойства остаётся последнее (важное перекрывает обычное).
    pub(crate) fn from_parsed(mut items: Vec<Item>) -> Self {
        // Обычный блок уже упорядочен и без повторов: тогда разобранный вектор и есть результат.
        if items.windows(2).any(|w| w[0].important() && !w[1].important()) {
            items.sort_by_key(Item::important);
        }
        let mut seen = [0u64; Id::COUNT.div_ceil(64)];
        let mut names = std::collections::HashSet::new();
        // Места перекрытых объявлений, от конца к началу.
        let mut stale = Vec::new();
        for (at, item) in items.iter().enumerate().rev() {
            let first = match item {
                Item::Std(d) => {
                    let (word, bit) = (d.property.index() / 64, 1u64 << (d.property.index() % 64));
                    let first = seen[word] & bit == 0;
                    seen[word] |= bit;
                    first
                }
                Item::Custom(d) => names.insert(d.name.as_str()),
            };
            if !first {
                stale.push(at);
            }
        }
        if !stale.is_empty() {
            let mut at = 0;
            items.retain(|_| {
                let keep = stale.last() != Some(&at);
                if !keep {
                    stale.pop();
                }
                at += 1;
                keep
            });
        }
        // `all` перекрывает всё, что стоит перед ним: такие объявления в блоке не хранятся.
        if let Some(at) = items.iter().position(|i| i.is_std(Id::All)) {
            let mut idx = 0;
            items.retain(|i| {
                idx += 1;
                idx > at || !is_all_target(i)
            });
        }
        DeclarationBlock { items }
    }

    /// Объявления longhands в порядке блока (без пользовательских свойств).
    pub fn declarations(&self) -> impl Iterator<Item = &Declaration> {
        self.items.iter().filter_map(|i| match i {
            Item::Std(d) => Some(d),
            Item::Custom(_) => None,
        })
    }

    /// Объявления пользовательских свойств в порядке блока.
    pub fn custom_properties(&self) -> impl Iterator<Item = &CustomDeclaration> {
        self.items.iter().filter_map(|i| match i {
            Item::Custom(d) => Some(d),
            Item::Std(_) => None,
        })
    }

    /// Все объявления в порядке блока.
    pub fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        self.items.iter().map(|i| match i {
            Item::Std(d) => Entry::Property(d),
            Item::Custom(d) => Entry::Custom(d),
        })
    }

    /// `GetPropertyCSSValue` longhand-а.
    pub fn property_value(&self, prop: Id) -> Option<&Value> {
        self.get_in(prop, true).map(|d| &d.value)
    }

    /// `GetPropertyCSSValue` для `--*`.
    pub fn custom_property_value(&self, name: &str) -> Option<&Value> {
        self.get_custom(name).map(|d| &d.value)
    }

    /// `SetProperty` с готовым значением longhand-а.
    pub fn set_value(&mut self, prop: Id, value: Value) {
        self.put(Item::Std(Declaration { property: prop, value, important: false }));
    }

    /// `SetProperty` с готовым значением `--*`.
    pub fn set_custom_value(&mut self, name: &str, value: Value) {
        self.put(Item::Custom(CustomDeclaration { name: name.to_string(), value, important: false }));
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Новое объявление заменяет прежнее на его месте, иначе добавляется в конец.
    fn put(&mut self, item: Item) {
        if matches!(&item, Item::Std(d) if d.property == Id::All) {
            self.items.retain(|old| !is_all_target(old) && !old.is_std(Id::All));
            self.items.push(item);
            return;
        }
        let slot = self.items.iter_mut().find(|old| match &item {
            Item::Std(d) => old.is_std(d.property),
            Item::Custom(d) => old.is_custom(&d.name),
        });
        match slot {
            Some(old) => *old = item,
            None => self.items.push(item),
        }
    }

    /// `setProperty`: разбор `text` для `prop`; `false` — значение недопустимо, блок не меняется.
    pub fn set(&mut self, prop: Id, text: &str, important: bool, ctx: &Context) -> bool {
        let Some(parsed) = parse_value_fast(prop, text, ctx) else {
            return false;
        };
        for (property, value) in parsed {
            self.put(Item::Std(Declaration {
                property,
                value,
                important,
            }));
        }
        true
    }

    /// `setProperty` для `--*` (`ParseAndSetCustomProperty`): пустая строка удаляет свойство;
    /// `false` — имя или значение недопустимы, блок не меняется.
    pub fn set_custom(&mut self, name: &str, text: &str, important: bool, ctx: &Context) -> bool {
        if !is_valid_name(name) {
            return false;
        }
        if text.is_empty() {
            self.remove_custom(name);
            return true;
        }
        let Some(value) = custom_property_value(text, ctx) else {
            return false;
        };
        self.put(Item::Custom(CustomDeclaration {
            name: name.to_string(),
            value,
            important,
        }));
        true
    }

    /// `removeProperty`.
    pub fn remove(&mut self, prop: Id) {
        let prop = prop.resolve();
        if prop == Id::All {
            self.items.retain(|d| !is_all_target(d) && !d.is_std(Id::All));
            return;
        }
        let lh: &[Id] = if prop.is_shorthand() {
            prop.longhands()
        } else {
            std::slice::from_ref(&prop)
        };
        self.items
            .retain(|d| !matches!(d, Item::Std(d) if lh.contains(&d.property)));
    }

    /// `removeProperty` для `--*`.
    pub fn remove_custom(&mut self, name: &str) {
        self.items.retain(|d| !d.is_custom(name));
    }

    fn get(&self, prop: Id) -> Option<&Declaration> {
        self.declarations().find(|d| d.property == prop)
    }

    /// Действующее объявление longhand-а: своё или объявление `all` (оно стоит раньше своего,
    /// так как `all` убирает предшествующие).
    fn get_in(&self, prop: Id, with_all: bool) -> Option<&Declaration> {
        self.get(prop)
            .or_else(|| (with_all && prop.is_longhand() && prop.affected_by_all()).then(|| self.get(Id::All)).flatten())
    }

    /// Действие `all` на следующие за ним longhands (`CSSPropertyValueSetForSerializer`):
    /// `Some(true)` — часть longhands отличается от `all`, он разворачивается; `Some(false)` —
    /// `all` печатается одним объявлением; `None` — `all` в блоке нет. Объявление важного `all`
    /// перекрывает обычные longhands после него.
    fn all_expands(&self) -> Option<bool> {
        let all = self.get(Id::All)?;
        let after = self.items.iter().skip_while(|i| !i.is_std(Id::All)).skip(1);
        Some(after.filter_map(|i| if let Item::Std(d) = i { Some(d) } else { None }).any(|d| {
            is_all_target(&Item::Std(d.clone()))
                && !(all.important && !d.important)
                && !(d.value == all.value && d.important == all.important)
        }))
    }

    /// `getPropertyValue("all")`: значение объявления `all`, если оно не развёрнуто.
    fn all_value(&self) -> String {
        match (self.get(Id::All), self.all_expands()) {
            (Some(all), Some(false)) => all.value.css_text(),
            _ => String::new(),
        }
    }

    fn get_custom(&self, name: &str) -> Option<&CustomDeclaration> {
        self.custom_properties().find(|d| d.name == name)
    }

    /// `getPropertyValue`; `enabled` — включён ли признак `runtime_enabled_features.json5`.
    pub fn value(&self, prop: Id, enabled: &dyn Fn(&str) -> bool) -> String {
        let prop = prop.resolve();
        if prop == Id::All {
            return self.all_value();
        }
        if !prop.is_shorthand() {
            return self.get_in(prop, true).map(|d| d.value.css_text()).unwrap_or_default();
        }
        self.shorthand_value_in(prop, enabled, true).unwrap_or_default()
    }

    /// `getPropertyValue` для `--*`.
    pub fn custom_value(&self, name: &str) -> String {
        self.get_custom(name).map(|d| d.value.css_text()).unwrap_or_default()
    }

    /// `getPropertyPriority`.
    pub fn important(&self, prop: Id) -> bool {
        let prop = prop.resolve();
        if prop.is_shorthand() {
            let lh = prop.longhands();
            !lh.is_empty() && lh.iter().all(|&l| self.get_in(l, true).is_some_and(|d| d.important))
        } else {
            self.get_in(prop, true).is_some_and(|d| d.important)
        }
    }

    /// `getPropertyPriority` для `--*`.
    pub fn custom_important(&self, name: &str) -> bool {
        self.get_custom(name).is_some_and(|d| d.important)
    }

    fn shorthand_value_in(&self, sh: Id, enabled: &dyn Fn(&str) -> bool, with_all: bool) -> Option<String> {
        let lh = sh.longhands();
        // Longhand выключенного признака shorthand не задаёт (`font-size-adjust` в `font`).
        let mut decls: Vec<&Declaration> = Vec::new();
        for &l in lh {
            match self.get_in(l, with_all) {
                Some(d) => decls.push(d),
                None if sh == Id::Font && l.runtime_flag().is_some_and(|f| !enabled(f)) => {}
                None => return None,
            }
        }
        if decls.iter().any(|d| d.important) && decls.iter().any(|d| !d.important) {
            return None;
        }
        let vals: Vec<&Value> = decls.iter().map(|d| &d.value).collect();
        // Общие правила: одинаковое CSS-wide слово или одинаковая подстановка `var()`.
        if (vals[0].is_css_wide() || matches!(vals[0], Value::PendingSubstitution(..)))
            && vals.iter().all(|v| *v == vals[0])
        {
            return match vals[0] {
                Value::PendingSubstitution(owner, text) => (*owner == sh).then(|| {
                    let mut out = String::new();
                    variable::serialize(text, &mut out);
                    out
                }),
                v => Some(v.css_text()),
            };
        }
        // `FontValue`: системный шрифт — словом, вперемешку с другими значениями — пусто.
        if sh == Id::Font
            && let Some(Value::PendingSystemFont(id)) =
                vals.iter().find(|v| matches!(v, Value::PendingSystemFont(_)))
        {
            let same = vals.iter().all(|v| **v == Value::PendingSystemFont(*id));
            return Some(if same { id.name().to_owned() } else { String::new() });
        }
        // Shorthands, где `initial` допустим вперемешку с явными значениями (как в Blink 157).
        let allow_initial = matches!(
            sh,
            Id::Background
                | Id::Mask
                | Id::Border
                | Id::BorderTop
                | Id::BorderRight
                | Id::BorderBottom
                | Id::BorderLeft
                | Id::BorderBlockStart
                | Id::BorderBlockEnd
                | Id::BorderInlineStart
                | Id::BorderInlineEnd
                | Id::BorderBlock
                | Id::BorderInline
                | Id::ListStyle
                | Id::Outline
                | Id::TextDecoration
                | Id::ColumnRule
                | Id::Gap
                | Id::GridRow
                | Id::GridColumn
                | Id::GridArea
                | Id::TextEmphasis
                | Id::TextWrap
                | Id::WebkitTextStroke
                | Id::WhiteSpace
                | Id::Columns
        );
        for v in &vals {
            let initial = **v == Value::Ident(K::Initial);
            if (!allow_initial && initial)
                || (v.is_css_wide() && !initial)
                || matches!(v, Value::PendingSubstitution(..))
                || matches!(v, Value::Unparsed(t) if has_substitution(t))
            {
                return None;
            }
        }
        let text = |p: Id| self.get_in(p, with_all).map(|d| d.value.css_text()).unwrap_or_default();
        let get = |p: Id| self.get_in(p, with_all).map(|d| &d.value);
        match sh {
            Id::Margin | Id::Padding | Id::Inset | Id::BorderWidth | Id::BorderStyle
            | Id::BorderColor | Id::ScrollMargin | Id::ScrollPadding | Id::CornerShape => {
                let [t, r, b, l] = [&vals[0], &vals[1], &vals[2], &vals[3]];
                let show_left = r != l;
                let show_bottom = t != b || show_left;
                let show_right = t != r || show_bottom;
                let mut out = t.css_text();
                for (show, v) in [(show_right, r), (show_bottom, b), (show_left, l)] {
                    if show {
                        out.push(' ');
                        out.push_str(&v.css_text());
                    }
                }
                Some(out)
            }
            Id::BorderTop | Id::BorderRight | Id::BorderBottom | Id::BorderLeft => {
                let pick = |suffix: &str| {
                    lh.iter()
                        .find(|l| l.name().ends_with(suffix))
                        .map(|&l| text(l))
                };
                Some(border_values([pick("-width"), pick("-style"), pick("-color")]))
            }
            Id::Border | Id::BorderBlock | Id::BorderInline => {
                // Longhands `border-image` — `initial` или своё начальное значение.
                for (l, init) in border_image_initial() {
                    if self
                        .get(l)
                        .is_some_and(|d| d.value != Value::Ident(K::Initial) && d.value != init)
                    {
                        return None;
                    }
                }
                let common = |sub: Id| -> Option<String> {
                    let mut it = sub.longhands().iter().map(|&l| text(l));
                    let first = it.next()?;
                    it.all(|t| t == first).then_some(first)
                };
                let [w, st, c] = match sh {
                    Id::BorderBlock => {
                        [Id::BorderBlockWidth, Id::BorderBlockStyle, Id::BorderBlockColor]
                    }
                    Id::BorderInline => {
                        [Id::BorderInlineWidth, Id::BorderInlineStyle, Id::BorderInlineColor]
                    }
                    _ => [Id::BorderWidth, Id::BorderStyle, Id::BorderColor],
                };
                Some(border_values([Some(common(w)?), Some(common(st)?), Some(common(c)?)]))
            }
            // `GetShorthandValue`: longhand со значением `initial` пропускается.
            Id::Outline
            | Id::ListStyle
            | Id::BorderBlockStart
            | Id::BorderBlockEnd
            | Id::BorderInlineStart
            | Id::BorderInlineEnd => Some(
                vals.iter()
                    .filter(|v| ***v != Value::Ident(K::Initial))
                    .map(|v| v.css_text())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            // `TextDecorationValue`: начальные значения longhands пропускаются, пусто — `none`.
            Id::TextDecoration => {
                let skip = [K::None, K::Auto, K::Solid, K::Currentcolor];
                let parts: Vec<String> = vals
                    .iter()
                    .enumerate()
                    .filter(|&(i, v)| {
                        !matches!(v, Value::Ident(id) if *id == K::Initial || *id == skip[i])
                    })
                    .map(|(_, v)| v.css_text())
                    .collect();
                Some(if parts.is_empty() { "none".to_string() } else { parts.join(" ") })
            }
            Id::ColumnRule | Id::RowRule => gap_rule_text(vals[0], vals[1], vals[2]),
            // Оба направления совпадают — текст одного.
            Id::Rule => {
                (vals[..3] == vals[3..]).then(|| gap_rule_text(vals[0], vals[1], vals[2])).flatten()
            }
            // `GetShorthandValueForColumns`: `auto` не пишется, обе — `auto`; ` / <height>` — если
            // высота не `auto`.
            Id::Columns => {
                let (w, c, h) = (
                    text(Id::ColumnWidth),
                    text(Id::ColumnCount),
                    text(Id::ColumnHeight),
                );
                let mut out = match (w == "auto", c == "auto") {
                    (true, true) => w,
                    (true, false) => c,
                    (false, true) => w,
                    (false, false) => format!("{w} {c}"),
                };
                if h != "auto" {
                    out.push_str(" / ");
                    out.push_str(&h);
                }
                Some(out)
            }
            Id::Marker => vals.iter().all(|v| *v == vals[0]).then(|| vals[0].css_text()),
            Id::BorderImage => {
                let init = border_image_initial();
                if vals[1..].iter().zip(&init[1..]).all(|(v, (_, i))| *v == i) {
                    return Some(vals[0].css_text());
                }
                let mut out = String::new();
                for (i, v) in vals.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    if i == 2 || i == 3 {
                        out.push_str("/ ");
                    }
                    out.push_str(&v.css_text());
                }
                Some(out)
            }
            Id::Flex => Some(
                vals.iter()
                    .map(|v| v.css_text())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            Id::FlexFlow => {
                let initial = [Value::Ident(K::Row), Value::Ident(K::Nowrap)];
                let parts: Vec<String> = vals
                    .iter()
                    .zip(&initial)
                    .filter(|&(v, i)| *v != i)
                    .map(|(v, _)| v.css_text())
                    .collect();
                Some(if parts.is_empty() {
                    initial[0].css_text()
                } else {
                    parts.join(" ")
                })
            }
            Id::WhiteSpace => {
                let (c, w) = (vals[0], vals[1]);
                let (Value::Ident(c), Value::Ident(w)) = (c, w) else { return None };
                // `StylePropertySerializer::WhiteSpaceValue`; `initial` от `text-wrap` — начальное слово.
                let or = |k: K, initial| if k == K::Initial { initial } else { k };
                let (c, w) = (or(*c, K::Collapse), or(*w, K::Wrap));
                let predefined = match (c, w) {
                    (K::Collapse, K::Wrap) => Some(K::Normal),
                    (K::Collapse, K::Nowrap) => Some(K::Nowrap),
                    (K::Preserve, K::Nowrap) => Some(K::Pre),
                    (K::PreserveBreaks, K::Wrap) => Some(K::PreLine),
                    (K::Preserve, K::Wrap) => Some(K::PreWrap),
                    (K::BreakSpaces, K::Wrap) => Some(K::BreakSpaces),
                    _ => None,
                };
                if let Some(k) = predefined {
                    return Some(k.name().to_string());
                }
                let mut parts = Vec::new();
                if c != K::Collapse {
                    parts.push(c.name());
                }
                if w != K::Wrap {
                    parts.push(w.name());
                }
                Some(parts.join(" "))
            }
            Id::Background | Id::BackgroundPosition | Id::MaskPosition => {
                Some(serialize::layered(sh, &vals))
            }
            Id::Mask => Some(crate::parse::serialize_mask(&vals)),
            Id::Animation | Id::Transition => crate::parse::serialize_layered(sh, &vals),
            Id::AnimationRange => crate::parse::serialize_range(vals[0], vals[1]),
            Id::Font => Some(serialize::font(get)),
            Id::FontVariant => Some(serialize::font_variant(get)),
            Id::FontSynthesis => Some(serialize::font_synthesis(get)),
            Id::GridRow | Id::GridColumn => Some(serialize::grid_line(vals[0], vals[1])),
            Id::GridArea => Some(serialize::grid_area(vals[0], vals[1], vals[2], vals[3])),
            Id::GridTemplate => Some(serialize::grid_template(vals[0], vals[1], vals[2])),
            Id::Grid => Some(serialize::grid([
                vals[0], vals[1], vals[2], vals[3], vals[4], vals[5],
            ])),
            Id::Gap
            | Id::PlaceContent
            | Id::PlaceItems
            | Id::PlaceSelf
            | Id::MarginBlock
            | Id::MarginInline
            | Id::PaddingBlock
            | Id::PaddingInline
            | Id::InsetBlock
            | Id::InsetInline
            | Id::ScrollMarginBlock
            | Id::ScrollMarginInline
            | Id::ScrollPaddingBlock
            | Id::ScrollPaddingInline
            | Id::BorderBlockWidth
            | Id::BorderBlockStyle
            | Id::BorderBlockColor
            | Id::BorderInlineWidth
            | Id::BorderInlineStyle
            | Id::BorderInlineColor
            | Id::BorderSpacing
            | Id::Overflow => {
                let mut out = vals[0].css_text();
                if vals[0] != vals[1] {
                    out.push(' ');
                    out.push_str(&vals[1].css_text());
                }
                Some(out)
            }
            // `ContainerValue`: имя, затем `/ тип`, если тип не `normal`.
            Id::Container => {
                let mut out = vals[0].css_text();
                if *vals[1] != Value::Ident(K::Normal) {
                    out.push_str(" / ");
                    out.push_str(&vals[1].css_text());
                }
                Some(out)
            }
            // `BorderRadiusValue`: полуоси X и, если хоть у одного угла Y другая, `/` и полуоси Y.
            Id::BorderRadius => {
                let axis = |i: usize| {
                    let [tl, tr, br, bl] = [0, 1, 2, 3].map(|c| match vals[c] {
                        Value::List(_, xy) => &xy[i],
                        v => v,
                    });
                    let show_bl = tr != bl;
                    let show_br = tl != br || show_bl;
                    let show_tr = tl != tr || show_br;
                    let mut out = tl.css_text();
                    for (show, v) in [(show_tr, tr), (show_br, br), (show_bl, bl)] {
                        if show {
                            out.push(' ');
                            out.push_str(&v.css_text());
                        }
                    }
                    out
                };
                let mut out = axis(0);
                if vals.iter().any(|v| matches!(v, Value::List(..))) {
                    out.push_str(" / ");
                    out.push_str(&axis(1));
                }
                Some(out)
            }
            _ => crate::parse::serialize_shorthand(sh, &vals),
        }
    }

    /// Блок без `all`: его longhands с значением `all` (в порядке свойств), затем остальные
    /// объявления (после `all` — только изменившие его значение).
    fn expanded_all(&self, enabled: &dyn Fn(&str) -> bool) -> DeclarationBlock {
        let all = self.get(Id::All).expect("all").clone();
        let after: Vec<&Item> = self.items.iter().skip_while(|i| !i.is_std(Id::All)).skip(1).collect();
        let kept = |i: &Item| match i {
            Item::Std(d) if is_all_target(i) => !(all.important && !d.important),
            _ => true,
        };
        let mut items = Vec::new();
        for p in Id::all() {
            let hit = !p.is_alias()
                && p.is_longhand()
                && p != Id::All
                && p.affected_by_all()
                && p.is_web_exposed(enabled)
                && !after.iter().filter(|i| kept(i)).any(|i| i.is_std(p));
            if hit {
                items.push(Item::Std(Declaration { property: p, value: all.value.clone(), important: all.important }));
            }
        }
        items.extend(after.iter().filter(|i| kept(i)).map(|i| (*i).clone()));
        DeclarationBlock { items }
    }

    /// `cssText`: shorthand вместо своих longhands, если все они есть и он сериализуется.
    pub fn css_text(&self, enabled: &dyn Fn(&str) -> bool) -> String {
        if self.all_expands() == Some(true) {
            return self.expanded_all(enabled).css_text(enabled);
        }
        // Longhands, выведенные в составе shorthand-а, и уже опробованные shorthands.
        let mut covered: Vec<Id> = Vec::new();
        let mut tried: Vec<Id> = Vec::new();
        let all = self.get(Id::All);
        let mut out = String::new();
        let mut emit = |name: &str, value: &str, important: bool| {
            if !out.is_empty() {
                out.push(' ');
            }
            if name.starts_with("--") {
                serialize_identifier(name, &mut out);
            } else {
                out.push_str(name);
            }
            out.push_str(": ");
            out.push_str(value);
            if important {
                out.push_str(" !important");
            }
            out.push(';');
        };
        for item in &self.items {
            let d = match item {
                Item::Std(d) => d,
                Item::Custom(d) => {
                    emit(&d.name, &d.value.css_text(), d.important);
                    continue;
                }
            };
            if covered.contains(&d.property) {
                continue;
            }
            if d.property == Id::All {
                emit("all", &d.value.css_text(), d.important);
                continue;
            }
            if is_all_target(item)
                && all.is_some_and(|a| (a.important && !d.important) || (a.value == d.value && a.important == d.important))
            {
                continue;
            }
            // Сокращение одного свойства (`page-break-after`) в текст блока не идёт.
            let mut shorthands: Vec<Id> = Id::all()
                .filter(|s| {
                    s.is_shorthand()
                        && !s.is_alias()
                        && s.longhands().len() > 1
                        && s.longhands().contains(&d.property)
                })
                .collect();
            shorthands.sort_by_key(|s| std::cmp::Reverse(s.longhands().len()));
            let mut used = false;
            for sh in shorthands {
                // Каждый shorthand пробуется один раз и не перекрывает уже выведенные longhands.
                if tried.contains(&sh) {
                    continue;
                }
                tried.push(sh);
                if sh.longhands().iter().any(|l| covered.contains(l)) {
                    continue;
                }
                let Some(v) = self.shorthand_value_in(sh, enabled, false).filter(|v| !v.is_empty()) else {
                    continue;
                };
                emit(sh.name(), &v, d.important);
                covered.extend_from_slice(sh.longhands());
                used = true;
                break;
            }
            if !used {
                emit(d.property.name(), &d.value.css_text(), d.important);
            }
        }
        out
    }
}

/// Объявление longhand-а, на которое действует `all` (`IsAffectedByAll`, кроме самого `all`).
fn is_all_target(item: &Item) -> bool {
    matches!(item, Item::Std(d) if d.property != Id::All && d.property.is_longhand() && d.property.affected_by_all())
}

/// Ширина, стиль, цвет без начальных `medium`, `none`, `currentcolor`.
fn border_values(v: [Option<String>; 3]) -> String {
    const INITIAL: [&str; 3] = ["medium", "none", "currentcolor"];
    v.into_iter()
        .zip(INITIAL)
        .filter_map(|(v, i)| v.filter(|v| v != i))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `GetShorthandValueForGapDecorationsRule`: сегменты `<width> <style> <color>` без начальных
/// значений, `repeat()` с вложенными сегментами; рассогласованные списки — `None`.
fn gap_rule_text(w: &Value, s: &Value, c: &Value) -> Option<String> {
    fn items(v: &Value) -> &[Value] {
        match v {
            Value::List(_, items) => items,
            one => std::slice::from_ref(one),
        }
    }
    fn segment(w: &Value, s: &Value, c: &Value) -> String {
        let mut parts = Vec::new();
        if *w != Value::Ident(K::Medium) && *w != Value::Ident(K::Initial) {
            parts.push(w.css_text());
        }
        if *s != Value::Ident(K::None) && *s != Value::Ident(K::Initial) {
            parts.push(s.css_text());
        }
        if *c != Value::Ident(K::Currentcolor) && *c != Value::Ident(K::Initial) {
            parts.push(c.css_text());
        }
        if parts.is_empty() { "medium".to_string() } else { parts.join(" ") }
    }
    let (w, s, c) = (items(w), items(s), items(c));
    if w.len() != s.len() || w.len() != c.len() {
        return None;
    }
    let mut out = Vec::new();
    for ((w, s), c) in w.iter().zip(s).zip(c) {
        let rep = |v: &Value| match v {
            Value::Function(K::Repeat, args) => Some(args.clone()),
            _ => None,
        };
        match (rep(w), rep(s), rep(c)) {
            (Some(w), Some(s), Some(c)) => {
                if w.len() != s.len() || w.len() != c.len() || w[0] != s[0] || w[0] != c[0] {
                    return None;
                }
                let segs: Vec<String> = (1..w.len()).map(|i| segment(&w[i], &s[i], &c[i])).collect();
                out.push(format!("repeat({}, {})", w[0].css_text(), segs.join(", ")));
            }
            (None, None, None) => out.push(segment(w, s, c)),
            _ => return None,
        }
    }
    Some(out.join(", "))
}

/// Текст значения longhand-а с `var()`/`env()` (`Unparsed` от подстановки; непрозрачный `calc()`
/// без них — обычное значение). Проверка по токенам (`HasVariableReference`): экранированное имя
/// `v\61r(` — тоже `var(`, строки и комментарии не считаются. Shorthand из такого longhand-а не
/// сериализуется.
fn has_substitution(text: &str) -> bool {
    fn scan(p: &mut cssparser::Parser) -> bool {
        while let Ok(t) = p.next_including_whitespace_and_comments() {
            let opens = match t {
                cssparser::Token::Function(n) => {
                    if n.eq_ignore_ascii_case("var") || n.eq_ignore_ascii_case("env") {
                        return true;
                    }
                    true
                }
                cssparser::Token::ParenthesisBlock
                | cssparser::Token::SquareBracketBlock
                | cssparser::Token::CurlyBracketBlock => true,
                _ => false,
            };
            if opens && p.parse_nested_block(|p| if scan(p) { Ok(()) } else { Err(cssparser::ParseError::<()>::custom(())) }).is_ok() {
                return true;
            }
        }
        false
    }
    scan(&mut cssparser::Parser::new(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Unit;

    /// Правило `from_parsed` прямой записью: обычные, затем важные; от повтора — последнее; `all`
    /// убирает стоящее перед ним.
    fn expected(items: Vec<Item>) -> Vec<Item> {
        let (normal, important): (Vec<_>, Vec<_>) = items.into_iter().partition(|d| !d.important());
        let list: Vec<Item> = normal.into_iter().chain(important).collect();
        let same = |a: &Item, b: &Item| match (a, b) {
            (Item::Std(a), Item::Std(b)) => a.property == b.property,
            (Item::Custom(a), Item::Custom(b)) => a.name == b.name,
            _ => false,
        };
        let last: Vec<Item> =
            (0..list.len()).filter(|&i| !list[i + 1..].iter().any(|b| same(&list[i], b))).map(|i| list[i].clone()).collect();
        let all = last.iter().position(|i| i.is_std(Id::All));
        last.iter().enumerate().filter(|&(i, d)| all.is_none_or(|at| i >= at || !is_all_target(d))).map(|(_, d)| d.clone()).collect()
    }

    /// Все наборы до пяти объявлений из восьми: повторы, важность, `--*`, `all` и `direction`,
    /// на которое `all` не действует.
    #[test]
    fn parsed_block_order_and_duplicates() {
        let prop = |property, n: f64, important| Item::Std(Declaration { property, value: Value::Numeric(n, Unit::Number), important });
        let custom = |name: &str, n: f64, important| Item::Custom(CustomDeclaration { name: name.into(), value: Value::Numeric(n, Unit::Number), important });
        let make = |k: usize, n: f64| match k {
            0 => prop(Id::Color, n, false),
            1 => prop(Id::Color, n, true),
            2 => prop(Id::ZIndex, n, false),
            3 => prop(Id::Direction, n, false),
            4 => prop(Id::All, n, false),
            5 => prop(Id::All, n, true),
            6 => custom("--a", n, false),
            _ => custom("--a", n, true),
        };
        for len in 0..=5u32 {
            for code in 0..8usize.pow(len) {
                let items: Vec<Item> = (0..len).map(|i| make(code >> (3 * i) & 7, f64::from(i))).collect();
                assert_eq!(DeclarationBlock::from_parsed(items.clone()).items, expected(items), "{code:o}");
            }
        }
    }
}
