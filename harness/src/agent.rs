//! `./x agent`: измеритель «агентного» пути. Одни и те же сценарии на архивах `sites` проходят двумя клиентами:
//! MCP (`untra mcp` по stdio) и CDP (`untra cdp` + Playwright `connectOverCDP`). Считаются пройденные шаги,
//! размер снимков страницы, время шагов и память дерева процессов untra на 1 и 10 вкладок.
//! Красный сценарий — результат измерения, а не провал измерителя; провал — только когда нечем или не на чем мерить.
//! У каждого шага есть таймаут; зависание клиента — FAIL «таймаут шага N».

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::Out;
use crate::collect;
use crate::course::Mcp;
use crate::perfchrome::tree_sample;
use crate::sites::{Archive, Replay, Site, load_sites, start_replay};

/// Предел одного шага клиента.
const STEP_TIMEOUT: Duration = Duration::from_secs(40);
/// Предел сценария целиком (между шагами).
const SCENARIO_LIMIT: Duration = Duration::from_secs(300);
/// Предел ожидания условия в шаге `Wait`.
const WAIT_LIMIT: Duration = Duration::from_secs(15);
const REPORT: &str = "/Volumes/Untra/tmp/agent-report.json";
const GAPS: &str = "/Volumes/Untra/tmp/sprint/logs/n-agent-gaps.md";
pub(crate) const NODE: &str = "/Volumes/Untra/tools/node-v22.11.0-linux-x64/bin/node";
pub(crate) const PLAYWRIGHT: &str = "/Volumes/Untra/tools/playwright/pkg/package";
/// Сайт и число вкладок для замера памяти.
const MEM_SITE: &str = "hn";
const MEM_TABS: usize = 10;

#[derive(Clone, Copy)]
enum Step {
    /// Открыть адрес сайта.
    Goto,
    /// `document.title` совпадает с `<title>` архива.
    Title,
    /// Снимок «для чтения»: у MCP markdown, у CDP текст страницы.
    SnapText,
    /// Aria-снимок: у MCP `snapshot aria`, у CDP `ariaSnapshot`.
    SnapAria,
    /// Слова из текста архива есть в последнем текстовом снимке.
    SnapRef,
    /// Клик по элементу роли/имени, найденному в aria-снимке.
    Click(&'static [&'static str], &'static str),
    /// Ввод текста в поле роли/имени.
    Fill(&'static [&'static str], &'static str, &'static str),
    Press(&'static str),
    Scroll(f64),
    Back,
    Forward,
    /// Условие на странице (JS-выражение, истина) в пределах `WAIT_LIMIT`.
    Wait(&'static str),
    /// Число из страницы (JS-выражение) совпадает с числом вхождений подстроки в HTML архива (±10 %).
    Count(&'static str, &'static str),
}

impl Step {
    fn kind(&self) -> &'static str {
        match self {
            Step::Goto => "goto",
            Step::SnapText | Step::SnapAria => "snapshot",
            Step::Click(..) => "click",
            Step::Fill(..) => "fill",
            Step::Press(_) => "press",
            Step::Scroll(_) => "scroll",
            Step::Back | Step::Forward => "history",
            Step::Wait(_) => "wait",
            Step::Title | Step::SnapRef | Step::Count(..) => "eval",
        }
    }
}

struct Scenario {
    id: &'static str,
    site: &'static str,
    steps: &'static [Step],
}

const TEXTBOX: &[&str] = &["textbox", "searchbox", "combobox"];
const LINK: &[&str] = &["link"];
const BUTTON: &[&str] = &["button"];

use Step::*;

/// Одна таблица для обоих клиентов. Сайт задаёт только адрес и условия проверки, ответов в ней нет.
const SCENARIOS: &[Scenario] = &[
    Scenario { id: "1 открыть hn", site: "hn", steps: &[Goto, Title, SnapText, SnapRef, SnapAria, Count("document.querySelectorAll('.athing').length", "class=\"athing")] },
    Scenario { id: "1 открыть wiki-rust", site: "wiki-rust", steps: &[Goto, Title, SnapText, SnapAria, Wait("document.querySelectorAll('h2').length>3")] },
    Scenario { id: "1 открыть example", site: "example", steps: &[Goto, Title, SnapText, SnapRef, SnapAria, Count("document.querySelectorAll('p').length", "<p")] },
    Scenario { id: "1 открыть npr-text", site: "npr-text", steps: &[Goto, Title, SnapText, SnapRef, SnapAria] },
    Scenario { id: "2 ссылка wiki-rust (якорь)", site: "wiki-rust", steps: &[Goto, SnapAria, Click(LINK, "[1]"), Wait("location.hash.length>1")] },
    Scenario { id: "2 ссылка rust-book", site: "rust-book", steps: &[Goto, Click(LINK, "Installation"), Wait("location.pathname.indexOf('ch01-01')>=0")] },
    Scenario {
        id: "3 ввод todomvc-react",
        site: "todomvc-react",
        steps: &[Goto, Fill(TEXTBOX, "", "buy milk"), Press("Enter"), Wait("document.querySelectorAll('.todo-list li').length===1")],
    },
    Scenario {
        id: "3 поиск rust-book",
        site: "rust-book",
        steps: &[Goto, Click(BUTTON, "search"), Fill(TEXTBOX, "", "ownership"), Press("Enter"), Wait("document.querySelectorAll('[id$=searchresults] li').length>0")],
    },
    Scenario {
        id: "4 прокрутка quotes-scroll",
        site: "quotes-scroll",
        steps: &[Goto, Wait("document.querySelectorAll('.quote').length>0"), Scroll(4000.0), Scroll(4000.0), Wait("document.querySelectorAll('.quote').length>10")],
    },
    Scenario {
        id: "4 прокрутка wiki-cat",
        site: "wiki-cat",
        steps: &[Goto, Scroll(3000.0), Scroll(3000.0), Wait("window.scrollY>1000"), Wait("[].some.call(document.images,function(i){return i.complete&&i.naturalWidth>0})")],
    },
    Scenario {
        id: "5 история todomvc-react",
        site: "todomvc-react",
        steps: &[
            Goto,
            Fill(TEXTBOX, "", "buy milk"),
            Press("Enter"),
            Wait("document.querySelectorAll('.todo-list li').length===1"),
            Click(LINK, "Active"),
            Wait("location.hash==='#/active'"),
            Back,
            Wait("location.hash!=='#/active'"),
            Forward,
            Wait("location.hash==='#/active'"),
        ],
    },
    Scenario {
        id: "5 история wiki-rust",
        site: "wiki-rust",
        steps: &[Goto, Click(LINK, "=History"), Wait("location.hash.length>1"), Back, Wait("location.hash===''"), Forward, Wait("location.hash.length>1")],
    },
    Scenario { id: "5 страница 2 hn", site: "hn", steps: &[Goto, Click(LINK, "=More"), Wait("location.search.indexOf('p=2')>=0"), Back] },
    Scenario {
        id: "6 таблица scrape-forms",
        site: "scrape-forms",
        steps: &[Goto, Count("document.querySelectorAll('table tr').length", "<tr"), Fill(TEXTBOX, "", "new"), Press("Enter"), Wait("location.search.indexOf('q=new')>=0")],
    },
    Scenario {
        id: "6 инфобокс wiki-rust",
        site: "wiki-rust",
        steps: &[Goto, Count("document.querySelectorAll('table.infobox').length", "<table class=\"infobox"), Wait("document.querySelector('table.infobox').innerText.length>100")],
    },
];

const DRIVER_JS: &str = r#"
const { chromium } = require(process.env.PLAYWRIGHT_CORE);
const out = (o) => process.stdout.write(JSON.stringify(o) + '\n');
let ctx, p, emu = null;
const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
// имя «=X» — точное совпадение (как у Rust-стороны в find_ref_info), иначе подстрока без учёта регистра
const byName = (name) => !name ? {} : name.startsWith('=') ? { name: name.slice(1), exact: true } : { name: new RegExp(esc(name), 'i') };
async function find(roles, name) {
  for (const r of roles) {
    const l = p.getByRole(r, byName(name)).first();
    if (await l.count()) return l;
  }
  throw Object.assign(new Error('нет элемента ' + roles.join('|') + ' ' + JSON.stringify(name)), { code: 'no_element' });
}
// подмена UA и языков — на каждую страницу (вкладку) эталона
// одно обещание на страницу: и обработчик ctx.on('page'), и явный вызов ждут, пока подмена применится
const emuDone = new WeakMap();
function applyEmu(pg) {
  if (!emu) return Promise.resolve();
  if (!emuDone.has(pg)) emuDone.set(pg, ctx.newCDPSession(pg).then((s) => s.send('Emulation.setUserAgentOverride', emu)));
  return emuDone.get(pg);
}
async function run(m) {
  switch (m.op) {
    case 'goto': await p.goto(m.url, { waitUntil: 'load', timeout: 30000 }); return null;
    case 'text': return await p.innerText('body');
    case 'aria': return await p.locator('body').ariaSnapshot();
    case 'click': {
      const l = await find(m.roles, m.name);
      const n = await p.getByRole(m.roles[0], byName(m.name)).count();
      const info = await l.evaluate((e) => (e.tagName + ' ' + (e.href || e.getAttribute('href') || '') + ' ' + (e.innerText || '').slice(0, 40)));
      await l.click({ timeout: 15000 });
      return 'выбран первый в DOM: ' + info + '; кандидатов ' + n + '; итог: ' + p.url();
    }
    case 'fill': await (await find(m.roles, m.name)).fill(m.text, { timeout: 15000 }); return null;
    case 'press': await p.keyboard.press(m.key); return null;
    case 'scroll': await p.mouse.move(400, 300); await p.mouse.wheel(0, m.dy); return null;
    case 'view': return await p.evaluate(() => [window.innerWidth, window.innerHeight, location.href]);
    case 'url': return p.url();
    case 'box': {
      const l = await find(m.roles, m.name);
      const n = await p.getByRole(m.roles[0], byName(m.name)).count();
      const info = await l.evaluate((e) => (e.tagName + ' ' + (e.href || e.getAttribute('href') || '') + ' ' + (e.innerText || '').slice(0, 40)));
      const [vw, vh, url] = await p.evaluate(() => [window.innerWidth, window.innerHeight, location.href]);
      return { box: await l.boundingBox(), info, n, vw, vh, url };
    }
    case 'reveal': await (await find(m.roles, m.name)).scrollIntoViewIfNeeded({ timeout: 15000 }); return null;
    case 'play': {
      // расписание планировщика untra_input: события в свои моменты, пауза между ними настоящая (страницы ждут dwell и таймеры)
      const t0 = Date.now();
      let at = null;
      for (const e of m.ev) {
        const d = e.t - (Date.now() - t0);
        if (d > 0) await new Promise((r) => setTimeout(r, d));
        if (e.k === 'm') await p.mouse.move(e.x, e.y);
        else if (e.k === 'd') await p.mouse.down({ button: e.b, clickCount: e.c });
        else if (e.k === 'u') await p.mouse.up({ button: e.b, clickCount: e.c });
        else if (e.k === 'w') { if (!at || at[0] !== e.x || at[1] !== e.y) await p.mouse.move(e.x, e.y); await p.mouse.wheel(e.dx, e.dy); }
        at = [e.x, e.y];
      }
      if (m.settle) { await new Promise((r) => setTimeout(r, 100)); try { await p.waitForLoadState('load', { timeout: 15000 }); } catch (e) {} }
      return null;
    }
    case 'back': await p.goBack({ timeout: 15000 }); return null;
    case 'forward': await p.goForward({ timeout: 15000 }); return null;
    case 'quiet': { const notes = []; for (let k = 0; k < 2; k++) { try { await p.waitForLoadState('networkidle', { timeout: 10000 }); } catch (e) { notes.push('networkidle: ' + String(e.message).split('\n')[0]); } if (k == 0) await new Promise(r => setTimeout(r, 500)); } return notes.join('; '); }
    case 'eval': return await p.evaluate(m.expr);
    case 'newtab': { const q = await ctx.newPage(); await applyEmu(q); await q.goto(m.url, { waitUntil: 'load', timeout: 30000 }); return null; }
    default: throw new Error('op ' + m.op);
  }
}
(async () => {
  let b;
  if (process.env.UNTRA_CHROME_BIN) {
    // эталон: тот же сценарий в Chrome против того же архива
    b = await chromium.launch({ executablePath: process.env.UNTRA_CHROME_BIN, headless: true, args: JSON.parse(process.env.UNTRA_CHROME_ARGS || '[]'), timeout: 60000 });
    const cc = JSON.parse(process.env.UNTRA_CHROME_CTX || '{}');
    emu = cc.emu || null;
    ctx = await b.newContext(cc.ctx || {});
    // все страницы контекста, в том числе window.open и target=_blank
    ctx.on('page', (pg) => { applyEmu(pg).catch(() => {}); });
    p = await ctx.newPage();
    await applyEmu(p);
  } else {
    b = await chromium.connectOverCDP(process.env.UNTRA_CDP_URL);
    ctx = b.contexts()[0] || (await b.newContext());
    p = ctx.pages()[0] || (await ctx.newPage());
  }
  p.setDefaultTimeout(15000);
  out({ id: 0, ok: true });
  const rl = require('readline').createInterface({ input: process.stdin });
  for await (const line of rl) {
    const m = JSON.parse(line);
    try { out({ id: m.id, ok: true, data: await run(m) }); }
    catch (e) { out({ id: m.id, ok: false, code: e.code || null, err: String(e.message).split('\n')[0].slice(0, 300), full: String(e.message).slice(0, 6000) }); }
  }
  try { await b.close(); } catch (e) {}
  process.exit(0);
})().catch((e) => { out({ id: 0, ok: false, err: 'connect: ' + String(e.message).split('\n')[0] }); process.exit(1); });
"#;

/// Действие клиента; у обоих клиентов один набор.
enum Op<'a> {
    Goto(&'a str),
    Text,
    Aria,
    Click(&'a [&'a str], &'a str),
    Fill(&'a [&'a str], &'a str, &'a str),
    Press(&'a str),
    Scroll(f64),
    Back,
    Forward,
    Eval(&'a str),
    NewTab(&'a str),
    /// Выдержка тишины сети перед сбором списка запросов: одинаково у всех сторон.
    Quiet,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Mcp,
    Cdp,
    /// Эталон: сценарий в Chrome против того же архива (в зачёт не идёт).
    Chrome,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Mcp => "MCP",
            Kind::Cdp => "CDP",
            Kind::Chrome => "Chrome",
        }
    }
}

/// Ответ клиента: текст (снимок) или значение (eval).
struct Reply {
    text: String,
    value: Value,
}

struct McpClient {
    m: Mcp,
    /// Заметки о снимках: движок отдал снимок не целиком.
    notes: Vec<String>,
}

struct CdpClient {
    server: Option<Child>,
    node: Child,
    rx: Receiver<String>,
    id: u64,
    /// Код ошибки последнего ответа драйвера (`no_element` — элемента нет в DOM).
    code: Option<String>,
    /// Полное сообщение драйвера последней ошибки (у Playwright — с Call log); в журнал идёт первая строка.
    detail: Option<String>,
    /// Только у эталона Chrome: ввод тем же планировщиком, что у MCP.
    input: Option<Box<ChromeInput>>,
}

/// Указатель эталона: тот же `untra_input::Actor`, режим human, зерно и старт — как у сессии MCP (`crates/cli/src/fullpage.rs`).
struct ChromeInput {
    profile: untra_profile::Profile,
    seed: u64,
    actor: Option<untra_input::Actor>,
}

/// Зерно ввода сессии MCP: хеш идентификатора профиля (`FullPage::input_seed`, ADR 016 п. 8).
fn input_seed(id: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in b"human-input:".iter().chain(id.as_bytes()) {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn play_events(s: &untra_input::Schedule) -> Result<Vec<Value>, String> {
    use untra_input::{Button, RawKind};
    let b = |b: &Button| match b {
        Button::Left => "left",
        Button::Middle => "middle",
        Button::Right => "right",
    };
    s.events
        .iter()
        .map(|e| match &e.kind {
            RawKind::MouseMove { x, y, .. } => Ok(json!({"t": e.t_ms, "k": "m", "x": x, "y": y})),
            RawKind::MouseDown { x, y, button, click_count } => Ok(json!({"t": e.t_ms, "k": "d", "x": x, "y": y, "b": b(button), "c": click_count})),
            RawKind::MouseUp { x, y, button, click_count } => Ok(json!({"t": e.t_ms, "k": "u", "x": x, "y": y, "b": b(button), "c": click_count})),
            RawKind::Wheel { x, y, dx, dy } => Ok(json!({"t": e.t_ms, "k": "w", "x": x, "y": y, "dx": dx, "dy": dy})),
            other => Err(format!("расписание ввода: событие {other:?} эталону не нужно")),
        })
        .collect()
}

enum Client {
    Mcp(McpClient),
    Cdp(CdpClient),
}

fn is_timeout(e: &str) -> bool {
    ["нет ответа", "таймаут", "no response", "timed out"].iter().any(|m| e.contains(m))
}

/// Первая «содержательная» строка ошибки для вывода.
fn short(s: &str) -> String {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(160).collect()
}

/// Элементы aria-снимка MCP: (роль, имя, ref).
fn aria_items(aria: &str) -> Vec<(String, String, u32)> {
    let mut v = Vec::new();
    for l in aria.lines() {
        let Some(rest) = l.trim_start().strip_prefix("- ") else { continue };
        let role = rest.split([' ', ':']).next().unwrap_or("").to_string();
        let name = rest.split_once('"').and_then(|(_, r)| r.split_once('"')).map(|(n, _)| n.to_string()).unwrap_or_default();
        let r = rest.split_once("[ref=").and_then(|(_, r)| r.split_once(']')).and_then(|(n, _)| n.parse::<u32>().ok());
        if let Some(r) = r {
            v.push((role, name, r));
        }
    }
    v
}

/// «=X» — точное имя (как `exact: true` у Playwright: без учёта крайних пробелов), иначе подстрока без учёта регистра.
fn name_matches(nm: &str, name: &str) -> bool {
    match name.strip_prefix('=') {
        Some(x) => nm.trim() == x,
        None => nm.to_lowercase().contains(&name.to_lowercase()),
    }
}

fn find_ref(aria: &str, roles: &[&str], name: &str) -> Result<u32, String> {
    find_ref_info(aria, roles, name).map(|x| x.0)
}

/// Ссылка выбранного элемента и описание выбора: роль, имя, число кандидатов в порядке aria.
fn find_ref_info(aria: &str, roles: &[&str], name: &str) -> Result<(u32, String), String> {
    let hits: Vec<(String, String, u32)> = aria_items(aria).into_iter().filter(|(r, nm, _)| roles.contains(&r.as_str()) && name_matches(nm, name)).collect();
    let Some(first) = hits.first() else {
        return Err(format!("нет элемента {} {name:?} в aria-снимке", roles.join("|")));
    };
    let list = hits.iter().take(4).map(|h| format!("{} {:?}", h.0, h.1)).collect::<Vec<_>>().join(" | ");
    Ok((first.2, format!("выбран первый в порядке aria: {} {:?}; кандидатов {}: {list}", first.0, first.1, hits.len())))
}

impl McpClient {
    fn tool(&mut self, name: &str, args: Value) -> Result<String, String> {
        let r = self.m.rpc("tools/call", json!({"name": name, "arguments": args})).map_err(|e| if is_timeout(&e) { format!("таймаут: {name}") } else { short(&e) })?;
        let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
        if r["isError"] == json!(true) {
            return Err(format!("{name}: {}", short(&text)));
        }
        Ok(text)
    }

    /// Готовность страницы тем же признаком, что у CDP (`goto` ждёт `load`): `readyState` complete, потолок 30 с.
    fn loaded(&mut self) -> Result<String, String> {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            if self.tool("evaluate", json!({"expression": "document.readyState"}))?.contains("complete") {
                return Ok(String::new());
            }
            if Instant::now() > end {
                return Err("таймаут: readyState не стал complete за 30 с".into());
            }
            // страница живёт только пока клиент даёт ей цикл событий: ждём тишины сети короткими отрезками
            self.tool("wait_for", json!({"network_idle": true, "timeout_ms": 300}))?;
        }
    }

    /// Снимок целиком: страницами по `next_cursor`, без потолка, который теряет элементы.
    fn snapshot_all(&mut self, format: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut cursor = 0usize;
        for _ in 0..200 {
            let t = self.tool("snapshot", json!({"format": format, "max_chars": 100000, "cursor": cursor}))?;
            let body = t.split_once("\n\n").map_or("", |x| x.1);
            let (part, next) = match body.rsplit_once("\n\n[truncated: ") {
                Some((p, tail)) => (p, tail.split_once("next_cursor: ").and_then(|x| x.1.split([',', ']']).next()).and_then(|n| n.trim().parse::<usize>().ok())),
                None => (body, None),
            };
            if t.contains("cursor_reset") {
                // aria-ссылки перенумеровываются при каждом снимке, смещение теряется: дальше первой страницы читать нельзя
                self.notes.push(format!("{format}: снимок движка длиннее 100000 зн, страничное чтение сбрасывается (cursor_reset); элементы после первой страницы недоступны"));
                return Ok(out);
            }
            out.push_str(part);
            match next {
                Some(n) if n > cursor => cursor = n,
                Some(_) => return Err("снимок: next_cursor не растёт".into()),
                None => return Ok(out),
            }
        }
        Err("снимок: больше 200 страниц".into())
    }

    fn call(&mut self, op: &Op) -> Result<Reply, String> {
        let none = |t: String| Reply { text: t, value: Value::Null };
        match op {
            Op::Goto(u) => {
                self.tool("navigate", json!({"url": u, "wait_ms": 100}))?;
                self.loaded().map(none)
            }
            Op::Text => self.snapshot_all("markdown").map(none),
            Op::Aria => self.snapshot_all("aria").map(none),
            Op::Click(roles, name) => {
                let aria = self.snapshot_all("aria")?;
                let (r, info) = find_ref_info(&aria, roles, name)?;
                let res = self.tool("click", json!({"ref": r}))?;
                Ok(none(format!("{info}; ответ: {res}")))
            }
            Op::Fill(roles, name, text) => {
                let aria = self.snapshot_all("aria")?;
                let r = find_ref(&aria, roles, name)?;
                self.tool("fill", json!({"ref": r, "text": text})).map(none)
            }
            Op::Press(k) => self.tool("press_key", json!({"key": k})).map(none),
            Op::Scroll(dy) => self.tool("scroll", json!({"dy": dy})).map(none),
            Op::Back => self.tool("history", json!({"action": "back"})).map(none),
            Op::Forward => self.tool("history", json!({"action": "forward"})).map(none),
            Op::Eval(e) => {
                let t = self.tool("evaluate", json!({"expression": e}))?;
                Ok(Reply { text: String::new(), value: mcp_eval_value(t) })
            }
            Op::Quiet => {
                let mut notes = Vec::new();
                for k in 0..2 {
                    let t = self.tool("wait_for", json!({"network_idle": true, "timeout_ms": 10000}))?;
                    if t.starts_with("timeout") {
                        notes.push(format!("network_idle: {}", short(&t)));
                    }
                    if k == 0 {
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                Ok(none(notes.join("; ")))
            }
            Op::NewTab(u) => {
                self.tool("tabs", json!({"action": "new", "url": u, "wait_ms": 100}))?;
                self.loaded().map(none)
            }
        }
    }
}

impl CdpClient {
    /// Одно сообщение драйверу; данные ответа или первая строка ошибки (полная — в `detail`).
    fn send(&mut self, mut m: Value) -> Result<Value, String> {
        self.code = None;
        self.detail = None;
        self.id += 1;
        m["id"] = json!(self.id);
        let stdin = self.node.stdin.as_mut().ok_or("stdin драйвера закрыт")?;
        writeln!(stdin, "{m}").and_then(|_| stdin.flush()).map_err(|e| e.to_string())?;
        let line = self.rx.recv_timeout(STEP_TIMEOUT).map_err(|_| "таймаут: драйвер не ответил".to_string())?;
        let v: Value = serde_json::from_str(&line).map_err(|e| format!("драйвер: не JSON: {e}"))?;
        self.code = v["code"].as_str().map(str::to_string);
        if v["ok"] != json!(true) {
            self.detail = v["full"].as_str().map(str::to_string);
            return Err(short(v["err"].as_str().unwrap_or("ошибка драйвера")));
        }
        Ok(v["data"].clone())
    }

    /// Окно просмотра и адрес страницы.
    fn view(&mut self) -> Result<(f64, f64, String), String> {
        let v = self.send(json!({"op": "view"}))?;
        let n = |i: usize| v[i].as_f64().ok_or_else(|| "окно эталона неизвестно".to_string());
        Ok((n(0)?, n(1)?, v[2].as_str().unwrap_or("").to_string()))
    }

    /// Указатель сессии: создаётся при первом действии после загрузки страницы, старт — над верхним краем окна по центру.
    fn actor(&mut self, w: f64, h: f64) -> Result<&mut untra_input::Actor, String> {
        let inp = self.input.as_mut().ok_or("нет ввода эталона")?;
        if inp.actor.is_none() {
            inp.actor = Some(untra_input::Actor::from_profile(inp.seed, &inp.profile, untra_input::Point::new((w / 2.0).floor(), -1.0)));
        }
        let a = inp.actor.as_mut().ok_or("нет ввода эталона")?;
        a.set_window(w as i32, h as i32);
        a.mode = untra_input::Mode::Human;
        Ok(a)
    }

    fn play(&mut self, s: &untra_input::Schedule, settle: bool) -> Result<(), String> {
        let ev = play_events(s)?;
        self.send(json!({"op": "play", "ev": ev, "settle": settle})).map(|_| ())
    }

    /// Прокрутка колесом в точке указателя (вне окна — в центре), как `Page::scroll`.
    fn chrome_scroll(&mut self, dy: f64) -> Result<(), String> {
        let (w, h, _) = self.view()?;
        let a = self.actor(w, h)?;
        let p = a.pointer();
        let inside = p.x >= 0.0 && p.y >= 0.0 && p.x < w && p.y < h;
        let at = if inside { p } else { untra_input::Point::new((w / 2.0).floor(), (h / 2.0).floor()) };
        let s = a.wheel(at, dy);
        self.play(&s, false)
    }

    /// Щелчок по первому подходящему элементу: цель берётся у Chrome (boundingBox), недостающее до окна
    /// доводится колесом, как `Page::reveal`, дальше `Actor::click_rect`.
    fn chrome_click(&mut self, roles: &[&str], name: &str) -> Result<String, String> {
        use untra_input::{Button, ClickKind, Point, Rect};
        let q = json!({"op": "box", "roles": roles, "name": name});
        let mut b = self.send(q.clone())?;
        let (info, n, url0) = (b["info"].as_str().unwrap_or("").to_string(), b["n"].as_u64().unwrap_or(0), b["url"].as_str().unwrap_or("").to_string());
        let visible = |b: &Value| -> Option<Rect> {
            let bb = &b["box"];
            let (x, y, w, h) = (bb["x"].as_f64()?, bb["y"].as_f64()?, bb["width"].as_f64()?, bb["height"].as_f64()?);
            let (vw, vh) = (b["vw"].as_f64()?, b["vh"].as_f64()?);
            let (l, t, r, d) = (x.max(0.0), y.max(0.0), (x + w).min(vw), (y + h).min(vh));
            (r - l >= 1.0 && d - t >= 1.0).then(|| Rect::new(l, t, r - l, d - t))
        };
        let mut rect = visible(&b);
        for _ in 0..12 {
            if rect.is_some() {
                break;
            }
            let (vw, vh) = (b["vw"].as_f64().unwrap_or(0.0), b["vh"].as_f64().unwrap_or(0.0));
            let Some(bb) = b["box"].as_object() else { break };
            let cy = bb["y"].as_f64().unwrap_or(0.0) + bb["height"].as_f64().unwrap_or(0.0) / 2.0;
            let dy = cy - vh / 2.0;
            if dy.abs() < 1.0 {
                break;
            }
            let a = self.actor(vw, vh)?;
            let p = a.pointer();
            let inside = p.x >= 0.0 && p.y >= 0.0 && p.x < vw && p.y < vh;
            let at = if inside { p } else { Point::new((vw / 2.0).floor(), (vh / 2.0).floor()) };
            let s = a.wheel(at, dy);
            self.play(&s, false)?;
            b = self.send(q.clone())?;
            rect = visible(&b);
        }
        if rect.is_none() {
            // колесо не довело: запасной путь Playwright
            self.send(json!({"op": "reveal", "roles": roles, "name": name}))?;
            b = self.send(q)?;
            rect = visible(&b);
        }
        let rect = rect.ok_or("цель вне окна")?;
        let (vw, vh) = (b["vw"].as_f64().unwrap_or(0.0), b["vh"].as_f64().unwrap_or(0.0));
        let a = self.actor(vw, vh)?;
        let s = a.click_rect(rect, Button::Left, ClickKind::Single).map_err(|e| format!("щелчок: {e:?}"))?;
        self.play(&s, true)?;
        let url = self.send(json!({"op": "url"}))?.as_str().unwrap_or("").to_string();
        let path = |u: &str| u.split('#').next().unwrap_or("").to_string();
        if path(&url) != path(&url0) {
            // страница сменилась: у MCP указатель сессии на новой странице начинается заново
            if let Some(i) = self.input.as_mut() {
                i.actor = None;
            }
        }
        Ok(format!("выбран первый в DOM: {info}; кандидатов {n}; итог: {url}"))
    }

    fn call(&mut self, op: &Op) -> Result<Reply, String> {
        if self.input.is_some() {
            match op {
                Op::Goto(_) | Op::Back | Op::Forward | Op::NewTab(_) => {
                    if let Some(i) = self.input.as_mut() {
                        i.actor = None;
                    }
                }
                Op::Click(r, n) => {
                    self.code = None;
                    self.detail = None;
                    let t = self.chrome_click(r, n)?;
                    return Ok(Reply { text: t.clone(), value: Value::String(t) });
                }
                Op::Scroll(d) => {
                    self.code = None;
                    self.detail = None;
                    self.chrome_scroll(*d)?;
                    return Ok(Reply { text: String::new(), value: Value::Null });
                }
                _ => {}
            }
        }
        let m = match op {
            Op::Goto(u) => json!({"op": "goto", "url": u}),
            Op::Text => json!({"op": "text"}),
            Op::Aria => json!({"op": "aria"}),
            Op::Click(r, n) => json!({"op": "click", "roles": r, "name": n}),
            Op::Fill(r, n, t) => json!({"op": "fill", "roles": r, "name": n, "text": t}),
            Op::Press(k) => json!({"op": "press", "key": k}),
            Op::Scroll(d) => json!({"op": "scroll", "dy": d}),
            Op::Back => json!({"op": "back"}),
            Op::Forward => json!({"op": "forward"}),
            Op::Eval(e) => json!({"op": "eval", "expr": e}),
            Op::NewTab(u) => json!({"op": "newtab", "url": u}),
            Op::Quiet => json!({"op": "quiet"}),
        };
        let data = self.send(m)?;
        Ok(Reply { text: data.as_str().unwrap_or("").to_string(), value: data })
    }
}

impl Client {
    fn call(&mut self, op: &Op) -> Result<Reply, String> {
        match self {
            Client::Mcp(c) => c.call(op),
            Client::Cdp(c) => c.call(op),
        }
    }

    /// Последняя ошибка — «элемента нет в DOM» (явный код драйвера, не разбор текста).
    fn element_missing(&self) -> bool {
        matches!(self, Client::Cdp(c) if c.code.as_deref() == Some("no_element"))
    }

    /// Полное сообщение последней ошибки клиента (Call log Playwright), если оно длиннее строки журнала.
    fn take_detail(&mut self) -> Option<String> {
        match self {
            Client::Cdp(c) => c.detail.take(),
            Client::Mcp(_) => None,
        }
    }

    fn take_notes(&mut self) -> Vec<String> {
        match self {
            Client::Mcp(c) => std::mem::take(&mut c.notes),
            Client::Cdp(_) => Vec::new(),
        }
    }

    fn pid(&self) -> u32 {
        match self {
            Client::Mcp(c) => c.m.child.id(),
            Client::Cdp(c) => c.server.as_ref().map_or(0, Child::id),
        }
    }

    fn close(self) {
        match self {
            Client::Mcp(c) => {
                let _ = c.m.finish();
            }
            Client::Cdp(mut c) => {
                drop(c.node.stdin.take());
                // драйвер сам закрывает браузер, когда закрыт его stdin
                let end = Instant::now() + Duration::from_secs(8);
                while Instant::now() < end && !matches!(c.node.try_wait(), Ok(Some(_))) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = c.node.kill();
                let _ = c.node.wait();
                if let Some(mut srv) = c.server.take() {
                    let _ = srv.kill();
                    let _ = srv.wait();
                }
            }
        }
    }
}

/// Всё, что клиенту нужно для запуска untra против архива.
struct Env {
    profile: PathBuf,
    ca: PathBuf,
    session: PathBuf,
    proxy: String,
    driver: PathBuf,
    /// Для Kind::Chrome: бинарник и ключи запуска.
    chrome: Option<(PathBuf, Vec<String>, String)>,
}

fn untra_args(e: &Env) -> Vec<String> {
    vec![
        "--profile".into(),
        e.profile.display().to_string(),
        "--ca-file".into(),
        e.ca.display().to_string(),
        "--proxy".into(),
        e.proxy.clone(),
        "--session".into(),
        e.session.display().to_string(),
    ]
}

fn kill_opt(c: &mut Option<Child>) {
    if let Some(mut c) = c.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn start_client(kind: Kind, e: &Env) -> Result<Client, String> {
    match kind {
        Kind::Mcp => {
            let mut m = Mcp::spawn(&untra_args(e), None).map_err(|x| format!("запуск mcp: {x}"))?;
            if let Err(x) = m.init() {
                let _ = m.finish();
                return Err(format!("mcp initialize: {}", short(&x)));
            }
            Ok(Client::Mcp(McpClient { m, notes: Vec::new() }))
        }
        Kind::Cdp | Kind::Chrome => {
            let mut server: Option<Child> = None;
            let mut cdp_url = String::new();
            if kind == Kind::Cdp {
                let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|x| x.to_string())?.port();
                let mut child = Command::new(crate::untra_bin())
                    .arg("cdp")
                    .args(untra_args(e))
                    .args(["--port", &port.to_string()])
                    .env_remove("UNTRA_PROFILE")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|x| format!("запуск cdp: {x}"))?;
                let end = Instant::now() + Duration::from_secs(30);
                loop {
                    if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                        break;
                    }
                    if let Ok(Some(s)) = child.try_wait() {
                        return Err(format!("untra cdp завершился при запуске: {s}"));
                    }
                    if Instant::now() > end {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("таймаут: untra cdp не открыл порт за 30 с".into());
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                cdp_url = format!("http://127.0.0.1:{port}");
                server = Some(child);
            }
            let node = std::env::var("UNTRA_NODE").unwrap_or_else(|_| NODE.into());
            let pw = std::env::var("PLAYWRIGHT_CORE").unwrap_or_else(|_| PLAYWRIGHT.into());
            let mut cmd = Command::new(node);
            cmd.arg(&e.driver).env("PLAYWRIGHT_CORE", pw).env("UNTRA_CDP_URL", &cdp_url);
            if let Some((bin, args, ctx)) = &e.chrome {
                cmd.env("UNTRA_CHROME_BIN", bin).env("UNTRA_CHROME_ARGS", json!(args).to_string()).env("UNTRA_CHROME_CTX", ctx);
                collect::chrome_libs(&mut cmd);
            }
            let spawned = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let mut node = match spawned {
                Ok(n) => n,
                Err(x) => {
                    kill_opt(&mut server);
                    return Err(format!("запуск node: {x}"));
                }
            };
            let out = node.stdout.take().ok_or("нет stdout драйвера")?;
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                for l in BufReader::new(out).lines().map_while(Result::ok) {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
            let first = rx.recv_timeout(Duration::from_secs(if kind == Kind::Chrome { 90 } else { 30 }));
            let ok = first.as_ref().ok().and_then(|l| serde_json::from_str::<Value>(l).ok());
            match ok {
                Some(v) if v["ok"] == json!(true) => {
                    let input = if kind == Kind::Chrome {
                        let profile = crate::sites::ref_conditions()?;
                        let seed = input_seed(&profile.meta.id);
                        Some(Box::new(ChromeInput { profile, seed, actor: None }))
                    } else {
                        None
                    };
                    Ok(Client::Cdp(CdpClient { server, node, rx, id: 0, code: None, detail: None, input }))
                },
                other => {
                    let why = match (first, other) {
                        (Err(_), _) => "таймаут: драйвер не подключился за 30 с".to_string(),
                        (_, Some(v)) => short(v["err"].as_str().unwrap_or("подключение")),
                        _ => "драйвер: не JSON".into(),
                    };
                    let _ = node.kill();
                    let _ = node.wait();
                    kill_opt(&mut server);
                    Err(why)
                }
            }
        }
    }
}

// ---------- эталон из архива ----------

struct Reference {
    title: String,
    words: Vec<String>,
    html: String,
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&").replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ")
}

fn norm(s: &str) -> String {
    decode_entities(s).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Видимый текст HTML: без тегов, скриптов и стилей.
fn html_text(html: &str) -> String {
    let lower = html.to_lowercase();
    let mut out = String::new();
    let (mut i, bytes) = (0, html.as_bytes());
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let skip = ["script", "style"].iter().find(|t| lower[i + 1..].starts_with(*t));
            if let Some(t) = skip {
                let close = format!("</{t}");
                i = lower[i..].find(&close).map_or(bytes.len(), |p| i + p);
            }
            i = html[i..].find('>').map_or(bytes.len(), |p| i + p + 1);
            out.push(' ');
        } else {
            let ch = html[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

impl Reference {
    fn of(a: &Archive) -> Reference {
        let main = a.main.split('#').next().unwrap_or("");
        let body = a.entries.iter().find(|e| e.method == "GET" && e.url.split('#').next() == Some(main)).map(|e| String::from_utf8_lossy(&e.body).to_string()).unwrap_or_default();
        let lower = body.to_lowercase();
        let title = lower
            .find("<title")
            .and_then(|s| body[s..].find('>').map(|g| s + g + 1))
            .and_then(|s| lower[s..].find("</title").map(|e| norm(&body[s..s + e])))
            .unwrap_or_default();
        let start = lower.find("<body").unwrap_or(0);
        let text = html_text(&body[start..]).to_lowercase();
        let mut words: Vec<String> = Vec::new();
        for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 5) {
            if !words.iter().any(|x| x == w) {
                words.push(w.to_string());
            }
            if words.len() >= 30 {
                break;
            }
        }
        // страницу достраивают её собственные скрипты (example.com вставляет переводы абзаца): их тексты — часть эталона
        let host = main.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("");
        let mut html = body;
        for e in a.entries.iter().filter(|e| e.method == "GET" && e.url.split(['?', '#']).next().is_some_and(|u| u.ends_with(".js") && u.split("://").nth(1).and_then(|r| r.split('/').next()) == Some(host))) {
            html.push_str(&String::from_utf8_lossy(&e.body));
        }
        Reference { title, words, html }
    }
}

// ---------- прогон ----------

#[derive(Clone, PartialEq)]
enum Status {
    Ok,
    Fail,
    NoData,
}

#[derive(Clone)]
struct Run {
    scenario: &'static str,
    site: &'static str,
    kind: Kind,
    status: Status,
    /// Номер шага (с 1), на котором остановились.
    at: usize,
    why: String,
    passed: usize,
    total: usize,
    nodata: usize,
    misses: Vec<String>,
    times: Vec<(&'static str, f64)>,
    /// (формат, символов).
    sizes: Vec<(&'static str, usize)>,
    /// Клиент запустился.
    ran: bool,
    /// Шагов, не засчитанных из-за недействительного сценария (сам Chrome его не проходит), и с какого шага.
    invalid: usize,
    /// Chrome упал со стороны страницы (ожидание не выполнилось, элемента нет в DOM), а не из-за измерителя.
    page_cause: bool,
    /// Сбой измерителя на этом прогоне (запуск, прокси, каталог, ожидание тишины).
    meter: bool,
    /// Окно/экран Chrome не совпали с профилем: ошибка прогона.
    view_err: Option<String>,
    invalid_at: usize,
    /// Сценарий пройден, но лишние запросы движка не сверены: эталон Chrome сценарий не прошёл.
    reqs_unverified: bool,
    /// Число запросов в журнале архива после каждого выполненного шага.
    marks: Vec<usize>,
    /// Заметки измерителя: выбор элемента, ошибки и таймауты ожидания тишины.
    notes: Vec<String>,
    /// У эталона Chrome: отдельные прогоны, из которых собрано объединение.
    parts: Vec<Run>,
    /// Запросы страницы к архиву: (метод и адрес, промах).
    reqs: Vec<(String, bool)>,
    /// Полное сообщение ошибки шага (Call log Playwright); в `why` — только первая строка.
    detail: String,
}

/// Промахи архива в порядке прихода. Иконка вкладки запрашивается самим браузером и к действиям шага не относится.
fn misses_of(rp: &Replay) -> Vec<String> {
    rp.requests().into_iter().filter(|r| r.1).map(|r| r.0).filter(|u| !u.split(['?', '#']).next().unwrap_or("").ends_with("/favicon.ico")).collect()
}

/// Ошибка шага: `page` — отказ со стороны страницы (условие не выполнилось, элемента нет в DOM), иначе сбой клиента или измерителя.
struct StepErr {
    msg: String,
    page: bool,
}

impl From<String> for StepErr {
    fn from(msg: String) -> Self {
        StepErr { msg, page: false }
    }
}

impl From<&str> for StepErr {
    fn from(msg: &str) -> Self {
        StepErr { msg: msg.to_string(), page: false }
    }
}

fn page_err(msg: String) -> StepErr {
    StepErr { msg, page: true }
}

/// Значение ответа `evaluate` MCP. Не-JSON (`undefined`, `NaN`, функция) сервер описывает строкой
/// `(not JSON) <тип>` (`crates/mcp/src/server.rs`); это не строка страницы, и истиной для `Wait` оно быть не должно.
fn mcp_eval_value(t: String) -> Value {
    if t.starts_with("(not JSON) ") {
        return Value::Null;
    }
    serde_json::from_str(&t).unwrap_or(Value::String(t))
}

fn eval_bool(c: &mut Client, js: &str) -> Result<bool, String> {
    let v = c.call(&Op::Eval(js))?.value;
    Ok(match v {
        Value::Bool(b) => b,
        Value::Null => false,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    })
}

/// Выполняет шаг; `Ok` — шаг пройден. `last_text` — последний текстовый снимок, `sizes` — размеры снимков.
fn exec(c: &mut Client, step: &Step, url: &str, r: &Reference, last_text: &mut String, sizes: &mut Vec<(&'static str, usize)>, notes: &mut Vec<String>) -> Result<(), StepErr> {
    match step {
        Goto => c.call(&Op::Goto(url)).map(|_| ()).map_err(StepErr::from),
        Title => {
            let t = c.call(&Op::Eval("document.title"))?.value;
            let got = norm(t.as_str().unwrap_or(""));
            let want: String = r.title.chars().take(20).collect();
            if !want.is_empty() && got.contains(&want) { Ok(()) } else { Err(page_err(format!("title {got:?}, в архиве {:?}", r.title))) }
        }
        SnapText => {
            let t = c.call(&Op::Text)?.text;
            if t.trim().is_empty() {
                return Err("пустой снимок".into());
            }
            sizes.push((if matches!(c, Client::Mcp(_)) { "md" } else { "text" }, t.chars().count()));
            *last_text = t;
            Ok(())
        }
        SnapAria => {
            let t = c.call(&Op::Aria)?.text;
            if t.trim().is_empty() {
                return Err("пустой aria-снимок".into());
            }
            sizes.push(("aria", t.chars().count()));
            Ok(())
        }
        SnapRef => {
            if r.words.is_empty() {
                return Err("в архиве нет текста для сверки".into());
            }
            let t = last_text.to_lowercase();
            let hit = r.words.iter().filter(|w| t.contains(w.as_str())).count();
            if hit * 10 >= r.words.len() * 7 { Ok(()) } else { Err(format!("слов архива в снимке {hit}/{}", r.words.len()).into()) }
        }
        Click(roles, name) => {
            let t = match c.call(&Op::Click(roles, name)) {
                Ok(r) => r.text,
                Err(e) => return Err(StepErr { page: c.element_missing(), msg: e }),
            };
            if !t.is_empty() {
                notes.push(t);
            }
            Ok(())
        }
        Fill(roles, name, text) => c.call(&Op::Fill(roles, name, text)).map(|_| ()).map_err(|e| StepErr { page: c.element_missing(), msg: e }),
        Press(k) => c.call(&Op::Press(k)).map(|_| ()).map_err(StepErr::from),
        Scroll(dy) => c.call(&Op::Scroll(*dy)).map(|_| ()).map_err(StepErr::from),
        Back => c.call(&Op::Back).map(|_| ()).map_err(StepErr::from),
        Forward => c.call(&Op::Forward).map(|_| ()).map_err(StepErr::from),
        Wait(js) => {
            let end = Instant::now() + WAIT_LIMIT;
            loop {
                if eval_bool(c, js)? {
                    return Ok(());
                }
                if Instant::now() > end {
                    return Err(page_err(format!("условие не наступило за {} с: {js}", WAIT_LIMIT.as_secs())));
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        }
        Count(js, needle) => {
            let got = c.call(&Op::Eval(js))?.value.as_f64().unwrap_or(-1.0);
            // для «<тег» совпадение должно кончаться на границе имени: «<p» — не «<path»
            let tag = needle.strip_prefix('<').is_some_and(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()));
            let want = r.html.match_indices(needle).filter(|(i, _)| !tag || !r.html[i + needle.len()..].starts_with(|c: char| c.is_ascii_alphanumeric())).count() as f64;
            if want > 0.0 && got >= want * 0.9 && got <= want * 1.1 { Ok(()) } else { Err(page_err(format!("на странице {got}, в архиве {want}"))) }
        }
    }
}

fn make_env(kind: Kind, rp: &Replay, tag: &str) -> Result<Env, String> {
    let dir = Path::new(collect::TMP_BASE).join(format!("agent-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("session")).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("ca.pem"), &rp.ca_pem).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("driver.js"), DRIVER_JS).map_err(|e| e.to_string())?;
    let chrome = if kind == Kind::Chrome {
        let bin = collect::chrome_bin_for(&collect::cfg()?, false)?;
        let p = crate::sites::ref_conditions()?;
        let mut args = crate::sites::chrome_flags(Some(rp), &p);
        args.retain(|a| !a.starts_with("--headless"));
        // то же окно и экран, что у untra из профиля: страницы (например Vector) раскладываются по ширине окна
        let sc = &p.screen;
        let ctx = json!({
            "viewport": {"width": sc.window.inner_width, "height": sc.window.inner_height},
            "screen": {"width": sc.width, "height": sc.height},
            "deviceScaleFactor": sc.device_pixel_ratio,
            "timezoneId": p.locale.timezone
        });
        // UA и Accept-Language — как в sites.rs: подмена на уровне CDP, без locale Playwright (он переписывает navigator.languages)
        let emu = crate::sites::ua_override(&p);
        Some((bin, args, json!({"ctx": ctx, "emu": emu}).to_string()))
    } else {
        None
    };
    Ok(Env { chrome, profile: collect::ref_profile(), ca: dir.join("ca.pem"), session: dir.join("session"), proxy: format!("http://127.0.0.1:{}", rp.port), driver: dir.join("driver.js") })
}

impl Run {
    /// Сценарий недействителен, если все прогоны Chrome с окном профиля упали на одном шаге и не из-за промаха архива.
    fn invalid_chrome_at(&self) -> Option<usize> {
        if !self.ran || self.parts.is_empty() || self.status == Status::Ok {
            return None;
        }
        let at = self.parts[0].at;
        let same = self.parts.iter().all(|p| p.ran && p.status == Status::Fail && p.page_cause && p.at == at && p.misses.is_empty());
        same.then_some(at)
    }

    /// Запросы эталона до шага n включительно (n = 0 — весь сценарий) по всем прогонам Chrome.
    fn upto(&self, n: usize) -> Vec<(String, bool)> {
        let runs: Vec<&Run> = if self.parts.is_empty() { vec![self] } else { self.parts.iter().collect() };
        let mut v = Vec::new();
        for r in runs {
            let end = if n == 0 { r.reqs.len() } else { r.marks.get(n - 1).copied().unwrap_or(r.reqs.len()).min(r.reqs.len()) };
            v.extend(r.reqs[..end].iter().cloned());
        }
        v
    }
}

/// Ключ запроса для сверки: метод, схема, хост, путь и отсортированные ИМЕНА параметров query; значения, фрагмент и тело не сравниваются.
fn req_key(r: &str) -> String {
    let (method, url) = r.split_once(' ').unwrap_or(("", r));
    let url = url.split('#').next().unwrap_or("");
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let mut names: Vec<&str> = query.split('&').filter(|p| !p.is_empty()).map(|p| p.split('=').next().unwrap_or("")).collect();
    names.sort_unstable();
    names.dedup();
    format!("{method} {base}?{}", names.join("&"))
}

/// Запрос движка, которого нет среди запросов Chrome (любых: найденных и промахов) по ключу `req_key`.
fn extra_of(all: &[String], chrome: &Run, n: usize) -> Option<String> {
    let cm: Vec<String> = chrome.upto(n).iter().map(|r| req_key(&r.0)).collect();
    all.iter().find(|u| !cm.contains(&req_key(u))).cloned()
}

/// Chrome прошёл шаг n (n = 0 — весь сценарий): только тогда сравнение «лишних» запросов применимо.
fn chrome_passed(c: &Run, n: usize) -> bool {
    c.ran && if n == 0 { c.status == Status::Ok } else { c.status == Status::Ok || c.at > n }
}

/// «Нет данных» — только если шаг упал на том же шаге, что и у Chrome, и промах есть среди промахов Chrome.
fn judge_misses(all: &[String], chrome: Option<&Run>, n: usize) -> Result<Vec<String>, String> {
    let Some(c) = chrome.filter(|c| c.ran) else {
        return Err("вероятно архив: промах есть, но прогона Chrome для сверки нет".into());
    };
    if chrome_passed(c, n) {
        return Err(match extra_of(all, c, n) {
            Some(u) => format!("лишний запрос движка (Chrome его не делал): {u}"),
            None => format!("Chrome прошёл шаг {n} при том же промахе: {}", all[0]),
        });
    }
    if c.at != n {
        return Err(format!("вероятно архив: Chrome упал раньше (шаг {}), шаг {n} не подтверждён", c.at));
    }
    let cm: Vec<String> = c.upto(n).iter().filter(|r| r.1).map(|r| req_key(&r.0)).collect();
    if all.iter().any(|u| cm.contains(&req_key(u))) {
        Ok(all.to_vec())
    } else {
        Err(format!("вероятно архив: промах {} Chrome не делал, на шаге {n} он тоже упал", all[0]))
    }
}

fn merge_chrome(parts: Vec<Run>) -> Run {
    let mut a = parts[0].clone();
    for b in &parts[1..] {
        a.ran = a.ran && b.ran;
        if b.status != Status::Ok && (a.status == Status::Ok || b.at < a.at) {
            a.status = b.status.clone();
            a.at = b.at;
            a.why = b.why.clone();
        }
        a.passed = a.passed.min(b.passed);
    }
    a.view_err = parts.iter().find_map(|p| p.view_err.clone());
    a.parts = parts;
    a
}

/// Прогон клиента; если нашёлся лишний запрос, ещё два прогона (всего три): плавающее видно по счётчику, итог — прогон с лишним запросом.
fn apply_invalid(mut run: Run, chrome: &Run) -> Run {
    let Some(c) = chrome.invalid_chrome_at() else { return run };
    if run.status != Status::Ok && run.at < c {
        return run;
    }
    run.invalid = run.total + 1 - c;
    run.invalid_at = c;
    run.passed = run.passed.min(c - 1);
    if run.status != Status::Ok {
        run.why = format!("сценарий не по Chrome с шага {c} (Chrome упал на нём во всех {} прогонах): {}", chrome.parts.len(), run.why);
        run.status = Status::Ok;
        run.reqs_unverified = true;
        run.nodata = 0;
        run.misses.clear();
    }
    run
}

fn run_client(sc: &'static Scenario, site: &Site, kind: Kind, tag: &str, chrome: &Run) -> Run {
    apply_invalid(run_client_raw(sc, site, kind, tag, chrome), chrome)
}

fn run_client_raw(sc: &'static Scenario, site: &Site, kind: Kind, tag: &str, chrome: &Run) -> Run {
    let first = run_scenario(sc, site, kind, tag, Some(chrome));
    if !first.why.contains("лишний запрос") {
        return first;
    }
    let mut bad = vec![first];
    let mut clean = 0;
    for k in 2..=3 {
        let r = run_scenario(sc, site, kind, &format!("{tag}-r{k}"), Some(chrome));
        if r.why.contains("лишний запрос") {
            bad.push(r);
        } else {
            clean += 1;
        }
    }
    let mut out = bad.remove(0);
    out.notes.push(format!("лишний запрос повторился в {} из 3 прогонов клиента (чистых: {clean})", bad.len() + 1));
    out
}

/// Окно, экран, язык, пояс, платформа и UA Chrome против профиля (`sites::check_view`). Без `accept` (страница ещё
/// ничего не запрашивала) заголовок Accept-Language не сверяется: берётся ожидаемое значение.
fn check_chrome_view(c: &mut Client, accept: Option<String>) -> Result<(), String> {
    let js = "[window.innerWidth, window.innerHeight, window.devicePixelRatio, screen.width, screen.height, navigator.language, Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.platform, navigator.userAgent, navigator.languages.join(',')]";
    let p = crate::sites::ref_conditions()?;
    let view = c.call(&Op::Eval(js)).map(|r| r.value).map_err(|e| format!("Chrome: не снять окно: {e}"))?;
    let obs = json!({"view": view, "accept_language": accept.unwrap_or_else(|| p.net.accept_language.clone())});
    crate::sites::check_view("Chrome", &obs, &p)
}

/// Сбой измерителя: прогон Chrome упал не со стороны страницы и не из-за промаха архива, либо помечен сбоем настройки.
fn meter_fail(p: &Run) -> bool {
    p.status == Status::Fail && (p.meter || p.view_err.is_some() || (p.kind == Kind::Chrome && !p.page_cause && p.misses.is_empty()))
}

fn run_scenario(sc: &'static Scenario, site: &Site, kind: Kind, tag: &str, chrome: Option<&Run>) -> Run {
    let mut run = Run { scenario: sc.id, site: sc.site, kind, status: Status::Ok, at: 0, why: String::new(), passed: 0, total: sc.steps.len(), nodata: 0, misses: Vec::new(), times: Vec::new(), sizes: Vec::new(), ran: false, invalid: 0, page_cause: false, meter: false, view_err: None, invalid_at: 0, reqs_unverified: false, reqs: Vec::new(), marks: Vec::new(), notes: Vec::new(), parts: Vec::new(), detail: String::new() };
    let arch = match Archive::load(&site.arch_dir()) {
        Ok(a) => a,
        Err(e) => {
            run.status = Status::NoData;
            run.at = 1;
            run.why = format!("архива нет: {}", short(&e));
            run.nodata = run.total;
            return run;
        }
    };
    let reference = Reference::of(&arch);
    let rp = match start_replay(arch, kind == Kind::Chrome) {
        Ok(r) => r,
        Err(e) => {
            run.status = Status::Fail;
            run.at = 1;
            run.why = format!("прокси архива: {}", short(&e));
            run.meter = true;
            return run;
        }
    };
    let env = match make_env(kind, &rp, tag) {
        Ok(e) => e,
        Err(e) => {
            run.status = Status::Fail;
            run.at = 1;
            run.why = format!("каталог/Chrome: {e}");
            run.meter = true;
            return run;
        }
    };
    let mut client = match start_client(kind, &env) {
        Ok(c) => c,
        Err(e) => {
            run.status = Status::Fail;
            run.at = 1;
            run.meter = true;
            run.why = format!("{}: {e}", if is_timeout(&e) { "таймаут шага 1 (запуск клиента)".to_string() } else { "запуск клиента".to_string() });
            return run;
        }
    };
    run.ran = true;
    if kind == Kind::Chrome {
        // сразу после запуска, до шага 1: падение goto не отменяет сверку
        if let Err(e) = check_chrome_view(&mut client, None) {
            run.view_err = Some(e.clone());
            run.status = Status::Fail;
            run.at = 1;
            run.why = format!("окно Chrome не совпало с профилем: {e}");
            client.close();
            return run;
        }
    }
    let started = Instant::now();
    let mut last_text = String::new();
    for (i, step) in sc.steps.iter().enumerate() {
        let n = i + 1;
        if started.elapsed() > SCENARIO_LIMIT {
            run.status = Status::Fail;
            run.at = n;
            run.why = format!("таймаут шага {n}: сценарий дольше {} с", SCENARIO_LIMIT.as_secs());
            break;
        }
        let t0 = Instant::now();
        let k0 = run.notes.len();
        let r = exec(&mut client, step, &site.url, &reference, &mut last_text, &mut run.sizes, &mut run.notes);
        let extra = client.take_notes();
        for x in extra {
            if !run.notes.contains(&x) {
                run.notes.push(x);
            }
        }
        for x in &mut run.notes[k0..] {
            *x = format!("шаг {n}: {x}");
        }
        run.marks.push(rp.requests().len());
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        match r {
            Ok(()) => {
                run.passed += 1;
                run.times.push((step.kind(), ms));
            }
            Err(se) => {
                let e = se.msg.clone();
                run.detail = client.take_detail().filter(|d| d.trim() != e.trim()).unwrap_or_default();
                let all = misses_of(&rp);
                let what = if is_timeout(&e) { format!("таймаут шага {n} ({}): {e}", step.kind()) } else { format!("{} ({})", short(&e), step.kind()) };
                run.at = n;
                if kind == Kind::Chrome || all.is_empty() {
                    if kind == Kind::Chrome {
                        run.misses = all;
                        // со стороны страницы — только явный отказ условия или код драйвера «нет элемента»; всё остальное — сбой измерителя
                        run.page_cause = se.page && !is_timeout(&e);
                    }
                    run.status = Status::Fail;
                    run.why = what;
                } else {
                    match judge_misses(&all, chrome, n) {
                        Ok(m) => {
                            run.status = Status::NoData;
                            run.nodata = run.total - n + 1;
                            run.misses = m;
                            run.why = what;
                        }
                        Err(why) => {
                            run.status = Status::Fail;
                            run.why = format!("{what}; {why}");
                        }
                    }
                }
                break;
            }
        }
    }
    match client.call(&Op::Quiet) {
        Ok(r) if !r.text.is_empty() => run.notes.push(format!("ожидание тишины: {}", r.text)),
        Ok(_) => {}
        Err(e) => {
            run.notes.push(format!("ожидание тишины: ошибка {e}"));
            if run.status == Status::Ok {
                run.status = Status::Fail;
                run.at = sc.steps.len();
                run.passed = run.passed.saturating_sub(1);
                run.meter = true;
                run.why = format!("ожидание тишины сети перед сбором запросов: {e}");
            }
        }
    }
    if kind == Kind::Chrome && run.passed >= 1 {
        // полная сверка, включая Accept-Language, который видит прокси после первого запроса страницы
        if let Err(e) = check_chrome_view(&mut client, rp.accept_language()) {
            run.view_err = Some(e);
        }
    }
    run.reqs = rp.requests();
    // сверять запросы не с чем: Chrome сценарий не прошёл — «пройдено» без сверки, отдельным счётом
    run.reqs_unverified = run.status == Status::Ok && kind != Kind::Chrome && !chrome.is_some_and(|c| chrome_passed(c, 0));
    // сценарий прошёл, но движок запросил то, чего не просил Chrome (в том числе при goto), — красное
    if run.status == Status::Ok
        && kind != Kind::Chrome
        && let Some(c) = chrome.filter(|c| chrome_passed(c, 0))
        && let Some(u) = extra_of(&misses_of(&rp), c, 0)
    {
        run.status = Status::Fail;
        run.at = sc.steps.len();
        run.passed = run.passed.saturating_sub(1);
        run.why = format!("лишний запрос движка (Chrome его не делал): {u}");
    }
    client.close();
    let _ = std::fs::remove_dir_all(env.ca.parent().unwrap_or(Path::new("/nonexistent-agent")));
    run
}

// ---------- память ----------

struct Mem {
    kind: Kind,
    /// (вкладок, PSS МБ, RSS МБ).
    points: Vec<(usize, f64, f64)>,
    err: Option<String>,
}

fn measure_mem(site: &Site, kind: Kind) -> Mem {
    let mut m = Mem { kind, points: Vec::new(), err: None };
    let res = (|| -> Result<(), String> {
        let rp = start_replay(Archive::load(&site.arch_dir())?, false)?;
        let env = make_env(kind, &rp, &format!("mem-{}", kind.name()))?;
        let mut c = start_client(kind, &env)?;
        let r = (|| -> Result<(), String> {
            let sample = |c: &Client, tabs: usize, m: &mut Mem| {
                std::thread::sleep(Duration::from_millis(800));
                let s = tree_sample(c.pid());
                m.points.push((tabs, s.pss as f64 / 1048576.0, s.rss as f64 / 1048576.0));
            };
            c.call(&Op::Goto(&site.url))?;
            sample(&c, 1, &mut m);
            for _ in 1..MEM_TABS {
                c.call(&Op::NewTab(&site.url))?;
            }
            sample(&c, MEM_TABS, &mut m);
            Ok(())
        })();
        c.close();
        let _ = std::fs::remove_dir_all(env.ca.parent().unwrap_or(Path::new("/nonexistent-agent")));
        r
    })();
    if let Err(e) = res {
        m.err = Some(if is_timeout(&e) { format!("таймаут шага (память): {}", short(&e)) } else { short(&e) });
    }
    m
}

// ---------- сводка ----------

fn quantile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[(((v.len() - 1) as f64) * q).round() as usize]
}

fn pct(a: usize, b: usize) -> f64 {
    if b == 0 { 0.0 } else { a as f64 * 100.0 / b as f64 }
}

fn progress(runs: &[Run], k: Kind) -> (usize, usize, usize) {
    let rs = runs.iter().filter(|r| r.kind == k);
    let (mut ok, mut total, mut nd) = (0, 0, 0);
    for r in rs {
        ok += r.passed;
        total += r.total - r.nodata - r.invalid;
        nd += r.nodata;
    }
    (ok, total, nd)
}

const KNOWN_GAPS: &[&str] = &[
    "«нет данных» ставится, только если шаг упал, промахнувшийся URL есть и в запросах Chrome на том же архиве и Chrome упал на том же шаге; иначе FAIL («вероятно архив» или «лишний запрос движка»)",
    "асимметрия: MCP опрашивает готовность через wait_for network_idle короткими отрезками, CDP-драйвер ждёт load без него",
    "в архивах нет вторых страниц и ответов форм (запись наружу — только с подтверждения владельца): такие шаги идут как «нет данных»",
    "нет дифф-снимка после действия (agent-ux п.1): агент перечитывает весь снимок",
    "MCP по HTTP нет, только stdio",
    "Puppeteer, browser-use, Stagehand, Crawl4AI не проверены; проверен только Playwright connectOverCDP",
    "integrations/README.md:36 устарел: click, fill, type, press_key, scroll в server.rs есть",
    "у CDP-клиента нет markdown-снимка: размер сравнивается по innerText и ariaSnapshot",
];

fn write_outputs(runs: &[Run], chromes: &[Run], mems: &[Mem]) {
    let rs: Vec<Value> = runs
        .iter()
        .map(|r| {
            json!({"scenario": r.scenario, "site": r.site, "client": r.kind.name(), "status": match r.status { Status::Ok => "ok", Status::Fail => "fail", Status::NoData => "no_data" },
                "step": r.at, "why": r.why, "detail": r.detail, "passed": r.passed, "total": r.total, "no_data_steps": r.nodata, "misses": r.misses,
                "invalid_steps": r.invalid, "invalid_from": r.invalid_at, "requests_unverified": r.reqs_unverified,
                "times_ms": r.times.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>(), "sizes_chars": r.sizes.iter().map(|t| json!([t.0, t.1])).collect::<Vec<_>>()})
        })
        .collect();
    let ms: Vec<Value> = mems.iter().map(|m| json!({"client": m.kind.name(), "points_tabs_pss_rss_mb": m.points, "error": m.err})).collect();
    let _ = std::fs::write(REPORT, serde_json::to_string_pretty(&json!({"runs": rs, "memory": ms, "token_estimate": "chars/4"})).unwrap_or_default());
    let mut g = String::from("# n-agent: пробелы (создаёт `./x agent`, не чинить в этой задаче)\n\n## Известные\n");
    for k in KNOWN_GAPS {
        g.push_str(&format!("- {k}\n"));
    }
    g.push_str("\n## По прогону (сценарий, клиент, шаг, ожидалось)\n");
    for r in runs.iter().filter(|r| r.invalid > 0) {
        g.push_str(&format!("- [не по Chrome] {} / {} / с шага {}: {}\n", r.scenario, r.kind.name(), r.invalid_at, r.why));
    }
    for r in runs.iter().filter(|r| r.status != Status::Ok) {
        let tag = if r.status == Status::NoData { "нет данных" } else { "FAIL" };
        g.push_str(&format!("- [{tag}] {} / {} / шаг {}: {}", r.scenario, r.kind.name(), r.at, r.why));
        if !r.misses.is_empty() {
            g.push_str(&format!("; промахи архива: {}", r.misses.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
        }
        g.push('\n');
        if !r.detail.is_empty() {
            g.push_str("  Полное сообщение клиента:\n");
            for l in r.detail.lines() {
                g.push_str(&format!("    {l}\n"));
            }
        }
    }
    g.push_str("\n## Лишние запросы движка: те же хост и путь у Chrome (все прогоны, метод и URL)\n");
    for r in runs.iter().filter(|r| r.why.contains("лишний запрос")) {
        let Some(u) = r.why.split("Chrome его не делал): ").nth(1) else { continue };
        let url = u.split_once(' ').map_or(u, |x| x.1);
        let hp = url.split(['?', '#']).next().unwrap_or("");
        let ch = chromes.iter().find(|c| c.scenario == r.scenario);
        let mut seen: Vec<String> = Vec::new();
        for c in ch.map(|c| c.parts.iter()).into_iter().flatten() {
            for q in &c.reqs {
                if q.0.split_once(' ').map_or("", |x| x.1).split(['?', '#']).next() == Some(hp) {
                    seen.push(format!("{}{}", req_key(&q.0), if q.1 { " (промах архива)" } else { "" }));
                }
            }
        }
        let n_parts = ch.map_or(0, |c| c.parts.len());
        g.push_str(&format!("- {} / {}: {} (ключ сверки)\n  Chrome ({n_parts} прогонов): {}\n", r.scenario, r.kind.name(), req_key(u), if seen.is_empty() { "этого адреса не запрашивал".to_string() } else { seen.join(" ; ") }));
    }
    g.push_str("\n## Заметки измерителя\n");
    for r in runs.iter().chain(chromes.iter()).filter(|r| !r.notes.is_empty()) {
        g.push_str(&format!("- {} / {}: {}\n", r.scenario, r.kind.name(), r.notes.join(" | ")));
    }
    for m in mems.iter().filter(|m| m.err.is_some()) {
        g.push_str(&format!("- [FAIL] память / {}: {}\n", m.kind.name(), m.err.as_deref().unwrap_or("")));
    }
    let _ = std::fs::create_dir_all(Path::new(GAPS).parent().unwrap_or(Path::new("/Volumes/Untra/tmp")));
    let _ = std::fs::write(GAPS, g);
}

pub fn gate(out: &mut Out, _args: &[String]) -> bool {
    let bin = crate::untra_bin();
    let node = std::env::var("UNTRA_NODE").unwrap_or_else(|_| NODE.into());
    let pw = std::env::var("PLAYWRIGHT_CORE").unwrap_or_else(|_| PLAYWRIGHT.into());
    for (what, p) in [("untra", bin.display().to_string()), ("node", node), ("playwright", pw), ("профиль эталона", collect::ref_profile().display().to_string())] {
        if !Path::new(&p).exists() {
            out.line(format!("agent: сбой измерителя: нет {what}: {p}"));
            return false;
        }
    }
    let sites = match load_sites() {
        Ok(s) => s,
        Err(e) => {
            out.line(format!("agent: сбой измерителя: {e}"));
            return false;
        }
    };
    let mut runs: Vec<Run> = Vec::new();
    let mut chromes: Vec<Run> = Vec::new();
    for (i, sc) in SCENARIOS.iter().enumerate() {
        let Some(site) = sites.iter().find(|s| s.name == sc.site) else {
            out.line(format!("agent: сбой измерителя: сайта {} нет в sites.toml", sc.site));
            return false;
        };
        // эталон Chrome: один раз на сценарий, общий для обоих клиентов; в зачёт не идёт
        // эталон — объединение двух прогонов Chrome (часть запросов у него плавает)
        let parts: Vec<Run> = (1..=3).map(|k| run_scenario(sc, site, Kind::Chrome, &format!("{i}-chrome{k}"), None)).collect();
        let chrome = merge_chrome(parts);
        for kind in [Kind::Mcp, Kind::Cdp] {
            runs.push(run_client(sc, site, kind, &format!("{i}-{}", kind.name()), &chrome));
        }
        chromes.push(chrome);
    }
    let mut mems = Vec::new();
    if let Some(site) = sites.iter().find(|s| s.name == MEM_SITE) {
        for kind in [Kind::Mcp, Kind::Cdp] {
            mems.push(measure_mem(site, kind));
        }
    }
    write_outputs(&runs, &chromes, &mems);

    let part = |k: Kind| {
        let (ok, total, nd) = progress(&runs, k);
        let all = total + nd;
        let inv: usize = runs.iter().filter(|r| r.kind == k).map(|r| r.invalid).sum();
        let share = pct(nd + inv, all + inv);
        let warn = if share > 10.0 { format!(" ПРЕДУПРЕЖДЕНИЕ: исключено {share:.1} % шагов (>10 %)") } else { String::new() };
        format!("{} {ok}/{total} ({:.1} %), нет данных: {nd} ({:.1} % шагов, из знаменателя исключены){warn}", k.name(), pct(ok, total), pct(nd, all))
    };
    let meter = |k: Kind| -> usize {
        if k == Kind::Chrome { chromes.iter().flat_map(|c| c.parts.iter()).filter(|p| meter_fail(p)).count() } else { runs.iter().filter(|r| r.kind == k && meter_fail(r)).count() }
    };
    out.line(format!("шагов пройдено {} | {} | FAIL измеритель: MCP {}, CDP {}, Chrome {} (прогонов)", part(Kind::Mcp), part(Kind::Cdp), meter(Kind::Mcp), meter(Kind::Cdp), meter(Kind::Chrome)));
    let unver = |k: Kind| runs.iter().filter(|r| r.kind == k && r.reqs_unverified).count();
    out.line(format!("пройдено без сверки запросов (Chrome сценарий не прошёл): MCP {}, CDP {} (сценариев)", unver(Kind::Mcp), unver(Kind::Cdp)));
    let meter_failed = meter(Kind::Mcp) + meter(Kind::Cdp);
    for c in &chromes {
        for (i, p) in c.parts.iter().enumerate() {
            if meter_fail(p) {
                out.line(format!("FAIL измеритель: Chrome, {} прогон {}, шаг {}: {} (сценарий не исключается)", c.scenario, i + 1, p.at, p.why));
            }
        }
    }
    let inv = |k: Kind| {
        let v: Vec<&Run> = runs.iter().filter(|r| r.kind == k && r.invalid > 0).collect();
        format!("{k} сценариев {}, шагов {}", v.len(), v.iter().map(|r| r.invalid).sum::<usize>(), k = k.name())
    };
    out.line(format!("сценарий не по Chrome (сам Chrome с окном профиля падает на шаге во всех прогонах; в знаменатель не входит): {} | {}", inv(Kind::Mcp), inv(Kind::Cdp)));
    let cell = |r: &Run| match r.status {
        Status::Ok if r.invalid > 0 => format!("не по Chrome@{}", r.invalid_at),
        Status::Ok => "ok".to_string(),
        Status::Fail => format!("FAIL@{}", r.at),
        Status::NoData => format!("нет данных@{}", r.at),
    };
    out.line("асимметрия: у MCP готовность страницы опрашивается через wait_for network_idle (отрезки по 300 мс, только как насос цикла событий); у CDP goto ждёт load без него".to_string());
    for (pair, ch) in runs.chunks(2).zip(&chromes) {
        let (m, c) = (&pair[0], &pair[1]);
        out.line(format!("{:<28} MCP {:<16} CDP {:<16} Chrome(сверка) {}", m.scenario, cell(m), cell(c), cell(ch)));
    }
    // размеры: первый снимок каждого формата по сайту
    let mut lines: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for r in runs.iter().filter(|r| r.kind == Kind::Mcp) {
        if seen.contains(&r.site) || r.sizes.is_empty() {
            continue;
        }
        seen.push(r.site);
        let get = |k: Kind, f: &str| runs.iter().filter(|x| x.kind == k && x.site == r.site).flat_map(|x| x.sizes.iter()).find(|s| s.0 == f).map(|s| format!("{}зн/{}ток", s.1, s.1.div_ceil(4))).unwrap_or("-".into());
        lines.push(format!("снимок {:<12} MCP md {} aria {} | CDP text {} aria {}", r.site, get(Kind::Mcp, "md"), get(Kind::Mcp, "aria"), get(Kind::Cdp, "text"), get(Kind::Cdp, "aria")));
    }
    for l in lines.iter().take(6) {
        out.line(l.clone());
    }
    out.line("токены = символы/4 (оценка, точного токенизатора нет)");
    for kind_name in ["goto", "snapshot", "click", "fill", "press", "scroll", "history", "eval", "wait"] {
        let stat = |k: Kind| {
            let mut v: Vec<f64> = runs.iter().filter(|r| r.kind == k).flat_map(|r| r.times.iter()).filter(|t| t.0 == kind_name).map(|t| t.1).collect();
            if v.is_empty() { "-".to_string() } else { format!("{:.0}/{:.0}", quantile(&mut v, 0.5), quantile(&mut v, 0.95)) }
        };
        out.line(format!("шаг {:<9} мс мед/p95: MCP {:<10} CDP {}", kind_name, stat(Kind::Mcp), stat(Kind::Cdp)));
    }
    for m in &mems {
        let pts: Vec<String> = m.points.iter().map(|p| format!("{} вк. PSS {:.0}/RSS {:.0} МБ", p.0, p.1, p.2)).collect();
        out.line(format!("память {MEM_SITE} {}: {}{}", m.kind.name(), pts.join(", "), m.err.as_ref().map(|e| format!(" [{e}]")).unwrap_or_default()));
    }
    let gaps: Vec<String> = runs.iter().filter(|r| r.status != Status::Ok).map(|r| format!("{} {} шаг {}: {}", if r.status == Status::NoData { "нет данных" } else { "FAIL" }, r.kind.name(), r.at, r.scenario)).collect();
    out.line(format!("пробелы: {} (полный список — {GAPS}; JSON — {REPORT})", gaps.len() + KNOWN_GAPS.len()));
    if let Some(c) = chromes.iter().find(|c| c.view_err.is_some()) {
        out.line(format!("agent: ошибка прогона: {} ({})", c.view_err.as_deref().unwrap_or(""), c.scenario));
        return false;
    }
    // провал измерителя у клиента untra (не запустился, прокси, ожидание тишины) — мерить было нечем: не зелёное
    if meter_failed > 0 {
        out.line(format!("agent: FAIL измерителя у клиентов untra в {meter_failed} прогонах — замер неполный"));
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn exact_name_does_not_take_substring() {
        assert!(name_matches("History", "=History"));
        assert!(!name_matches("View history", "=History"));
        assert!(!name_matches("Cryptography rumors are getting more specific", "=More"));
        assert!(name_matches("View history", "history"));
    }

    use super::*;

    #[test]
    fn mcp_not_json_is_not_truthy() {
        assert_eq!(mcp_eval_value("(not JSON) undefined".into()), Value::Null);
        assert_eq!(mcp_eval_value("(not JSON) NaN".into()), Value::Null);
        assert_eq!(mcp_eval_value("true".into()), Value::Bool(true));
        assert_eq!(mcp_eval_value("\"(not JSON) x\"".into()), Value::String("(not JSON) x".into()));
        assert_eq!(mcp_eval_value("abc".into()), Value::String("abc".into()));
    }
}
