//! `untra mcp --handoff`: окно просмотра для человека. Тот же процесс держит сервер CDP на loopback; его `Backend` —
//! те же страницы, что у MCP (команды идут в очереди потока страницы между заданиями агента). Человек сам проходит
//! проверку сайта; ничего здесь не решает и не обходит (PLAN §8).

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use untra_cdp::{Backend, CdpError, TargetInfo};
use untra_mcp::{Handoff, HandoffLink, PageBackend, PageLink};
use untra_page::{PrintError, PrintParams};
use untra_profile::Profile;

use crate::fullpage::FullPage;

/// Пауза цикла событий страницы после входного события окна просмотра.
const SETTLE: Duration = Duration::from_millis(300);
/// Размер окна кэшируется: его запрос идёт через изолированный мир страницы.
const METRICS_TTL: Duration = Duration::from_secs(5);

/// Общий реестр вкладок: номер MCP ↔ цель CDP (случайный идентификатор, ADR 055; связь — только эта таблица).
/// Вкладка попадает сюда, когда ей нужен человек.
#[derive(Default)]
struct Registry {
    tabs: Mutex<Vec<(u32, String)>>,
    metrics: Mutex<Option<(u32, Instant, Value)>>,
}

impl Registry {
    fn tab_of(&self, target: &str) -> Option<u32> {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(_, id)| id == target).map(|(t, _)| *t)
    }

    fn id_of(&self, tab: u32) -> Option<String> {
        self.tabs.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(t, _)| *t == tab).map(|(_, id)| id.clone())
    }

    /// Идентификатор вкладки; новой выдаётся случайный.
    fn id_or_insert(&self, tab: u32) -> Option<String> {
        let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, id)) = tabs.iter().find(|(t, _)| *t == tab) {
            return Some(id.clone());
        }
        let id = untra_cdp::random_target_id().ok()?;
        tabs.push((tab, id.clone()));
        Some(id)
    }
}

/// `Backend` над страницей сессии MCP.
struct Pages {
    link: PageLink,
    reg: Arc<Registry>,
}

impl Backend for Pages {
    fn targets(&self) -> Vec<TargetInfo> {
        let tabs = self.reg.tabs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        tabs.into_iter().map(|(_, id)| TargetInfo { id, kind: "page".into(), ..Default::default() }).collect()
    }

    fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
        Err("tabs are managed by the MCP session".into())
    }

    fn close_page(&self, _: &str) -> bool {
        false
    }

    /// Вкладки закрывает сеанс MCP, мимо шины окна.
    fn announces_closed_targets(&self) -> bool {
        false
    }

    fn page_command(&self, target: &str, method: &str, params: &Value) -> Result<Value, CdpError> {
        let Some(tab) = self.reg.tab_of(target) else {
            return Err(CdpError::server("No target with given id found"));
        };
        match method {
            "Page.getLayoutMetrics" => {
                // Замок кэша не держим во время команды: закрытие вкладки на потоке сессии чистит кэш.
                let cached = self.reg.metrics.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some((_, _, v)) = cached.filter(|(t, at, _)| *t == tab && at.elapsed() < METRICS_TTL) {
                    return Ok(v);
                }
                let v = crate::tabs::tab_command(&self.link, tab, method, params).map_err(CdpError::server)?;
                *self.reg.metrics.lock().unwrap_or_else(|e| e.into_inner()) = Some((tab, Instant::now(), v.clone()));
                Ok(v)
            }
            "Page.captureScreenshot" | "Input.dispatchMouseEvent" | "Input.dispatchKeyEvent" => {
                crate::tabs::tab_command(&self.link, tab, method, params).map_err(CdpError::server)
            }
            // Остальное окну просмотра не нужно: включение доменов — без действия.
            m if m.ends_with(".enable") || m.ends_with(".disable") => Ok(json!({})),
            m => Err(CdpError::not_found(m)),
        }
    }
}

/// Окно просмотра: ссылка для человека и ожидание «Готово».
pub struct Window {
    gate: Arc<untra_cdp::Handoff>,
    reg: Arc<Registry>,
    addr: SocketAddr,
    persistent: bool,
}

impl Handoff for Window {
    fn open(&self, tab: u32) -> Option<HandoffLink> {
        let id = self.reg.id_or_insert(tab)?;
        let token = self.gate.open(&id).ok()?;
        let host = match self.addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_string(),
            IpAddr::V6(ip) if ip.is_unspecified() => "[::1]".to_string(),
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        Some(HandoffLink { url: format!("http://{host}:{}/handoff/{id}?t={token}", self.addr.port()), target_id: id })
    }

    fn wait(&self, tab: u32, timeout: Duration) -> bool {
        self.reg.id_of(tab).is_some_and(|id| self.gate.wait(&id, timeout))
    }

    fn persistent(&self) -> bool {
        self.persistent
    }
}

/// Параметры окна: порт (0 — любой свободный), адрес (умолчание loopback) и разрешение слушать не только loopback.
pub struct Opts {
    pub port: u16,
    pub bind: IpAddr,
    pub allow_remote: bool,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts { port: 0, bind: IpAddr::from([127, 0, 0, 1]), allow_remote: false }
    }
}

/// Поднимает сервер окна просмотра (не loopback — только с `allow_remote`).
/// Закрытая вкладка (`on_close`) уходит из реестра окна вместе с кэшем метрик: её цель — «No target with given id found».
pub fn start(link: PageLink, on_close: &crate::tabs::OnClose, profile: &Profile, o: Opts, persistent: bool) -> Result<Arc<Window>, String> {
    let (bind, allow_remote) = (SocketAddr::new(o.bind, o.port), o.allow_remote);
    if !bind.ip().is_loopback() && !allow_remote {
        return Err(format!("--handoff-bind {}: not loopback; network access to the window only with --handoff-allow-remote (better an SSH port forward)", bind.ip()));
    }
    let cfg = crate::cdp::config(profile)?;
    let reg = Arc::new(Registry::default());
    on_close.set({
        let reg = reg.clone();
        move |tab| {
            reg.tabs.lock().unwrap_or_else(|e| e.into_inner()).retain(|(t, _)| *t != tab);
            let mut cache = reg.metrics.lock().unwrap_or_else(|e| e.into_inner());
            if cache.as_ref().is_some_and(|(t, ..)| *t == tab) {
                *cache = None;
            }
        }
    });
    let gate = Arc::new(untra_cdp::Handoff::new());
    let backend = Arc::new(Pages { link, reg: reg.clone() });
    let (tx, rx) = std::sync::mpsc::channel();
    let gate2 = gate.clone();
    std::thread::Builder::new()
        .name("untra-handoff".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(rt) => rt,
                Err(e) => return drop(tx.send(Err(e.to_string()))),
            };
            rt.block_on(async {
                match untra_cdp::Server::bind(bind, cfg, backend).await {
                    Ok(server) => {
                        let server = server.with_handoff(gate2);
                        let _ = tx.send(server.local_addr().map_err(|e| e.to_string()));
                        let _ = server.serve().await;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("{bind}: {e}")));
                    }
                }
            });
        })
        .map_err(|e| e.to_string())?;
    let addr = rx.recv().map_err(|_| "the viewer window did not start".to_string())??;
    Ok(Arc::new(Window { gate, reg, addr, persistent }))
}

/// Служебная команда: препятствие, требующее человека, на текущем документе (`null` — нет).
pub const DOCUMENT_OBSTACLE: &str = untra_mcp::DOCUMENT_OBSTACLE;

/// Команда печати сервера MCP (`PageBackend::remote_command`).
pub(crate) const PRINT_TO_PDF: &str = "Page.printToPDF";

/// Параметры инструмента `pdf` (имена `Page.printToPDF`, типы проверил сервер MCP); чего нет — умолчания
/// `Page.printToPDF`. Значения проверяет сама печать.
pub(crate) fn print_params(p: &Value) -> PrintParams {
    let d = PrintParams::default();
    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
    let number = |k: &str, default: f64| p.get(k).and_then(Value::as_f64).unwrap_or(default);
    PrintParams {
        landscape: flag("landscape"),
        print_background: flag("printBackground"),
        scale: number("scale", d.scale),
        paper_width: number("paperWidth", d.paper_width),
        paper_height: number("paperHeight", d.paper_height),
        page_ranges: p.get("pageRanges").and_then(Value::as_str).unwrap_or_default().to_owned(),
        ..d
    }
}

/// Ответ команды печати, как у CDP: `{"data": base64}`; ошибка — текст Chrome.
pub(crate) fn print_reply(out: Result<Vec<u8>, PrintError>) -> Result<Value, String> {
    out.map(|bytes| json!({"data": crate::cdpnet::base64(&bytes)})).map_err(|e| e.to_string())
}

/// Команда окна просмотра на странице (поток страницы). Ввод — те же события страницы, что у `Input.dispatch*`.
pub fn remote(fp: &mut FullPage, method: &str, p: &Value) -> Result<Value, String> {
    use untra_page::{KeyAction, KeyInput, MouseAction, MouseButton, MouseInput, ScreenshotFormat, ScreenshotParams, WheelInput};
    let num = |k: &str| p.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let mods = {
        let m = p.get("modifiers").and_then(Value::as_u64).unwrap_or(0);
        [(1, untra_page::MOD_ALT), (2, untra_page::MOD_CTRL), (4, untra_page::MOD_META), (8, untra_page::MOD_SHIFT)]
            .into_iter()
            .filter(|(bit, _)| m & bit != 0)
            .fold(0, |a, (_, d)| a | d)
    };
    let out = match method {
        // Инструмент `pdf` сервера MCP; окну просмотра команда не проксируется (`Gate::command`).
        PRINT_TO_PDF => return print_reply(fp.print_pdf(print_params(p))),
        "Page.captureScreenshot" => {
            let quality = p.get("quality").and_then(Value::as_u64).map_or(70, |q| q.min(100) as u8);
            let format = if p.get("format").and_then(Value::as_str) == Some("png") { ScreenshotFormat::Png } else { ScreenshotFormat::Jpeg { quality } };
            let bytes = fp.screenshot(ScreenshotParams { format, ..ScreenshotParams::default() }).map_err(|e| format!("screenshot failed: {e:?}"))?;
            return Ok(json!({"data": crate::cdpnet::base64(&bytes)}));
        }
        "Page.getLayoutMetrics" => {
            let m = fp.layout_metrics()?;
            let (w, h) = (m.get("cw").and_then(Value::as_f64), m.get("ch").and_then(Value::as_f64));
            return match (w, h) {
                (Some(w), Some(h)) => Ok(json!({"cssVisualViewport": {"clientWidth": w, "clientHeight": h}})),
                _ => Err("layout metrics unavailable".into()),
            };
        }
        "Input.dispatchMouseEvent" => {
            let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
            let button = match p.get("button").and_then(Value::as_str).unwrap_or("none") {
                "left" => MouseButton::Left,
                "middle" => MouseButton::Middle,
                "right" => MouseButton::Right,
                "back" => MouseButton::Back,
                "forward" => MouseButton::Forward,
                _ => MouseButton::None,
            };
            let action = match ty {
                "mousePressed" => MouseAction::Down,
                "mouseReleased" => MouseAction::Up,
                "mouseMoved" | "mouseWheel" => MouseAction::Move,
                _ => return Err(format!("Unexpected event type '{ty}'")),
            };
            let buttons = p.get("buttons").and_then(Value::as_u64).map_or_else(
                || if action == MouseAction::Down { button.bit() } else { 0 },
                |b| (b & 0x1f) as u16,
            );
            if ty == "mouseWheel" {
                let tick = |d: f64| if d == 0.0 { 0.0 } else { -d.signum() };
                let (dx, dy) = (num("deltaX"), num("deltaY"));
                let input = WheelInput { x: num("x"), y: num("y"), delta_x: dx, delta_y: dy, ticks_x: tick(dx), ticks_y: tick(dy), buttons, modifiers: mods };
                fp.with_page(|pg| pg.dispatch_wheel(&input))?;
            } else {
                let input = MouseInput {
                    action,
                    x: num("x"),
                    y: num("y"),
                    button,
                    buttons,
                    click_count: p.get("clickCount").and_then(Value::as_i64).map_or(0, |c| i32::try_from(c).unwrap_or(0)),
                    modifiers: mods,
                    force: None,
                };
                fp.with_page(|pg| pg.dispatch_mouse(&input))?;
            }
            json!({})
        }
        "Input.dispatchKeyEvent" => {
            let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let text = s("text");
            let action = match p.get("type").and_then(Value::as_str).unwrap_or("") {
                "keyDown" if text.is_empty() => KeyAction::RawKeyDown,
                "keyDown" => KeyAction::KeyDown,
                "rawKeyDown" => KeyAction::RawKeyDown,
                "char" => KeyAction::Char,
                "keyUp" => KeyAction::KeyUp,
                t => return Err(format!("Unexpected event type '{t}'")),
            };
            let input = KeyInput {
                action,
                key: s("key"),
                code: s("code"),
                key_code: p.get("windowsVirtualKeyCode").and_then(Value::as_u64).map_or(0, |k| u32::try_from(k).unwrap_or(0)),
                text,
                location: 0,
                repeat: p.get("autoRepeat").and_then(Value::as_bool).unwrap_or(false),
                modifiers: mods,
                commands: Vec::new(),
            };
            fp.with_page(|pg| pg.dispatch_key(&input))?;
            json!({})
        }
        m => return Err(format!("{m} is not supported by the handoff window")),
    };
    // Как после ввода агента: цикл событий страницы, затем навигация, которую запросил ввод (отправка формы, ссылка).
    fp.pump(SETTLE);
    if let Some(nav) = fp.take_navigation().filter(|n| n.disposition == untra_page::NavigationDisposition::CurrentTab) {
        fp.follow_input(&nav, SETTLE)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_ids_are_random_and_resolve_through_the_table() {
        let reg = Registry::default();
        let (a, b) = (reg.id_or_insert(1).unwrap(), reg.id_or_insert(2).unwrap());
        assert_ne!(a, b);
        assert_eq!(reg.id_or_insert(1).as_deref(), Some(a.as_str()));
        assert_eq!((reg.tab_of(&a), reg.tab_of(&b), reg.id_of(2)), (Some(1), Some(2), Some(b.clone())));
        assert_eq!(reg.tab_of("zz"), None);
        // Прежняя схема «5A17…<номер вкладки>» не открывает вкладку.
        assert_eq!(reg.tab_of(&format!("{:032X}", 0x5A17_0000_0000_0000u128 << 64 | 1u128)), None);
        assert!(a.len() == 32 && !a.starts_with("5A17"));
    }
}
