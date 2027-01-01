//! Доверенный ввод для `page`/`mcp`: сессионный исполнитель намерений. Хранит персону, генератор
//! и позицию указателя (ADR 015 п. 5, ADR 016 п. 8); каждое действие возвращает расписание
//! сырых событий. События DOM из них выводит маршрутизатор `page` (см. `chain`).
use crate::bounds::{KEY_HOLD_FAST_MS, KEY_HOLD_MS};
use crate::click::{ClickKind, ClickOptions, click_point, plan_click};
use crate::drag::plan_drag;
use crate::geom::{Point, Rect};
use crate::keymap::stroke_for;
use crate::persona::{Environment, InputSettings, Mode, Persona};
use crate::pointer::plan_move;
use crate::rng::Rng;
use crate::schedule::{Button, RawEvent, RawKind, Schedule};
use crate::scroll::plan_scroll;
use crate::typing::{TypingOptions, plan_typing};

/// Что `page` сообщает о геометрии узлов (узел — непрозрачный идентификатор страницы).
pub trait Geometry {
    /// Видимая часть узла в координатах окна (после обрезки и прокрутки); `None` — не виден.
    fn visible_rect(&self, node: u64) -> Option<Rect>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionError {
    /// Узел не имеет видимой части (нужна прокрутка вводом либо отказ).
    NotVisible(u64),
    /// Неизвестное имя клавиши.
    UnknownKey(String),
    /// Пустая видимая часть (нулевой размер).
    EmptyRect,
}

/// Нажатие: точка, кнопка, момент на часах сессии, `click_count`.
type Press = (i32, i32, Button, f64, u32);

/// Состояние сессии: персона неизменна, генератор и позиция указателя продвигаются.
pub struct Actor {
    persona: Persona,
    rng: Rng,
    pointer: Point,
    window: Option<(i32, i32)>,
    /// Часы сессии, мс: длительности выданных расписаний и `elapse`/`idle`.
    clock_ms: f64,
    last_press: Option<Press>,
    /// Часы и последнее нажатие до последнего расписания: к ним возвращает `interrupted`.
    before: (f64, Option<Press>),
    os: InputSettings,
    pub mode: Mode,
}

impl Actor {
    /// Настройки ввода ОС из профиля (платформа, радиус двойного щелчка, автоповтор).
    pub fn with_input_settings(mut self, os: InputSettings) -> Actor {
        self.os = os;
        self
    }

    /// Сессия по профилю: `Environment::from_profile` и `InputSettings::from_profile`.
    pub fn from_profile(seed: u64, profile: &untra_profile::Profile, pointer: Point) -> Actor {
        Actor::new(seed, Environment::from_profile(profile), pointer)
            .with_input_settings(InputSettings::from_profile(profile))
    }

    /// Одна персона и один поток шума на сессию, из зерна сессии.
    pub fn new(seed: u64, env: Environment, pointer: Point) -> Actor {
        let mut rng = Rng::new(seed);
        let persona = Persona::generate(&mut rng, env);
        Actor {
            persona,
            rng,
            pointer,
            window: None,
            os: InputSettings::default(),
            clock_ms: 0.0,
            last_press: None,
            before: (0.0, None),
            mode: Mode::Human,
        }
    }

    pub fn persona(&self) -> &Persona {
        &self.persona
    }

    pub fn pointer(&self) -> Point {
        self.pointer
    }

    /// Сессия сообщает фактическую позицию (после навигации, замкнутого контура, чужого ввода).
    pub fn set_pointer(&mut self, p: Point) {
        self.pointer = p;
    }

    /// Размер окна (px): траектории не выходят за `[0, w-1] x [0, h-1]` (изгиб и перелёт модели
    /// могли бы увести указатель за край, в Chrome недостижимо).
    pub fn set_window(&mut self, width: i32, height: i32) {
        self.window = Some((width, height));
    }

    /// Сессия сообщает время (мс), прошедшее между действиями сверх выданных расписаний:
    /// от него зависит, продолжится ли счёт нажатий.
    pub fn elapse(&mut self, ms: f64) {
        if ms.is_finite() && ms > 0.0 {
            self.clock_ms += ms;
        }
    }

    /// Последнее расписание прервано через `ms` после начала, страница получила только его события
    /// `delivered`: счёт нажатий продолжится от последнего доставленного (нет их — от прежнего),
    /// часы сессии — от момента прерывания.
    pub fn interrupted(&mut self, ms: f64, delivered: &[RawEvent]) {
        (self.clock_ms, self.last_press) = self.before;
        for e in delivered {
            if let RawKind::MouseDown { x, y, button, click_count } = e.kind {
                self.last_press = Some((x, y, button, self.clock_ms + e.t_ms, click_count));
            }
        }
        self.elapse(ms);
    }

    /// Простой на `ms`: человек не замирает, но мышь без движения событий не шлёт. Мышь —
    /// редкая подвижка на пиксель-два, трекпад — частый дрейф пальца. В режиме `Fast` событий нет.
    /// Все события внутри `[0, ms]`; часы сессии уходят вперёд на `ms`.
    pub fn idle(&mut self, ms: f64) -> Schedule {
        let mut s = Schedule::default();
        let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
        if self.mode == Mode::Human {
            let (lo, hi, p) = match self.persona.env.device {
                crate::persona::Device::Mouse => (6000.0, 20000.0, 0.5),
                crate::persona::Device::Trackpad => (1500.0, 6000.0, 0.8),
            };
            let (mut x, mut y) = (self.pointer.x.round() as i32, self.pointer.y.round() as i32);
            let mut t = self.rng.range(lo, hi) * 0.5;
            while t < ms {
                if self.rng.chance(p) {
                    x += self.rng.below(3) as i32 - 1;
                    y += self.rng.below(3) as i32 - 1;
                    s.push(t, RawKind::MouseMove { x, y, buttons: 0 });
                }
                t += self.rng.range(lo, hi);
            }
            s.events
                .retain(|e| !matches!(e.kind, RawKind::MouseMove { .. }) || e.t_ms <= ms);
            self.track(&mut s);
        }
        self.clock_ms += ms;
        s
    }

    /// Переносит счёт нажатий между действиями: первое нажатие расписания продолжает счёт, если
    /// той же кнопкой в радиусе ОС и в пределах интервала двойного клика от прошлого нажатия.
    fn count_presses(&mut self, s: &mut Schedule) {
        let start = self.clock_ms;
        let interval = self.persona.env.double_click_interval_ms;
        let first = s.events.iter().find_map(|e| match e.kind {
            RawKind::MouseDown { x, y, button, .. } => Some((x, y, button, e.t_ms)),
            _ => None,
        });
        let Some((x, y, button, t)) = first else {
            return;
        };
        let base = match self.last_press {
            Some((lx, ly, lb, lt, lc))
                if lb == button
                    && (lx - x).abs() <= self.os.double_click_radius_px
                    && (ly - y).abs() <= self.os.double_click_radius_px
                    && start + t - lt <= interval =>
            {
                lc
            }
            _ => 0,
        };
        for e in &mut s.events {
            match &mut e.kind {
                RawKind::MouseDown {
                    x,
                    y,
                    button,
                    click_count,
                } => {
                    *click_count += base;
                    self.last_press = Some((*x, *y, *button, start + e.t_ms, *click_count));
                }
                RawKind::MouseUp { click_count, .. } => *click_count += base,
                _ => {}
            }
        }
    }

    fn finish(&mut self, s: &mut Schedule) {
        self.track(s);
        self.before = (self.clock_ms, self.last_press);
        self.count_presses(s);
        self.clock_ms += s.duration_ms();
    }

    fn track(&mut self, s: &mut Schedule) {
        if let Some((w, h)) = self.window {
            s.clamp_moves(w, h);
        }
        if let Some((x, y)) = s.last_pointer() {
            self.pointer = Point::new(f64::from(x), f64::from(y));
        }
    }

    /// Движение по траектории к точке; `target_size` — размер цели для закона Фиттса.
    pub fn move_to(&mut self, to: Point, target_size: f64) -> Schedule {
        let mut s = plan_move(
            &self.persona,
            &mut self.rng,
            self.pointer,
            to,
            target_size,
            self.mode,
        );
        self.finish(&mut s);
        s
    }

    /// Клик в видимую часть области: движение, пауза, нажатие и отпускание.
    pub fn click_rect(
        &mut self,
        visible: Rect,
        button: Button,
        kind: ClickKind,
    ) -> Result<Schedule, ActionError> {
        if !(visible.w >= 1.0 && visible.h >= 1.0) {
            return Err(ActionError::EmptyRect);
        }
        let opts = ClickOptions {
            button,
            kind,
            mode: self.mode,
        };
        let mut s = plan_click(&self.persona, &mut self.rng, self.pointer, visible, opts);
        self.finish(&mut s);
        Ok(s)
    }

    /// Наведение на видимую часть области: подвод к точке внутри неё (та же выборка точки, что у
    /// клика), без нажатия.
    pub fn hover_rect(&mut self, visible: Rect) -> Result<Schedule, ActionError> {
        if !(visible.w >= 1.0 && visible.h >= 1.0) {
            return Err(ActionError::EmptyRect);
        }
        let to = click_point(&self.persona, &mut self.rng, visible);
        Ok(self.move_to(to, visible.w.min(visible.h)))
    }

    /// Точка нажатия внутри видимой части цели: та же выборка, что у `click_rect`/`hover_rect`
    /// (шум — из потока сессии). Для сырого CDP-ввода, где точку клиент прислал центром (ADR 016 п. 7).
    pub fn pick_point(&mut self, visible: Rect) -> Point {
        click_point(&self.persona, &mut self.rng, visible)
    }

    /// Клик по узлу: видимая часть берётся у `page`.
    pub fn click_node(
        &mut self,
        geo: &dyn Geometry,
        node: u64,
        button: Button,
        kind: ClickKind,
    ) -> Result<Schedule, ActionError> {
        let r = geo
            .visible_rect(node)
            .ok_or(ActionError::NotVisible(node))?;
        self.click_rect(r, button, kind)
    }

    /// Клик в заданную точку окна (CDP `Input`-подобный путь): подвод, пауза, нажатие в точке.
    pub fn click_at(&mut self, x: i32, y: i32, button: Button, kind: ClickKind) -> Schedule {
        let r = Rect::new(f64::from(x), f64::from(y), 1.0, 1.0);
        let opts = ClickOptions {
            button,
            kind,
            mode: self.mode,
        };
        let mut s = plan_click(&self.persona, &mut self.rng, self.pointer, r, opts);
        self.finish(&mut s);
        s
    }

    /// Посимвольный набор (раскладка US); опечатки только по явной просьбе.
    pub fn type_text(&mut self, text: &str, typos: bool) -> Schedule {
        let opts = TypingOptions {
            mode: self.mode,
            typos,
        };
        let mut s = plan_typing(&self.persona, &mut self.rng, text, opts);
        self.finish(&mut s);
        s
    }

    /// Перетаскивание: от точки `start` к `end` (координаты окна) кнопкой `button`.
    pub fn drag(&mut self, start: Point, end: Point, button: Button) -> Schedule {
        let mut s = plan_drag(
            &self.persona,
            &mut self.rng,
            self.pointer,
            start,
            end,
            button,
            self.mode,
        );
        self.finish(&mut s);
        s
    }

    /// Перетаскивание от одного узла к другому: точки берутся внутри видимых частей, как у клика.
    pub fn drag_nodes(
        &mut self,
        geo: &dyn Geometry,
        from_node: u64,
        to_node: u64,
        button: Button,
    ) -> Result<Schedule, ActionError> {
        let mut pts = [Point::new(0.0, 0.0); 2];
        for (i, n) in [from_node, to_node].into_iter().enumerate() {
            let r = geo.visible_rect(n).ok_or(ActionError::NotVisible(n))?;
            if !(r.w >= 1.0 && r.h >= 1.0) {
                return Err(ActionError::EmptyRect);
            }
            pts[i] = click_point(&self.persona, &mut self.rng, r);
        }
        Ok(self.drag(pts[0], pts[1], button))
    }

    fn resolve_key(name: &str) -> Result<(String, String), ActionError> {
        if let Some((k, c)) = named_key(name) {
            return Ok((k.to_string(), c.to_string()));
        }
        let mut cs = name.chars();
        match (cs.next(), cs.next()) {
            (Some(c), None) => {
                let st = stroke_for(c);
                Ok((st.key, st.code.to_string()))
            }
            _ => Err(ActionError::UnknownKey(name.to_string())),
        }
    }

    fn hold_ms(&mut self) -> f64 {
        match self.mode {
            Mode::Human => self.rng.lognormal(
                self.persona.key_hold_median_ms,
                0.25,
                KEY_HOLD_MS.0,
                KEY_HOLD_MS.1,
            ),
            Mode::Fast => self.rng.range(KEY_HOLD_FAST_MS.0, KEY_HOLD_FAST_MS.1),
        }
    }

    /// Одна клавиша по имени DOM `key` (`Enter`, `Tab`, `Backspace`, `ArrowLeft`, ...) или символ.
    pub fn key(&mut self, name: &str) -> Result<Schedule, ActionError> {
        let (key, code) = Self::resolve_key(name)?;
        if code.is_empty() {
            // Без физической клавиши (вне раскладки) `keydown` с пустым `code` не бывает.
            return Err(ActionError::UnknownKey(name.to_string()));
        }
        if named_key(name).is_none() && stroke_for(name.chars().next().unwrap_or(' ')).shift {
            // Символ с Shift: Shift нажимается и отпускается вокруг него, как при наборе.
            let opts = TypingOptions {
                mode: self.mode,
                typos: false,
            };
            let mut s = plan_typing(&self.persona, &mut self.rng, name, opts);
            self.finish(&mut s);
            return Ok(s);
        }
        let hold = self.hold_ms();
        let mut s = Schedule::default();
        s.push(0.0, RawKind::key_down(key.clone(), code.clone()));
        s.push(hold, RawKind::key_up(key, code));
        s.resolve_keys();
        self.finish(&mut s);
        Ok(s)
    }

    /// Клавиша, удерживаемая `hold_ms`: после задержки ОС идут `keydown` с `repeat`.
    pub fn key_hold(&mut self, name: &str, hold_ms: f64) -> Result<Schedule, ActionError> {
        let (key, code) = Self::resolve_key(name)?;
        let hold = if hold_ms.is_finite() {
            hold_ms.max(1.0)
        } else {
            1.0
        };
        let mut s = Schedule::default();
        s.push(0.0, RawKind::key_down(key.clone(), code.clone()));
        if self.mode == Mode::Human {
            let (delay, period) = (self.os.repeat_delay_ms, self.os.repeat_period_ms);
            let mut t = self.rng.lognormal(delay, 0.04, delay * 0.8, delay * 1.3);
            while t < hold {
                let mut k = RawKind::key_down(key.clone(), code.clone());
                if let RawKind::KeyDown { repeat, .. } = &mut k {
                    *repeat = true;
                }
                s.push(t, k);
                t += self
                    .rng
                    .lognormal(period, 0.06, period * 0.76, period * 1.36);
            }
        }
        s.push(hold, RawKind::key_up(key, code));
        s.resolve_keys();
        self.finish(&mut s);
        Ok(s)
    }

    /// Сочетание клавиш: `keys` — модификаторы (`Control`, `Shift`, `Alt`, `Meta`), затем главная
    /// клавиша (`["Control", "a"]`). Нажатие по порядку, главная клавиша, отпускание в обратном
    /// порядке. С `Shift` символ берётся в верхнем регистре раскладки (`Shift+a` -> `A`, `Shift+1`
    /// -> `!`); заглавная главная клавиша без `Shift` добавляет его сама.
    pub fn chord(&mut self, keys: &[&str]) -> Result<Schedule, ActionError> {
        let Some((main, mods)) = keys.split_last() else {
            return Err(ActionError::UnknownKey(String::new()));
        };
        let mut held: Vec<(String, String)> = Vec::new();
        for m in mods {
            match *m {
                "Shift" | "Control" | "Alt" | "Meta" => {
                    held.push(((*m).to_string(), format!("{m}Left")))
                }
                other => return Err(ActionError::UnknownKey(other.to_string())),
            }
        }
        let (mut key, code) = Self::resolve_key(main)?;
        let mut cs = main.chars();
        if let (Some(c), None, true) = (cs.next(), cs.next(), named_key(main).is_none()) {
            let st = stroke_for(c);
            let shifted = held.iter().any(|(k, _)| k == "Shift");
            if st.shift && !shifted {
                held.insert(0, ("Shift".to_string(), "ShiftLeft".to_string()));
            } else if shifted
                && !st.shift
                && !st.code.is_empty()
                && let Some(alt) = (32u8..127)
                    .map(|b| stroke_for(char::from(b)))
                    .find(|x| x.code == st.code && x.shift)
            {
                key = alt.key;
            }
        }
        let human = self.mode == Mode::Human;
        let mut s = Schedule::default();
        let mut t = 0.0;
        for (k, c) in &held {
            s.push(t, RawKind::key_down(k.clone(), c.clone()));
            t += if human {
                self.rng.lognormal(55.0, 0.35, 20.0, 160.0)
            } else {
                self.rng.range(4.0, 12.0)
            };
        }
        s.push(t, RawKind::key_down(key.clone(), code.clone()));
        t += self.hold_ms();
        s.push(t, RawKind::key_up(key, code));
        for (k, c) in held.iter().rev() {
            t += if human {
                self.rng.lognormal(35.0, 0.4, 8.0, 120.0)
            } else {
                self.rng.range(2.0, 8.0)
            };
            s.push(t, RawKind::key_up(k.clone(), c.clone()));
        }
        s.resolve_keys();
        self.finish(&mut s);
        Ok(s)
    }

    /// Прокрутка колесом в точке окна (`dy > 0` — вниз); указатель при этом переходит в `at`
    /// только если сессия ранее вела его туда — движение к `at` строит `move_to`.
    pub fn wheel(&mut self, at: Point, dy: f64) -> Schedule {
        let scroll = plan_scroll(&self.persona, &mut self.rng, at, dy, self.mode);
        // Колесо крутят там, где указатель: сначала подвод к точке, если он был в другом месте.
        let mut s = Schedule::default();
        if at.x.is_finite()
            && at.y.is_finite()
            && (self.pointer.x.round(), self.pointer.y.round()) != (at.x.round(), at.y.round())
        {
            s = plan_move(
                &self.persona,
                &mut self.rng,
                self.pointer,
                at,
                40.0,
                self.mode,
            );
        }
        let gap = match (s.events.is_empty(), self.mode) {
            (true, _) => 0.0,
            (false, Mode::Human) => self.rng.lognormal(120.0, 0.4, 40.0, 400.0),
            (false, Mode::Fast) => self.rng.range(5.0, 20.0),
        };
        s.append(scroll, gap);
        self.finish(&mut s);
        s
    }
}

fn named_key(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "Enter" => ("Enter", "Enter"),
        "Tab" => ("Tab", "Tab"),
        "Backspace" => ("Backspace", "Backspace"),
        "Delete" => ("Delete", "Delete"),
        "Escape" => ("Escape", "Escape"),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft"),
        "ArrowRight" => ("ArrowRight", "ArrowRight"),
        "ArrowUp" => ("ArrowUp", "ArrowUp"),
        "ArrowDown" => ("ArrowDown", "ArrowDown"),
        "Home" => ("Home", "Home"),
        "End" => ("End", "End"),
        "PageUp" => ("PageUp", "PageUp"),
        "PageDown" => ("PageDown", "PageDown"),
        "Insert" => ("Insert", "Insert"),
        "Shift" => ("Shift", "ShiftLeft"),
        "Control" => ("Control", "ControlLeft"),
        "Alt" => ("Alt", "AltLeft"),
        "Meta" => ("Meta", "MetaLeft"),
        "F1" => ("F1", "F1"),
        "F2" => ("F2", "F2"),
        "F3" => ("F3", "F3"),
        "F4" => ("F4", "F4"),
        "F5" => ("F5", "F5"),
        "F6" => ("F6", "F6"),
        "F7" => ("F7", "F7"),
        "F8" => ("F8", "F8"),
        "F9" => ("F9", "F9"),
        "F10" => ("F10", "F10"),
        "F11" => ("F11", "F11"),
        "F12" => ("F12", "F12"),
        _ => return None,
    })
}
