//! Эмуляция DevTools (CDP `Emulation.*`, ADR 059): состояние переопределений страницы и
//! вычисление экрана под `setDeviceMetricsOverride` (Blink `ScreenMetricsEmulator::Apply`).
//! Исходное — профиль (окно и экран эталона); переопределённое уходит в `untra-dom`
//! ([`untra_dom::set_emulation`]).

use untra_profile::Profile;
use untra_profile::types::{ColorGamut, ColorScheme, Contrast, Orientation, Screen};

/// Предел размеров (Chrome `EmulationHandler`: `max_size`).
const MAX_SIZE: i32 = 10_000_000;
/// Предел масштаба (Chrome `EmulationHandler`: `max_scale`).
const MAX_SCALE: f64 = 10.0;
/// Предел числа касаний (Blink `WebTouchEvent::kTouchesLengthCap`).
const MAX_TOUCH_POINTS: i32 = 16;

/// Параметры `Emulation.setDeviceMetricsOverride`, видимые странице. `dontSetVisibleSize`
/// меняет только вид браузера, не страницу; признаки дисплея, позы, полос прокрутки и
/// `viewport` области — не поддержаны (ADR 059).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceMetrics {
    /// Ширина и высота окна просмотра, CSS px; 0 — исходная (профиль) с делением на `scale`.
    pub width: i32,
    pub height: i32,
    /// Плотность пикселей; 0 — из профиля.
    pub device_scale_factor: f64,
    /// Мобильная эмуляция: окно — размер окна просмотра в (0, 0), экран — то же, если не задан.
    pub mobile: bool,
    /// Масштаб (по умолчанию 1): делитель исходного размера при `width`/`height` = 0.
    pub scale: Option<f64>,
    /// Размер экрана; пусто (не задан или 0) — экран профиля.
    pub screen_width: Option<i32>,
    pub screen_height: Option<i32>,
    /// Положение окна на экране (`screenX`/`screenY`).
    pub position_x: Option<i32>,
    pub position_y: Option<i32>,
    /// Ориентация экрана; `None` — из профиля.
    pub screen_orientation: Option<Orientation>,
}

impl DeviceMetrics {
    /// Проверка параметров, как у Chrome до применения (`EmulationHandler`); текст ошибки —
    /// для ответа CDP `InvalidParams`.
    pub fn validate(&self) -> Result<(), String> {
        let (sw, sh) = (self.screen_width.unwrap_or(0), self.screen_height.unwrap_or(0));
        if !(0..=MAX_SIZE).contains(&sw) || !(0..=MAX_SIZE).contains(&sh) {
            return Err(format!("Screen width and height values must be positive, not greater than {MAX_SIZE}"));
        }
        let (x, y) = (self.position_x.unwrap_or(0), self.position_y.unwrap_or(0));
        if x < 0 || y < 0 || x > sw || y > sh {
            return Err("View position should be on the screen".into());
        }
        if !(0..=MAX_SIZE).contains(&self.width) || !(0..=MAX_SIZE).contains(&self.height) {
            return Err(format!("Width and height values must be positive, not greater than {MAX_SIZE}"));
        }
        if self.device_scale_factor.is_nan() || self.device_scale_factor < 0.0 {
            return Err("deviceScaleFactor must be non-negative".into());
        }
        let scale = self.scale.unwrap_or(1.0);
        if scale.is_nan() || scale <= 0.0 || scale > MAX_SCALE {
            return Err(format!("scale must be positive, not greater than {MAX_SCALE}"));
        }
        if self.screen_orientation.as_ref().is_some_and(|o| o.angle >= 360) {
            return Err("Screen orientation angle must be non-negative, less than 360".into());
        }
        Ok(())
    }

    /// Экран и окно под переопределением из исходных `orig` (Blink
    /// `ScreenMetricsEmulator::Apply`). Начало прямоугольника экрана в профиле не записано —
    /// (0, 0), основной дисплей; доступная область под эмуляцией — весь экран, как у Blink.
    pub fn apply(&self, orig: &Screen) -> Screen {
        let ow = &orig.window;
        let scale = self.scale.unwrap_or(1.0) as f32;
        let side = |v: i32, o: u32| match u32::try_from(v) {
            Ok(v) if v > 0 => v,
            // `base::ClampRound(size / scale)`.
            _ => (o as f32 / scale).round().clamp(0.0, u32::MAX as f32) as u32,
        };
        let widget = (side(self.width, ow.inner_width), side(self.height, ow.inner_height));
        let window = if self.mobile { widget } else { (ow.outer_width, ow.outer_height) };
        let pos = match (self.position_x, self.position_y) {
            (Some(x), Some(y)) => Some((x, y)),
            _ => None,
        };
        let window_pos = pos.unwrap_or(if self.mobile { (0, 0) } else { (ow.screen_x, ow.screen_y) });
        let (sw, sh) = (self.screen_width.unwrap_or(0), self.screen_height.unwrap_or(0));
        let (origin, size) = if sw > 0 && sh > 0 {
            ((0, 0), (sw as u32, sh as u32))
        } else if self.mobile {
            (pos.unwrap_or((0, 0)), widget)
        } else {
            ((0, 0), (orig.width, orig.height))
        };
        let dpr = if self.device_scale_factor > 0.0 {
            // `DeviceEmulationParams::device_scale_factor` — `float`.
            f64::from(self.device_scale_factor as f32)
        } else {
            orig.device_pixel_ratio
        };
        Screen {
            width: size.0,
            height: size.1,
            avail_width: size.0,
            avail_height: size.1,
            avail_left: origin.0,
            avail_top: origin.1,
            color_depth: orig.color_depth,
            device_pixel_ratio: dpr,
            refresh_rate: orig.refresh_rate,
            scrollbar_thickness: orig.scrollbar_thickness,
            orientation: self.screen_orientation.clone().unwrap_or_else(|| orig.orientation.clone()),
            window: untra_profile::types::Window {
                outer_width: window.0,
                outer_height: window.1,
                inner_width: widget.0,
                inner_height: widget.1,
                screen_x: window_pos.0,
                screen_y: window_pos.1,
            },
        }
    }
}

/// Переопределения DevTools страницы. Навигация создаёт новую [`crate::Page`]: состояние
/// переносится через [`crate::LoadOptions::emulation`] и действует с первого скрипта.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Emulation {
    /// `setDeviceMetricsOverride` (до `clearDeviceMetricsOverride`).
    pub device_metrics: Option<DeviceMetrics>,
    /// `setEmulatedMedia`: тип носителя, пусто — без переопределения.
    pub media_type: String,
    /// `setEmulatedMedia`: признаки (имя, значение) в порядке запроса.
    pub media_features: Vec<(String, String)>,
    /// `setFocusEmulationEnabled`.
    pub focus: bool,
    /// `setTouchEmulationEnabled`: `Some(maxTouchPoints)` — включена.
    pub touch_points: Option<u32>,
    /// `setScriptExecutionDisabled`: скрипты страницы выключены.
    pub script_disabled: bool,
    /// `setGeolocationOverride` (до `clearGeolocationOverride`).
    pub geolocation: Option<untra_dom::GeolocationOverride>,
    /// `setTimezoneOverride`: ID пояса; `None` — пояс профиля.
    pub timezone: Option<String>,
    /// `setUserAgentOverride` (ADR 161); `None` — значения профиля.
    pub agent: Option<std::sync::Arc<untra_profile::agent::AgentOverride>>,
}

impl Emulation {
    /// Без переопределений (`const` для [`crate::LoadOptions::DEFAULT`]).
    pub const NONE: Emulation = Emulation {
        device_metrics: None,
        media_type: String::new(),
        media_features: Vec::new(),
        focus: false,
        touch_points: None,
        script_disabled: false,
        geolocation: None,
        timezone: None,
        agent: None,
    };

    /// Переопределения для `untra-dom`; без профиля экрана нет (члены — заглушки).
    pub(crate) fn to_dom(&self, profile: Option<&Profile>) -> untra_dom::Emulation {
        let mut media = untra_dom::MediaOverrides::default();
        for (name, value) in &self.media_features {
            apply_feature(&mut media, name, value);
        }
        untra_dom::Emulation {
            screen: profile.zip(self.device_metrics.as_ref()).map(|(p, m)| m.apply(&p.screen)),
            touch_points: self.touch_points,
            media_type: Some(self.media_type.clone()).filter(|t| !t.is_empty()),
            media,
            scripts_disabled: self.script_disabled,
        }
    }
}

impl crate::Page {
    /// CDP `Emulation.setUserAgentOverride` и `Network.setUserAgentOverride`: `navigator` и `userAgentData` всех окон
    /// страницы — сразу, новых выделенных воркеров — с запуска. Запросы ставит загрузчик отладчика. Переживает навигации
    /// (через [`crate::LoadOptions::emulation`]).
    pub fn set_agent_override(&mut self, agent: Option<std::sync::Arc<untra_profile::agent::AgentOverride>>) {
        self.emulation.agent = agent.clone();
        untra_dom::set_agent(agent);
    }

    /// CDP `Emulation.setScriptExecutionDisabled` (Blink `DevToolsEmulator::SetScriptExecutionDisabled`):
    /// скрипты страницы и её кадров не исполняются — скрипты разметки, обработчики из атрибутов,
    /// URL `javascript:` ([`untra_dom::scripting_enabled`]); разборщик считает сценарии
    /// выключенными (`noscript` — разметка). CDP `Runtime.evaluate` исполняется. Переживает
    /// навигации (через [`crate::LoadOptions::emulation`]).
    pub fn set_script_execution_disabled(&mut self, disabled: bool) {
        self.emulation.script_disabled = disabled;
        self.apply_emulation();
    }

    /// CDP `Emulation.setGeolocationOverride` и `clearGeolocationOverride` (`None`): координаты
    /// `navigator.geolocation` вместо профиля у всех кадров. Каждый вызов — новое значение, и прежнее тоже:
    /// ждущий запрос получает ошибку 2, `watchPosition` — затем и новые координаты (Chrome
    /// `GeolocationImpl::SetOverride`). Годность координат проверяет вызывающий
    /// ([`untra_dom::GeolocationFix::is_valid`]). Переживает навигации (через
    /// [`crate::LoadOptions::emulation`]).
    pub fn set_geolocation_override(&mut self, geolocation: Option<untra_dom::GeolocationOverride>) {
        self.emulation.geolocation = geolocation;
        self.with_scope(|scope, window| {
            let cx = untra_js_core::glue::cx(scope);
            let w = window.get(cx);
            untra_dom::set_geolocation_override(cx, Some(w), geolocation);
        });
    }

    /// CDP `Emulation.setTimezoneOverride` (`None` — снять): пояс `Date` и `Intl` страницы, её кадров
    /// и воркеров вместо пояса профиля. Открытый документ видит его сразу, воркер — следующей задачей
    /// (Blink `TimeZoneController::SetIcuTimeZoneAndNotifyV8`); другие страницы — никогда. Ошибка — ICU
    /// пояса не знает, прежний остаётся. Переживает навигации (через [`crate::LoadOptions::emulation`]).
    pub fn set_timezone_override(&mut self, timezone: Option<&str>) -> Result<(), String> {
        let group = self.time_zone.clone();
        self.with_scope(|scope, _| group.set(untra_js_core::glue::cx(scope), timezone))?;
        self.emulation.timezone = self.time_zone.zone_override();
        Ok(())
    }
}

/// Проверка `maxTouchPoints` `setTouchEmulationEnabled` (по умолчанию 1), как у Chrome.
pub(crate) fn touch_points(max: Option<i32>) -> Result<u32, String> {
    let n = max.unwrap_or(1);
    if !(1..=MAX_TOUCH_POINTS).contains(&n) {
        return Err(format!("Touch points must be between 1 and {MAX_TOUCH_POINTS}"));
    }
    Ok(n as u32)
}

/// Blink `MediaFeatureOverrides::SetOverride`: значение — ключевое слово признака (CSS,
/// без учёта регистра ASCII); иное или пусто — переопределения нет. Прочие признаки не
/// переопределяются.
fn apply_feature(m: &mut untra_dom::MediaOverrides, name: &str, value: &str) {
    let v = value.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')).to_ascii_lowercase();
    let reduce = |v: &str| match v {
        "reduce" => Some(true),
        "no-preference" => Some(false),
        _ => None,
    };
    match name {
        "prefers-color-scheme" => {
            m.color_scheme = match v.as_str() {
                "light" => Some(ColorScheme::Light),
                "dark" => Some(ColorScheme::Dark),
                _ => None,
            }
        }
        "prefers-contrast" => {
            m.contrast = match v.as_str() {
                "no-preference" => Some(Contrast::NoPreference),
                "more" => Some(Contrast::More),
                "less" => Some(Contrast::Less),
                "custom" => Some(Contrast::Custom),
                _ => None,
            }
        }
        "prefers-reduced-motion" => m.reduced_motion = reduce(&v),
        "prefers-reduced-data" => m.reduced_data = reduce(&v),
        "prefers-reduced-transparency" => m.reduced_transparency = reduce(&v),
        "forced-colors" => {
            m.forced_colors = match v.as_str() {
                "active" => Some(true),
                "none" => Some(false),
                _ => None,
            }
        }
        "color-gamut" => {
            m.color_gamut = match v.as_str() {
                "srgb" => Some(ColorGamut::Srgb),
                "p3" => Some(ColorGamut::P3),
                "rec2020" => Some(ColorGamut::Rec2020),
                _ => None,
            }
        }
        _ => {}
    }
}
