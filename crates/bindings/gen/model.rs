//! Модель: определения всех файлов, слияние `partial` и миксинов, выставленность
//! по глобальным интерфейсам (ADR 018 п. 4–6, ADR 043 п. 3).

use super::features::ALL;
use super::idl::{Def, DefKind, DefVal, Ext, ExtVal, Member, MemberKind, Type};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Условие выставленности: маски платформ (`features::PLATFORMS`) по глобальным
/// интерфейсам (байт `k` — глобальный номер `k` модели, `Model::globals`) и
/// `[SecureContext]`. Нули — не выставлено в этом глобальном (ADR 043 п. 3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cond {
    pub mask: u128,
    /// Маска контекста, где включён [`TOUCH_DETECTION`]; от него не зависит — `mask`.
    pub touch: u128,
    /// Маска изолята, где включён [`PRIVACY_CONTROL`]; от него не зависит — `mask`.
    pub gpc: u128,
    pub secure: bool,
}

/// Признак пробной версии, который Blink включает на контекст без токена
/// (`DocumentLoader::CommitNavigation`, `OriginTrialContext::AddFeature`).
const TOUCH_DETECTION: &str = "TouchEventFeatureDetection";

/// Признак настройки профиля `navigator.global_privacy_control`: у Chrome его включают флаг и политика, на весь процесс.
const PRIVACY_CONTROL: &str = "GlobalPrivacyControl";

/// Наибольшее число глобальных интерфейсов: по байту маски на каждый.
pub const MAX_GLOBALS: usize = 16;

impl Cond {
    pub const ALWAYS: Cond = Cond {
        mask: Cond::uniform(ALL),
        touch: Cond::uniform(ALL),
        gpc: Cond::uniform(ALL),
        secure: false,
    };
    pub const NEVER: Cond = Cond {
        mask: 0,
        touch: 0,
        gpc: 0,
        secure: false,
    };
    /// Маска платформ `m` во всех глобальных.
    pub const fn uniform(m: u8) -> u128 {
        m as u128 * (u128::MAX / 0xFF)
    }
    /// Маска платформ `m` только в глобальном номер `k`.
    pub const fn at(k: usize, m: u8) -> u128 {
        (m as u128) << (8 * k)
    }
    /// Маска платформ в глобальном номер `k`.
    pub fn byte(self, k: usize) -> u8 {
        (self.mask >> (8 * k)) as u8
    }
    pub fn and(self, o: Cond) -> Cond {
        Cond {
            mask: self.mask & o.mask,
            touch: self.touch & o.touch,
            gpc: self.gpc & o.gpc,
            secure: self.secure || o.secure,
        }
    }
    /// То же условие только в глобальных маски `on`.
    pub fn within(self, on: u128) -> Cond {
        Cond {
            mask: self.mask & on,
            touch: self.touch & on,
            gpc: self.gpc & on,
            ..self
        }
    }
    /// Ни в одном глобальном ни на одной платформе.
    pub fn never(self) -> bool {
        self.mask == 0 && self.touch == 0 && self.gpc == 0
    }
    pub fn always(self) -> bool {
        self == Cond::ALWAYS
    }
}

/// Глобальные интерфейсы (`[Global]`): номера в маске условия и имена
/// `[Exposed]` → номера (WebIDL #dfn-exposure-set).
pub struct Globals {
    /// Имена глобальных интерфейсов по номеру (порядок имён).
    pub ifaces: Vec<String>,
    names: GlobalNames,
    /// Номер окна (отчёт, ворота признаков и `[LegacyWindowAlias]` — только по нему).
    pub window: Option<usize>,
}

impl Globals {
    fn new(files: &[(String, Vec<Def>)]) -> Result<Globals, String> {
        let mut names = GlobalNames::new();
        let mut ifaces = BTreeSet::new();
        for (_, defs) in files {
            for d in defs.iter().filter(|d| !d.partial && d.kind == DefKind::Interface && d.ext.has("Global")) {
                ifaces.insert(d.name.clone());
                for g in d.ext.list("Global") {
                    names.entry(g).or_default().insert(d.name.clone());
                }
            }
        }
        let ifaces: Vec<String> = ifaces.into_iter().collect();
        if ifaces.len() > MAX_GLOBALS {
            return Err(format!("глобальных интерфейсов {} > {MAX_GLOBALS}", ifaces.len()));
        }
        // Единственное имя глобального в генераторе: WebIDL привязывает
        // `[LegacyWindowAlias]` к интерфейсу `Window`
        // (https://webidl.spec.whatwg.org/#LegacyWindowAlias), а отчёт и ворота
        // признаков считаются по окну.
        let window = ifaces.iter().position(|g| g == "Window");
        Ok(Globals { ifaces, names, window })
    }

    /// Маска глобальных из имён `[Exposed]` с маской платформ `m` в каждом;
    /// имя, которого нет ни в одном `[Global]`, — ошибка.
    fn mask(&self, names: &[String], m: u8) -> Result<u128, String> {
        let mut acc = 0;
        for g in expand(names, &self.names) {
            let k = self.ifaces.iter().position(|x| *x == g).ok_or_else(|| format!("[Exposed]: «{g}» нет ни в одном [Global]"))?;
            acc |= Cond::at(k, m);
        }
        Ok(acc)
    }

    /// Имя `[Exposed]` включает окно.
    fn window_name(&self, n: &str) -> bool {
        self.mask(&[n.to_string()], ALL).is_ok_and(|m| self.in_window(m))
    }

    fn in_window(&self, mask: u128) -> bool {
        self.window.is_some_and(|k| (mask >> (8 * k)) as u8 != 0)
    }
}

/// Признаки, от которых зависит выставленность в окне (`[RuntimeEnabled]`,
/// `[Exposed(Window F)]`, `[CrossOriginIsolatedOrRuntimeEnabled]`); `None` — не
/// выставлено при любых признаках. Для ворот признаков (`gen/gates.rs`).
pub type Gate = Option<BTreeSet<String>>;

/// Член с условием и признаками контейнера (`partial`, миксин).
#[derive(Clone, Debug)]
pub struct Mem {
    pub m: Member,
    pub cond: Cond,
    /// Признаки условия члена и контейнера (без интерфейса).
    pub gate: Gate,
    /// Расширенные атрибуты контейнера, которые относятся к члену.
    pub unforgeable: bool,
    /// Группа установки (как в Blink): безусловные члены, по признаку, по контексту.
    pub group: Group,
    /// Определение, из которого член (основное, `partial`, миксин): номер.
    pub container: u32,
}

/// Когда Blink ставит член: шаблоном вместе с безусловными, шаблоном после них
/// (`[RuntimeEnabled]`, ключ — признаки), или на готовый объект после `constructor`
/// (условие контекста: `[SecureContext]`, `[Exposed]` уже интерфейса, признак с
/// пробной версией; ключ — условие).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Always,
    Feature(String),
    Context(String),
}

/// Глобалы, на которых выставлено: `None` — все (`*`).
fn exposed_set(ext: &Ext) -> Option<Option<Vec<String>>> {
    match ext.get("Exposed")? {
        ExtVal::Ident(s) if s == "*" => Some(None),
        ExtVal::Ident(s) => Some(Some(vec![s.clone()])),
        ExtVal::List(l) => Some(Some(l.clone())),
        ExtVal::Pairs(p) => Some(Some(p.iter().map(|(g, _)| g.clone()).collect())),
        _ => None,
    }
}

/// Глобальные интерфейсы по имени из `[Global]` (WebIDL #dfn-exposure-set: имя в
/// `[Exposed]` означает все глобальные интерфейсы, у которых оно в `[Global]`).
pub type GlobalNames = BTreeMap<String, BTreeSet<String>>;

fn expand(names: &[String], globals: &GlobalNames) -> BTreeSet<String> {
    names
        .iter()
        .flat_map(|n| match globals.get(n) {
            Some(g) => g.iter().cloned().collect::<Vec<_>>(),
            None => vec![n.clone()],
        })
        .collect()
}

/// Множество члена уже множества интерфейса (по глобальным интерфейсам).
fn narrower(member: &Option<Vec<String>>, iface: &Option<Vec<String>>, globals: &GlobalNames) -> bool {
    match (member, iface) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(m), Some(i)) => !expand(i, globals).is_subset(&expand(m, globals)),
    }
}

/// Глобальные интерфейсы, на которых выставлено по одному `[Exposed]` (Blink
/// `Exposure::unconditional_global_scopes`): `None` — нет `[Exposed]`, есть пара с
/// признаком или имя без глобального интерфейса.
fn scopes(exts: &[&Ext], globals: &GlobalNames) -> Option<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    let mut any = false;
    for e in exts {
        let names = match e.get("Exposed") {
            None => continue,
            Some(ExtVal::Ident(s)) if s == "*" => {
                out.extend(globals.values().flatten().cloned());
                any = true;
                continue;
            }
            Some(ExtVal::Ident(s)) => vec![s.clone()],
            Some(ExtVal::List(l)) => l.clone(),
            Some(_) => return None,
        };
        for n in names {
            out.extend(globals.get(&n)?.iter().cloned());
        }
        any = true;
    }
    any.then_some(out)
}

/// Член не-глобального интерфейса зависит от контекста по `[Exposed]` (Blink
/// `interface.py` `global_names_for_member` и `Exposure::is_context_dependent`): у
/// члена (или его `partial`/миксина) есть `[Exposed]`, и выставленность интерфейса
/// не известна статически либо член выставлен не везде, где интерфейс.
fn by_exposure(container: &Ext, m: &Ext, iface: &Ext, globals: &GlobalNames) -> bool {
    if !m.has("Exposed") && !container.has("Exposed") {
        return false;
    }
    match (scopes(&[iface], globals), scopes(&[m, container], globals)) {
        (Some(i), Some(s)) => !i.is_subset(&s),
        _ => true,
    }
}

fn group_of(container: &Ext, m: &Ext, iface: &Ext, ot: &BTreeSet<String>, gl: &Globals) -> Group {
    let globals = &gl.names;
    let iset = exposed_set(iface).unwrap_or(None);
    let mset = exposed_set(m).or_else(|| exposed_set(container));
    let mut keys: Vec<String> = Vec::new();
    for e in [container, m] {
        for v in e.all("RuntimeEnabled").chain(e.all("CrossOriginIsolatedOrRuntimeEnabled")) {
            if let ExtVal::Ident(f) = v {
                keys.push(f.clone());
            }
        }
        if let Some(ExtVal::Pairs(p)) = e.get("Exposed") {
            keys.extend(p.iter().filter(|(g, _)| gl.window_name(g)).map(|(_, f)| f.clone()));
        }
    }
    keys.sort();
    keys.dedup();
    let secure = container.has("SecureContext") || m.has("SecureContext");
    let narrow = if iface.has("Global") || iface.has("TargetOfExposed") {
        mset.as_ref().is_some_and(|s| narrower(s, &iset, globals))
    } else {
        by_exposure(container, m, iface, globals)
    };
    let exposed = match (narrow, &mset) {
        (true, Some(Some(set))) => Some(set.join(",")),
        _ => None,
    };
    classify(&keys, secure, narrow, exposed, ot)
}

/// Группа по условиям (Blink `Exposure`): контекст — `[SecureContext]`, `[Exposed]`
/// уже интерфейса (`narrow`, ключ — `exposed`) или признак с пробной версией;
/// иначе признаки (`[RuntimeEnabled]`) или безусловная.
fn classify(keys: &[String], secure: bool, narrow: bool, exposed: Option<String>, ot: &BTreeSet<String>) -> Group {
    if secure || narrow || keys.iter().any(|k| ot.contains(k)) {
        let mut key = keys.join(",");
        if secure {
            key.push_str(";secure");
        }
        if let Some(set) = exposed {
            key.push_str(&format!(";exposed={set}"));
        }
        Group::Context(key)
    } else if keys.is_empty() {
        Group::Always
    } else {
        Group::Feature(keys.join(","))
    }
}

/// Группа объекта интерфейса (и его `[LegacyFactoryFunction]`) среди свойств окна —
/// Blink `ExposedConstruct` таблицы `Window` (`idl_compiler.py`
/// `_fill_exposed_constructs`): условия — `Exposure` самого интерфейса (признаки,
/// пары `[Exposed]` окна, `[SecureContext]`, пробные версии).
fn construct_group(ext: &Ext, ot: &BTreeSet<String>, gl: &Globals) -> Group {
    let mut keys: Vec<String> = Vec::new();
    for v in ext.all("RuntimeEnabled").chain(ext.all("CrossOriginIsolatedOrRuntimeEnabled")) {
        if let ExtVal::Ident(f) = v {
            keys.push(f.clone());
        }
    }
    if let Some(ExtVal::Pairs(p)) = ext.get("Exposed") {
        keys.extend(p.iter().filter(|(g, _)| gl.window_name(g)).map(|(_, f)| f.clone()));
    }
    keys.sort();
    keys.dedup();
    classify(&keys, ext.has("SecureContext"), false, None, ot)
}

/// Группа `[LegacyWindowAlias]`: у Blink условие псевдонима — только
/// `[LegacyWindowAlias_RuntimeEnabled]` (`idl_compiler.py`: `Exposure` с этим признаком).
fn alias_group(ext: &Ext, ot: &BTreeSet<String>) -> Group {
    let keys: Vec<String> = ext
        .all("LegacyWindowAlias_RuntimeEnabled")
        .filter_map(|v| match v {
            ExtVal::Ident(f) => Some(f.clone()),
            _ => None,
        })
        .collect();
    classify(&keys, false, false, None, ot)
}

#[derive(Debug)]
pub struct Iface {
    pub name: String,
    pub kind: DefKind,
    pub parent: Option<String>,
    pub ext: Ext,
    pub members: Vec<Mem>,
    /// Условие выставленности самого интерфейса.
    pub cond: Cond,
    /// Признаки условия интерфейса.
    pub gate: Gate,
    pub file: String,
    /// В снимке контекста Blink (`emit` — порядок групп не-глобального интерфейса):
    /// группы признаков после `constructor`, вслед за группами контекста.
    pub snapshot: bool,
    /// Группа объекта интерфейса и фабричных функций среди свойств окна.
    pub construct: Group,
    /// Группа псевдонимов `[LegacyWindowAlias]`.
    pub alias: Group,
}

impl Iface {
    /// Определён в `core/testing` (только для тестов Blink).
    pub fn testing(&self) -> bool {
        self.file.contains("/core/testing/")
    }
}

/// Член словаря (WebIDL §2.7): тип, `required`, значение по умолчанию и
/// условие выставленности (`[RuntimeEnabled]` члена или `partial`).
#[derive(Debug)]
pub struct DictMember {
    pub name: String,
    pub ty: Type,
    pub required: bool,
    pub default: Option<DefVal>,
    pub cond: Cond,
}

/// Словарь: родитель и члены (свои и из `partial`, в порядке файлов).
#[derive(Debug)]
pub struct Dict {
    pub parent: Option<String>,
    pub members: Vec<DictMember>,
}

pub struct Model {
    pub ifaces: BTreeMap<String, Iface>,
    /// Словари по имени.
    pub dicts: BTreeMap<String, Dict>,
    pub typedefs: BTreeMap<String, Type>,
    pub callback_ifaces: BTreeSet<String>,
    /// Перечисления: имя → значения в порядке IDL.
    pub enums: BTreeMap<String, Vec<String>>,
    /// Функции-колбэки: имя → `[LegacyTreatNonObjectAsNull]`.
    pub callbacks: BTreeMap<String, bool>,
    /// Глобальные интерфейсы (`[Global]`): номера байтов маски `Cond`.
    pub globals: Globals,
}

pub struct Ctx<'a> {
    pub features: &'a BTreeMap<String, u8>,
    /// Признаки, которые спрошены условиями окна (для отчёта о признаках).
    pub used: std::cell::RefCell<BTreeSet<String>>,
    /// Признаки с `origin_trial_feature_name`: Blink ставит их члены по контексту.
    pub origin_trials: &'a BTreeSet<String>,
    /// Интерфейсы снимка контекста Blink (`cpp::snapshot_interfaces`).
    pub snapshot: &'a BTreeSet<String>,
}

impl Ctx<'_> {
    /// Маска признака; `mark` — спрошен условием окна (отчёт о признаках).
    fn feature(&self, f: &str, what: &str, mark: bool) -> Result<u8, String> {
        if mark {
            self.used.borrow_mut().insert(f.to_string());
        }
        self.features
            .get(f)
            .copied()
            .ok_or_else(|| format!("{what}: признак {f} не найден в runtime_enabled_features.json5"))
    }

    /// Условие по расширенным атрибутам; `exposed_default` — если `[Exposed]` нет.
    pub fn cond(&self, gl: &Globals, ext: &Ext, exposed_default: bool, what: &str) -> Result<Cond, String> {
        Ok(self.cond_gate(gl, ext, exposed_default, what)?.0)
    }

    /// Условие по глобальным и признаки, от которых зависит выставленность в
    /// окне; `None` — в окне не выставлено при любых признаках (`[Exposed]` без
    /// окна, особый контекст). Отчёт и ворота признаков — только по окну.
    pub fn cond_gate(&self, gl: &Globals, ext: &Ext, exposed_default: bool, what: &str) -> Result<(Cond, Gate), String> {
        let mut g = BTreeSet::new();
        let never = Ok((Cond::NEVER, None));
        let all = Cond::ALWAYS.mask;
        let (mut mask, in_window) = match ext.get("Exposed") {
            None if !exposed_default => return never,
            None => (all, true),
            Some(ExtVal::Ident(s)) if s == "*" => (all, true),
            Some(ExtVal::Ident(s)) => {
                let m = gl.mask(std::slice::from_ref(s), ALL).map_err(|e| format!("{what}: {e}"))?;
                (m, gl.in_window(m))
            }
            Some(ExtVal::List(l)) => {
                let m = gl.mask(l, ALL).map_err(|e| format!("{what}: {e}"))?;
                (m, gl.in_window(m))
            }
            Some(ExtVal::Pairs(p)) => {
                let mut m = 0;
                let mut in_window = false;
                for (n, f) in p {
                    // Признак пары — в её глобальных (`[Exposed(Window F, Worker G)]`).
                    let win = gl.window_name(n);
                    let first = win && !in_window;
                    m |= gl.mask(std::slice::from_ref(n), self.feature(f, what, first)?).map_err(|e| format!("{what}: {e}"))?;
                    if first {
                        g.insert(f.clone());
                        in_window = true;
                    }
                }
                (m, in_window)
            }
            Some(v) => return Err(format!("{what}: непонятный [Exposed] {v:?}")),
        };
        if mask == 0 && !in_window {
            return never;
        }
        let (mut touch, mut gpc) = (mask, mask);
        for v in ext.all("RuntimeEnabled") {
            match v {
                ExtVal::Ident(f) => {
                    let on = self.feature(f, what, in_window)?;
                    mask &= Cond::uniform(on);
                    touch &= Cond::uniform(if f == TOUCH_DETECTION { ALL } else { on });
                    gpc &= Cond::uniform(if f == PRIVACY_CONTROL { ALL } else { on });
                    if in_window {
                        g.insert(f.clone());
                    }
                }
                v => return Err(format!("{what}: непонятный [RuntimeEnabled] {v:?}")),
            }
        }
        if let Some(v) = ext.get("CrossOriginIsolatedOrRuntimeEnabled") {
            // Страница не изолирована (COOP/COEP): решает признак.
            match v {
                ExtVal::Ident(f) => {
                    let on = Cond::uniform(self.feature(f, what, in_window)?);
                    mask &= on;
                    touch &= on;
                    gpc &= on;
                    if in_window {
                        g.insert(f.clone());
                    }
                }
                v => return Err(format!("{what}: непонятный атрибут {v:?}")),
            }
        }
        // Особый контекст, которого у страницы нет (ADR 018 п. 4).
        for k in ["IsolatedContext", "CrossOriginIsolated", "ContextEnabled"] {
            if ext.has(k) {
                return never;
            }
        }
        let c = Cond {
            mask,
            touch,
            gpc,
            secure: ext.has("SecureContext"),
        };
        Ok((c, in_window.then_some(g)))
    }
}

/// Строит модель из определений `(файл, определения)`.
pub fn build(files: &[(String, Vec<Def>)], cx: &Ctx) -> Result<Model, String> {
    let gl = Globals::new(files)?;
    let mut ifaces: BTreeMap<String, Iface> = BTreeMap::new();
    let mut partials: Vec<(&str, &Def)> = Vec::new();
    let mut mixins: BTreeMap<String, Vec<(&str, &Def)>> = BTreeMap::new();
    let mut includes: Vec<(&str, &Def)> = Vec::new();
    let mut typedefs = BTreeMap::new();
    let mut callback_ifaces = BTreeSet::new();
    let mut enums = BTreeMap::new();
    let mut callbacks = BTreeMap::new();
    let mut dicts: BTreeMap<String, Dict> = BTreeMap::new();
    let mut dict_parts: Vec<(&str, &Def)> = Vec::new();
    for (file, defs) in files {
        for d in defs {
            let at = || format!("{file}:{}", d.line);
            match d.kind {
                DefKind::Interface | DefKind::Namespace | DefKind::CallbackInterface
                    if !d.partial =>
                {
                    if d.kind == DefKind::CallbackInterface {
                        callback_ifaces.insert(d.name.clone());
                    }
                    // `[LegacyNoInterfaceObject]` и колбэк-интерфейсы без `[Exposed]` —
                    // по умолчанию в окне не выставлены, кроме цепочки прототипов.
                    let (mut cond, mut gate) = cx.cond_gate(&gl, &d.ext, false, &at())?;
                    if file.contains("/core/testing/") {
                        (cond, gate) = (Cond::NEVER, None);
                    }
                    let prev = ifaces.insert(
                        d.name.clone(),
                        Iface {
                            name: d.name.clone(),
                            kind: d.kind,
                            parent: d.parent.clone(),
                            ext: d.ext.clone(),
                            members: vec![],
                            cond,
                            gate,
                            file: file.clone(),
                            snapshot: cx.snapshot.contains(&d.name),
                            construct: construct_group(&d.ext, cx.origin_trials, &gl),
                            alias: alias_group(&d.ext, cx.origin_trials),
                        },
                    );
                    if prev.is_some() {
                        return Err(format!("{}: {} определён дважды", at(), d.name));
                    }
                }
                DefKind::Interface | DefKind::Namespace => partials.push((file, d)),
                DefKind::Mixin => mixins.entry(d.name.clone()).or_default().push((file, d)),
                DefKind::Includes => includes.push((file, d)),
                DefKind::Typedef => {
                    typedefs.insert(d.name.clone(), d.ty.clone().expect("тип typedef"));
                }
                DefKind::Enum => {
                    enums.insert(d.name.clone(), d.values.clone());
                }
                DefKind::Callback => {
                    callbacks.insert(d.name.clone(), d.ext.has("LegacyTreatNonObjectAsNull"));
                }
                DefKind::Dictionary => {
                    if !d.partial {
                        let prev = dicts.insert(
                            d.name.clone(),
                            Dict {
                                parent: d.parent.clone(),
                                members: Vec::new(),
                            },
                        );
                        if prev.is_some() {
                            return Err(format!("{}: словарь {} определён дважды", at(), d.name));
                        }
                    }
                    dict_parts.push((file, d));
                }
                _ => {}
            }
        }
    }
    // Члены словарей: основное определение и `partial` в порядке файлов.
    for (file, d) in dict_parts {
        let Some(dict) = dicts.get_mut(&d.name) else {
            return Err(format!("{file}:{}: partial {} без основного определения", d.line, d.name));
        };
        for m in &d.members {
            let MemberKind::Field { required, default } = &m.kind else {
                return Err(format!("{file}:{}: в словаре не поле", m.line));
            };
            let what = format!("{file}:{}", m.line);
            let cond = cx.cond(&gl, &d.ext, true, &what)?.and(cx.cond(&gl, &m.ext, true, &what)?);
            // Атрибуты типа перед членом (`[EnforceRange] unsigned short x`).
            let mut ty = m.ty.clone();
            for k in ["EnforceRange", "Clamp", "LegacyNullToEmptyString"] {
                if let Some(v) = m.ext.get(k) {
                    ty.ext.0.push((k.to_string(), v.clone()));
                }
            }
            dict.members.push(DictMember {
                name: m.name.clone(),
                ty,
                required: *required,
                default: default.clone(),
                cond,
            });
        }
    }
    let member_of = |m: &Member, container: &Ext, file: &str, iface_ext: &Ext, id: u32| -> Result<Mem, String> {
        let what = format!("{file}:{}", m.line);
        // `[Exposed]` члена — свой, иначе контейнера; отсутствие — как у интерфейса.
        let (c, cg) = cx.cond_gate(&gl, container, true, &what)?;
        let (mc, mg) = cx.cond_gate(&gl, &m.ext, true, &what)?;
        Ok(Mem {
            m: m.clone(),
            cond: c.and(mc),
            gate: cg.zip(mg).map(|(a, b)| a.union(&b).cloned().collect()),
            unforgeable: iface_ext.has("LegacyUnforgeable") || container.has("LegacyUnforgeable"),
            group: group_of(container, &m.ext, iface_ext, cx.origin_trials, &gl),
            container: id,
        })
    };
    // Собственные члены — в порядке IDL; у каждого определения свой номер.
    let mut next_id = 0u32;
    for (file, defs) in files {
        for d in defs {
            if d.partial || !matches!(d.kind, DefKind::Interface | DefKind::Namespace | DefKind::CallbackInterface) {
                continue;
            }
            let iface_ext = d.ext.clone();
            let mut v = Vec::new();
            next_id += 1;
            for m in &d.members {
                v.push(member_of(m, &Ext::default(), file, &iface_ext, next_id)?);
            }
            ifaces.get_mut(&d.name).expect("интерфейс").members = v;
        }
    }
    // Частичные интерфейсы — в порядке файлов.
    for (file, d) in partials {
        let Some(i) = ifaces.get(&d.name) else {
            return Err(format!("{file}:{}: partial {} без основного определения", d.line, d.name));
        };
        let iface_ext = i.ext.clone();
        let mut v = Vec::new();
        next_id += 1;
        for m in &d.members {
            v.push(member_of(m, &d.ext, file, &iface_ext, next_id)?);
        }
        ifaces.get_mut(&d.name).expect("интерфейс").members.extend(v);
    }
    // Миксины — в порядке `includes`.
    for (file, inc) in includes {
        let target = &inc.name;
        let mixin = inc.parent.as_deref().expect("миксин");
        let Some(i) = ifaces.get(target) else {
            return Err(format!("{file}:{}: {target} includes {mixin}: нет интерфейса", inc.line));
        };
        let iface_ext = i.ext.clone();
        let Some(parts) = mixins.get(mixin) else {
            return Err(format!("{file}:{}: нет миксина {mixin}", inc.line));
        };
        let mut v = Vec::new();
        for (mfile, md) in parts {
            next_id += 1;
            let container = Ext(md.ext.0.iter().chain(inc.ext.0.iter()).cloned().collect());
            for m in &md.members {
                v.push(member_of(m, &container, mfile, &iface_ext, next_id)?);
            }
        }
        ifaces.get_mut(target).expect("интерфейс").members.extend(v);
    }
    for i in ifaces.values_mut() {
        for m in &mut i.members {
            if matches!(m.m.kind, MemberKind::Field { .. }) {
                return Err(format!("{}: поле словаря в интерфейсе", i.name));
            }
        }
    }
    Ok(Model {
        ifaces,
        dicts,
        typedefs,
        callback_ifaces,
        enums,
        callbacks,
        globals: gl,
    })
}

/// Все файлы с расширением `ext` под `dir` в порядке путей.
pub fn collect(dir: &Path, ext: &str, files: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect(&p, ext, files);
        } else if p.extension().is_some_and(|e| e == ext) {
            files.push(p);
        }
    }
}
