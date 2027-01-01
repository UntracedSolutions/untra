pub const MOD_ALT: u8 = 1;
pub const MOD_CTRL: u8 = 2;
pub const MOD_META: u8 = 4;
pub const MOD_SHIFT: u8 = 8;

/// Маска `buttons` для кнопки мыши.
pub fn button_mask(b: Button) -> u8 {
    match b {
        Button::Left => 1,
        Button::Right => 2,
        Button::Middle => 4,
    }
}

fn modifier_bit(code: &str) -> u8 {
    match code {
        "ShiftLeft" | "ShiftRight" => MOD_SHIFT,
        "ControlLeft" | "ControlRight" => MOD_CTRL,
        "AltLeft" | "AltRight" => MOD_ALT,
        "MetaLeft" | "MetaRight" => MOD_META,
        _ => 0,
    }
}

fn location_of(code: &str) -> u8 {
    if modifier_bit(code) != 0 {
        if code.ends_with("Right") { 2 } else { 1 }
    } else if code.starts_with("Numpad") {
        3
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RawKind {
    /// `buttons` — маска нажатых кнопок (1 — левая, 2 — правая, 4 — средняя), как у CDP.
    MouseMove { x: i32, y: i32, buttons: u8 },
    MouseDown {
        x: i32,
        y: i32,
        button: Button,
        click_count: u32,
    },
    MouseUp {
        x: i32,
        y: i32,
        button: Button,
        click_count: u32,
    },
    /// `dy > 0` — вниз (как `deltaY`).
    Wheel { x: i32, y: i32, dx: f64, dy: f64 },
    /// `modifiers` — маска как у CDP (`MOD_*`) на момент события, включая саму клавишу-модификатор
    /// у `keydown`; `location`: 0 — обычная, 1 — левая, 2 — правая, 3 — цифровая; `repeat` — автоповтор.
    KeyDown {
        key: String,
        code: String,
        location: u8,
        modifiers: u8,
        repeat: bool,
    },
    /// Поля как у `KeyDown`; у модификатора его бит уже снят.
    KeyUp {
        key: String,
        code: String,
        location: u8,
        modifiers: u8,
    },
}

/// Сырое событие устройства; `t_ms` — от начала расписания.
#[derive(Clone, Debug, PartialEq)]
pub struct RawEvent {
    pub t_ms: f64,
    pub kind: RawKind,
}

/// Упорядоченный по времени (неубывающему) список событий.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schedule {
    pub events: Vec<RawEvent>,
}

impl Schedule {
    pub fn duration_ms(&self) -> f64 {
        self.events.last().map_or(0.0, |e| e.t_ms)
    }

    /// Расписание, продолжающее это через `gap_ms` после последнего события.
    pub fn append(&mut self, mut other: Schedule, gap_ms: f64) {
        let dt = self.duration_ms() + gap_ms.max(0.0);
        for e in &mut other.events {
            e.t_ms += dt;
        }
        self.events.extend(other.events);
    }

    /// Часть до момента `t_ms` включительно — для замкнутого контура: цель сдвинулась,
    /// вызывающий исполняет голову и строит новое расписание от последней позиции.
    pub fn head(&self, t_ms: f64) -> Schedule {
        Schedule {
            events: self
                .events
                .iter()
                .take_while(|e| e.t_ms <= t_ms)
                .cloned()
                .collect(),
        }
    }

    /// Последняя позиция указателя в расписании, если она есть.
    pub fn last_pointer(&self) -> Option<(i32, i32)> {
        self.events.iter().rev().find_map(|e| match e.kind {
            RawKind::MouseMove { x, y, .. }
            | RawKind::MouseDown { x, y, .. }
            | RawKind::MouseUp { x, y, .. }
            | RawKind::Wheel { x, y, .. } => Some((x, y)),
            _ => None,
        })
    }

    /// Ограничивает все `MouseMove` окном `[0, w-1] x [0, h-1]` (в Chrome указатель внутри окна
    /// недостижим вне него); подряд идущие совпавшие после этого точки отбрасываются.
    pub fn clamp_moves(&mut self, width: i32, height: i32) {
        let (mx, my) = ((width - 1).max(0), (height - 1).max(0));
        let mut last: Option<(i32, i32)> = None;
        self.events.retain_mut(|e| match &mut e.kind {
            RawKind::MouseMove { x, y, .. } => {
                *x = (*x).clamp(0, mx);
                *y = (*y).clamp(0, my);
                let keep = last != Some((*x, *y));
                last = Some((*x, *y));
                keep
            }
            RawKind::MouseDown { x, y, .. } | RawKind::MouseUp { x, y, .. } => {
                last = Some((*x, *y));
                true
            }
            _ => true,
        });
    }

    /// Проставляет `location` и `modifiers` у клавиш по состоянию удерживаемых модификаторов
    /// (расписание уже отсортировано).
    pub(crate) fn resolve_keys(&mut self) {
        let mut held: Vec<String> = Vec::new();
        let state = |held: &[String]| held.iter().fold(0, |m, c| m | modifier_bit(c));
        for e in &mut self.events {
            match &mut e.kind {
                RawKind::KeyDown {
                    code,
                    location,
                    modifiers,
                    ..
                } => {
                    if modifier_bit(code) != 0 && !held.contains(code) {
                        held.push(code.clone());
                    }
                    *location = location_of(code);
                    *modifiers = state(&held);
                }
                RawKind::KeyUp {
                    code,
                    location,
                    modifiers,
                    ..
                } => {
                    held.retain(|c| c != code);
                    *location = location_of(code);
                    *modifiers = state(&held);
                }
                _ => {}
            }
        }
    }

    pub(crate) fn push(&mut self, t_ms: f64, kind: RawKind) {
        self.events.push(RawEvent { t_ms, kind });
    }

    /// Устойчивая сортировка по времени (при равных — порядок вставки).
    pub(crate) fn sort(&mut self) {
        self.events.sort_by(|a, b| a.t_ms.total_cmp(&b.t_ms));
    }
}

impl RawKind {
    pub(crate) fn key_down(key: String, code: String) -> RawKind {
        RawKind::KeyDown {
            key,
            code,
            location: 0,
            modifiers: 0,
            repeat: false,
        }
    }

    pub(crate) fn key_up(key: String, code: String) -> RawKind {
        RawKind::KeyUp {
            key,
            code,
            location: 0,
            modifiers: 0,
        }
    }
}
