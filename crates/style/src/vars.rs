//! Подстановка при вычислении (CSS Variables 1 §3, CSS Environment Variables 1 §2):
//! пользовательские свойства элемента с циклами (§2.3), запасными значениями,
//! недействительностью при вычислении (§3.1) и пределом длины (§3.3); значения обычных свойств и
//! longhand-ов shorthand-а с `var()`, `env()`, `inherit()`. Свойства с регистрацией (`@property`,
//! `CSS.registerProperty`) вычисляются по синтаксису (`registered.rs`).
//!
//! Перенесено из Chromium 157 (BSD-3-Clause):
//! - `third_party/blink/renderer/core/css/resolver/style_cascade.cc` (Copyright 2019 The
//!   Chromium Authors): `ResolveCustomProperty`, `ResolveVariableReference`,
//!   `ResolvePendingSubstitution`, `ResolveTokensInto`, `ResolveVarInto`, `ResolveInheritInto`,
//!   `ResolveEnvInto`, `ResolveAttrInto`, `ResolveAutoBaseInto`, `AppendDataWithFallback`, `TokenSequence`,
//!   `GetKeywordVariableData`;
//! - `third_party/blink/renderer/core/css/resolver/cascade_resolver.cc` (Copyright 2020 The
//!   Chromium Authors): `DetectCycle`, `InCycle`, `AutoLock`;
//! - `third_party/blink/renderer/core/css/parser/css_parser_token.cc` (Copyright 2014 The
//!   Chromium Authors): `NeedsInsertedComment`;
//! - `third_party/blink/renderer/core/css/parser/css_variable_parser.cc` (Copyright 2015 The
//!   Chromium Authors): `StripTrailingWhitespaceAndComments`;
//! - `third_party/blink/renderer/core/css/style_environment_variables.cc` (Copyright 2018 The
//!   Chromium Authors): `SetDefaultEnvironmentVariables`.
//!
//! Не перенесено: `if()` (в `css` — обычная функция), тип `type()` и запрет адресов из `attr()`, функции `--foo()` (`@function`
//! нет: функция не найдена — значение недействительно), `-internal-auto-base()` у элементов с базовым видом (`appearance: base-select`;
//! берётся первый аргумент), двумерные `env(viewport-segment-* i j)` (сегментов нет).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use css::{AttrType, Context, CustomDeclaration, Parsed, PropertyId, Value, ValueId};
use cssparser::{ParseError, Parser, SourcePosition, Token};

use crate::ComputedStyle;
use crate::cascade::ANIMATION_LEVEL;
use crate::color_value::{frame_color, text_color};
use crate::hash_order::hash_set_order;
use crate::interpolate::{AnimatedDecl, animation_affecting, depends, flip, stack_registered};
use crate::logical::{self, Mode};
use crate::registered::{Registration, Typed, Units};
use crate::rules::Origin;

/// Пользовательские свойства (`StyleVariables`): имя → текст после подстановки; `None` —
/// guaranteed-invalid, записанное объявлением (`SetVariableData(name, nullptr)`): имя
/// остаётся в наборе и перечисляется `getComputedStyle`.
///
/// Дерево с 16 ветвями, как `HashTrieNode` (style_variables.h): копия набора — копия корня,
/// запись копирует только узлы на пути к имени, остальные общие с прежним набором; удалений нет.
/// Отличия от Blink: путь задаёт хеш имени, а не адрес `AtomicString`, поэтому возможны полные
/// совпадения (`Same`); XOR-хеша набора для быстрого отказа нет. Форма дерева зависит только от
/// состава имён, не от порядка записи: равные наборы равны поузлово, а общий узел равен сам себе
/// без обхода. Равные корни Blink объединяет в `operator==`, здесь равные узлы — `share_vars`.
#[derive(Clone, Debug, Default)]
pub(crate) enum Vars {
    #[default]
    Empty,
    /// Единственное имя с таким началом хеша.
    One(Arc<Entry>),
    /// Развилка по очередным `FANOUT_BITS` битам хеша.
    Fork(Arc<Fork>),
    /// Имена с полностью совпавшим хешем.
    Same(Arc<BTreeMap<String, Option<Var>>>),
}

#[derive(Debug)]
pub(crate) struct Entry {
    hash: u64,
    name: String,
    value: Option<Var>,
}

const FANOUT_BITS: u32 = 4;

#[derive(Debug, Default)]
pub(crate) struct Fork([Vars; 1 << FANOUT_BITS]);

impl Clone for Fork {
    fn clone(&self) -> Self {
        #[cfg(test)]
        counts::COPIED.with(|n| n.set(n.get() + self.0.len()));
        Fork(self.0.clone())
    }
}

/// Хеш имени: только место в дереве, наружу не виден; ключи постоянные.
fn name_hash(name: &str) -> u64 {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

fn slot(hash: u64, shift: u32) -> usize {
    (hash >> shift) as usize & ((1 << FANOUT_BITS) - 1)
}

impl Vars {
    pub(crate) fn get(&self, name: &str) -> Option<&Option<Var>> {
        self.get_hashed(name_hash(name), name)
    }

    fn get_hashed(&self, hash: u64, name: &str) -> Option<&Option<Var>> {
        let (mut at, mut shift) = (self, 0);
        loop {
            match at {
                Vars::Empty => return None,
                Vars::One(e) => return (e.name == name).then_some(&e.value),
                Vars::Fork(f) => at = &f.0[slot(hash, shift)],
                Vars::Same(m) => return m.get(name),
            }
            shift += FANOUT_BITS;
        }
    }

    fn is_empty(&self) -> bool {
        matches!(self, Vars::Empty)
    }

    pub(crate) fn insert(&mut self, name: String, value: Option<Var>) {
        let hash = name_hash(&name);
        self.insert_at(0, Arc::new(Entry { hash, name, value }));
    }

    fn insert_at(&mut self, shift: u32, entry: Arc<Entry>) {
        match self {
            Vars::Empty => *self = Vars::One(entry),
            Vars::One(old) if old.name == entry.name => *old = entry,
            Vars::One(old) => {
                let old = old.clone();
                *self = if shift < u64::BITS {
                    Vars::Fork(Arc::default())
                } else {
                    Vars::Same(Arc::default())
                };
                self.insert_at(shift, old);
                self.insert_at(shift, entry);
            }
            Vars::Fork(f) => {
                let at = slot(entry.hash, shift);
                Arc::make_mut(f).0[at].insert_at(shift + FANOUT_BITS, entry);
            }
            Vars::Same(m) => {
                Arc::make_mut(m).insert(entry.name.clone(), entry.value.clone());
            }
        }
    }

    /// Равен ли набор прежнему `old`; равные `old` узлы, которыми владеет только этот набор,
    /// заменяются прежними. Содержимое не меняется.
    fn share(&mut self, old: &Vars) -> bool {
        if let (Vars::Fork(a), Vars::Fork(b)) = (&mut *self, old)
            && !Arc::ptr_eq(a, b)
            && let Some(f) = Arc::get_mut(a)
        {
            COMPARED.with(|n| n.set(n.get() + 1));
            let mut same = true;
            for (x, y) in f.0.iter_mut().zip(&b.0) {
                same &= x.share(y);
            }
            if same {
                *self = old.clone();
            }
            return same;
        }
        let same = *self == *old;
        if same {
            *self = old.clone();
        }
        same
    }

    fn collect_names<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Vars::Empty => {}
            Vars::One(e) => out.push(&e.name),
            Vars::Fork(f) => f.0.iter().for_each(|v| v.collect_names(out)),
            Vars::Same(m) => out.extend(m.keys().map(String::as_str)),
        }
    }
}

impl PartialEq for Vars {
    fn eq(&self, o: &Self) -> bool {
        COMPARED.with(|n| n.set(n.get() + 1));
        match (self, o) {
            (Vars::Empty, Vars::Empty) => true,
            (Vars::One(a), Vars::One(b)) => {
                Arc::ptr_eq(a, b) || (a.name == b.name && a.value == b.value)
            }
            (Vars::Fork(a), Vars::Fork(b)) => Arc::ptr_eq(a, b) || a.0 == b.0,
            (Vars::Same(a), Vars::Same(b)) => Arc::ptr_eq(a, b) || a == b,
            _ => false,
        }
    }
}

thread_local! {
    /// Ячейки дерева, сверенные при сравнении наборов.
    static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn compared() -> usize {
    COMPARED.with(std::cell::Cell::get)
}

/// Ячейки дерева, скопированные при записи.
#[cfg(test)]
mod counts {
    thread_local! {
        pub(super) static COPIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
}

/// Готовый набор свойств стиля и список его имён, собранный при первом обращении
/// (Blink `StyleCachedData::variable_names_`); набор после сборки не меняется.
#[derive(Clone, Default)]
pub(crate) struct VarSet {
    /// Наследуемые (`InheritedVariables`): незарегистрированные и с `inherits: true`.
    vars: Vars,
    /// Свойства с `inherits: false` (`NonInheritedVariables`): ребёнку не передаются.
    own: Vars,
    /// Начальные значения регистраций документа (`StyleInitialData`).
    initial: Option<Arc<Vars>>,
    names: OnceLock<Vec<String>>,
}

/// Без `names`: список выводится из остальных полей, а заполнен ли он, зависит от прежних
/// обращений — и других потоков, набор начального стиля у них общий.
impl std::fmt::Debug for VarSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let VarSet { vars, own, initial, names: _ } = self;
        f.debug_struct("VarSet").field("vars", vars).field("own", own).field("initial", initial).finish()
    }
}

impl VarSet {
    /// Набор стиля документа: только начальные значения регистраций.
    pub(crate) fn document(initial: Option<Arc<Vars>>) -> Self {
        VarSet { initial, ..VarSet::default() }
    }

    /// `GetVariableData`: значение самого элемента или унаследованное, иначе начальное.
    pub(crate) fn get(&self, name: &str) -> Option<&Option<Var>> {
        let hash = name_hash(name);
        let own = if self.own.is_empty() { None } else { self.own.get_hashed(hash, name) };
        own.or_else(|| self.vars.get_hashed(hash, name))
            .or_else(|| self.initial.as_ref()?.get_hashed(hash, name))
    }

    /// Начальное значение регистрации.
    pub(crate) fn initial_value(&self, name: &str) -> Option<&str> {
        self.initial.as_ref()?.get(name)?.as_ref().map(Var::as_str)
    }

    /// Набор ребёнка без своих объявлений: без `inherits: false`; если их нет — тот же.
    pub(crate) fn inherited(this: &Arc<VarSet>) -> Arc<VarSet> {
        if this.own.is_empty() {
            return this.clone();
        }
        Arc::new(VarSet {
            vars: this.vars.clone(),
            own: Vars::Empty,
            initial: this.initial.clone(),
            names: OnceLock::new(),
        })
    }

    /// Имена в порядке `getComputedStyle` (см. `hash_order`).
    pub(crate) fn names(&self) -> &[String] {
        self.names.get_or_init(|| {
            let mut names = Vec::new();
            self.vars.collect_names(&mut names);
            self.own.collect_names(&mut names);
            if let Some(v) = &self.initial {
                v.collect_names(&mut names);
            }
            // Порядок вставки в `hash_set_order` — по кодовым точкам.
            names.sort_unstable();
            names.dedup();
            hash_set_order(names)
                .into_iter()
                .map(str::to_owned)
                .collect()
        })
    }

    fn same_initial(&self, o: &VarSet) -> bool {
        match (&self.initial, &o.initial) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        }
    }
}

impl From<Vars> for VarSet {
    fn from(vars: Vars) -> Self {
        VarSet { vars, ..VarSet::default() }
    }
}

impl PartialEq for VarSet {
    fn eq(&self, o: &Self) -> bool {
        self.vars == o.vars && self.own == o.own && self.same_initial(o)
    }
}

/// Равен ли набор нового стиля `new` прежнему `old`; равное в нём, целиком или по узлам, берётся
/// из прежнего.
pub(crate) fn share_vars(new: &mut Arc<VarSet>, old: &Arc<VarSet>) -> bool {
    if Arc::ptr_eq(new, old) {
        return true;
    }
    let same = match Arc::get_mut(new) {
        Some(set) => {
            // Обе части: равная берётся прежней и при различии другой.
            let vars = set.vars.share(&old.vars);
            set.own.share(&old.own) && vars && set.same_initial(old)
        }
        None => **new == **old,
    };
    if same {
        *new = old.clone();
    }
    same
}

/// Текст значения пользовательского свойства: общий (`Arc`) между элементами, с длиной в
/// единицах UTF-16 (считается один раз). Копия набора не копирует тексты.
#[derive(Clone, Debug)]
pub(crate) struct Var {
    text: Arc<str>,
    len: usize,
    /// Значение из кадра анимации или с подстановкой такого (`IsAnimationTainted`).
    tainted: bool,
    /// В значении есть подстановка `attr()` (`IsAttrTainted`): метка на всё значение.
    attr: bool,
}

impl Var {
    pub(crate) fn new(text: impl Into<Arc<str>>, len: usize, tainted: bool) -> Self {
        Var {
            text: text.into(),
            len,
            tainted,
            attr: false,
        }
    }

    fn with_attr(self, attr: bool) -> Self {
        Var { attr, ..self }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }
}

impl PartialEq for Var {
    fn eq(&self, o: &Self) -> bool {
        self.len == o.len
            && self.tainted == o.tainted
            && self.attr == o.attr
            && (Arc::ptr_eq(&self.text, &o.text) || self.text == o.text)
    }
}

/// Переменные `env()` документа: имя → значение.
pub(crate) type EnvVars = BTreeMap<String, String>;

/// `CSSVariableData::kMaxVariableBytes` (сравнивается с длиной в единицах UTF-16).
const MAX_VARIABLE_LENGTH: usize = 2_097_152;

/// Общий предел подстановки одного стиля в единицах UTF-16; у Blink его нет (там предел только на
/// значение), и память заканчивается у вкладки. Обычным страницам нужны доли процента от него.
const MAX_SUBSTITUTED_LENGTH: usize = 16 * MAX_VARIABLE_LENGTH;

/// Остаток общего предела подстановки.
struct Budget {
    left: usize,
    /// Кому-то не хватило.
    exceeded: bool,
}

impl Budget {
    /// Списывает текст длины `len`; `false` — не хватает.
    fn charge(&mut self, len: usize) -> bool {
        let Some(left) = self.left.checked_sub(len) else {
            self.exceeded = true;
            return false;
        };
        self.left = left;
        true
    }
}

/// Переменные окружения корня по умолчанию (`SetDefaultEnvironmentVariables`): отступы
/// безопасной области и экранной клавиатуры — `0px`, `preferred-text-scale` — `1`.
pub(crate) fn default_env() -> EnvVars {
    const ZERO: [&str; 14] = [
        "safe-area-inset-top",
        "safe-area-inset-left",
        "safe-area-inset-bottom",
        "safe-area-inset-right",
        "safe-area-max-inset-top",
        "safe-area-max-inset-left",
        "safe-area-max-inset-bottom",
        "safe-area-max-inset-right",
        "keyboard-inset-top",
        "keyboard-inset-left",
        "keyboard-inset-bottom",
        "keyboard-inset-right",
        "keyboard-inset-width",
        "keyboard-inset-height",
    ];
    let mut env: EnvVars = ZERO
        .iter()
        .map(|n| ((*n).to_owned(), "0px".to_owned()))
        .collect();
    env.insert("preferred-text-scale".to_owned(), "1".to_owned());
    env
}

/// Входы подстановки от документа.
pub(crate) struct Env<'s> {
    /// Признаки `runtime_enabled_features.json5` — те же, что при разборе таблиц.
    pub enabled: &'s dyn Fn(&str) -> bool,
    /// Режим совместимости документа (контекст разбора не-UA объявлений).
    pub quirks: bool,
    /// Переменные `env()`.
    pub env: &'s EnvVars,
    /// Атрибут элемента по имени из `attr()`.
    pub attribute: &'s dyn Fn(&str) -> Option<String>,
}

/// Ключ слоя для `revert-layer`: уровень, привязка к элементу, слой; атрибут `style` —
/// отдельный слой поверх правил вне слоёв.
pub(crate) type LayerKey = (u8, bool, u16);

/// Объявление пользовательского свойства для `Resolver`: источник, слой, объявление, адрес
/// таблицы.
pub(crate) type CustomDecl<'a> = (Origin, LayerKey, &'a CustomDeclaration, Option<&'a str>);

/// Разрешённый кадр зарегистрированного или обычного `--*`.
#[derive(Clone)]
struct CustomFrame {
    /// `None` — guaranteed-invalid.
    value: Option<Var>,
    /// Текст не подошёл синтаксису: кадр принимает только тип по умолчанию (переключение), при
    /// применении он — `unset` (`MaybeConvertCustomPropertyDeclaration`,
    /// css_interpolation_type.cc:393-408).
    mismatched: bool,
}

/// Анимации пользовательских свойств элемента для второго прохода каскада.
#[derive(Clone, Copy)]
pub(crate) struct CustomSteps<'a, 's> {
    /// Действующие шаги по имени, снизу вверх (отбор по уровням — в `cascade`).
    pub steps: &'s HashMap<&'a str, Vec<&'a AnimatedDecl>>,
    /// Базовый стиль: его значение — если ни один шаг не применён, его `color` — `currentcolor`.
    pub style: &'s ComputedStyle,
}

/// Откат свойства: `revert` — весь источник (§7.3.3), `revert-layer` — слой (§7.3.4).
#[derive(Clone, Copy)]
pub(crate) enum Skip {
    None,
    Origin(Origin),
    Layer(LayerKey),
}

impl Skip {
    pub(crate) fn skips(self, origin: Origin, layer: LayerKey) -> bool {
        match self {
            Skip::None => false,
            Skip::Origin(o) => o <= origin,
            Skip::Layer(l) => l == layer,
        }
    }
}

/// Тип токена для `NeedsInsertedComment`.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Eof,
    Ident,
    Function,
    AtKeyword,
    Hash,
    Url,
    BadUrl,
    Number,
    Percentage,
    Dimension,
    Cdc,
    Delim(char),
    LeftParen,
    Whitespace,
    Comment,
    Other,
}

fn kind(t: &Token) -> Kind {
    match t {
        Token::Ident(_) => Kind::Ident,
        Token::Function(_) => Kind::Function,
        Token::AtKeyword(_) => Kind::AtKeyword,
        Token::Hash(_) | Token::IDHash(_) => Kind::Hash,
        Token::UnquotedUrl(_) => Kind::Url,
        Token::BadUrl(_) => Kind::BadUrl,
        Token::Number { .. } => Kind::Number,
        Token::Percentage { .. } => Kind::Percentage,
        Token::Dimension { .. } => Kind::Dimension,
        Token::CDC => Kind::Cdc,
        Token::Delim(c) => Kind::Delim(*c),
        Token::ParenthesisBlock => Kind::LeftParen,
        Token::WhiteSpace(_) => Kind::Whitespace,
        Token::Comment(_) => Kind::Comment,
        _ => Kind::Other,
    }
}

fn is_block_start(t: &Token) -> bool {
    matches!(
        t,
        Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock
    )
}

/// `NeedsInsertedComment`: соседние токены `a` и `b` при склейке текста слились бы — нужен
/// пустой комментарий (таблица сериализации CSS Syntax 3 §9).
fn needs_comment(a: Kind, b: Kind) -> bool {
    use Kind::*;
    let b_is = |set: &[Kind]| set.contains(&b) || b == Delim('-');
    match a {
        Ident | AtKeyword | Hash | Dimension | Number | Delim('#' | '-') => {
            if a == Ident && b == LeftParen {
                return true;
            }
            if a == Number && b == Delim('-') {
                return false;
            }
            if a == Number && b == Delim('%') {
                return true;
            }
            b_is(&[
                Ident, Function, Url, BadUrl, Number, Percentage, Dimension, Cdc,
            ])
        }
        Delim('@') => b_is(&[Ident, Function, Url, BadUrl, Cdc]),
        Delim('.' | '+') => matches!(b, Number | Percentage | Dimension),
        Delim('/') => b == Delim('*'),
        _ => false,
    }
}

pub(crate) fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

/// Первый токен текста (с комментариями и пробелами), последний и последний значимый.
struct Edges {
    first: Option<Kind>,
    last: Kind,
    last_significant: Option<Kind>,
}

/// Все токены текста подряд, с содержимым блоков и закрывающими скобками: без рекурсии и за один
/// проход — глубина подставленного текста не ограничена.
pub(crate) fn each_token(text: &str, mut f: impl FnMut(&Token)) {
    let mut rest = text;
    loop {
        let mut p = Parser::new(rest);
        let mut open = None;
        while let Ok(t) = p.next_including_whitespace_and_comments() {
            f(t);
            // Следующий токен того же разборщика был бы уже за блоком.
            if is_block_start(t) {
                open = Some(p.position().byte_index());
                break;
            }
        }
        match open {
            Some(at) => rest = &rest[at..],
            None => return,
        }
    }
}

/// Края текста; содержимое блоков и закрывающие скобки — тоже токены.
fn edges(text: &str) -> Edges {
    let mut e = Edges {
        first: None,
        last: Kind::Eof,
        last_significant: None,
    };
    each_token(text, |t| {
        let k = kind(t);
        e.first.get_or_insert(k);
        e.last = k;
        if !matches!(k, Kind::Whitespace | Kind::Comment) {
            e.last_significant = Some(k);
        }
    });
    e
}

/// Текст значения: свой или общий с другим свойством.
enum ValueText {
    Own(String),
    Shared(Arc<str>),
}

impl std::ops::Deref for ValueText {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            ValueText::Own(s) => s,
            ValueText::Shared(s) => s,
        }
    }
}

impl From<ValueText> for Arc<str> {
    fn from(t: ValueText) -> Self {
        match t {
            ValueText::Own(s) => s.into(),
            ValueText::Shared(s) => s,
        }
    }
}

/// `TokenSequence`: текст подстановки и последний токен для вставки `/**/`.
struct Seq {
    text: String,
    /// Пока вся последовательность — одно значение, оно берётся общим, без копии; `text` пуст, а
    /// последние токены не прочитаны (`settle`).
    whole: Option<Arc<str>>,
    /// Длина последовательности в единицах UTF-16.
    len: usize,
    last: Kind,
    last_significant: Kind,
    /// Есть подстановка значения с меткой анимации.
    tainted: bool,
    /// Байты последовательности из `attr()` (`attr_taint_ranges_`), вместе со вставленным `/**/`.
    attr: Vec<Range<usize>>,
    /// Общего предела не хватило: последовательность недействительна.
    exceeded: bool,
}

impl Seq {
    fn new() -> Self {
        Seq {
            text: String::new(),
            whole: None,
            len: 0,
            last: Kind::Eof,
            last_significant: Kind::Eof,
            tainted: false,
            attr: Vec::new(),
            exceeded: false,
        }
    }

    fn into_text(self) -> ValueText {
        match self.whole {
            Some(s) => ValueText::Shared(s),
            None => ValueText::Own(self.text),
        }
    }

    fn is_start(&self) -> bool {
        self.whole.is_none() && self.text.is_empty() && self.last == Kind::Eof
    }

    fn charge(&mut self, len: usize, budget: &mut Budget) -> bool {
        let ok = budget.charge(len);
        self.exceeded |= !ok;
        ok
    }

    /// Общее значение переписывается в `text`: за ним следует другой текст.
    fn settle(&mut self, budget: &mut Budget) {
        let Some(s) = self.whole.take() else {
            return;
        };
        if !self.charge(self.len, budget) {
            return;
        }
        let e = edges(&s);
        self.last = e.last;
        self.last_significant = e.last_significant.unwrap_or(Kind::Eof);
        self.text.push_str(&s);
    }

    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        self.len += utf16_len(s);
    }

    fn separate(&mut self, next: Kind) {
        if needs_comment(self.last, next) {
            self.push("/**/");
        }
    }

    /// Токен с исходным текстом (вместе с комментариями перед ним); предел не проверяется.
    fn token(&mut self, k: Kind, original: &str, budget: &mut Budget) {
        self.settle(budget);
        self.separate(k);
        self.last = k;
        if !matches!(k, Kind::Whitespace | Kind::Comment) {
            self.last_significant = k;
        }
        self.push(original);
    }

    /// Значение переменной; `false` — превышен предел длины.
    fn append_var(&mut self, v: &Var, budget: &mut Budget) -> bool {
        self.tainted |= v.tainted;
        if self.is_start() && v.len <= MAX_VARIABLE_LENGTH {
            self.whole = Some(v.text.clone());
            self.len = v.len;
            if v.attr {
                self.attr.push(0..v.text.len());
            }
            return true;
        }
        self.append(&v.text, v.len, v.attr, budget)
    }

    /// Подставленный текст, `attr` — из `attr()`; `false` — превышен предел длины.
    fn append(&mut self, s: &str, len: usize, attr: bool, budget: &mut Budget) -> bool {
        if self.len + len > MAX_VARIABLE_LENGTH {
            return false;
        }
        self.settle(budget);
        if !self.charge(len, budget) {
            return false;
        }
        let start = self.text.len();
        let e = edges(s);
        if let Some(first) = e.first {
            self.separate(first);
            self.last = e.last;
            if let Some(k) = e.last_significant {
                self.last_significant = k;
            }
        }
        self.push(s);
        if attr {
            self.attr.push(start..self.text.len());
        }
        true
    }

    /// Запасное значение без хвостовых пробелов и комментариев. Помечается целиком: у `attr()` —
    /// всегда (`attr`), у остальных — если в нём есть помеченное.
    fn append_fallback(&mut self, f: Seq, attr: bool, budget: &mut Budget) -> bool {
        if f.exceeded || self.len + f.len > MAX_VARIABLE_LENGTH {
            return false;
        }
        let text = f.whole.as_deref().unwrap_or(&f.text);
        if text.is_empty() {
            return true;
        }
        let s = css::strip_trailing_whitespace_and_comments(text);
        let attr = attr || !f.attr.is_empty();
        if f.whole.is_some() && s.len() == text.len() && self.is_start() {
            self.tainted |= f.tainted;
            self.len = f.len;
            if attr {
                self.attr.push(0..s.len());
            }
            self.whole = f.whole;
            return true;
        }
        self.settle(budget);
        if !self.charge(f.len, budget) {
            return false;
        }
        let start = self.text.len();
        let e = edges(s);
        if let Some(first) = e.first {
            self.separate(first);
        }
        self.push(s);
        if attr {
            self.attr.push(start..self.text.len());
        }
        self.tainted |= f.tainted;
        let last = match f.whole {
            Some(_) => e.last_significant.unwrap_or(Kind::Eof),
            None => f.last_significant,
        };
        self.last = last;
        self.last_significant = last;
        true
    }
}

/// `CSSVariableParser::IsValidVariableName`.
fn is_valid_name(name: &str) -> bool {
    name.starts_with("--") && utf16_len(name) >= 3
}

/// Функция подстановки по имени (без учёта регистра ASCII).
#[derive(Clone, Copy, PartialEq)]
enum Sub {
    Var,
    Inherit,
    Env,
    Attr,
    AutoBase,
    Custom,
}

fn substitution(name: &str, enabled: &dyn Fn(&str) -> bool) -> Option<Sub> {
    Some(match name.to_ascii_lowercase().as_str() {
        "var" => Sub::Var,
        "inherit" => Sub::Inherit,
        "env" => Sub::Env,
        "attr" => Sub::Attr,
        "-internal-auto-base" => Sub::AutoBase,
        n if is_valid_name(n) && enabled("CSSFunctions") => Sub::Custom,
        _ => return None,
    })
}

/// `NeedsVariableResolution`: есть функция подстановки, распознанная при разборе
/// (`-internal-auto-base()` — только в листе UA).
fn has_references(p: &mut Parser, ua: bool, enabled: &dyn Fn(&str) -> bool) -> bool {
    // Блок дочитывается целиком, без раннего выхода: иначе `parse_nested_block`
    // видит непрочитанные токены и возвращает ошибку (`max(var(--a), 2px)`).
    let mut found = false;
    while let Ok(t) = p.next() {
        if let Token::Function(name) = t {
            match substitution(name, enabled) {
                Some(Sub::AutoBase) if !ua => {}
                Some(_) => found = true,
                None => {}
            }
        }
        if is_block_start(t) {
            found |= p
                .parse_nested_block(|p| Ok::<_, ParseError<()>>(has_references(p, ua, enabled)))
                .unwrap_or(false);
        }
    }
    found
}

/// Текст — только CSS-wide слово (и пробелы, комментарии).
fn css_wide_only(text: &str) -> Option<ValueId> {
    let mut p = Parser::new(text);
    let id = ValueId::from_name(p.expect_ident().ok()?)?;
    (Value::Ident(id).is_css_wide() && p.is_exhausted()).then_some(id)
}

/// Перед первым токеном запасного значения: пропуск пробелов (`ConsumeWhitespace`);
/// комментарий перед значимым токеном остаётся при нём.
fn skip_whitespace_keep_comments(p: &mut Parser) {
    let mut comment = None;
    loop {
        let state = p.state();
        match p.next_including_whitespace_and_comments() {
            Ok(Token::WhiteSpace(_)) => comment = None,
            Ok(Token::Comment(_)) => {
                comment.get_or_insert(state);
            }
            Ok(_) => {
                p.reset(comment.as_ref().unwrap_or(&state));
                return;
            }
            Err(_) => return,
        }
    }
}

/// Итог прохода по блоку: успех, начало непривязанных хвостовых комментариев и конец
/// содержимого (перед закрывающей скобкой).
struct Pass {
    ok: bool,
    tail: SourcePosition,
    end: SourcePosition,
}

/// Кэш разбора shorthand-а с подстановкой (`shorthand_cache_`).
struct ShorthandCache<'a> {
    shorthand: PropertyId,
    text: &'a str,
    ua: bool,
    parsed: Option<css::Parsed>,
}

/// Подстановка в стиле одного элемента (`StyleCascade` + `CascadeResolver`).
pub(crate) struct Resolver<'a, 's> {
    env: &'s Env<'s>,
    /// Пользовательские свойства родителя (`inherit`, `unset`, `inherit()`).
    parent: &'s VarSet,
    /// Регистрации документа; `None` — их нет.
    typed: Option<&'s Typed<'s>>,
    /// Объявления пользовательских свойств элемента: по убыванию приоритета.
    decls: &'s HashMap<&'a str, Vec<CustomDecl<'a>>>,
    animated: Option<CustomSteps<'a, 's>>,
    /// Обычное свойство, чьё значение подставляется (`substitute`).
    target: Option<PropertyId>,
    /// Вычисленные наследуемые пользовательские свойства: до первой записи — родительские.
    vars: Cow<'s, Vars>,
    /// Вычисленные свойства с `inherits: false`.
    own: Vars,
    applied: HashSet<&'a str>,
    /// Заблокированные свойства (`CascadeResolver::stack_`).
    stack: Vec<&'a str>,
    cycle_start: usize,
    cycle_end: usize,
    shorthand: Option<ShorthandCache<'a>>,
    /// Последний разрешённый кадр не подошёл синтаксису (`CustomFrame::mismatched`).
    mismatched: bool,
    budget: Budget,
}

const NOT_FOUND: usize = usize::MAX;

/// Страховка от рекурсии только по ленивым зависимостям (запасные значения `var(--x, var(--y))`,
/// которые обход не знает наперёд): цепочки обычных ссылок разрешаются итеративно без предела.
const MAX_LAZY_DEPTH: usize = 100;

/// Ссылки `var(--имя)` текста: имя и имена объемлющих `var()`, в чьём запасном значении ссылка
/// стоит. Обход плоский (без рекурсии): вложенный блок читается следующим проходом.
fn scan_references(text: &str) -> Vec<(String, Vec<String>)> {
    // Открытые блоки: у `var(` — имя и признак запасного значения.
    struct Open {
        var: bool,
        name: Option<String>,
        fallback: bool,
    }
    let mut out = Vec::new();
    let mut blocks: Vec<Open> = Vec::new();
    let mut rest = text;
    loop {
        let mut p = Parser::new(rest);
        let mut open = None;
        while let Ok(t) = p.next() {
            match t {
                Token::Function(name) => {
                    blocks.push(Open {
                        var: name.eq_ignore_ascii_case("var"),
                        name: None,
                        fallback: false,
                    });
                }
                Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock => {
                    blocks.push(Open {
                        var: false,
                        name: None,
                        fallback: false,
                    })
                }
                Token::CloseParenthesis | Token::CloseSquareBracket | Token::CloseCurlyBracket => {
                    blocks.pop();
                }
                Token::Ident(id) => {
                    if let Some(b) = blocks.last_mut()
                        && b.var
                        && b.name.is_none()
                    {
                        let id = id.to_string();
                        b.name = Some(id.clone());
                        let guards = blocks[..blocks.len() - 1]
                            .iter()
                            .filter(|b| b.var && b.fallback)
                            .filter_map(|b| b.name.clone())
                            .collect();
                        if id.starts_with("--") {
                            out.push((id, guards));
                        }
                    }
                }
                Token::Comma => {
                    if let Some(b) = blocks.last_mut()
                        && b.var
                        && b.name.is_some()
                    {
                        b.fallback = true;
                    }
                }
                _ => {}
            }
            open = is_block_start(t).then(|| p.position().byte_index());
        }
        match open {
            Some(at) => rest = &rest[at..],
            None => return out,
        }
    }
}

/// Кадр итеративного обхода зависимостей одного пользовательского свойства.
struct Frame<'a> {
    name: &'a str,
    deps: Vec<&'a str>,
    next: usize,
    cyclic: bool,
}

impl<'a, 's> Resolver<'a, 's> {
    pub(crate) fn new(
        env: &'s Env<'s>,
        parent: &'s VarSet,
        decls: &'s HashMap<&'a str, Vec<CustomDecl<'a>>>,
        typed: Option<&'s Typed<'s>>,
    ) -> Self {
        Resolver {
            env,
            parent,
            typed,
            decls,
            animated: None,
            target: None,
            vars: Cow::Borrowed(&parent.vars),
            own: Vars::Empty,
            applied: HashSet::new(),
            stack: Vec::new(),
            cycle_start: NOT_FOUND,
            cycle_end: NOT_FOUND,
            shorthand: None,
            mismatched: false,
            budget: Budget { left: MAX_SUBSTITUTED_LENGTH, exceeded: false },
        }
    }

    /// Второй проход: свойства с шагами ставит интерполяция.
    pub(crate) fn with_animations(mut self, animated: CustomSteps<'a, 's>) -> Self {
        self.animated = Some(animated);
        self
    }

    /// Подсветка: стиль начат копией `parent`, и `inherits: false` в нём остаются.
    pub(crate) fn with_own(mut self) -> Self {
        self.own = self.parent.own.clone();
        self
    }

    /// Применяет все пользовательские свойства элемента.
    pub(crate) fn apply_custom(&mut self) {
        let animated = self.animated.into_iter().flat_map(|a| a.steps.keys());
        let names = self.decls.keys().chain(animated);
        let before = (self.vars.clone(), self.own.clone(), self.applied.clone(), self.budget.left);
        for &name in names.clone() {
            self.lookup_and_apply(name);
        }
        if !self.budget.exceeded {
            return;
        }
        // Кому не хватило общего предела, решает порядок обхода, а у `HashMap` он случаен:
        // заново по порядку имён.
        (self.vars, self.own, self.applied, self.budget.left) = before;
        let mut names: Vec<&'a str> = names.copied().collect();
        names.sort_unstable();
        for name in names {
            self.lookup_and_apply(name);
        }
    }

    /// Имя, которое задаёт объявление или анимация элемента.
    fn known(&self, name: &str) -> Option<&'a str> {
        let steps = self.animated.and_then(|a| a.steps.get_key_value(name));
        let decl = self.decls.get_key_value(name);
        decl.map(|(&k, _)| k).or(steps.map(|(&k, _)| k))
    }

    /// Контекст разбора объявлений источника `origin` (как при разборе таблиц).
    pub(crate) fn context(&self, origin: Origin) -> Context<'s> {
        let ua = origin == Origin::UserAgent;
        Context {
            enabled: self.env.enabled,
            ua_sheet: ua,
            quirks: self.env.quirks && !ua,
        }
    }

    /// Пользовательские свойства элемента; `None` — те же, что у родителя.
    pub(crate) fn into_vars(self) -> Option<VarSet> {
        let vars = match self.vars {
            Cow::Borrowed(_) if self.own.is_empty() && self.parent.own.is_empty() => return None,
            v => v.into_owned(),
        };
        Some(VarSet {
            vars,
            own: self.own,
            initial: self.parent.initial.clone(),
            names: OnceLock::new(),
        })
    }

    fn registration(&self, name: &str) -> Option<&'s Registration> {
        self.typed.and_then(|t| t.registry.get(name))
    }

    /// Текущее значение: своё, унаследованное или начальное.
    fn value(&self, name: &str) -> Option<&Var> {
        let found = self.own.get(name).or_else(|| self.vars.get(name));
        found.or_else(|| self.parent.initial.as_ref()?.get(name))?.as_ref()
    }

    /// `ApplyInitial`: начальное значение регистрации, без неё — guaranteed-invalid.
    fn initial_value(&self, name: &str) -> Option<Var> {
        self.registration(name)?;
        self.parent.initial.as_ref()?.get(name).cloned().flatten()
    }

    /// `ApplyUnset`.
    fn unset(&self, name: &str) -> Option<Var> {
        match self.registration(name) {
            Some(r) if !r.inherits => self.initial_value(name),
            _ => self.parent_value(name),
        }
    }

    /// Недействительное при вычислении: guaranteed-invalid, если синтаксис её допускает
    /// (`SupportsGuaranteedInvalid`), иначе — `unset`.
    fn invalid(&self, name: &str) -> Option<Var> {
        match self.registration(name) {
            Some(r) if !r.syntax.is_universal() => self.unset(name),
            _ => None,
        }
    }

    fn detect_cycle(&mut self, name: &str) -> bool {
        let Some(at) = self.stack.iter().position(|n| *n == name) else {
            return false;
        };
        self.cycle_start = self.cycle_start.min(at);
        self.cycle_end = self.stack.len();
        true
    }

    fn in_cycle(&self) -> bool {
        self.stack.len() > self.cycle_start && self.stack.len() <= self.cycle_end
    }

    fn unlock(&mut self) {
        self.stack.pop();
        if self.cycle_end != NOT_FOUND {
            self.cycle_end = self.cycle_end.min(self.stack.len());
        }
        if self.cycle_end <= self.cycle_start {
            self.cycle_start = NOT_FOUND;
            self.cycle_end = NOT_FOUND;
        }
    }

    /// `HashTrieNode::Set`: имя записывается и с guaranteed-invalid; то же значение — без
    /// копии набора родителя.
    fn set(&mut self, name: &str, value: Option<Var>) {
        if self.registration(name).is_some_and(|r| !r.inherits) {
            self.own.insert(name.to_owned(), value);
            return;
        }
        if self.vars.get(name) != Some(&value) {
            self.vars.to_mut().insert(name.to_owned(), value);
        }
    }

    /// Значение у родителя (`ApplyInherit`): `None` — нет или guaranteed-invalid.
    fn parent_value(&self, name: &str) -> Option<Var> {
        self.parent.get(name).cloned().flatten()
    }

    /// `LookupAndApply` пользовательского свойства: победитель с учётом `revert`,
    /// `revert-layer` и CSS-wide слова после подстановки (`GetKeywordVariableData`).
    /// Цикл и недействительность — guaranteed-invalid.
    fn lookup_and_apply(&mut self, name: &'a str) {
        if self.known(name).is_none() || self.applied.contains(name) {
            return;
        }
        if self.stack.len() >= MAX_LAZY_DEPTH {
            let value = self.invalid(name);
            self.set(name, value);
            return;
        }
        // Зависимости разрешаются в порядке «сначала то, от чего зависит» с явным стеком; цикл —
        // все свойства пути от повторно встреченного (`detect_cycle`) — guaranteed-invalid.
        let mut frames = vec![self.frame(name)];
        let mut visiting: HashMap<&'a str, usize> = HashMap::from([(name, 0)]);
        while let Some(top) = frames.last_mut() {
            if top.next < top.deps.len() {
                let d = top.deps[top.next];
                top.next += 1;
                // Заблокированное свойство ждёт этого пути: в цикле и оно, и весь путь.
                if self.detect_cycle(d) {
                    for f in &mut frames {
                        f.cyclic = true;
                    }
                    continue;
                }
                if self.applied.contains(d) {
                    continue;
                }
                if let Some(&at) = visiting.get(d) {
                    for f in &mut frames[at..] {
                        f.cyclic = true;
                    }
                    continue;
                }
                visiting.insert(d, frames.len());
                let f = self.frame(d);
                frames.push(f);
            } else if let Some(f) = frames.pop() {
                visiting.remove(f.name);
                if f.cyclic {
                    self.applied.insert(f.name);
                    let value = self.invalid(f.name);
                    self.set(f.name, value);
                } else if self.apply_in_path(f.name) {
                    for f in &mut frames {
                        f.cyclic = true;
                    }
                }
            }
        }
    }

    /// `apply_one` свойства из обхода; `true` — оно замкнуло цикл с заблокированным свойством, и
    /// тогда в цикле весь путь обхода (в `stack` его нет).
    fn apply_in_path(&mut self, name: &'a str) -> bool {
        let outer = (self.cycle_start, self.cycle_end);
        (self.cycle_start, self.cycle_end) = (NOT_FOUND, NOT_FOUND);
        self.apply_one(name);
        let hit = self.in_cycle();
        if hit {
            self.cycle_start = self.cycle_start.min(outer.0);
        } else {
            (self.cycle_start, self.cycle_end) = outer;
        }
        hit
    }

    /// Свойства элемента, от которых наверняка зависит значение `name`: ссылки победителя среди
    /// кандидатов; ссылки из запасных значений — только если основное свойство заведомо
    /// отсутствует (нет объявления у элемента и значения у родителя), иначе — лениво. Ссылки
    /// кадров анимации — тоже лениво: цикл через кадр портит только его (`unset`).
    fn frame(&self, name: &'a str) -> Frame<'a> {
        let mut deps = Vec::new();
        let animated = self.animated.is_some_and(|a| a.steps.contains_key(name));
        let decls = self.decls.get(name).filter(|_| !animated);
        for &(origin, _, d, _) in decls.into_iter().flatten() {
            let Value::Unparsed(text) = &d.value else {
                continue;
            };
            let ua = origin == Origin::UserAgent;
            if has_references(&mut Parser::new(text), ua, self.env.enabled) {
                for (dep, guards) in scan_references(text) {
                    let absent =
                        |g: &String| self.known(g).is_none() && self.value(g).is_none();
                    if guards.iter().all(absent)
                        && let Some(key) = self.known(&dep)
                    {
                        deps.push(key);
                    }
                }
            }
            break;
        }
        Frame {
            name,
            deps,
            next: 0,
            cyclic: false,
        }
    }

    fn apply_one(&mut self, name: &'a str) {
        if !self.applied.insert(name) {
            return;
        }
        let value = match self.animated {
            Some(CustomSteps { steps, style }) if steps.contains_key(name) => {
                // Ни один шаг не применён: остаётся значение базового стиля.
                let value = self.animate(name, &steps[name], style);
                let Some(value) = value.or_else(|| style.vars.get(name).cloned()) else {
                    return;
                };
                value
            }
            _ => self.cascaded(name, None),
        };
        self.set(name, value);
    }

    /// Значение из анимаций (`ApplyInterpolation`, style_cascade.cc:893). У незарегистрированного
    /// свойства тип один — по умолчанию (interpolation_types_map.cc:469): сторона переключения
    /// верхнего шага, где она не нейтральна, заменяет всё под собой. Разрешаются оба кадра шага
    /// (`EnsureValidConversion`): цикл через невыбранный кадр тоже цикл. `None` — ни один шаг не
    /// применён.
    fn animate(&mut self, name: &'a str, steps: &[&AnimatedDecl], base: &ComputedStyle) -> Option<Option<Var>> {
        // Шаг без зависимости от нижележащего стирает всё под собой (effect_stack.cc:51-62).
        let first = steps.iter().rposition(|d| !depends(d)).unwrap_or(0);
        let frames: Vec<_> = steps[first..]
            .iter()
            .map(|d| (*d, self.keyframe(name, d.from.as_ref()), self.keyframe(name, d.to.as_ref())))
            .collect();
        if let Some(v) = self.interpolate(name, &frames, base) {
            return v.map(Some);
        }
        let mut top = None;
        for (d, from, to) in frames {
            if let Some(v) = flip(&from, &to, d.fraction) {
                top = Some(v.value.clone());
            }
        }
        top
    }

    /// Кадр `v` свойства `name`; `None` — нейтральный.
    fn keyframe(&mut self, name: &'a str, v: Option<&Value>) -> Option<CustomFrame> {
        self.mismatched = false;
        let value = self.cascaded(name, Some(v?));
        Some(CustomFrame { value, mismatched: std::mem::take(&mut self.mismatched) })
    }

    /// Стек шагов зарегистрированного свойства над значением базового стиля: внутреннее `None` —
    /// ни один шаг не применён; внешнее — свойство не типизировано или кадр без значения.
    fn interpolate(
        &self,
        name: &str,
        frames: &[(&AnimatedDecl, Option<CustomFrame>, Option<CustomFrame>)],
        base: &ComputedStyle,
    ) -> Option<Option<Var>> {
        self.typed?;
        let syntax = &self.registration(name).filter(|r| !r.syntax.is_universal())?.syntax;
        let ctx = self.context(Origin::Author);
        let value = |v: &Option<Var>| {
            let v = syntax.parse_value(v.as_ref()?.as_str(), false, &ctx)?.value;
            Some(match v {
                Value::List(sep, l) => Value::List(sep, l.into_iter().map(|v| frame_color(base, v)).collect()),
                v => frame_color(base, v),
            })
        };
        // Текст ни один тип синтаксиса не примет.
        let raw = |v: &Var| Value::Unparsed(v.as_str().to_owned());
        let frame = |f: &Option<CustomFrame>| match f {
            None => Some(None),
            Some(f) if f.mismatched => Some(Some(raw(f.value.as_ref()?))),
            Some(f) => value(&f.value).map(Some),
        };
        let steps = frames
            .iter()
            .map(|(d, from, to)| {
                Some(AnimatedDecl { from: frame(from)?, to: frame(to)?, ..(*d).clone() })
            })
            .collect::<Option<Vec<_>>>()?;
        let under = base.vars.get(name).and_then(value);
        // `is_attr_tainted` концов и нижележащего, если оно участвует (css_interpolation_type.cc:379-451).
        let marked = |v: Option<&Option<Var>>| v.and_then(Option::as_ref).is_some_and(|v| v.attr);
        let attr = frames.iter().any(|(_, from, to)| [from, to].into_iter().any(|f| marked(f.as_ref().map(|f| &f.value))))
            || (frames.first().is_some_and(|(d, ..)| depends(d)) && marked(base.vars.get(name)));
        Some(stack_registered(syntax, under.as_ref(), &steps, text_color(base)).map(|v| {
            let text = v.css_text();
            let len = utf16_len(&text);
            Var::new(text, len, true).with_attr(attr)
        }))
    }

    /// Значение победителя среди объявлений `name`; с кадром `frame` — значение кадра, под которым
    /// лежат объявления ниже уровня анимаций (`revert`, `revert-layer`). Цикл и недействительность
    /// — guaranteed-invalid, в кадре — `unset` (`StyleCascade::Resolve`, style_cascade.cc:346-375,
    /// css_default_interpolation_type.cc:38-50).
    fn cascaded(&mut self, name: &'a str, frame: Option<&Value>) -> Option<Var> {
        let decls = self.decls;
        let below = decls
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(_, layer, ..)| frame.is_none() || layer.0 < ANIMATION_LEVEL)
            .map(|(origin, layer, d, base)| (*origin, Some(*layer), &d.value, *base));
        let top = frame.map(|v| (Origin::Author, None, v, None));
        let mut skip = Skip::None;
        for (origin, layer, value, base) in top.into_iter().chain(below) {
            if layer.is_some_and(|l| skip.skips(origin, l)) {
                continue;
            }
            let keyword = match value {
                Value::Ident(id) => Some(*id),
                Value::Unparsed(text) => {
                    let ua = origin == Origin::UserAgent;
                    self.stack.push(name);
                    let data = if has_references(&mut Parser::new(text), ua, self.env.enabled) {
                        // Значение зарегистрированного свойства разбирается и вычисляется в новый
                        // текст.
                        let copied = self.registration(name).is_some();
                        self.resolve_data(text)
                            .filter(|s| !copied || self.budget.charge(s.len))
                            .map(|s| {
                                let (len, tainted, attr) = (s.len, s.tainted, !s.attr.is_empty());
                                (s.into_text(), len, tainted, attr)
                            })
                    } else {
                        Some((ValueText::Own(text.clone()), utf16_len(text), false, false))
                    };
                    if let (Some(typed), Some(r), Some((text, ..))) =
                        (self.typed, self.registration(name), &data)
                    {
                        let units = Units::of(text);
                        if units.font_size(&r.syntax, typed.root) {
                            self.detect_cycle(PropertyId::FontSize.name());
                        }
                        if units.line_height() {
                            self.detect_cycle(PropertyId::LineHeight.name());
                        }
                    }
                    let cyclic = self.in_cycle();
                    self.unlock();
                    match data.filter(|_| !cyclic) {
                        Some((t, len, tainted, attr)) => match css_wide_only(&t) {
                            Some(id) => Some(id),
                            // Текст кадра помечен сам (`StringKeyframe`, string_keyframe.cc:90).
                            None => {
                                let tainted = tainted || layer.is_none();
                                let Some((typed, r)) = self.typed.zip(self.registration(name)) else {
                                    return Some(Var::new(t, len, tainted).with_attr(attr));
                                };
                                // Синтаксису метка не передаётся (`CustomProperty::Parse`), а в
                                // вычисленном значении остаётся (custom_property.cc:203-212).
                                return match typed.value(r, &t, base, &self.context(origin)) {
                                    // Вычисление текст не изменило: он остаётся общим.
                                    Some(v) if v == *t => Some(Var::new(t, len, tainted).with_attr(attr)),
                                    Some(v) => {
                                        let len = utf16_len(&v);
                                        Some(Var::new(v, len, tainted).with_attr(attr))
                                    }
                                    None => {
                                        self.mismatched = frame.is_some();
                                        self.unset(name)
                                    }
                                };
                            }
                        },
                        None if frame.is_some() => Some(ValueId::Unset),
                        None => return self.invalid(name),
                    }
                }
                // `css` хранит только CSS-wide слово или текст.
                _ => continue,
            };
            match keyword {
                Some(ValueId::Revert) => skip = Skip::Origin(origin),
                Some(ValueId::RevertLayer) => skip = layer.map_or(Skip::None, Skip::Layer),
                Some(ValueId::Inherit) => return self.parent_value(name),
                Some(ValueId::Unset) => return self.unset(name),
                _ => return self.initial_value(name),
            }
        }
        // `revert`/`revert-layer` без значения ниже — `unset` (`ResolveRevertTo`).
        self.unset(name)
    }

    /// `ResolveVariableData`: `None` — недействительно при вычислении.
    pub(crate) fn resolve_text(&mut self, text: &str) -> Option<(String, usize)> {
        let s = self.resolve_data(text)?;
        let len = s.len;
        let text = match s.into_text() {
            ValueText::Own(s) => s,
            ValueText::Shared(s) => String::from(&*s),
        };
        Some((text, len))
    }

    /// Разбор значения `prop` после подстановки; адрес из `attr()` делает его недействительным
    /// (`CSSParserTokenStream::IsAttrTainted`).
    fn parse_resolved(&mut self, prop: PropertyId, text: &str, ctx: &Context<'_>) -> Option<Parsed> {
        let mut s = self.resolve_data(text)?;
        let attr = std::mem::take(&mut s.attr);
        let text = s.into_text();
        if css::attr_tainted_address(&text, &attr) {
            return None;
        }
        css::parse_value(prop, &text, ctx)
    }

    fn resolve_data(&mut self, text: &str) -> Option<Seq> {
        let mut out = Seq::new();
        let mut p = Parser::new(text);
        let ok = self.tokens_into(&mut p, &mut out, false).ok;
        (ok && !out.exceeded).then_some(out)
    }

    /// `ResolveTokensInto`: токены с исходным текстом, функции подстановки — их значением.
    /// `stop_at_comma` — до запятой верхнего уровня (парсер встаёт перед ней).
    fn tokens_into(&mut self, p: &mut Parser, out: &mut Seq, stop_at_comma: bool) -> Pass {
        let mut ok = true;
        // Комментарии относятся к следующему токену; хвостовые отбрасываются.
        let mut pending: Option<SourcePosition> = None;
        loop {
            let start = p.position();
            let state = p.state();
            let Ok(t) = p.next_including_whitespace_and_comments() else {
                break;
            };
            let t = t.clone();
            if let Token::Comment(_) = t {
                pending.get_or_insert(start);
                continue;
            }
            let from = pending.take().unwrap_or(start);
            match &t {
                Token::Comma if stop_at_comma => {
                    p.reset(&state);
                    break;
                }
                Token::Function(name) if substitution(name, self.env.enabled).is_some() => {
                    let sub = substitution(name, self.env.enabled);
                    let mut r = false;
                    let _ = p.parse_nested_block(|p| -> Result<(), ParseError<()>> {
                        r = match sub {
                            Some(Sub::Var) => self.var_into(p, out),
                            Some(Sub::Inherit) => self.inherit_into(p, out),
                            Some(Sub::Env) => self.env_into(p, out),
                            Some(Sub::Attr) => self.attr_into(p, out),
                            Some(Sub::AutoBase) => self.tokens_into(p, out, true).ok,
                            // `@function` не поддержан: функция не найдена.
                            Some(Sub::Custom) | None => false,
                        };
                        Ok(())
                    });
                    ok &= r;
                }
                t if is_block_start(t) => {
                    out.token(kind(t), p.slice_from(from), &mut self.budget);
                    let mut inner = None;
                    let _ = p.parse_nested_block(|p| -> Result<(), ParseError<()>> {
                        inner = Some(self.tokens_into(p, out, false));
                        Ok(())
                    });
                    if let Some(inner) = inner {
                        ok &= inner.ok;
                        let after = p.position();
                        if after.byte_index() > inner.end.byte_index() {
                            out.token(Kind::Other, p.slice(inner.tail..after), &mut self.budget);
                        }
                    }
                }
                t => out.token(kind(t), p.slice_from(from), &mut self.budget),
            }
        }
        let end = p.position();
        Pass {
            ok,
            tail: pending.unwrap_or(end),
            end,
        }
    }

    /// `ResolveVarInto`: значение свойства (сначала применяется, если не в цикле) или
    /// запасное.
    fn var_into(&mut self, p: &mut Parser, out: &mut Seq) -> bool {
        let Ok(name) = p.expect_ident() else {
            return false;
        };
        let name = name.to_string();
        if let Some(key) = self.known(&name)
            && !self.detect_cycle(key)
        {
            self.lookup_and_apply(key);
        }
        if self.in_cycle() {
            return false;
        }
        // `AllowSubstitution` (cascade_resolver.cc:20): значение из анимации недействительно в
        // свойстве, от которого зависят сами анимации.
        let affecting = |p: PropertyId| self.stack.is_empty() && animation_affecting(p);
        let data = self.value(&name).cloned();
        match data.filter(|d| !(d.tainted && self.target.is_some_and(affecting))) {
            Some(data) => out.append_var(&data, &mut self.budget),
            None => self.fallback_into(p, out, false),
        }
    }

    /// `ResolveInheritInto`: значение у родителя (циклов с этим элементом нет).
    fn inherit_into(&mut self, p: &mut Parser, out: &mut Seq) -> bool {
        let Ok(name) = p.expect_ident() else {
            return false;
        };
        let parent = self.parent;
        match parent.get(name.as_ref()).and_then(Option::as_ref) {
            Some(data) => out.append_var(data, &mut self.budget),
            None => self.fallback_into(p, out, false),
        }
    }

    /// `ResolveEnvInto`: с индексами — двумерная переменная (сегментов окна нет).
    fn env_into(&mut self, p: &mut Parser, out: &mut Seq) -> bool {
        let Ok(name) = p.expect_ident() else {
            return false;
        };
        let name = name.to_string();
        let mut indices = false;
        loop {
            let state = p.state();
            if let Ok(Token::Number { .. }) = p.next() {
                indices = true;
            } else {
                p.reset(&state);
                break;
            }
        }
        let env = self.env;
        match env.env.get(&name).filter(|_| !indices) {
            Some(data) => out.append(data, utf16_len(data), false, &mut self.budget),
            None => self.fallback_into(p, out, false),
        }
    }

    /// `ResolveAttrInto`: атрибут элемента (у псевдоэлемента — хозяина) по типу `CSSAttrType`;
    /// без типа нет и атрибута, и запасного значения — пустая строка.
    fn attr_into(&mut self, p: &mut Parser, out: &mut Seq) -> bool {
        let Ok(name) = p.expect_ident() else {
            return false;
        };
        let value = (self.env.attribute)(name);
        let ty = css::attr_type(p);
        let value = value.and_then(|text| match ty.unwrap_or(AttrType::String) {
            AttrType::String => Some(Value::String(text)),
            // `ConsumeNumber` — только литерал, и остаток атрибута не проверяется.
            AttrType::Unit(unit) => match Parser::new(&text).next_including_whitespace() {
                Ok(&Token::Number { value, .. }) => Some(Value::Numeric(f64::from(value), unit?)),
                _ => None,
            },
        });
        if let Some(v) = value {
            let text = v.css_text();
            return out.append(&text, utf16_len(&text), true, &mut self.budget);
        }
        if ty.is_none() && p.is_exhausted() {
            return out.append("''", 2, true, &mut self.budget);
        }
        self.fallback_into(p, out, true)
    }

    /// Запасная ветвь `AppendDataWithFallback`: запасное значение разрешается лениво. `attr` — оно
    /// у `attr()`.
    fn fallback_into(&mut self, p: &mut Parser, out: &mut Seq, attr: bool) -> bool {
        if !matches!(p.next(), Ok(Token::Comma)) {
            return false;
        }
        skip_whitespace_keep_comments(p);
        let mut fallback = Seq::new();
        self.tokens_into(p, &mut fallback, false).ok && out.append_fallback(fallback, attr, &mut self.budget)
    }

    /// `substitute` под замком `prop`: через зарегистрированное свойство с единицами шрифта или
    /// строки `font-size` и `line-height` зависят от самих себя (`ResolveCustomProperty`), и
    /// значение в цикле недействительно.
    pub(crate) fn substitute_locked(
        &mut self,
        prop: PropertyId,
        value: &'a Value,
        origin: Origin,
        mode: Mode,
    ) -> Option<Value> {
        self.stack.push(prop.name());
        let found = self.substitute(prop, value, origin, mode);
        let cyclic = self.in_cycle();
        self.unlock();
        found.filter(|_| !cyclic)
    }

    /// Значение обычного longhand-а `prop` с подстановкой (`ResolveVariableReference`,
    /// `ResolvePendingSubstitution`): `None` — недействительно при вычислении (`unset`).
    /// CSS-wide слово после подстановки возвращается как есть.
    pub(crate) fn substitute(
        &mut self,
        prop: PropertyId,
        value: &'a Value,
        origin: Origin,
        mode: Mode,
    ) -> Option<Value> {
        let ua = origin == Origin::UserAgent;
        let ctx = self.context(origin);
        self.target = Some(prop);
        let found = match value {
            Value::Unparsed(text) => {
                self.parse_resolved(prop, text, &ctx)?
                    .into_iter()
                    .find(|(l, _)| l.resolve() == prop)
                    .map(|(_, v)| v)
            }
            Value::PendingSubstitution(shorthand, text) => {
                let cached = self
                    .shorthand
                    .as_ref()
                    .is_some_and(|c| (c.shorthand, c.text, c.ua) == (*shorthand, text, ua));
                if !cached {
                    let parsed = self.parse_resolved(*shorthand, text, &ctx);
                    self.shorthand = Some(ShorthandCache {
                        shorthand: *shorthand,
                        text,
                        ua,
                        parsed,
                    });
                }
                self.shorthand
                    .as_ref()
                    .and_then(|c| c.parsed.as_ref())?
                    .iter()
                    // Логические longhand-ы шортката (`padding-inline`) — в физические.
                    .find(|(l, _)| logical::physical(l.resolve(), mode) == prop)
                    .map(|(_, v)| v.clone())
            }
            v => Some(v.clone()),
        };
        found.filter(|v| !matches!(v, Value::Unparsed(_) | Value::PendingSubstitution(..)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Model = BTreeMap<String, Option<Var>>;

    fn vars(entries: impl IntoIterator<Item = (String, Option<Var>)>) -> Vars {
        let mut out = Vars::default();
        for (name, value) in entries {
            out.insert(name, value);
        }
        out
    }

    fn value(text: &str) -> Option<Var> {
        Some(Var::new(text.to_owned(), utf16_len(text), false))
    }

    fn many(n: usize) -> impl DoubleEndedIterator<Item = (String, Option<Var>)> {
        (0..n).map(|i| (format!("--v{i}"), value(&format!("{i}px"))))
    }

    #[test]
    fn debug_ignores_collected_names() {
        let set = |a: &str, b: &str, c: &str| VarSet {
            vars: vars([("--a".to_owned(), value(a))]),
            own: vars([("--b".to_owned(), value(b))]),
            initial: Some(Arc::new(vars([("--c".to_owned(), value(c))]))),
            names: OnceLock::new(),
        };
        let base = set("1px", "1px", "1px");
        let before = format!("{base:?}");
        assert_eq!(base.names().len(), 3);
        assert_eq!(format!("{base:?}"), before);
        for other in [set("2px", "1px", "1px"), set("1px", "2px", "1px"), set("1px", "1px", "2px")] {
            assert_ne!(format!("{other:?}"), before);
        }
    }

    /// Результат `f` и число скопированных и сверенных ячеек.
    fn counted<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
        counts::COPIED.with(|n| n.set(0));
        let before = compared();
        let out = f();
        let copied = counts::COPIED.with(std::cell::Cell::get);
        (out, copied, compared() - before)
    }

    /// Набор элемента с объявлениями `own` и родительским набором `parent`.
    fn element(parent: &VarSet, own: &[(&str, Value)]) -> Option<VarSet> {
        element_within(parent, own, MAX_SUBSTITUTED_LENGTH).0
    }

    /// То же с общим пределом подстановки `limit`; второе — сколько из него списано.
    fn element_within(parent: &VarSet, own: &[(&str, Value)], limit: usize) -> (Option<VarSet>, usize) {
        element_typed(parent, own, limit, None)
    }

    fn element_typed(
        parent: &VarSet,
        own: &[(&str, Value)],
        limit: usize,
        typed: Option<&Typed<'_>>,
    ) -> (Option<VarSet>, usize) {
        let own: Vec<CustomDeclaration> = own
            .iter()
            .map(|(name, value)| CustomDeclaration {
                name: (*name).to_owned(),
                value: value.clone(),
                important: false,
            })
            .collect();
        let decls: HashMap<&str, Vec<CustomDecl<'_>>> = own
            .iter()
            .map(|d| (d.name.as_str(), vec![(Origin::Author, (0, false, 0), d, None)]))
            .collect();
        let env_vars = EnvVars::new();
        let env = Env {
            enabled: &|_| true,
            quirks: false,
            env: &env_vars,
            attribute: &|_| None,
        };
        let mut r = Resolver::new(&env, parent, &decls, typed);
        r.budget.left = limit;
        r.apply_custom();
        let spent = limit - r.budget.left;
        (r.into_vars(), spent)
    }

    fn unparsed(t: &str) -> Value {
        Value::Unparsed(t.to_owned())
    }

    /// Значение из единственной подстановки — тот же текст в памяти, у родителя или у соседнего
    /// свойства; с любым другим текстом рядом — копия.
    #[test]
    fn single_substitution_shares_text() {
        let parent = VarSet::from(vars([("--p".to_owned(), value("3px 4px"))]));
        let own = [
            ("--a", unparsed("1px 2px")),
            ("--b", unparsed("var(--a)")),
            ("--c", unparsed("var(--none, var(--b))")),
            ("--d", unparsed("var(--p)")),
            ("--e", unparsed("inherit(--p)")),
        ];
        let (set, spent) = element_within(&parent, &own, MAX_SUBSTITUTED_LENGTH);
        let set = set.expect("свой набор");
        let var = |set: &VarSet, n: &str| set.get(n).cloned().flatten().expect("значение");
        for (name, from) in [("--b", "--a"), ("--c", "--a"), ("--d", "--p"), ("--e", "--p")] {
            assert_eq!(var(&set, name), var(&set, from), "{name}");
            assert!(Arc::ptr_eq(&var(&set, name).text, &var(&set, from).text), "{name}");
        }
        assert_eq!(spent, 0);

        for (text, result, cost) in [
            ("var(--p) x", "3px 4px x", 7),
            ("x var(--p)", "x 3px 4px", 7),
            ("var(--p)var(--p)", "3px 4px/**/3px 4px", 14),
            ("var(--none, var(--p))var(--p)", "3px 4px/**/3px 4px", 14),
            ("var(--none, var(--p) x)", "3px 4px x", 16),
            ("f(var(--p))", "f(3px 4px)", 7),
        ] {
            let (set, spent) = element_within(&parent, &[("--x", unparsed(text))], 1000);
            assert_eq!(set.as_ref().map(|s| var(s, "--x")), value(result), "{text}");
            assert_eq!(spent, cost, "{text}");
        }
    }

    /// Зарегистрированное свойство: подстановка списывается и целиком (значение разбирается в новый
    /// текст), а не изменённый вычислением текст остаётся общим.
    #[test]
    fn registered_substitution_is_charged() {
        use crate::link_colors::DocumentColors;
        use crate::registered::{Registry, Scheme};
        use crate::values::{Bases, ContainerUnits, FontUnits, LineBase, Media};

        let ctx = Context { enabled: &|_| true, ua_sheet: false, quirks: false };
        let registration = |syntax: &str| Registration {
            syntax: css::Syntax::parse(syntax).expect("синтаксис"),
            inherits: true,
            initial: None,
        };
        let declared: BTreeMap<String, Registration> = [("--any", "*"), ("--in", "<length>+"), ("--same", "<length>+")]
            .iter()
            .map(|(n, s)| ((*n).to_owned(), registration(s)))
            .collect();
        let media = Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 };
        let colors = DocumentColors::default();
        let registry =
            Registry::new(&declared, &BTreeMap::new(), &media, None, None, &colors, &ctx).expect("реестр");
        let style = ComputedStyle::initial();
        let no_container = |_: bool| None;
        let no_keyword = |_: ValueId, _: bool| None;
        let bases = Bases {
            font: 16.0,
            root_font: 16.0,
            vw: media.viewport_width,
            vh: media.viewport_height,
            units: FontUnits::default(),
            root_units: FontUnits::default(),
            lh: LineBase::of_computed(&style, FontUnits::default),
            root_lh: LineBase::of_computed(&style, FontUnits::default),
            containers: ContainerUnits::new(&no_container, false),
        };
        let typed = Typed {
            registry: &registry,
            bases: &bases,
            document_base: None,
            scheme: Scheme { dark: false, keyword: &no_keyword },
            root: false,
            used: std::cell::Cell::new(false),
        };
        let own = [
            ("--a", unparsed("1px 2px")),
            ("--i", unparsed("1in")),
            ("--any", unparsed("var(--a)")),
            ("--in", unparsed("var(--i)")),
            ("--same", unparsed("var(--a)")),
        ];
        let parent = VarSet::default();
        let get = |set: &VarSet, n: &str| set.get(n).cloned().flatten();
        let (set, spent) = element_typed(&parent, &own, 1000, Some(&typed));
        let set = set.expect("свой набор");
        assert_eq!(spent, 7 + 3 + 7);
        let a = get(&set, "--a").expect("значение");
        for n in ["--any", "--same"] {
            assert!(Arc::ptr_eq(&get(&set, n).expect("значение").text, &a.text), "{n}");
        }
        assert_eq!(get(&set, "--in"), value("96px"));

        // Хватает двух первых по имени.
        let (set, spent) = element_typed(&parent, &own, 12, Some(&typed));
        let set = set.expect("свой набор");
        assert_eq!(spent, 10);
        assert_eq!(get(&set, "--in"), value("96px"));
        assert_eq!(get(&set, "--same"), None);
    }

    /// Общий предел: удвоения и копии одного большого значения. Сверх него свойства недействительны,
    /// и какие именно — не зависит от порядка обхода.
    #[test]
    fn total_substitution_is_limited() {
        const COPIES: usize = 20;
        let mut own = vec![("--a0".to_owned(), unparsed("12345678"))];
        for i in 1..=4 {
            own.push((format!("--a{i}"), unparsed(&format!("var(--a{0}) var(--a{0})", i - 1))));
        }
        for i in 0..COPIES {
            own.push((format!("--b{i:02}"), unparsed("var(--a4) x")));
            own.push((format!("--s{i:02}"), unparsed("var(--a4)")));
        }
        let own: Vec<(&str, Value)> = own.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
        let parent = VarSet::default();
        // Длины `--a0`…`--a4`: 8, 17, 35, 71, 143; каждая ступень списывает две предыдущих.
        let (doubling, copy) = (2 * (8 + 17 + 35 + 71), 143);
        let valid = |set: &VarSet, kind: char| -> Vec<usize> {
            (0..COPIES).filter(|i| matches!(set.get(&format!("--{kind}{i:02}")), Some(Some(_)))).collect()
        };
        let full = doubling + COPIES * copy;
        let (set, spent) = element_within(&parent, &own, full);
        assert_eq!(spent, full);
        assert_eq!(valid(&set.expect("свой набор"), 'b').len(), COPIES);
        for _ in 0..8 {
            let (set, spent) = element_within(&parent, &own, doubling + 5 * copy + copy / 2);
            let set = set.expect("свой набор");
            assert_eq!(spent, doubling + 5 * copy);
            assert_eq!(valid(&set, 'b'), [0, 1, 2, 3, 4]);
            // Имя остаётся в наборе, а общий текст ничего не стоит.
            assert_eq!(set.get("--b19"), Some(&None));
            assert_eq!(valid(&set, 's').len(), COPIES);
        }
        // Запасное значение не спасает: недействительна вся последовательность.
        let own = [("--a", unparsed("12345678")), ("--x", unparsed("var(--a) var(--none, y)"))];
        let (set, _) = element_within(&parent, &own, 7);
        assert_eq!(set.expect("свой набор").get("--x"), Some(&None));
    }

    /// Токены идут подряд с содержимым блоков; глубокий текст читается за один проход.
    #[test]
    fn tokens_are_read_flat() {
        let kinds = |text: &str| {
            let mut out = Vec::new();
            each_token(text, |t| out.push(kind(t)));
            out
        };
        assert_eq!(
            kinds("f(1 [a]) b"),
            [
                Kind::Function, Kind::Number, Kind::Whitespace, Kind::Other, Kind::Ident, Kind::Other,
                Kind::Other, Kind::Whitespace, Kind::Ident,
            ]
        );
        const DEPTH: usize = 1000;
        let deep = format!("{}a{} ", "(".repeat(DEPTH), ")".repeat(DEPTH));
        assert_eq!(kinds(&deep).len(), 2 * DEPTH + 2);
        let e = edges(&deep);
        assert_eq!((e.first, e.last, e.last_significant), (Some(Kind::LeftParen), Kind::Whitespace, Some(Kind::Other)));
        let e = edges("a f(b");
        assert_eq!((e.first, e.last), (Some(Kind::Ident), Kind::Ident));
    }

    /// Своё объявление не копирует унаследованный набор, а сравнение с ним не обходит общее.
    #[test]
    fn own_property_does_not_copy_inherited() {
        const N: usize = 4096;
        let parent = VarSet::from(vars(many(N)));
        let own = [("--own", Value::Unparsed("1px".to_owned()))];
        let (set, copied, _) = counted(|| element(&parent, &own).expect("свой набор"));
        assert!(copied < N / 16, "скопировано {copied}");
        assert_eq!(set.get("--own"), Some(&value("1px")));
        assert_eq!(set.get("--v7"), Some(&value("7px")));
        assert_eq!(set.names().len(), N + 1);
        assert_eq!(parent.get("--own"), None);

        let (equal, _, compared) = counted(|| set == parent);
        assert!(!equal);
        assert!(compared < N / 16, "сверено {compared}");
        // Пересчёт того же элемента: наборы раздельные, основа общая.
        let again = element(&parent, &own).expect("свой набор");
        let (equal, _, compared) = counted(|| set == again);
        assert!(equal);
        assert!(compared < N / 16, "сверено {compared}");
        // То же значение, что у родителя, — набор родителя.
        assert!(element(&parent, &[("--v7", Value::Unparsed("7px".to_owned()))]).is_none());
    }

    /// Наборы без общей основы сравниваются по содержимому: порядок записи не важен, отличие
    /// значения, метки анимации, состава имён и guaranteed-invalid видно.
    #[test]
    fn unrelated_sets_compare_by_content() {
        let a = vars(many(500));
        assert_eq!(a, vars(many(500).rev()));
        assert_ne!(a, vars(many(499)));
        let with = |name: &str, value| {
            let mut v = vars(many(500));
            v.insert(name.to_owned(), value);
            v
        };
        assert_eq!(a, with("--v250", value("250px")));
        assert_ne!(a, with("--v250", value("251px")));
        assert_ne!(a, with("--v250", None));
        assert_ne!(a, with("--other", None));
        let tainted = Some(Var::new("250px".to_owned(), 5, true));
        assert_ne!(a, with("--v250", tainted));
    }

    /// Равный набор нового стиля заменяется прежним при любом различии остального; отличие
    /// значения, метки анимации или имени с guaranteed-invalid оставляет новый.
    #[test]
    fn equal_set_is_taken_from_old_style() {
        use crate::computed::ComputedStyle;
        use crate::diff::{StyleDifference, difference_sharing_vars};

        let style = |v: Vars| {
            let mut s = (*ComputedStyle::initial()).clone();
            s.vars = Arc::new(v.into());
            s
        };
        let old = style(vars(many(100)));
        let mut new = style(vars(many(100)));
        assert_eq!(difference_sharing_vars(&old, &mut new), StyleDifference::None);
        assert!(Arc::ptr_eq(&old.vars, &new.vars));
        let mut new = style(vars(many(100)));
        new.margin_quirks = 1;
        assert_eq!(difference_sharing_vars(&old, &mut new), StyleDifference::Layout);
        assert!(Arc::ptr_eq(&old.vars, &new.vars));
        let tainted = Some(Var::new("7px".to_owned(), 3, true));
        for (name, value) in [("--v7", tainted), ("--v7", None), ("--v7", value("8px")), ("--w", None)] {
            let mut v = vars(many(100));
            v.insert(name.to_owned(), value);
            let mut new = style(v.clone());
            assert_eq!(difference_sharing_vars(&old, &mut new), StyleDifference::Paint);
            assert!(*new.vars == VarSet::from(v));
        }
    }

    /// У родителя сменилось одно значение: пересобранный набор берёт прочее из прежнего, и потомки
    /// со своим объявлением и без него сверяют только путь к сменившемуся имени.
    #[test]
    fn changed_parent_shares_the_rest() {
        const N: usize = 4096;
        let set = |v: Vars| Arc::new(VarSet::from(v));
        let old = set(vars(many(N)));
        let changed = || vars(many(N).chain([("--v7".to_owned(), value("new"))]));
        let mut new = set(changed());
        assert!(!share_vars(&mut new, &old));
        assert!(new.vars == changed());
        assert!(old.vars == vars(many(N)));

        let own = [("--own", Value::Unparsed("1px".to_owned()))];
        let child = |parent: &VarSet| Arc::new(element(parent, &own).expect("свой набор"));
        let (was, mut now) = (child(&old), child(&new));
        let (equal, _, compared) = counted(|| share_vars(&mut now, &was));
        assert!(!equal);
        assert!(compared < N / 16, "сверено {compared}");
        let (equal, _, compared) = counted(|| share_vars(&mut new.clone(), &old));
        assert!(!equal);
        assert!(compared < N / 16, "сверено {compared}");
    }

    /// Переопределение, `initial` и цикл поверх большого набора родителя: родитель не меняется,
    /// имена с guaranteed-invalid остаются в наборе.
    #[test]
    fn override_initial_and_cycle_over_inherited() {
        let parent = VarSet::from(vars(many(1000)));
        let text = |t: &str| Value::Unparsed(t.to_owned());
        let set = element(
            &parent,
            &[
                ("--v1", text("new")),
                ("--v2", Value::Ident(ValueId::Initial)),
                ("--v3", text("var(--v4)")),
                ("--v4", text("var(--v3)")),
                ("--v5", text("var(--v1) var(--v6)")),
            ],
        )
        .expect("свой набор");
        let mut model: Model = many(1000).collect();
        model.insert("--v1".to_owned(), value("new"));
        for name in ["--v2", "--v3", "--v4"] {
            model.insert(name.to_owned(), None);
        }
        model.insert("--v5".to_owned(), value("new 6px"));
        for (name, v) in &model {
            assert_eq!(set.get(name), Some(v), "{name}");
        }
        assert_eq!(set.names(), hash_set_order(model.keys().map(String::as_str)));
        assert_eq!(parent.vars, vars(many(1000)));
    }

    /// Случайные записи в ветвящиеся наборы против `BTreeMap`: чтение, имена, равенство. Хеш
    /// урезан, чтобы были и длинные общие пути, и полные совпадения.
    #[test]
    fn random_sets_match_btree_map() {
        for mask in [u64::MAX, 0xff00_0000_0000_00ff, 0xf000_0000_0000_0000, 0] {
            let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
            let mut next = |n: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 16) as usize % n
            };
            let hash = |name: &str| name_hash(name) & mask;
            let mut sets: Vec<(Vars, Model)> = vec![Default::default(); 8];
            for _ in 0..4000 {
                let (from, to) = (next(8), next(8));
                if next(8) == 0 {
                    sets[to] = sets[from].clone();
                }
                let name = format!("--{}", next(40));
                let value = match next(4) {
                    0 => None,
                    v => Some(Var::new(v.to_string(), 1, next(4) == 0)),
                };
                let (set, model) = &mut sets[to];
                let entry = Entry { hash: hash(&name), name: name.clone(), value: value.clone() };
                set.insert_at(0, Arc::new(entry));
                model.insert(name, value);
                for i in 0..40 {
                    let name = format!("--{i}");
                    assert_eq!(set.get_hashed(hash(&name), &name), model.get(&name), "{name}");
                }
                let mut names = Vec::new();
                set.collect_names(&mut names);
                names.sort_unstable();
                assert!(names.iter().eq(model.keys()));
                let old = sets[from].clone();
                let (set, model) = &mut sets[to];
                assert_eq!(*set == old.0, *model == old.1);
                assert_eq!(set.share(&old.0), *model == old.1);
            }
            // Те же имена, записанные заново по порядку, дают равный набор.
            for (set, model) in &sets {
                let mut fresh = Vars::default();
                for (name, value) in model {
                    let entry = Entry { hash: hash(name), name: name.clone(), value: value.clone() };
                    fresh.insert_at(0, Arc::new(entry));
                }
                assert_eq!(*set, fresh);
            }
        }
    }

    /// Список имён собирается при первом обращении и дальше тот же; на равенство не влияет.
    #[test]
    fn var_set_names_built_once() {
        let set = VarSet::from(vars([("--a".to_owned(), None), ("--b".to_owned(), None)]));
        let fresh = set.clone();
        assert!(set.names.get().is_none());
        let first = set.names().as_ptr();
        assert_eq!(set.names.get().map(Vec::len), Some(2));
        assert_eq!(set.names().as_ptr(), first);
        assert!(fresh.names.get().is_none());
        assert_eq!(set, fresh);
    }

    #[test]
    fn inserted_comments() {
        assert!(needs_comment(Kind::Ident, Kind::Ident));
        assert!(needs_comment(Kind::Ident, Kind::LeftParen));
        assert!(!needs_comment(Kind::Number, Kind::Delim('-')));
        assert!(needs_comment(Kind::Number, Kind::Delim('%')));
        assert!(needs_comment(Kind::Delim('/'), Kind::Delim('*')));
        assert!(needs_comment(Kind::Delim('.'), Kind::Number));
        assert!(!needs_comment(Kind::Whitespace, Kind::Ident));
        assert!(!needs_comment(Kind::Eof, Kind::Ident));
    }

    #[test]
    fn edges_of_nested_blocks() {
        let e = edges("a f(b [c] d");
        assert_eq!(e.first, Some(Kind::Ident));
        assert_eq!(e.last, Kind::Ident);
        let e = edges("/**/x(1) ");
        assert_eq!(e.first, Some(Kind::Comment));
        assert_eq!(
            (e.last, e.last_significant),
            (Kind::Whitespace, Some(Kind::Other))
        );
        assert_eq!(edges("").first, None);
    }
}
