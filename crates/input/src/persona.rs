use crate::rng::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Mouse,
    Trackpad,
}

/// `Human` — полная модель; `Fast` — та же цепочка с минимальными правдоподобными задержками.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Human,
    Fast,
}

/// Значения ОС и устройства из профиля (ADR 015 п. 6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Environment {
    pub device: Device,
    /// Частота опроса указателя, Гц (60..=1000).
    pub poll_hz: f64,
    /// Шаг одного тика колеса, px.
    pub wheel_step_px: f64,
    /// Интервал двойного клика, мс.
    pub double_click_interval_ms: f64,
}

impl Default for Environment {
    fn default() -> Self {
        Environment {
            device: Device::Mouse,
            poll_hz: 125.0,
            wheel_step_px: 100.0,
            double_click_interval_ms: 500.0,
        }
    }
}

impl Environment {
    /// Значения из профиля: устройство, частота опроса, интервал двойного щелчка и шаг колеса.
    /// Поля `input.*` обязательны (схема 4), умолчаний для них здесь нет.
    pub fn from_profile(profile: &untra_profile::Profile) -> Environment {
        use untra_profile::types::PointerDevice;
        let i = &profile.input;
        Environment {
            device: match i.pointer_device {
                PointerDevice::Trackpad => Device::Trackpad,
                PointerDevice::Mouse => Device::Mouse,
            },
            poll_hz: f64::from(i.poll_hz).clamp(60.0, 1000.0),
            wheel_step_px: if i.wheel_delta_px > 0 {
                f64::from(i.wheel_delta_px)
            } else {
                Environment::default().wheel_step_px
            },
            double_click_interval_ms: f64::from(i.double_click_interval_ms),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Platform {
    #[default]
    Windows,
    Linux,
}

/// Настройки ввода ОС из профиля: видимое сайту значение берётся отсюда, не из констант.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputSettings {
    pub platform: Platform,
    /// Допуск двойного щелчка по каждой оси от первого нажатия, px (Windows: прямоугольник 4x4
    /// по центру, т. е. 2).
    pub double_click_radius_px: i32,
    /// Задержка автоповтора клавиши и его период, мс.
    pub repeat_delay_ms: f64,
    pub repeat_period_ms: f64,
}

impl InputSettings {
    pub fn for_platform(platform: Platform) -> InputSettings {
        InputSettings {
            platform,
            double_click_radius_px: match platform {
                Platform::Linux => 5,
                Platform::Windows => 2,
            },
            repeat_delay_ms: 500.0,
            repeat_period_ms: 33.0,
        }
    }
}

impl InputSettings {
    /// Платформа — из `meta.os`, автоповтор — из `input.key_repeat_*`; допуск двойного щелчка по оси —
    /// половина `input.double_click_radius_px` (как `synthetic_mouse_driver.cc:193`).
    pub fn from_profile(profile: &untra_profile::Profile) -> InputSettings {
        use untra_profile::types::OsFamily;
        let platform = match profile.meta.os.family {
            OsFamily::Windows => Platform::Windows,
            OsFamily::Linux => Platform::Linux,
        };
        let mut s = InputSettings::for_platform(platform);
        s.double_click_radius_px = i32::try_from(profile.input.double_click_radius_px / 2).unwrap_or(i32::MAX);
        if profile.input.key_repeat_delay_ms > 0 {
            s.repeat_delay_ms = f64::from(profile.input.key_repeat_delay_ms);
        }
        if profile.input.key_repeat_interval_ms > 0 {
            s.repeat_period_ms = f64::from(profile.input.key_repeat_interval_ms);
        }
        s
    }
}

impl Default for InputSettings {
    fn default() -> Self {
        InputSettings::for_platform(Platform::Windows)
    }
}

/// Манера пользователя: создаётся один раз из зерна сессии и неизменна.
#[derive(Clone, Debug, PartialEq)]
pub struct Persona {
    pub env: Environment,
    /// Закон Фиттса: MT = a + b * log2(D/W + 1), мс.
    pub fitts_a_ms: f64,
    pub fitts_b_ms: f64,
    /// Кривизна пути (доля дистанции).
    pub curvature: f64,
    /// Амплитуда дрожания, px.
    pub tremor_px: f64,
    /// Показатель асимметрии колокола скорости (< 1 — пик раньше середины).
    pub skew: f64,
    /// Вероятность перелёта на длинном движении.
    pub overshoot_prob: f64,
    /// Смещение точки клика от центра (доли ширины и высоты).
    pub click_bias: (f64, f64),
    /// Разброс точки клика (доля размера цели).
    pub click_spread: f64,
    pub dwell_median_ms: f64,
    pub hold_median_ms: f64,
    /// Медианный интервал между нажатиями, мс.
    pub key_interval_median_ms: f64,
    pub key_hold_median_ms: f64,
    pub typo_rate: f64,
    /// Тиков колеса в серии.
    pub wheel_burst: (usize, usize),
    pub wheel_tick_median_ms: f64,
    pub read_pause_median_ms: f64,
    /// Постоянная времени инерции трекпада, мс.
    pub inertia_tau_ms: f64,
}

impl Persona {
    pub fn generate(rng: &mut Rng, env: Environment) -> Persona {
        let cpm = rng.range(crate::bounds::TYPING_CPM.0, crate::bounds::TYPING_CPM.1);
        let speed = rng.lognormal(1.0, 0.18, 0.7, 1.5);
        Persona {
            env,
            fitts_a_ms: rng.range(60.0, 180.0) / speed,
            fitts_b_ms: rng.range(90.0, 170.0) / speed,
            curvature: rng.range(0.02, 0.10),
            tremor_px: rng.range(0.15, 0.6),
            skew: rng.range(0.78, 0.95),
            overshoot_prob: rng.range(0.0, 0.5),
            click_bias: (rng.range(-0.12, 0.04), rng.range(-0.06, 0.08)),
            click_spread: rng.range(0.12, 0.2),
            dwell_median_ms: rng.range(90.0, 220.0),
            hold_median_ms: rng.range(70.0, 120.0),
            key_interval_median_ms: 60_000.0 / cpm,
            key_hold_median_ms: rng.range(60.0, 105.0),
            typo_rate: rng.range(0.015, 0.04),
            wheel_burst: (2, 3 + rng.below(4)),
            wheel_tick_median_ms: rng.range(25.0, 60.0),
            read_pause_median_ms: rng.range(500.0, 1200.0),
            inertia_tau_ms: rng.range(180.0, 350.0),
        }
    }

    pub fn from_seed(seed: u64, env: Environment) -> Persona {
        Persona::generate(&mut Rng::new(seed), env)
    }
}

#[cfg(test)]
mod settings_tests {
    use super::{InputSettings, Platform};

    /// Допуск двойного щелчка берётся из профиля (половина `input.double_click_radius_px`), а не из правила платформы.
    #[test]
    fn linux_profile_double_click_tolerance_comes_from_profile() {
        let p = untra_profile::load(include_str!(
            "../../profile/examples/linux-x64-cft157-ref.json"
        ))
        .expect("профиль Linux");
        let s = InputSettings::from_profile(&p);
        assert_eq!(s.platform, Platform::Linux);
        assert_eq!(
            i64::from(s.double_click_radius_px),
            i64::from(p.input.double_click_radius_px / 2)
        );
    }
}
