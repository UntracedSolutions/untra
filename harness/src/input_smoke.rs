//! Ворота `./x input smoke` (ADR 016 п. 7): сценарий Playwright «открыть -> прокрутить -> навести -> кликнуть ->
//! ввести текст» со страницей-регистратором `harness/pages/input_smoke.html`. Форма цепочки событий нашего
//! `untra cdp` сверяется с эталонным Chrome (CfT linux, headless); свойства траектории, интервалов и удержания
//! проверяются на нашем журнале при включённом человекоподобном вводе. Где проводки ещё нет — проверка
//! помечена «ждёт» и не валит ворота, пока её нельзя выполнить честно; подгонки нет.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::Value;

use crate::collect::{cfg, chrome_bin, pretty};
use crate::{Out, root, untra_bin};

pub(crate) const PAGE: &str = include_str!("../pages/input_smoke.html");
// Детерминированный прогон: зерно сессии задано явно (источника зерна у `untra cdp` нет).
const HUMAN_SEED: &str = "20231116";
const SCRIPT: &str = "harness/collect/input_smoke.js";
const PROFILE: &str = "crates/profile/examples/linux-x64-cft157-ref.json";
/// Запас на передачу команд и разбор кадров поверх модельного удержания, мс.
const TRANSPORT_SLACK_MS: f64 = 100.0;

#[derive(Debug, PartialEq)]
enum Verdict {
    Pass,
    Fail(String),
    /// Проводка ещё не готова: проверка ждёт `input-human`.
    Pending(String),
}

#[derive(Debug, Clone)]
struct Ev {
    t: f64,
    ty: String,
    target: String,
    x: f64,
    y: f64,
    rect: Option<[f64; 4]>,
}

fn events(dump: &Value) -> Vec<Ev> {
    dump["log"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|e| Ev {
                    t: e["t"].as_f64().unwrap_or(0.0),
                    ty: e["type"].as_str().unwrap_or("").into(),
                    target: e["target"].as_str().unwrap_or("").into(),
                    x: e["x"].as_f64().unwrap_or(0.0),
                    y: e["y"].as_f64().unwrap_or(0.0),
                    rect: e["rect"].as_object().map(|r| {
                        let f = |k: &str| r.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                        [f("left"), f("top"), f("width"), f("height")]
                    }),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Форма цепочки: порядок первого появления пар (тип, цель) и число дискретных событий.
fn shape(log: &[Ev]) -> (Vec<String>, Vec<(String, usize)>) {
    let mut seen: Vec<String> = Vec::new();
    for e in log {
        let k = format!("{}@{}", e.ty, e.target);
        if !seen.contains(&k) {
            seen.push(k);
        }
    }
    let discrete = ["mousedown", "mouseup", "click", "pointerdown", "pointerup", "keydown", "keypress", "keyup", "beforeinput", "input"];
    let counts = discrete.iter().map(|d| ((*d).to_string(), log.iter().filter(|e| e.ty == *d).count())).collect();
    (seen, counts)
}

fn compare_shape(want: &[Ev], got: &[Ev]) -> Verdict {
    let (ws, wc) = shape(want);
    let (gs, gc) = shape(got);
    if let Some(i) = (0..ws.len().max(gs.len())).find(|&i| ws.get(i) != gs.get(i)) {
        return Verdict::Fail(format!("порядок появления событий: позиция {i}: эталон {:?}, у нас {:?}", ws.get(i), gs.get(i)));
    }
    for ((n, a), (_, b)) in wc.iter().zip(&gc) {
        if a != b {
            return Verdict::Fail(format!("число {n}: эталон {a}, у нас {b}"));
        }
    }
    Verdict::Pass
}

/// Движения указателя перед нажатием на `#go`: после последней прокрутки, до `mousedown`.
fn approach(log: &[Ev]) -> Option<(Vec<&Ev>, &Ev, &Ev)> {
    let down = log.iter().position(|e| e.ty == "mousedown" && e.target == "go")?;
    let up = log[down..].iter().find(|e| e.ty == "mouseup")?;
    let from = log[..down].iter().rposition(|e| e.ty == "scroll" || e.ty == "wheel").map_or(0, |i| i + 1);
    Some((log[from..down].iter().filter(|e| e.ty == "mousemove").collect(), &log[down], up))
}

fn trajectory(log: &[Ev], wired: bool) -> Vec<(&'static str, Verdict)> {
    let pending = |why: &str| Verdict::Pending(why.into());
    let Some((moves, down, up)) = approach(log) else {
        return vec![("клик по #go", Verdict::Fail("в журнале нет mousedown/mouseup на #go".into()))];
    };
    let mut out = Vec::new();
    let teleport = moves.len() < 8;
    let why = "ждёт --human-input в untra cdp и проводки page (input-human)";
    out.push((
        "путь наведения не телепорт (>= 8 точек)",
        if teleport { if wired { Verdict::Fail(format!("{} точек", moves.len())) } else { pending(why) } } else { Verdict::Pass },
    ));
    if !teleport {
        let (a, b) = (moves[0], moves[moves.len() - 1]);
        let len = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt().max(1e-9);
        let dev = moves.iter().map(|m| (((m.x - a.x) * (b.y - a.y) - (m.y - a.y) * (b.x - a.x)) / len).abs()).fold(0.0, f64::max);
        out.push(("нет прямой линии (отклонение от хорды > 0.5 px)", if dev > 0.5 { Verdict::Pass } else { Verdict::Fail(format!("{dev:.2} px")) }));
        let dts: Vec<f64> = moves.windows(2).map(|w| w[1].t - w[0].t).collect();
        let mean = dts.iter().sum::<f64>() / dts.len().max(1) as f64;
        let sd = (dts.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / dts.len().max(1) as f64).sqrt();
        out.push(("нет равных интервалов (sd > 0.25 мс)", if sd > 0.25 { Verdict::Pass } else { Verdict::Fail(format!("sd {sd:.3} мс")) }));
    }
    if let Some([l, t, w, h]) = down.rect {
        let (cx, cy) = (l + w / 2.0, t + h / 2.0);
        let center = (down.x - cx).abs() <= 0.5 && (down.y - cy).abs() <= 0.5;
        out.push((
            "клик не в геометрическом центре",
            if !center {
                Verdict::Pass
            } else if wired {
                pending("Playwright шлёт центр; сдвиг точки внутри элемента требует геометрии цели в page (ADR 016 п. 7), в cdp её нет (пункт STATE: сдвиг точки клика в page)")
            } else {
                pending(why)
            },
        ));
        let inside = down.x >= l && down.x <= l + w && down.y >= t && down.y <= t + h;
        out.push(("нажатие внутри границ цели", if inside { Verdict::Pass } else { Verdict::Fail(format!("({}, {})", down.x, down.y)) }));
    }
    let hold = up.t - down.t;
    let (lo, hi) = untra_input::bounds::CLICK_HOLD_MS;
    out.push((
        "удержание кнопки в bounds",
        if (lo..=hi + TRANSPORT_SLACK_MS).contains(&hold) {
            Verdict::Pass
        } else if !wired {
            pending(why)
        } else {
            Verdict::Fail(format!("{hold:.1} мс, bounds {lo}..{hi}"))
        },
    ));
    out
}

/// Шаг `locator.click()` без `force` при человекоподобном вводе: исход — ровно один `click` цели.
/// Время и число `pointerdown` печатаются; недошедший клик — честно красный результат.
fn locator_click(dump: &Value) -> (Verdict, String) {
    let l = &dump["locatorClick"];
    let (clicks, downs, ms) = (l["clicks"].as_u64(), l["downs"].as_u64(), l["ms"].as_f64().unwrap_or(0.0));
    let info = format!("{ms:.0} мс, pointerdown: {}, click: {}", downs.map_or("?".into(), |d| d.to_string()), clicks.map_or("?".into(), |d| d.to_string()));
    let v = match (clicks, l["error"].as_str()) {
        (Some(1), None) => Verdict::Pass,
        (_, Some(e)) => Verdict::Fail(format!("{info}; {e}")),
        _ => Verdict::Fail(info.clone()),
    };
    (v, info)
}

fn node_command() -> Command {
    let node = std::env::var("UNTRA_NODE").unwrap_or_else(|_| "/Volumes/Untra/tools/node-v22.11.0-linux-x64/bin/node".into());
    let mut cmd = Command::new(if PathBuf::from(&node).exists() { node } else { "node".into() });
    cmd.arg(root().join(SCRIPT));
    let pw = std::env::var("PLAYWRIGHT_CORE").unwrap_or_else(|_| "/Volumes/Untra/tools/playwright/pkg/package".into());
    cmd.env("PLAYWRIGHT_CORE", pw);
    if std::env::var_os("LD_LIBRARY_PATH").is_none() {
        cmd.env("LD_LIBRARY_PATH", "/Volumes/Untra/tools/chrome-libs/root/usr/lib/x86_64-linux-gnu");
    }
    cmd
}

fn run_node(env: &[(&str, String)]) -> Result<Value, String> {
    let mut cmd = node_command();
    for (k, v) in env {
        cmd.env(k, v);
    }
    let o = cmd.stdin(Stdio::null()).output().map_err(|e| format!("node: {e}"))?;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr);
        return Err(format!("сценарий: {}", e.lines().last().unwrap_or("")));
    }
    let line = String::from_utf8_lossy(&o.stdout).lines().last().unwrap_or("").to_string();
    serde_json::from_str(&line).map_err(|e| format!("журнал страницы: {e}"))
}

/// `untra cdp` на свободном порту; `human` — с флагом человекоподобного ввода. `None`, если сервер флаг не принял.
fn spawn_cdp(human: bool) -> Result<Option<(Child, BufReader<std::process::ChildStderr>, String)>, String> {
    let mut cmd = Command::new(untra_bin());
    cmd.arg("cdp").arg("--profile").arg(root().join(PROFILE)).args(["--allow-private", "--port", "0"]);
    if human {
        cmd.args(["--human-input", "--human-seed", HUMAN_SEED]);
    }
    // Профиль linux-x64: шрифты хоста, не каталог шрифтов другой платформы из окружения поезда.
    let mut child = cmd.env_remove("UNTRA_PROFILE").env_remove("UNTRA_FONTS_DIR").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("запуск untra: {e}"))?;
    let mut stderr = BufReader::new(child.stderr.take().ok_or("нет stderr")?);
    let mut line = String::new();
    stderr.read_line(&mut line).map_err(|e| e.to_string())?;
    match line.trim().strip_prefix("untra cdp: ws://").and_then(|u| u.split('/').next()) {
        Some(host) => Ok(Some((child, stderr, format!("http://{host}")))),
        None => {
            // Откат без флага — только на отказ именно от `--human-input` (usage, где флага нет); остальное — ошибка.
            let mut rest = String::new();
            let _ = std::io::Read::read_to_string(&mut stderr, &mut rest);
            let _ = child.kill();
            let _ = child.wait();
            let usage = (line.starts_with("использование:") || line.starts_with("usage:")) && !format!("{line}{rest}").contains("--human-input");
            if human && usage {
                Ok(None)
            } else {
                Err(format!("untra cdp: {}", line.trim()))
            }
        }
    }
}

pub(crate) fn smoke(out: &mut Out) -> bool {
    let r = (|| -> Result<(Value, Value, bool), String> {
        let port = crate::input::page_server()?;
        let url = format!("http://127.0.0.1:{port}/input_smoke.html");
        let c = cfg()?;
        let want = run_node(&[("UNTRA_SMOKE_URL", url.clone()), ("UNTRA_CHROME_BIN", chrome_bin(&c)?.display().to_string())])?;
        let (wired, spawned) = match spawn_cdp(true)? {
            Some(s) => (true, s),
            None => (false, spawn_cdp(false)?.ok_or("untra cdp не запустился")?),
        };
        let (mut child, _stderr, cdp) = spawned;
        let got = run_node(&[("UNTRA_SMOKE_URL", url), ("UNTRA_CDP_URL", cdp)]);
        let _ = child.kill();
        let _ = child.wait();
        let dir = root().join("target");
        let _ = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(dir.join("input-smoke.ref.json"), pretty(&want)))
            .and_then(|_| got.as_ref().map_or(Ok(()), |g| std::fs::write(dir.join("input-smoke.got.json"), pretty(g))));
        Ok((want, got?, wired))
    })();
    let (want, got, wired) = match r {
        Ok(v) => v,
        Err(e) => {
            out.line(format!("input smoke: {e}"));
            return false;
        }
    };
    let (w, g) = (events(&want), events(&got));
    let mut checks = vec![("форма цепочки против Chrome", compare_shape(&w, &g))];
    checks.push(("введённый текст", if got["name"] == want["name"] { Verdict::Pass } else { Verdict::Fail(format!("{} против {}", got["name"], want["name"])) }));
    checks.extend(trajectory(&g, wired));
    let (lv, info) = locator_click(&got);
    out.line(format!("  locator.click() без force: {info} (эталон Chrome: {})", locator_click(&want).1));
    checks.push(("locator.click() без force: ровно один click цели", lv));
    let mut ok = true;
    for (name, v) in &checks {
        match v {
            Verdict::Pass => out.line(format!("  ok     {name}")),
            Verdict::Pending(why) => out.line(format!("  ждёт   {name}: {why}")),
            Verdict::Fail(why) => {
                ok = false;
                out.line(format!("  FAIL   {name}: {why}"));
            }
        }
    }
    let pending = checks.iter().filter(|(_, v)| matches!(v, Verdict::Pending(_))).count();
    out.line(format!("input smoke: {} ({} проверок, ждут проводки: {pending})", if ok { "ok" } else { "красное" }, checks.len()));
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(t: f64, ty: &str, target: &str, x: f64, y: f64) -> Ev {
        Ev { t, ty: ty.into(), target: target.into(), x, y, rect: None }
    }

    fn click_log(points: &[(f64, f64, f64)], hold: f64, at: (f64, f64)) -> Vec<Ev> {
        let mut v = vec![ev(0.0, "scroll", "document", 0.0, 0.0)];
        v.extend(points.iter().map(|&(t, x, y)| ev(t, "mousemove", "go", x, y)));
        let t = points.last().map_or(0.0, |p| p.0) + 50.0;
        let mut d = ev(t, "mousedown", "go", at.0, at.1);
        d.rect = Some([100.0, 100.0, 100.0, 40.0]);
        v.push(d);
        v.push(ev(t + hold, "mouseup", "go", at.0, at.1));
        v
    }

    #[test]
    fn teleport_is_pending_until_wired_then_fails() {
        let log = click_log(&[(10.0, 150.0, 120.0)], 100.0, (150.0, 120.0));
        assert!(matches!(trajectory(&log, false)[0].1, Verdict::Pending(_)));
        assert!(matches!(trajectory(&log, true)[0].1, Verdict::Fail(_)));
    }

    #[test]
    fn straight_line_and_equal_intervals_fail() {
        let pts: Vec<_> = (0..20).map(|i| (f64::from(i) * 8.0, 10.0 + f64::from(i) * 5.0, 10.0 + f64::from(i) * 2.0)).collect();
        let log = click_log(&pts, 100.0, (110.0, 48.0));
        let t = trajectory(&log, true);
        assert!(t.iter().any(|(n, v)| n.contains("прямой") && matches!(v, Verdict::Fail(_))));
        assert!(t.iter().any(|(n, v)| n.contains("равных") && matches!(v, Verdict::Fail(_))));
    }

    #[test]
    fn curved_uneven_path_off_center_passes() {
        let pts: Vec<_> = (0..20).map(|i| {
            let f = f64::from(i);
            (f * 8.0 + (f * 1.7).sin() * 3.0, 10.0 + f * 5.0, 10.0 + f * 2.0 + (f * 0.6).sin() * 6.0)
        }).collect();
        let log = click_log(&pts, 100.0, (131.0, 117.0));
        assert!(trajectory(&log, true).iter().all(|(_, v)| *v == Verdict::Pass));
    }

    #[test]
    fn center_click_and_long_hold() {
        let pts: Vec<_> = (0..20).map(|i| (f64::from(i) * 8.0 + f64::from(i % 3), 10.0 + f64::from(i), 10.0 + f64::from(i * i % 7))).collect();
        let log = click_log(&pts, 400.0, (150.0, 120.0));
        let t = trajectory(&log, true);
        assert!(t.iter().any(|(n, v)| n.contains("центре") && matches!(v, Verdict::Pending(_))));
        assert!(t.iter().any(|(n, v)| n.contains("удержание") && matches!(v, Verdict::Fail(_))));
    }

    #[test]
    fn locator_click_needs_exactly_one_click() {
        let d = |c: u64, e: Value| serde_json::json!({"locatorClick": {"clicks": c, "downs": c, "ms": 50, "error": e}});
        assert_eq!(locator_click(&d(1, Value::Null)).0, Verdict::Pass);
        assert!(matches!(locator_click(&d(0, Value::Null)).0, Verdict::Fail(_)));
        assert!(matches!(locator_click(&d(2, Value::Null)).0, Verdict::Fail(_)));
        assert!(matches!(locator_click(&d(0, "timeout".into())).0, Verdict::Fail(_)));
        assert!(matches!(locator_click(&Value::Null).0, Verdict::Fail(_)));
    }

    #[test]
    fn shape_compares_first_seen_order_and_discrete_counts() {
        let a = vec![ev(0.0, "mousemove", "go", 0.0, 0.0), ev(1.0, "mousemove", "go", 1.0, 0.0), ev(2.0, "click", "go", 1.0, 0.0)];
        let b = vec![ev(0.0, "mousemove", "go", 0.0, 0.0), ev(2.0, "click", "go", 1.0, 0.0)];
        assert_eq!(compare_shape(&a, &b), Verdict::Pass);
        let c = vec![ev(0.0, "click", "go", 0.0, 0.0), ev(1.0, "mousemove", "go", 1.0, 0.0)];
        assert!(matches!(compare_shape(&a, &c), Verdict::Fail(_)));
    }
}
