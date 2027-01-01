//! `@container` при каскаде (CSS Conditional 5 §9): поиск контейнера среди предков
//! (`ContainerQueryEvaluator::FindContainer`, container_query_evaluator.cc:120) и вычисление
//! запросов размера и `style()` против него.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use css::{
    CalcCategory, Condition, ContainerQuery, ContainerQuerySet, Feature, MediaEnv, MqValue,
    QueryFunction, Size, Unit, Value, ValueId,
};

use crate::cascade::StyleTree;
use crate::computed::ComputedStyle;
use crate::values::{Bases, ContainerUnits, FontMetricsFn, FontUnits, LineBase, evaluate, factor};
use crate::vars::{self, Resolver};
use css::PropertyId;

/// Правило `@container` набора: запросы и внешнее правило `@container`.
pub(crate) struct ContainerRule {
    pub parent: Option<u32>,
    pub queries: ContainerQuerySet,
}

/// Признаки запроса (`ContainerSelector`, container_selector.cc:50–90).
#[derive(Default)]
struct Needs {
    width: bool,
    height: bool,
    inline: bool,
    block: bool,
    style: bool,
    scroll_state: bool,
    anchored: bool,
    unknown: bool,
}

impl Needs {
    fn of(c: &Condition, out: &mut Needs) {
        match c {
            Condition::Not(c) | Condition::Nested(c) => Needs::of(c, out),
            Condition::And(l, r) | Condition::Or(l, r) => {
                Needs::of(l, out);
                Needs::of(r, out);
            }
            Condition::Feature(f) => match axis_of(&f.name) {
                "width" => out.width = true,
                "height" => out.height = true,
                "inline-size" => out.inline = true,
                "block-size" => out.block = true,
                "aspect-ratio" | "orientation" => {
                    out.width = true;
                    out.height = true;
                }
                _ => {}
            },
            Condition::Unknown(_) => out.unknown = true,
            Condition::Function(f, _) => match f {
                QueryFunction::Style => out.style = true,
                QueryFunction::ScrollState => out.scroll_state = true,
                QueryFunction::Anchored => out.anchored = true,
            },
        }
    }

    fn size(&self) -> bool {
        self.width || self.height || self.inline || self.block
    }
}

/// Имя признака без `min-`/`max-`.
fn axis_of(name: &str) -> &str {
    name.strip_prefix("min-")
        .or_else(|| name.strip_prefix("max-"))
        .unwrap_or(name)
}

fn ident_name(v: &Value) -> Option<&'static str> {
    match v {
        Value::Ident(id) => Some(id.name()),
        _ => None,
    }
}

/// Вертикальный режим письма стиля.
fn vertical(style: &ComputedStyle) -> bool {
    matches!(
        style.get(PropertyId::WritingMode).and_then(ident_name),
        Some("vertical-rl" | "vertical-lr" | "sideways-rl" | "sideways-lr")
    )
}

/// Слова `container-type`.
fn container_types(style: &ComputedStyle) -> Vec<&'static str> {
    match style.get(PropertyId::ContainerType) {
        Some(Value::List(_, l)) => l.iter().filter_map(ident_name).collect(),
        Some(v) => ident_name(v).into_iter().collect(),
        None => Vec::new(),
    }
}

/// Физические оси (ширина, высота), размер которых доступен запросам к контейнеру со стилем
/// `style` (Blink `PhysicalAxes` в `ContainerQueryEvaluator::SizeContainerChanged`); `None` — ни
/// одной: контейнер размера не даёт.
pub fn container_axes(style: &ComputedStyle) -> Option<(bool, bool)> {
    let types = container_types(style);
    if types.contains(&"size") {
        return Some((true, true));
    }
    let v = vertical(style);
    types.contains(&"inline-size").then_some((!v, v))
}

/// `TypeMatches`: оси запроса в логических осях контейнера (по его режиму письма) и типы
/// `scroll-state`/`anchored` должны входить в `container-type`.
fn type_matches(style: &ComputedStyle, n: &Needs) -> bool {
    let v = vertical(style);
    let inline = n.inline || (n.width && !v) || (n.height && v);
    let block = n.block || (n.height && !v) || (n.width && v);
    if !(inline || block || n.scroll_state || n.anchored) {
        return true;
    }
    let types = container_types(style);
    let has = |t: &str| types.contains(&t);
    (!inline || has("size") || has("inline-size"))
        && (!block || has("size"))
        && (!n.scroll_state || has("scroll-state"))
        && (!n.anchored || has("anchored"))
}

/// `NameMatches`: имя среди `container-name` (с учётом регистра).
fn name_matches(style: &ComputedStyle, name: Option<&str>) -> bool {
    let Some(name) = name else {
        return true;
    };
    let is = |v: &Value| matches!(v, Value::CustomIdent(s) if s == name);
    match style.get(PropertyId::ContainerName) {
        Some(Value::List(_, l)) => l.iter().any(is),
        Some(v) => is(v),
        None => false,
    }
}

/// Предок элемента для запросов (`ancestors` — от корня к родителю, с индексами дерева).
pub(crate) type Ancestors<'a> = &'a [(u32, Arc<ComputedStyle>)];

/// Размер контейнера для `cqw` (`width`) или `cqh` (`FindSizeForContainerAxis`,
/// css_to_length_conversion_data.cc:49): ближайший из `ancestors` с подходящим по физической оси
/// типом, у которого размер известен; без размера — поиск дальше вверх. Второе — был ли среди
/// пройденных подходящий по типу.
pub(crate) fn unit_size<T: StyleTree>(tree: &T, ancestors: Ancestors<'_>, width: bool) -> (Option<f64>, bool) {
    let mut eligible = false;
    let size = ancestors.iter().rev().find_map(|(idx, style)| {
        let (w, h) = container_axes(style)?;
        if !(if width { w } else { h }) {
            return None;
        }
        eligible = true;
        tree.container_size(*idx).map(|(w, h)| if width { w } else { h })
    });
    (size, eligible)
}

/// Вход вычисления запросов элемента.
pub(crate) struct Env<'a, T: StyleTree> {
    pub tree: &'a T,
    pub ancestors: Ancestors<'a>,
    /// Медиа-среда документа: основа для признаков размера.
    pub media: Option<&'a MediaEnv>,
    pub root_font: Option<f64>,
    pub subst: &'a vars::Env<'a>,
    /// Поставщик метрик шрифта: `ex`, `ch`, `cap`, `ic` — по шрифту контейнера и корня.
    pub metrics: Option<&'a Arc<FontMetricsFn>>,
}

impl<T: StyleTree> Env<'_, T> {
    /// Выполнены ли условия `@container` записи (`c` и внешние).
    pub(crate) fn matches(&self, rules: &[ContainerRule], mut c: Option<u32>) -> bool {
        while let Some(i) = c {
            let r = &rules[i as usize];
            if !r.queries.queries.iter().any(|q| self.query(q)) {
                return false;
            }
            c = r.parent;
        }
        true
    }

    /// `ContainerQueryEvaluator::EvalAndAdd`: контейнер ищется от родителя в плоском дереве.
    fn query(&self, q: &ContainerQuery) -> bool {
        let mut n = Needs::default();
        if let Some(c) = &q.condition {
            Needs::of(c, &mut n);
        }
        // `SelectsAnyContainer`.
        if n.unknown || !(q.name.is_some() || n.size() || n.style || n.scroll_state || n.anchored) {
            return false;
        }
        let Some(at) = self
            .ancestors
            .iter()
            .rposition(|(_, s)| type_matches(s, &n) && name_matches(s, q.name.as_deref()))
        else {
            return false;
        };
        let Some(cond) = &q.condition else {
            return true;
        };
        let (_, style) = &self.ancestors[at];
        let parent = at.checked_sub(1).map(|p| &*self.ancestors[p].1);
        cond.eval_with(&mut |leaf| match leaf {
            Condition::Feature(f) => self.size_feature(f, at),
            Condition::Function(QueryFunction::Style, inner) => inner.eval_with(&mut |l| match l {
                Condition::Feature(f) => self.style_feature(f, style, parent),
                _ => None,
            }),
            _ => None,
        }) == Some(true)
    }

    /// Признак размера против контейнера: размер — `StyleTree::container_size` (без него
    /// неизвестно), логические оси — по режиму письма контейнера, `em` и прочие единицы шрифта —
    /// его шрифт (`ComputeContainerSize`: `CSSToLengthConversionData` стиля контейнера). `at` —
    /// место контейнера среди предков.
    fn size_feature(&self, f: &Feature, at: usize) -> Option<bool> {
        let (idx, style) = &self.ancestors[at];
        let (w, h) = self.tree.container_size(*idx)?;
        let media = self.media?;
        let v = vertical(style);
        let prefix = &f.name[..f.name.len() - axis_of(&f.name).len()];
        let axis = match axis_of(&f.name) {
            "inline-size" => {
                if v {
                    "height"
                } else {
                    "width"
                }
            }
            "block-size" => {
                if v {
                    "width"
                } else {
                    "height"
                }
            }
            a => a,
        };
        let mut feature = Feature {
            name: format!("{prefix}{axis}"),
            ..f.clone()
        };
        for (v, _) in feature.left.iter_mut().chain(&mut feature.right) {
            match v {
                MqValue::Value(v) => self.resolve_units(v, at, media),
                MqValue::Ratio(a, b) => {
                    self.resolve_units(a, at, media);
                    self.resolve_units(b, at, media);
                }
                MqValue::Ident(_) => {}
            }
        }
        let mut env = media.clone();
        env.viewport = Size {
            width: w,
            height: h,
        };
        let em = f64::from(style.font_size.specified);
        if env.font.em > 0.0 {
            let k = em / env.font.em;
            env.font.ex *= k;
            env.font.ch *= k;
            env.font.ic *= k;
            env.font.cap *= k;
        }
        env.font.em = em;
        if let Some(r) = self.root_font {
            env.font.rem = r;
        }
        if let (Some(m), Some((_, root))) = (self.metrics, self.ancestors.first()) {
            let own = FontUnits::of(Some(m), style);
            env.font.ex = own.ex(em);
            env.font.ch = own.ch(em);
            env.font.cap = own.cap().unwrap_or(env.font.cap);
            env.font.ic = own.ic(em).unwrap_or(env.font.ic);
            let rem = env.font.rem;
            let root = FontUnits::of(Some(m), root);
            env.font.rex = root.ex(rem);
            env.font.rch = root.ch(rem);
            env.font.rcap = root.cap().unwrap_or(env.font.rcap);
            env.font.ric = root.ic(rem).unwrap_or(env.font.ric);
        }
        // `LineHeightSize` контейнера (css_container_values.cc:47): `lh` — его высота строки,
        // `rlh` — корня; не переводится (`normal` без поставщика метрик) — значение медиа-среды.
        let lh = |s: &Arc<ComputedStyle>| LineBase::of_computed(s, || FontUnits::of(self.metrics, s)).px();
        if let Some(v) = lh(style) {
            env.font.lh = v;
        }
        if let Some(v) = self.ancestors.first().and_then(|(_, root)| lh(root)) {
            env.font.rlh = v;
        }
        Condition::Feature(Box::new(feature)).eval(&env)
    }

    /// Значение с `cq*` в условии — сразу в `px` (число — числом): контейнеры единицы ищутся от
    /// родителя запрашиваемого (`CSSContainerValues::container_sizes_`,
    /// css_container_values.cc:52), `cqi`/`cqb` — по его же режиму письма, без контейнера — малое
    /// окно. Прочие значения остаются медиа-среде.
    fn resolve_units(&self, v: &mut Value, at: usize, media: &MediaEnv) {
        let relative = |u: &str| u.starts_with("cq");
        let category = match v {
            Value::Numeric(_, Unit::Length(u)) if relative(u) => CalcCategory::Length,
            Value::Math(m) => {
                let found = Cell::new(false);
                m.evaluate(
                    &|_, u| {
                        found.set(found.get() || relative(u));
                        Some(1.0)
                    },
                    None,
                );
                if !found.get() {
                    return;
                }
                m.category()
            }
            _ => return,
        };
        let style = &self.ancestors[at].1;
        let root = &self.ancestors[0].1;
        let line = |s: &Arc<ComputedStyle>| LineBase::of_computed(s, || FontUnits::of(self.metrics, s));
        let find = |width: bool| unit_size(self.tree, &self.ancestors[..at], width).0;
        let b = Bases {
            font: f64::from(style.font_size.specified),
            root_font: self.root_font.unwrap_or(media.font.rem),
            vw: media.small_viewport.width,
            vh: media.small_viewport.height,
            units: FontUnits::of(self.metrics, style),
            root_units: FontUnits::of(self.metrics, root),
            lh: line(style),
            root_lh: line(root),
            containers: ContainerUnits::new(&find, vertical(style)),
        };
        let n = match &*v {
            Value::Numeric(n, Unit::Length(u)) => factor(u, &b).map(|k| n * k),
            Value::Math(m) => evaluate(m, &b, None),
            _ => None,
        };
        let unit = match category {
            CalcCategory::Length => Unit::Length("px"),
            CalcCategory::Number => Unit::Number,
            _ => return,
        };
        if let Some(n) = n {
            *v = Value::Numeric(n, unit);
        }
    }

    /// `EvalStyleFeature` (media_query_evaluator.cc:1785) для незарегистрированного
    /// пользовательского свойства: `style(--x)` — значение не начальное; `style(--x: v)` — `v`
    /// после подстановки против стиля контейнера равно вычисленному значению.
    fn style_feature(
        &self,
        f: &Feature,
        style: &ComputedStyle,
        parent: Option<&ComputedStyle>,
    ) -> Option<bool> {
        if f.is_range() || f.reference.is_some() {
            return None;
        }
        let computed = style.custom_property(&f.name);
        let Some((value, _)) = &f.right else {
            return Some(computed.is_some());
        };
        let query: Option<String> = match value {
            MqValue::Value(Value::Ident(id)) => match *id {
                ValueId::Initial => style.vars.initial_value(&f.name).map(str::to_owned),
                ValueId::Inherit | ValueId::Unset => parent
                    .and_then(|p| p.custom_property(&f.name))
                    .map(str::to_owned),
                // `IsCascadeDependentKeyword`.
                _ => return Some(false),
            },
            MqValue::Value(Value::Unparsed(text)) => {
                let decls = HashMap::new();
                let mut r = Resolver::new(self.subst, &style.vars, &decls, None);
                r.resolve_text(text).map(|(t, _)| t)
            }
            _ => return None,
        };
        Some(query.as_deref().map(str::trim) == computed.map(str::trim))
    }
}
