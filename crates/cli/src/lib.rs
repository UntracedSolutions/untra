//! `untra`: командная строка.
//!
//! Ключи и формы команд — `help.rs`.
#![forbid(unsafe_code)]

/// Every error line of the command line goes through the one cleaner of passwords in URLs; declared
/// before the modules so that all of them use it.
macro_rules! eprintln {
    ($($t:tt)*) => {
        std::eprintln!("{}", crate::proxy::scrub_userinfo(&format!($($t)*)))
    };
}

#[cfg(unix)]
mod broker;
mod capture;
mod cdp;
mod cdpbackend;
mod cdpctx;
mod cdpfetch;
mod cdpnet;
mod cdpruntime;
mod cdpserve;
mod cdpws;
mod collect;
#[cfg(unix)]
mod engine;
mod fetch;
mod fetchpage;
mod fileloader;
#[cfg(unix)]
mod frame;
mod fullpage;
mod gate;
mod handoff;
mod har;
mod help;
mod identity;
mod jobs;
#[cfg(unix)]
mod link;
mod mcp;
mod pageop;
mod profile_cmd;
mod profile_default;
mod profile_load;
mod proxy;
mod region;
mod savepage;
mod scriptcookies;
mod show;
mod tabs;
mod visible;
mod when;
mod netloader;
#[cfg(test)]
mod net_journal_tests;
#[cfg(test)]
mod net_journal_cost;

use std::process::ExitCode;

/// Адрес из командной строки: разбор `untra_url` (как `URL` в Chrome 157),
/// на границе перевод в `url::Url` для API net/page (долг ADR 038, задачи 2 и 4).
fn parse_url(input: &str) -> Result<untra_page::Url, String> {
    let k = untra_url::Url::parse(input);
    if !k.is_valid() {
        return Err("invalid URL".to_string());
    }
    untra_page::Url::parse(k.as_str()).map_err(|e| e.to_string())
}
use std::time::{Duration, Instant};

/// Верхний предел срока: больше — переполнение при сложении с текущим временем.
const MAX_TIME_LIMIT: Duration = Duration::from_secs(1_000_000_000);

/// Срок `30`, `30s` или `500ms` (число без единицы — секунды). Ноль, отрицательное, переполнение
/// и мусор — `None`.
fn time_limit(s: &str) -> Option<Duration> {
    let (number, per_second) = match s.strip_suffix("ms") {
        Some(n) => (n, 1000.0),
        None => (s.strip_suffix('s').unwrap_or(s), 1.0),
    };
    let seconds = number.parse::<f64>().ok()? / per_second;
    Duration::try_from_secs_f64(seconds).ok().filter(|d| !d.is_zero() && *d <= MAX_TIME_LIMIT)
}

/// Срок под прежним именем с `-ms`: целое число миллисекунд.
fn time_limit_ms(s: &str) -> Option<Duration> {
    s.parse::<u64>().ok().map(Duration::from_millis).filter(|d| !d.is_zero() && *d <= MAX_TIME_LIMIT)
}

/// Текст ошибки срока: значение — через [`shown`].
fn bad_time_limit(flag: &str, s: &str) -> String {
    let expected = if flag.ends_with("-ms") { "a positive integer of milliseconds" } else { "a positive time like 30, 30s or 500ms" };
    format!("{flag}: {expected}, not \"{}\"", shown(s))
}

/// Предел цикла событий после загрузки по умолчанию (`--idle-ms`).
const IDLE_MS: u64 = 1000;
/// Предел числа задач цикла после загрузки.
const IDLE_TASKS: usize = 100_000;
/// Общий срок одной загрузки по сети по умолчанию (`--timeout-ms`): документ —
/// вся навигация с редиректами и телом, подресурс — его запрос. У Chrome общего
/// срока нет; 30 с — срок навигации Puppeteer и Playwright
/// (`untra_page::NAVIGATION_TIMEOUT`).
const TIMEOUT_MS: u64 = 30_000;
/// Предел тела ответа после распаковки по умолчанию (`--max-body-bytes`), 64 МиБ.
/// У Chrome предела нет (вкладку убивает нехватка памяти); здесь — защита
/// процесса от бомбы распаковки: настоящие документы и скрипты на порядки меньше.
const MAX_BODY_BYTES: u64 = 64 << 20;

/// Число правок между словами (вставка, удаление, замена, перестановка соседних букв).
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            d[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let swapped = i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1];
                let best = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
                if swapped { best.min(d[i - 2][j - 2] + 1) } else { best }
            };
        }
    }
    d[a.len()][b.len()]
}

/// «, did you mean '…'?» по ближайшему из `known`; далёкое не предлагается.
fn did_you_mean(word: &str, known: &[&str]) -> String {
    let best = known.iter().map(|k| (edits(word, k), k)).min_by_key(|(n, _)| *n);
    match best {
        Some((n, k)) if (1..=2).contains(&n) && n < word.trim_start_matches('-').chars().count() => format!(", did you mean '{k}'?"),
        _ => String::new(),
    }
}

/// Введённое слово для сообщения об ошибке, без секретов: у ключа `--ключ=значение` — только имя,
/// у адреса — без userinfo; похожее на учётные данные без схемы не повторяется.
fn shown(word: &str) -> String {
    if word.starts_with('-') {
        // A value glued to the key, after `=`, a space or `:`, may be a secret.
        let name = word.split(['=', ' ', ':']).next().unwrap_or_default();
        // A short key with a glued address: what follows the key is a login.
        let glued = !word.starts_with("--") && (word.contains('@') || word.contains("%40"));
        return name.chars().take(if glued { 2 } else { usize::MAX }).collect();
    }
    let start = word.find("://").map_or(0, |i| i + 3);
    if let Some(at) = word[start..].rfind('@') {
        return format!("{}{}", &word[..start], &word[start + at + 1..]);
    }
    // `хост:порт:логин:пароль` и `логин:пароль%40хост`.
    if word.to_ascii_lowercase().contains("%40") || start == 0 && !word.starts_with('[') && word.matches(':').count() >= 2 {
        return "(not shown)".to_string();
    }
    word.to_string()
}

/// Сообщение о неизвестном аргументе: по имени и с ближайшим похожим.
fn unknown_message(arg: &str, known: &[&str]) -> String {
    let name = shown(arg);
    if arg.starts_with('-') && name != arg && known.contains(&name.as_str()) {
        return format!("'{name}=…' is not accepted: write the value as a separate argument, '{name} <value>'");
    }
    format!("unknown argument '{name}'{}", did_you_mean(&name, known))
}

fn unknown_arg(cmd: &str, arg: &str, known: &[&str]) -> fetch::Usage {
    eprintln!("untra {cmd}: {}", unknown_message(arg, known));
    fetch::Usage
}

/// Последняя строка ошибки разбора вместо полной справки; код 2.
fn usage_error(cmd: &str) -> ExitCode {
    eprintln!("see 'untra {cmd} --help'");
    ExitCode::from(2)
}

/// Подкоманды; любое другое первое слово — адрес, файл или ключ `fetch`.
const COMMANDS: &[&str] = &["run", "fetch", "mcp", "cdp", "profile", "identity", "engine", "features", "help"];

/// Ключи `run`.
const RUN_FLAGS: &[&str] = &[
    "--url", "--profile", "--user-agent", "--dnt", "--gpc", "--eval", "--init-script", "--world", "--idle-ms", "--idle-from", "--after-eval-ms", "--script-timeout-ms", "--virtual-time", "--stats",
    "--unimplemented", "--stress-gc", "--allow-net", "--proxy", "--proxy-auth-file", "--proxy-bypass", "--ca-file",
    "--resolve", "--allow-private", "--timeout", "--connect-timeout", "--timeout-ms", "--connect-timeout-ms", "--max-body-bytes", "--fonts-dir",
    "--show", "--net-log", "--net-bodies", "--har", "--console-log", "--save-page",
    "--timezone", "--tz", "--lang", "--geo",
];

/// Пиковый RSS процесса в байтах.
fn peak_rss() -> u64 {
    // Linux: `ru_maxrss` переживает execve (берёт высшую отметку родителя после fork),
    // поэтому под большим родителем (`./x ratchet`) он завышен. `VmHWM` — пик своего
    // адресного пространства, после exec считается заново.
    #[cfg(target_os = "linux")]
    if let Some(kb) = std::fs::read_to_string("/proc/self/status").ok().and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("VmHWM:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
    }) {
        return kb * 1024;
    }
    #[cfg(unix)]
    {
        use nix::sys::resource::{UsageWho, getrusage};
        let max = getrusage(UsageWho::RUSAGE_SELF)
            .map(|u| u.max_rss())
            .unwrap_or(0);
        let max = u64::try_from(max).unwrap_or(0);
        // macOS отдаёт байты, Linux — килобайты.
        if cfg!(target_os = "macos") {
            max
        } else {
            max * 1024
        }
    }
    // Не unix: пик RSS не отдаём.
    #[cfg(not(unix))]
    0
}

/// Анонимная (не файловая) часть RSS в байтах на момент вызова; 0 — платформа не отдаёт.
/// Пик RSS на Linux в основном состоит из страниц самого бинаря и библиотек, подгруженных
/// с диска, и зависит от раскладки кода и кэша страниц ОС (ADR 062); расход памяти
/// страницей показывает анонимная часть.
fn anon_rss() -> u64 {
    #[cfg(target_os = "linux")]
    if let Some(kb) = std::fs::read_to_string("/proc/self/status").ok().and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("RssAnon:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
    }) {
        return kb * 1024;
    }
    0
}

/// Флаги сети `untra run` (как у `untra fetch`).
#[derive(Default)]
struct NetFlags {
    allow_net: bool,
    proxy: proxy::ProxyArgs,
    ca_file: Option<String>,
    resolve: Vec<untra_net::ResolveOverride>,
    allow_private: bool,
    timeout: Option<Duration>,
    connect_timeout: Option<Duration>,
    max_body_bytes: Option<u64>,
}

impl NetFlags {
    fn any(&self) -> bool {
        self.allow_net
            || self.proxy.any()
            || self.ca_file.is_some()
            || !self.resolve.is_empty()
            || self.allow_private
            || self.timeout.is_some()
            || self.connect_timeout.is_some()
            || self.max_body_bytes.is_some()
    }

    /// Общий срок загрузки.
    fn timeout(&self) -> Duration {
        self.timeout.unwrap_or(Duration::from_millis(TIMEOUT_MS))
    }

    fn builder(self, profile: untra_profile::Profile, proxy: proxy::Proxy) -> Result<untra_net::ClientBuilder, String> {
        let timeout = self.timeout();
        let connect = self.connect_timeout.unwrap_or(timeout);
        let mut b = untra_net::Client::builder(profile)
            .allow_private(self.allow_private)
            .timeout(timeout)
            .connect_timeout(connect)
            .max_body_bytes(self.max_body_bytes.unwrap_or(MAX_BODY_BYTES))
            .cache_size(untra_net::CACHE_MEMORY_BYTES);
        if let Some(p) = &self.ca_file {
            b = b.ca_pem(std::fs::read(p).map_err(|e| format!("{p}: {e}"))?);
        }
        for r in self.resolve {
            b = b.resolve(r);
        }
        if let Some(p) = proxy.url {
            b = b.proxy(p).proxy_bypass(proxy.bypass);
        }
        Ok(b)
    }
}

/// Строка о пределе цикла событий: `untra: цикл событий не опустел за {предел}: {причина}`.
fn idle_limit_message(limit: &str, reason: untra_page::IdleReason) -> String {
    let tail = match reason {
        untra_page::IdleReason::Busy { tasks, loads } => {
            format!("queue busy (tasks {tasks}, loads {loads})")
        }
        untra_page::IdleReason::Timer { next_in, timers } => {
            format!("timer in {} ms ({timers} timers total)", next_in.as_millis())
        }
        untra_page::IdleReason::Frame { next_in } => {
            format!("animation frame in {} ms", next_in.as_millis())
        }
        untra_page::IdleReason::IdlePeriod { next_in } => {
            format!("idle period in {} ms", next_in.as_millis())
        }
        untra_page::IdleReason::Background { engine, workers } => match (engine, workers) {
            (true, true) => "held by background engine tasks and workers".to_string(),
            (true, false) => "held by background engine tasks".to_string(),
            (false, true) => "held by workers".to_string(),
            (false, false) => unreachable!("Background without a reason"),
        },
    };
    format!("untra: event loop did not go idle in {limit}: {tail}")
}

/// Цикл событий страницы до простоя или предела; о пределе — сообщение в stderr. Запрошенная страницей
/// навигация текущего окна останавливает ожидание простоя (Chrome уходит с документа сразу после запроса,
/// `FrameLoader::StartNavigation`): её исполняет `follow_navigations`. Пределы — одни на весь вызов.
fn settle_page(page: &mut untra_page::Page, limits: untra_page::RunLimits, idle_ms: u64) {
    let limit = match page.run_until_idle_or_navigation(limits) {
        None | Some(untra_page::RunOutcome::Idle) => return,
        Some(untra_page::RunOutcome::TaskLimit) => format!("{IDLE_TASKS} tasks"),
        Some(untra_page::RunOutcome::TimeLimit) => format!("{idle_ms} ms"),
    };
    eprintln!("{}", idle_limit_message(&limit, page.idle_reason()));
}

/// Шаг цикла в ожидании `load`: как часто сверяются журнал событий страницы и срок.
const LOAD_STEP: Duration = Duration::from_millis(10);

/// Окно `--idle-ms` запуска `run`: конец один на всю цепочку навигаций.
struct IdleWindow {
    ms: u64,
    /// `None` — окно ещё не открыто: ждём `load` главного документа (`--idle-from load`).
    end: Option<Instant>,
    load_timeout: Duration,
    load_end: Instant,
}

impl IdleWindow {
    /// Цикл событий страницы: до открытия окна — ожидание `load`, дальше — остаток окна ([`settle_page`]).
    /// Возврат раньше конца окна — простой или запрошенная навигация.
    fn settle(&mut self, page: &mut untra_page::Page) {
        let end = match self.end {
            Some(end) => end,
            None if self.await_load(page) => *self.end.insert(Instant::now() + Duration::from_millis(self.ms)),
            None => return,
        };
        let max_time = end.saturating_duration_since(Instant::now());
        settle_page(page, untra_page::RunLimits { max_tasks: IDLE_TASKS, max_time }, self.ms);
    }

    /// Гонит цикл до события `load` главного документа. `false` — страница запросила навигацию раньше него
    /// (ждём `load` нового документа); `true` — открывать окно: `load` наступил или уже не дождаться.
    fn await_load(&self, page: &mut untra_page::Page) -> bool {
        let mut idle = false;
        loop {
            let events = page.take_lifecycle_events();
            if events.iter().any(|e| e.frame == untra_page::FrameId::MAIN && e.kind == untra_page::Lifecycle::Load) {
                return true;
            }
            let left = self.load_end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                eprintln!("untra: load did not fire in {} ms", self.load_timeout.as_millis());
                return true;
            }
            if page.has_requested_navigation() {
                return false;
            }
            if idle {
                eprintln!("untra: load did not fire: the event loop is idle");
                return true;
            }
            // По одной задаче: `load` виден сразу, как разослан. Простой при незаконченных загрузках цикл не объявляет.
            let limits = untra_page::RunLimits { max_tasks: 1, max_time: left.min(LOAD_STEP) };
            idle = page.run_until_idle_or_navigation(limits) == Some(untra_page::RunOutcome::Idle);
        }
    }
}

/// Переход — в журнал окна `--show`: до ответа страницы ещё нет.
fn note_navigation(opts: &untra_page::LoadOptions, url: &untra_page::Url) {
    if let Some(w) = &opts.watch {
        w.note(untra_page::ActionKind::Navigate(url.as_str().into()));
    }
}

/// Файл ключа `--init-script`.
fn read_script(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("--init-script: {}: {e}", shown(path)))
}

/// Значение ключа `--world`: просят ли изолированный мир.
fn isolated_world(value: &str) -> Result<bool, String> {
    match value {
        "page" => Ok(false),
        "isolated" => Ok(true),
        _ => Err(format!("--world: page or isolated, not \"{}\"", shown(value))),
    }
}

/// Навигация `url` запуска `run` не удалась (`failed`): отказ по имени в сертификате повторяется на соседнем имени `www`
/// (`FullPage::follow` — то же у вкладок MCP), прочее — `failed`.
fn retry_name(url: &untra_page::Url, failed: String, names: Option<&netloader::TabLoader>, opts: &untra_page::LoadOptions, automation: untra_page::Automation) -> Result<untra_page::Page, String> {
    match names.and_then(|n| netloader::NameRedirect::name_redirect(n, url, &failed)) {
        Some(to) => {
            note_navigation(opts, &to);
            untra_page::Page::load_url_with_automation(to, opts.clone(), automation)
        }
        None => Err(failed),
    }
}

/// Исполняет навигации верхнего окна, запрошенные страницей, пока они есть: прежняя страница уходит
/// (`fullpage::retire_page`), новый документ грузится `fullpage::request_document` с теми же параметрами запуска.
/// Цепочка не длиннее общего окна `window`; на каждую страницу — остаток окна.
/// Возвращает последнюю страницу и признак, что она сменилась; ошибка загрузки — код возврата запуска.
fn follow_navigations(
    mut page: untra_page::Page,
    names: Option<&netloader::TabLoader>,
    opts: &untra_page::LoadOptions,
    window: &mut IdleWindow,
    tap: Option<&collect::Tap>,
) -> Result<(untra_page::Page, bool), ExitCode> {
    let mut changed = false;
    while page.has_requested_navigation() {
        let Some(nav) = page.take_requested_navigation() else { break };
        if nav.is_blocked_popup() {
            eprintln!("untra: popup {} blocked: no user activation", untra_url::without_userinfo(nav.url.as_str()));
            continue;
        }
        if window.end.is_some_and(|end| end <= Instant::now()) {
            eprintln!("untra: navigation to {} not performed: total limit of {} ms exhausted", untra_url::without_userinfo(nav.url.as_str()), window.ms);
            break;
        }
        note_navigation(opts, &nav.url);
        let automation = page.automation();
        let again = automation.clone();
        let load = |opts| fullpage::request_document(&nav, opts, automation);
        // Консоль уходящего документа читается, пока он жив.
        let reader = tap.cloned();
        let retire = move |old: untra_page::Page| {
            if let Some(t) = &reader {
                return fullpage::retire_page_with(old, |p| t.read(p));
            }
            fullpage::retire_page(old);
        };
        let passed = gate::pass(Some(page), retire, opts.clone(), nav.url.scheme() == "about", false, load);
        if let (Some(prior), Err(e)) = (passed.prior, &passed.result) {
            // Ответ без документа: страница остаётся и работает дальше.
            eprintln!("untra: {}{e}", gate::STAYS);
            page = prior;
            window.settle(&mut page);
            continue;
        }
        page = match passed.result.or_else(|e| retry_name(&nav.url, e, names, opts, again)) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("untra: {e}");
                return Err(ExitCode::FAILURE);
            }
        };
        changed = true;
        window.settle(&mut page);
    }
    Ok((page, changed))
}

/// Каталог шрифтов запуска: `--fonts-dir <каталог>` (главнее) или `UNTRA_FONTS_DIR`. Ключ
/// разбирается как обычный: до первого значения-операнда подкоманды и не внутри значений других
/// ключей (`--eval '… --fonts-dir …'`). Нет каталога или в нём нет шрифтов — ошибка, не откат к
/// шрифтам хоста.
fn take_fonts_dir(args: &mut Vec<String>) -> Result<Option<std::path::PathBuf>, String> {
    let mut dir = std::env::var_os("UNTRA_FONTS_DIR").filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
    if let Some(i) = fonts_dir_key(args) {
        if i + 1 >= args.len() {
            return Err("--fonts-dir needs a directory".into());
        }
        dir = Some(std::path::PathBuf::from(args.remove(i + 1)));
        args.remove(i);
    }
    Ok(dir)
}

/// Применяет каталог шрифтов: только для подкоманд, которым нужны шрифты (не `--help`,
/// `--version`, `fetch`).
fn init_fonts_dir(dir: Option<std::path::PathBuf>) -> Result<(), String> {
    match dir {
        Some(d) => untra_page::set_fonts_dir(&d),
        None => Ok(()),
    }
}

/// Ключи подкоманд, берущие значение (`run`, `fetch`, `cdp`, `mcp`).
fn takes_value(key: &str) -> bool {
    matches!(
        key,
        "--bind"
            | "--ca-file"
            | "--concurrency"
            | "--connect-timeout"
            | "--connect-timeout-ms"
            | "--console-log"
            | "--dump"
            | "--engine"
            | "--eval"
            | "--file"
            | "--format"
            | "--geo"
            | "--har"
            | "--human-seed"
            | "--identity"
            | "--idle-ms"
            | "--idle-from"
            | "--init-script"
            | "--lang"
            | "--max-body-bytes"
            | "--max-connections"
            | "--min-interval"
            | "--mode"
            | "--net-log"
            | "--port"
            | "--profile"
            | "--proxy"
            | "--proxy-auth-file"
            | "--proxy-bypass"
            | "--ready-file"
            | "--remote-allow-origins"
            | "--resolve"
            | "--save-page"
            | "--screenshot"
            | "--script-timeout-ms"
            | "--selector"
            | "--session"
            | "--timeout"
            | "--timeout-ms"
            | "--timezone"
            | "--token-file"
            | "--tz"
            | "--url"
            | "--user-agent"
            | "--wait-until"
            | "--world"
    )
}

/// Позиция ключа `--fonts-dir`: значения ключей, берущих значение, пропускаются.
fn fonts_dir_key(args: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fonts-dir" => return Some(i),
            "--" => return None,
            a if a.starts_with("--") && !a.contains('=') && takes_value(a) => i += 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Командная строка `untra`: `args` — как у процесса, с именем программы первым; возврат — код процесса.
/// Аргумент не в Unicode — паника, как у `std::env::args`.
pub fn main(args: Vec<std::ffi::OsString>) -> i32 {
    let args = args.into_iter().skip(1).map(|a| a.into_string().unwrap()).collect();
    code_number(run_command(args))
}

/// Число из `ExitCode`: std его не отдаёт, но коды сравнимы, а значений 256.
fn code_number(code: ExitCode) -> i32 {
    (0..=u8::MAX).find(|n| ExitCode::from(*n) == code).map_or(1, i32::from)
}

/// `untra 0.1.0 (abcdef123)`; без git при сборке — без хеша (`build.rs`). Только для `--version`:
/// ни страница, ни сеть, ни CDP номера Untra не видят.
fn version() -> String {
    let hash = option_env!("UNTRA_BUILD_HASH").map(|h| format!(" ({h})")).unwrap_or_default();
    format!("untra {}{hash}", env!("CARGO_PKG_VERSION"))
}

fn run_command(mut args: Vec<String>) -> ExitCode {
    args.iter().for_each(|a| proxy::remember(a));
    let fonts_dir = match take_fonts_dir(&mut args) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("untra: {e}");
            return ExitCode::from(2);
        }
    };
    // `untra <адрес или файл>` = `untra fetch …`, ключи `fetch` могут идти раньше адреса.
    if let Some(first) = args.first().map(String::as_str) {
        let global = matches!(first, "-h" | "--help" | "--help-all" | "-V" | "--version");
        if first.starts_with('-') && !global {
            if !fetch::FLAGS.contains(&first) {
                let known: Vec<&str> = fetch::FLAGS.iter().copied().chain(["--help", "--help-all", "--version"]).collect();
                eprintln!("untra: {}", unknown_message(first, &known));
                return usage_error("fetch");
            }
            args.insert(0, "fetch".to_string());
        } else if !global && !COMMANDS.contains(&first) {
            if !fetch::is_target(first) {
                let name = shown(first);
                eprintln!("untra: unknown command '{name}'{}", did_you_mean(&name, COMMANDS));
                eprintln!("see 'untra --help'; to fetch a host of that name write https://{name}");
                return ExitCode::from(2);
            }
            args.insert(0, "fetch".to_string());
        }
    }
    // `--help` и `--version`: до разбора подкоманд (первым аргументом или сразу после имени подкоманды).
    let help = |a: Option<&String>| matches!(a.map(String::as_str), Some("-h" | "--help"));
    if help(args.first()) {
        println!("{}", help::SHORT);
        return ExitCode::SUCCESS;
    }
    if args.first().is_some_and(|a| a == "--help-all") && args.len() == 1 {
        println!("{}", help::all());
        return ExitCode::SUCCESS;
    }
    // `untra help [команда]`; у `profile` и `identity` справка общая с их подкомандами.
    if args.first().is_some_and(|a| a == "help") {
        let text = match &args[1..] {
            [] => Some(help::SHORT.to_string()),
            [cmd] if cmd == "help" => Some(help::SHORT.to_string()),
            [cmd, ..] if cmd == "profile" || cmd == "identity" => help::command(cmd),
            [cmd] => help::command(cmd),
            _ => None,
        };
        let Some(text) = text else {
            if args[1..] == ["engine"] {
                eprintln!("untra help: 'engine' is an internal process started by the broker; it has no help");
                eprintln!("see 'untra --help'");
                return ExitCode::from(2);
            }
            let name = args[1..].iter().map(|a| shown(a)).collect::<Vec<_>>().join(" ");
            eprintln!("untra help: no help for '{name}'{}", did_you_mean(&name, COMMANDS));
            eprintln!("see 'untra --help'");
            return ExitCode::from(2);
        };
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    if matches!(args.first().map(String::as_str), Some("profile" | "identity"))
        && args[1..].iter().any(|a| help(Some(a)))
        && let Some(text) = help::command(&args[0])
    {
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    // `fetch`: `-h` на месте любого ключа (значения ключей пропускаются).
    let mut value = false;
    let fetch_help = args.first().is_some_and(|a| a == "fetch")
        && args[1..].iter().any(|a| {
            if std::mem::take(&mut value) {
                return false;
            }
            value = takes_value(a);
            help(Some(a))
        });
    if fetch_help || help(args.get(1)) && matches!(args[0].as_str(), "run" | "fetch" | "cdp" | "mcp" | "features") {
        println!("{}", help::command(&args[0]).unwrap_or_default());
        return ExitCode::SUCCESS;
    }
    if matches!(args.first().map(String::as_str), Some("-V" | "--version")) && args.len() == 1 {
        println!("{}", version());
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("fetch") {
        // Page mode of `fetch` renders text: it needs the fonts directory like `run`.
        if let Err(e) = init_fonts_dir(fonts_dir.clone()) {
            eprintln!("untra: {e}");
            return ExitCode::from(2);
        }
        return fetch::main(&args[1..]).unwrap_or_else(|fetch::Usage| usage_error("fetch"));
    }
    if let Err(e) = init_fonts_dir(fonts_dir) {
        eprintln!("untra: {e}");
        return ExitCode::from(2);
    }
    if args.first().map(String::as_str) == Some("cdp") {
        return cdp::main(&args[1..]).unwrap_or_else(|fetch::Usage| usage_error("cdp"));
    }
    if args.first().map(String::as_str) == Some("mcp") {
        return mcp::main(&args[1..]).unwrap_or_else(|fetch::Usage| usage_error("mcp"));
    }
    if args.first().map(String::as_str) == Some("profile") {
        return profile_cmd::main(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("identity") {
        return identity::main(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("engine") {
        #[cfg(unix)]
        return engine::main(&args[1..]);
        #[cfg(not(unix))]
        {
            eprintln!("untra engine: process: unix only");
            return ExitCode::from(2);
        }
    }
    if args.first().map(String::as_str) == Some("features") {
        match args.get(1).map(String::as_str) {
            None => println!("{}", untra_page::FEATURE_GATES),
            Some("--all") if args.len() == 2 => println!("{}", untra_page::FEATURE_GATES_ALL),
            Some(other) => {
                let other = if other == "--all" { &args[2] } else { other };
                unknown_arg("features", other, &["--all"]);
                return usage_error("features");
            }
        }
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) != Some("run") {
        eprintln!("untra: no command, URL or file");
        eprintln!("see 'untra --help'");
        return ExitCode::from(2);
    }
    if args.len() < 2 {
        eprintln!("untra run: no file or URL");
        return usage_error("run");
    }
    let path = &args[1];
    // http(s)-URL вместо файла — сетевой запуск; `about:` — документ без запроса, сеть есть у его скриптов.
    let target_url = parse_url(path)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https" | "about"));
    let mut net = NetFlags::default();
    let mut eval = None;
    let mut automation = untra_page::Automation::default();
    let mut world = None;
    let mut stats = false;
    let mut unimplemented = false;
    let mut stress_gc = false;
    let mut idle_ms = IDLE_MS;
    let mut idle_from_load = false;
    let mut after_eval_ms = 0u64;
    let mut virtual_time = false;
    let mut show = false;
    let mut script_timeout = untra_page::LoadOptions::DEFAULT.script_timeout;
    let mut url_arg: Option<String> = None;
    let mut profile_path: Option<String> = None;
    let mut region = region::Region::default();
    let mut user_agent = None;
    let mut sets = Vec::new();
    let mut wanted = collect::Opts::default();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--eval" if i + 1 < args.len() => {
                eval = Some(args[i + 1].clone());
                i += 2;
            }
            flag @ ("--init-script" | "--world") if i + 1 < args.len() => {
                let value = &args[i + 1];
                let taken = match flag {
                    "--world" => isolated_world(value).map(|w| world = Some(w)),
                    _ => read_script(value).map(|s| _ = automation.add_script(&s, None)),
                };
                if let Err(e) = taken {
                    eprintln!("untra run: {e}");
                    return usage_error("run");
                }
                i += 2;
            }
            "--idle-ms" if i + 1 < args.len() => {
                let Ok(ms) = args[i + 1].parse() else {
                    eprintln!("untra run: --idle-ms: a number of milliseconds, not \"{}\"", shown(&args[i + 1]));
                    return usage_error("run");
                };
                idle_ms = ms;
                i += 2;
            }
            "--idle-from" if i + 1 < args.len() => {
                idle_from_load = match args[i + 1].as_str() {
                    "parsed" => false,
                    "load" => true,
                    other => {
                        eprintln!("untra run: --idle-from: parsed or load, not \"{}\"", shown(other));
                        return usage_error("run");
                    }
                };
                i += 2;
            }
            "--after-eval-ms" if i + 1 < args.len() => {
                let Ok(ms) = args[i + 1].parse() else {
                    eprintln!("untra run: --after-eval-ms: a number of milliseconds, not \"{}\"", shown(&args[i + 1]));
                    return usage_error("run");
                };
                after_eval_ms = ms;
                i += 2;
            }
            "--script-timeout-ms" if i + 1 < args.len() => {
                let Ok(ms) = args[i + 1].parse::<u64>() else {
                    eprintln!("untra run: --script-timeout-ms: a number of milliseconds, not \"{}\"", shown(&args[i + 1]));
                    return usage_error("run");
                };
                script_timeout = (ms > 0).then(|| Duration::from_millis(ms));
                i += 2;
            }
            "--url" if i + 1 < args.len() => {
                url_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--profile" if i + 1 < args.len() => {
                profile_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--user-agent" if i + 1 < args.len() => {
                user_agent = Some(args[i + 1].clone());
                i += 2;
            }
            flag @ ("--dnt" | "--gpc") => {
                sets.push(profile_load::privacy(flag));
                i += 1;
            }
            "--virtual-time" => {
                virtual_time = true;
                i += 1;
            }
            "--show" => {
                show = true;
                i += 1;
            }
            "--stress-gc" => {
                stress_gc = true;
                i += 1;
            }
            "--stats" => {
                stats = true;
                i += 1;
            }
            "--unimplemented" => {
                unimplemented = true;
                i += 1;
            }
            "--allow-net" => {
                net.allow_net = true;
                i += 1;
            }
            "--allow-private" => {
                net.allow_private = true;
                i += 1;
            }
            flag @ ("--proxy" | "--proxy-auth-file" | "--proxy-bypass") if i + 1 < args.len() => {
                net.proxy.set(flag, args[i + 1].clone());
                i += 2;
            }
            "--ca-file" if i + 1 < args.len() => {
                net.ca_file = Some(args[i + 1].clone());
                i += 2;
            }
            flag @ ("--timeout" | "--connect-timeout" | "--timeout-ms" | "--connect-timeout-ms") if i + 1 < args.len() => {
                let value = &args[i + 1];
                let parse = if flag.ends_with("-ms") { time_limit_ms } else { time_limit };
                let Some(limit) = parse(value) else {
                    eprintln!("untra: {}", bad_time_limit(flag, value));
                    return ExitCode::from(2);
                };
                *if flag.starts_with("--connect") { &mut net.connect_timeout } else { &mut net.timeout } = Some(limit);
                i += 2;
            }
            "--max-body-bytes" if i + 1 < args.len() => {
                // Предел положительный: ноль сделал бы любую загрузку ошибкой.
                let Some(v) = args[i + 1].parse::<u64>().ok().filter(|&v| v > 0) else {
                    eprintln!("untra: --max-body-bytes: a positive integer is required, not \"{}\"", shown(&args[i + 1]));
                    return ExitCode::from(2);
                };
                net.max_body_bytes = Some(v);
                i += 2;
            }
            "--resolve" if i + 1 < args.len() => {
                match args[i + 1].parse() {
                    Ok(r) => net.resolve.push(r),
                    Err(_) => {
                        // Текст ошибки разбора повторяет значение: он не печатается.
                        eprintln!("untra: --resolve: expected host:port:addr");
                        return ExitCode::from(2);
                    }
                }
                i += 2;
            }
            "--net-bodies" => {
                wanted.bodies = true;
                i += 1;
            }
            flag if region::FLAGS.contains(&flag) && i + 1 < args.len() => {
                let value = args[i + 1].clone();
                let _ = region.take::<std::convert::Infallible>(flag, &mut || Ok(value.clone()));
                i += 2;
            }
            flag @ ("--net-log" | "--har" | "--console-log" | "--save-page") if i + 1 < args.len() => {
                let value = args[i + 1].clone();
                let _ = wanted.take::<std::convert::Infallible>(flag, &mut || Ok(value.clone()));
                i += 2;
            }
            other => {
                // Ключ со значением последним аргументом — не «неизвестный».
                if RUN_FLAGS.contains(&other) {
                    eprintln!("untra run: {other} needs a value");
                } else {
                    unknown_arg("run", other, RUN_FLAGS);
                }
                return usage_error("run");
            }
        }
    }
    if show && let Err(e) = show::args::check(false) {
        eprintln!("untra run: {e}");
        return ExitCode::from(2);
    }
    if world.is_some() && eval.is_none() {
        eprintln!("untra run: --world needs --eval");
        return usage_error("run");
    }
    let stdout_taken = wanted.to_stdout() && (eval.is_some() || stats);
    if let Err(e) = wanted.check(Some(std::path::Path::new(path)), &[]).and_then(|()| if stdout_taken { Err("--net-log - and --console-log - share stdout with --eval and --stats: write the log to a file".to_string()) } else { Ok(()) }) {
        eprintln!("untra run: {e}");
        return ExitCode::from(2);
    }
    let url = match url_arg.as_deref().map(parse_url) {
        None => None,
        Some(Ok(u)) => Some(u),
        Some(Err(e)) => {
            eprintln!("untra: invalid URL {}: {e}", shown(&url_arg.unwrap_or_default()));
            return ExitCode::from(2);
        }
    };
    let network = target_url.is_some() || net.allow_net;
    if target_url.is_some() && url.is_some() {
        eprintln!("untra: --url is for a file only: the URL of a document over the network is the final response URL");
        return ExitCode::from(2);
    }
    if net.any() && !network {
        eprintln!("untra: network flags are for a URL or with --allow-net only");
        return ExitCode::from(2);
    }
    let proxy = match net.proxy.clone().resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("untra: {e}");
            return ExitCode::from(2);
        }
    };
    if (network || region.any() || user_agent.is_some() || !sets.is_empty()) && profile_path.is_none() {
        match profile_default::resolve(None) {
            Ok(p) => profile_path = Some(p.display().to_string()),
            Err(e) => {
                eprintln!("untra: {e}");
                return ExitCode::from(2);
            }
        }
    }
    let source = profile_path.map(|path| profile_load::Source { path: path.into(), region, user_agent, sets });
    let profile = match source.map(|s| s.load()) {
        None => None,
        Some(Ok((p, _))) => Some(std::sync::Arc::new(p)),
        Some(Err(e)) => {
            eprintln!("untra: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(Err(e)) = profile.as_deref().map(untra_page::check_profile) {
        eprintln!("untra: {e}");
        return ExitCode::from(2);
    }
    let load_timeout = net.timeout();
    let navigation_timeout = Some(load_timeout);
    // Поток сети — только при сетевом запуске; cookies документа — его хранилище.
    let mut cookies = None;
    let names: Option<std::sync::Arc<netloader::TabLoader>> = match &profile {
        Some(p) if network => {
            match net.builder((**p).clone(), proxy.clone()).and_then(netloader::NetLoader::start) {
                Ok(l) => {
                    cookies = Some(l.cookie_store());
                    Some(std::sync::Arc::new(netloader::TabLoader::new(std::sync::Arc::new(l))))
                }
                Err(e) => {
                    eprintln!("untra: network: {}", proxy.scrub(e));
                    return ExitCode::from(2);
                }
            }
        }
        _ => None,
    };
    let loader = names.clone().map(|l| l as std::sync::Arc<dyn untra_page::ResourceLoader>);
    let html = match &target_url {
        Some(_) => Vec::new(),
        None => match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("untra: {path}: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let from_file = target_url.is_none();
    // Без профиля шрифтов нет: окно остаётся без подписей.
    let show = match show.then(|| show::Show::start(profile.as_deref())).transpose() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("untra run: {e}");
            return ExitCode::from(2);
        }
    };
    let tab = show.as_ref().map(|s| s.hub().register());
    let mut capture = collect::Guard(None);
    if wanted.any() {
        match collect::Capture::start(&wanted, false) {
            Ok(c) => capture = collect::Guard::new(Some(c)),
            Err(e) => {
                eprintln!("untra run: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    let session = capture.0.as_ref().map(collect::Capture::session);
    let tap = session.as_ref().map(collect::Session::tap);
    untra_page::init(untra_page::InitOptions { stress_gc });
    let opts = untra_page::LoadOptions {
        virtual_time,
        script_timeout,
        url,
        profile,
        loader,
        navigation_timeout,
        cookies,
        // Один запуск — одна вкладка: оба пространства имён свои у страницы.
        local_storage: None,
        session_storage: None,
        idb: None,
        unimplemented_log: unimplemented,
        keep_response_bodies: false,
        emulation: None,
        permission_overrides: None,
        favicons: Some(untra_page::FaviconHistory::default()),
        watch: tab.as_ref().map(|t| t.sight().watch),
        net_journal: session.as_ref().map(|s| s.journal.clone()),
    };
    // Срок ожидания `load` (`--idle-from load`) — по часам хоста, с начала загрузки документа, один на цепочку.
    let load_end = Instant::now() + load_timeout;
    if let Some(u) = &target_url {
        note_navigation(&opts, u);
    }
    let loaded = match target_url {
        Some(u) => fullpage::about_document(&u, &opts, &automation)
            .unwrap_or_else(|| untra_page::Page::load_url_with_automation(u.clone(), opts.clone(), automation.clone()))
            .or_else(|e| retry_name(&u, e, names.as_deref(), &opts, automation))
            .map_err(|e| (e, ExitCode::FAILURE)),
        None => untra_page::Page::load_with_automation(&html, opts.clone(), automation).map_err(|e| (e, ExitCode::from(2))),
    };
    let mut page = match loaded {
        Ok(p) => p,
        Err((e, code)) => {
            eprintln!("untra: {e}");
            return code;
        }
    };
    // Задачи загрузки (`DOMContentLoaded`, `load`) и таймеры — до простоя или предела.
    // Общий предел простоя запуска — `idle_ms`: все страницы цепочки навигаций делят один бюджет времени.
    let mut window = IdleWindow {
        ms: idle_ms,
        end: (!idle_from_load).then(|| Instant::now() + Duration::from_millis(idle_ms)),
        load_timeout,
        load_end,
    };
    window.settle(&mut page);
    let mut code = ExitCode::SUCCESS;
    // Страница ещё показывает документ запуска, а не тот, куда ушла сама.
    let mut first_document;
    // Документ с ответом ≥ 400 — ошибка запуска (как у `fetch`); страница при этом исполнена.
    let check_status = |page: &untra_page::Page, code: &mut ExitCode| {
        if let Some(status) = page.status().filter(|s| *s >= 400) {
            eprintln!("untra: document status {status}");
            *code = ExitCode::FAILURE;
        }
        if let Some(o) = page.document_response().and_then(|r| {
            untra_net::obstacle::classify(r.status, &r.headers, &r.body_head, page.url().as_str())
        }) {
            eprintln!("untra: {}", fetch::obstacle_line(&o));
        }
    };
    check_status(&page, &mut code);
    match follow_navigations(page, names.as_deref(), &opts, &mut window, tap.as_ref()) {
        Ok((p, changed)) => {
            page = p;
            first_document = !changed;
            if changed {
                check_status(&page, &mut code);
            }
        }
        Err(c) => return c,
    }
    if let Some(src) = eval {
        let result = if world == Some(true) {
            page.create_isolated_world(page.main_frame(), pageop::capture::AGENT_WORLD, false).and_then(|w| page.evaluate_in_world(w, &src))
        } else {
            page.evaluate(&src)
        };
        match result {
            Ok(v) => println!("{v}"),
            Err(e) => {
                eprintln!("{e}");
                code = ExitCode::FAILURE;
            }
        }
        // Хвост после сценария по часам цикла (как пауза инструмента после действия): кадры, события и запросы,
        // которые сценарий вызвал, успевают исполниться; простой цикла хвост не обрывает.
        let end = std::time::Instant::now() + Duration::from_millis(after_eval_ms);
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if after_eval_ms == 0 || left.is_zero() {
                break;
            }
            page.run_until_idle(untra_page::RunLimits { max_tasks: IDLE_TASKS, max_time: left });
            let left = end.saturating_duration_since(std::time::Instant::now());
            if virtual_time || left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(5)));
        }
        // Навигация, запрошенная скриптом `--eval`, исполняется после его вывода и хвоста `--after-eval-ms`;
        // бюджет — свой, от конца хвоста.
        window.end = Some(Instant::now() + Duration::from_millis(idle_ms));
        match follow_navigations(page, names.as_deref(), &opts, &mut window, tap.as_ref()) {
            Ok((p, changed)) => {
                page = p;
                first_document &= !changed;
                if changed {
                    check_status(&page, &mut code);
                }
            }
            Err(c) => return c,
        }
    }
    if let Some(t) = &tap {
        t.read(&page);
    }
    if let (Some(dir), Some(s)) = (&wanted.save_page, &session) {
        let url = page.document_url().to_string();
        // Документа из файла в журнале сети нет: он — сам файл.
        let source = (from_file && first_document).then_some(html.as_slice());
        if let Err(e) = savepage::rendered(&mut page).and_then(|h| savepage::save(dir, s.journal.changes_since(0).1, &url, source, h.as_deref())) {
            eprintln!("untra run: --save-page: {e}");
            code = ExitCode::FAILURE;
        }
    }
    // Консоль страницы — в stderr (stdout занят результатом `--eval` и `stats`).
    // Записи движка (`kind == None`) — `browser.<уровень>:`, как отдельный журнал CDP `Log`.
    for m in page.console_log() {
        let source = if m.kind.is_some() { "console" } else { "browser" };
        eprintln!("{source}.{}: {}", m.level, m.text);
    }
    if unimplemented {
        for (member, count) in page.take_unimplemented() {
            eprintln!("{member}\t{count}");
        }
    }
    if stats {
        page.collect_garbage();
        let h = page.heap_stats();
        println!("stats rss_peak_bytes={}", peak_rss());
        println!("stats rss_anon_bytes={}", anon_rss());
        println!("stats v8_used_bytes={}", h.v8_used);
        println!("stats v8_total_bytes={}", h.v8_total);
        println!("stats cppgc_objects={}", h.cppgc_objects);
        println!("stats cppgc_bytes={}", h.cppgc_bytes);
    }
    if let (Some(show), Some(tab)) = (show, tab) {
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let sight = tab.sight();
        // Показ без конца (только каталог, без срока) не ждут; страница живёт на этом потоке, ждёт — отдельный.
        let waiting = std::thread::spawn(move || show.wait());
        sight.hold(|| {
            if page.next_work().is_some_and(|due| due.is_zero()) {
                page.run_until_idle(untra_page::RunLimits { max_tasks: IDLE_TASKS, max_time: Duration::from_millis(10) });
            }
            page.serve_watch();
            if let Some(t) = &tap {
                t.read(&page);
            }
            page.next_work()
        });
        let _ = waiting.join();
    }
    if capture.0.is_some() {
        // Уход страницы отменяет её загрузки: их пришедшие части попадут в сбор.
        drop(page);
    }
    if let Some(Err(e)) = capture.0.take().map(|c| c.finish(collect::CLOSED)) {
        eprintln!("untra: {e}");
        code = ExitCode::FAILURE;
    }
    code
}

#[cfg(test)]
mod fonts_dir_key_tests {
    use super::fonts_dir_key;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn key_is_found_as_a_key_only() {
        assert_eq!(fonts_dir_key(&v(&["run", "a.html", "--fonts-dir", "/f"])), Some(2));
        assert_eq!(fonts_dir_key(&v(&["--fonts-dir", "/f", "run"])), Some(0));
        assert_eq!(fonts_dir_key(&v(&["run", "a.html", "--eval", "--fonts-dir"])), None);
        assert_eq!(fonts_dir_key(&v(&["run", "--url", "--fonts-dir", "--fonts-dir", "/f"])), Some(3));
    }
}

#[cfg(test)]
mod code_number_tests {
    use super::{ExitCode, code_number};

    #[test]
    fn every_code_keeps_its_number() {
        for n in 0..=u8::MAX {
            assert_eq!(code_number(ExitCode::from(n)), i32::from(n));
        }
        assert_eq!((code_number(ExitCode::SUCCESS), code_number(ExitCode::FAILURE)), (0, 1));
    }
}

#[cfg(test)]
mod idle_limit_tests {
    use std::time::Duration;
    use untra_page::IdleReason;

    #[test]
    fn idle_limit_message_formats() {
        assert_eq!(
            super::idle_limit_message("2500 ms", IdleReason::Busy { tasks: 3, loads: 1 }),
            "untra: event loop did not go idle in 2500 ms: queue busy (tasks 3, loads 1)"
        );
        assert_eq!(
            super::idle_limit_message(
                "2500 ms",
                IdleReason::Timer { next_in: Duration::from_millis(59_500), timers: 2 }
            ),
            "untra: event loop did not go idle in 2500 ms: timer in 59500 ms (2 timers total)"
        );
        let ms = |n| Duration::from_millis(n);
        assert!(super::idle_limit_message("1 ms", IdleReason::Frame { next_in: ms(16) }).ends_with(": animation frame in 16 ms"));
        assert!(super::idle_limit_message("1 ms", IdleReason::IdlePeriod { next_in: ms(5) }).ends_with(": idle period in 5 ms"));
        assert!(super::idle_limit_message("1 ms", IdleReason::Background { engine: false, workers: true })
            .ends_with(": held by workers"));
        assert!(super::idle_limit_message("100000 tasks", IdleReason::Busy { tasks: 0, loads: 0 })
            .starts_with("untra: event loop did not go idle in"));
    }
}

#[cfg(test)]
mod shown_tests {
    use super::shown;

    #[test]
    fn secrets_are_not_repeated() {
        for (word, printed) in [
            ("--proxyy=http://bob:PW@h:1", "--proxyy"),
            ("http://bob:PW@h:1/a", "http://h:1/a"),
            ("bob:PW@h", "h"),
            ("--proxy http://bob:PW@h", "--proxy"),
            ("-xbob:PW@h", "-x"),
            ("bob:P@W/x@h:1", "h:1"),
            ("h:3128:bob:PW", "(not shown)"),
            ("bob:PW%40h:3128", "(not shown)"),
            ("http://h:1/a", "http://h:1/a"),
            ("--dmp", "--dmp"),
        ] {
            assert_eq!(shown(word), printed, "{word}");
        }
    }
}
