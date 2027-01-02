//! Программа Windows (`untra.exe`), запущенная воротами из WSL: пути ей нужны в виде Windows.
//! Переменные окружения WSL до неё не доходят (`WSLENV` ворота не задают): всё нужное передаётся аргументами.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crate::Out;

/// `untra.exe`, запущенный из WSL: пути ему нужны в виде Windows, порт — проброшенный.
pub(crate) fn foreign_exe(bin: &Path) -> bool {
    !cfg!(windows) && bin.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// Путь в виде, понятном программе; программе своей платформы — как есть.
pub(crate) fn native_path(p: &Path, foreign: bool) -> Result<String, String> {
    if !foreign {
        return Ok(p.display().to_string());
    }
    windows_path(p, &|p| wslpath("-w", p))
}

/// Аргумент программы: абсолютный путь WSL, целиком или значением `--флаг=путь`, переводится,
/// всё остальное (адреса, выражения, числа) остаётся как есть.
pub(crate) fn native_arg(a: &str, foreign: bool) -> Result<String, String> {
    if !foreign {
        return Ok(a.to_string());
    }
    arg_with(a, &|p| wslpath("-w", p))
}

/// Путь, который назвала сама программа, — для чтения из WSL; относительный — от `base`.
pub(crate) fn from_program(base: &Path, s: &str) -> Result<PathBuf, String> {
    if windows_absolute(s) {
        return wslpath("-u", Path::new(s)).map(PathBuf::from);
    }
    Ok(base.join(s))
}

/// Виден ли из WSL порт, который слушает программа Windows на своём 127.0.0.1: только в режиме
/// сети `mirrored`. В обратную сторону (сервер ворот в WSL) порт проброшен в любом режиме.
pub(crate) fn windows_loopback_reachable() -> Result<bool, String> {
    let o = Command::new("wslinfo").arg("--networking-mode").output().map_err(|e| format!("режим сети WSL неизвестен: wslinfo: {e}"))?;
    if !o.status.success() {
        return Err(format!("режим сети WSL неизвестен: wslinfo: {}", o.status));
    }
    Ok(mirrored(&o.stdout))
}

fn mirrored(mode: &[u8]) -> bool {
    mode.trim_ascii() == b"mirrored"
}

/// Байты между stdin/stdout процесса Windows и портом программы на 127.0.0.1 Windows: для сети WSL, где порт
/// не виден. Наружу ничего не открывается. Процесс выходит сам, как только кончился stdin (в том числе когда
/// умерли ворота) или закрылось соединение; потоки без своих буферов, каждая порция уходит сразу.
/// Запись — в сам мост, чтение — из трубы, которую `open` отдаёт рядом. Передатчик WSL (`/init`) пишет в stdin
/// и читает stdout по очереди: мегабайты в обе стороны сразу через него встают, и конца stdin мост уже не видит.
/// Запросы CDP — сотни байт.
pub(crate) struct Bridge {
    kid: Child,
    /// `None` только в `Drop`: закрытый stdin — сигнал выйти.
    input: Option<ChildStdin>,
    /// Вывод ошибок целиком: приходит, когда процесс вышел.
    err: Receiver<String>,
    said: Option<String>,
    /// Срок выхода после конца stdin.
    limit: Duration,
}

/// PowerShell запускается секунды, на загруженной машине — десятки секунд.
pub(crate) const BRIDGE_START: Duration = POWERSHELL_LIMIT;

/// Метка мостов этого процесса ворот в командной строке: по ней `windows_leftovers` находит оставшиеся.
pub(crate) fn bridge_mark() -> String {
    format!("untra-cdp-bridge-{}-", std::process::id())
}

static BRIDGED: AtomicBool = AtomicBool::new(false);

/// Запускал ли этот процесс ворот хоть один мост: без мостов искать их остатки незачем.
pub(crate) fn bridged() -> bool {
    BRIDGED.load(Ordering::Relaxed)
}

impl Bridge {
    pub(crate) fn open(port: u16) -> Result<(Bridge, ChildStdout), String> {
        BRIDGED.store(true, Ordering::Relaxed);
        let script = format!(
            "$ErrorActionPreference = 'Stop'; $code = 0; try {{ \
             $c = New-Object Net.Sockets.TcpClient; $c.NoDelay = $true; $c.Connect([Net.IPAddress]::Loopback, {port}); \
             $n = $c.GetStream(); \
             $up = [Console]::OpenStandardInput().CopyToAsync($n, 65536); \
             $down = $n.CopyToAsync([Console]::OpenStandardOutput(), 65536); \
             $both = [Threading.Tasks.Task[]]@($up, $down); \
             $both[[Threading.Tasks.Task]::WaitAny($both)].Wait() }} catch {{ $code = 1; \
             $b = [Text.Encoding]::UTF8.GetBytes($_.Exception.GetBaseException().Message); \
             $e = [Console]::OpenStandardError(); $e.Write($b, 0, $b.Length); $e.Flush() }}; \
             [Environment]::Exit($code) # {mark}{port}",
            mark = bridge_mark(),
        );
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        Bridge::spawn(c)
    }

    pub(crate) fn spawn(mut c: Command) -> Result<(Bridge, ChildStdout), String> {
        let name = c.get_program().to_string_lossy().into_owned();
        let mut kid = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("мост Windows: {name}: {e}"))?;
        let (input, output) = (kid.stdin.take(), kid.stdout.take().expect("stdout"));
        let mut errors = kid.stderr.take().expect("stderr");
        let (tx, err) = channel();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = errors.read_to_end(&mut b);
            let _ = tx.send(String::from_utf8_lossy(&b).trim().to_string());
        });
        Ok((Bridge { kid, input, err, said: None, limit: Duration::from_secs(10) }, output))
    }

    /// Почему закрылось соединение, если дело в мосте: причина с его слов или неудачный код выхода.
    /// Слова и выход ждутся вместе не дольше срока.
    pub(crate) fn why(&mut self) -> Option<String> {
        self.why_until(Instant::now() + self.limit)
    }

    fn why_until(&mut self, end: Instant) -> Option<String> {
        if let Ok(why) = self.err.recv_timeout(end.saturating_duration_since(Instant::now())) {
            self.said = Some(why).filter(|w| !w.is_empty());
        }
        if self.said.is_some() {
            return self.said.clone();
        }
        self.exited(end).filter(|s| !s.success()).map(|s| format!("вышел: {s}"))
    }

    /// Что с мостом сейчас, без ожидания: для истёкшего срока.
    pub(crate) fn state(&mut self) -> String {
        match self.kid.try_wait() {
            Ok(None) => "работает".into(),
            Ok(Some(s)) => self.why().unwrap_or_else(|| format!("вышел: {s}")),
            Err(e) => format!("состояние неизвестно: {e}"),
        }
    }

    /// Ждёт выхода не дольше `end`.
    fn exited(&mut self, end: Instant) -> Option<ExitStatus> {
        loop {
            match self.kid.try_wait() {
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                s => return s.ok().flatten(),
            }
        }
    }
}

impl Write for Bridge {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.write(b)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.input.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.flush()
    }
}

impl Drop for Bridge {
    /// Процесс Windows, не вышедший за срок, находит и завершает уборка ворот (`bridge_mark`).
    fn drop(&mut self) {
        drop(self.input.take());
        self.exited(Instant::now() + self.limit);
        let _ = self.kid.kill();
        let _ = self.kid.wait();
    }
}

/// Процессы Windows с именем `name`, у которых в командной строке есть `mark`, и их потомки: ждёт `wait`,
/// пока выйдут сами, оставшихся завершает (сверив время старта) и называет, чем кончилось с каждым.
/// Пустой список — остатков не было. Других процессов не трогает.
pub(crate) fn windows_leftovers(name: &str, mark: &str, wait: Duration) -> Result<Vec<String>, String> {
    leftovers_by(name, mark, wait, "$o.Kill()", END_LIMIT)
}

/// `kill` — чем завершается процесс `$o`; `end` — общий срок на выход всех завершаемых. Описатели взяты у всех до
/// первого завершения и сверки старта: номер уже не достанется другому, а потомок, вышедший вслед за родителем, виден как
/// вышедший. Конец — событие самого процесса: список процессов показывает завершённого ещё некоторое время.
fn leftovers_by(name: &str, mark: &str, wait: Duration, kill: &str, end: Duration) -> Result<Vec<String>, String> {
    if name.is_empty() || mark.is_empty() {
        return Err("поиск процессов без имени или метки".into());
    }
    let script = format!(
        "$ErrorActionPreference = 'Stop'; $name = {name}; $mark = {mark}; \
         function mine {{ $all = @(Get-CimInstance Win32_Process); \
         $m = @($all | Where-Object {{ $_.ProcessId -ne $PID -and $_.Name -eq $name -and $_.CommandLine -and \
         $_.CommandLine.IndexOf($mark, [StringComparison]::OrdinalIgnoreCase) -ge 0 }}); \
         for ($i = 0; $i -lt $m.Count; $i++) {{ $p = $m[$i]; $m += @($all | Where-Object {{ \
         $_.ParentProcessId -eq $p.ProcessId -and $_.CreationDate -ge $p.CreationDate -and \
         @($m | ForEach-Object {{ $_.ProcessId }}) -notcontains $_.ProcessId }}) }}; $m }}; \
         $end = (Get-Date).AddSeconds({secs}); \
         do {{ $left = @(mine); if ($left.Count -eq 0) {{ break }}; Start-Sleep -Milliseconds 200 }} \
         while ((Get-Date) -lt $end); \
         $held = @(foreach ($p in $left) {{ $h = @{{ id = $p.ProcessId; o = $null; why = ''; sent = $false; same = $true }}; \
         try {{ $h.o = [Diagnostics.Process]::GetProcessById($h.id); [void]$h.o.get_Handle(); \
         $h.same = [Math]::Abs(($h.o.StartTime - $p.CreationDate).TotalMilliseconds) -le 10 }} \
         catch [ArgumentException], [InvalidOperationException] {{ $h.same = $false }} \
         catch {{ $h.why = $_.Exception.GetBaseException().Message }}; $h }}); \
         foreach ($h in $held) {{ if ($h.same -and -not $h.why) {{ $o = $h.o; \
         try {{ {kill}; $h.sent = $true }} catch {{ $h.why = $_.Exception.GetBaseException().Message }} }} }}; \
         $till = (Get-Date).AddSeconds({end}); \
         foreach ($h in $held) {{ $id = $h.id; if (-not $h.same) {{ \"gone $id\"; continue }}; \
         $ended = try {{ $h.o.WaitForExit([int][Math]::Max(0, ($till - (Get-Date)).TotalMilliseconds)) }} catch {{ $false }}; \
         if (-not $ended) {{ \"alive $id $($h.why -replace '\\s+', ' ')\" }} elseif ($h.sent) {{ \"stopped $id\" }} else {{ \"gone $id\" }} }}; 'done'",
        name = script_string(name),
        mark = script_string(mark),
        secs = wait.as_secs(),
        end = end.as_secs(),
    );
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    let o = output_within(c, wait + end + POWERSHELL_LIMIT)?;
    let text = String::from_utf8_lossy(&o.stdout);
    let mut lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if !o.status.success() || lines.pop() != Some("done") {
        let err = String::from_utf8_lossy(&o.stderr);
        return Err(format!("powershell.exe: {} {}", o.status, err.lines().next().unwrap_or("").trim()));
    }
    lines.into_iter().map(leftover).collect()
}

/// Срок на выход завершённых: сверх него процесс назван живым.
const END_LIMIT: Duration = Duration::from_secs(60);

/// Запас сверх ожиданий на запуск PowerShell и опрос процессов.
const POWERSHELL_LIMIT: Duration = Duration::from_secs(60);

/// Строка скрипта номерами UTF-16: PowerShell считает кавычками не только `'`, поэтому текст в скрипт не вставляется.
fn script_string(s: &str) -> String {
    let units: Vec<String> = s.encode_utf16().map(|u| u.to_string()).collect();
    format!("(-join [char[]]({}))", units.join(","))
}

/// Строка ответа скрипта: `stopped|gone|alive <номер> [причина]`.
fn leftover(line: &str) -> Result<String, String> {
    let (state, rest) = line.split_once(' ').unwrap_or((line, ""));
    let (pid, why) = rest.split_once(' ').unwrap_or((rest, ""));
    let state = match state {
        "stopped" => "завершён",
        "gone" => "вышел сам после срока",
        "alive" => "не завершён",
        _ => return Err(format!("powershell.exe: непонятный ответ: {line}")),
    };
    pid.parse::<u32>().map_err(|_| format!("powershell.exe: не номер процесса: {line}"))?;
    Ok(format!("{pid} {state} {why}").trim_end().to_string())
}

/// Вывод короткой команды; не вышедшая за `limit` убивается и считается ошибкой.
fn output_within(mut c: Command, limit: Duration) -> Result<std::process::Output, String> {
    let name = c.get_program().to_string_lossy().into_owned();
    let err = |e: std::io::Error| format!("{name}: {e}");
    let mut kid = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(err)?;
    let end = Instant::now() + limit;
    while kid.try_wait().map_err(err)?.is_none() {
        if Instant::now() > end {
            let _ = kid.kill();
            let _ = kid.wait();
            return Err(format!("{name}: нет ответа за {} с", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    kid.wait_with_output().map_err(err)
}

/// Строка пропущенной проверки; `false` — пропуск ворота зелёными не делает.
pub(crate) fn unchecked(out: &mut Out, what: &str, why: &str) -> bool {
    out.line(format!("{what}: не проверено — {why}"));
    false
}

type Convert<'a> = &'a dyn Fn(&Path) -> Result<String, String>;

fn wslpath(flag: &str, p: &Path) -> Result<String, String> {
    let o = Command::new("wslpath").arg(flag).arg(p).output().map_err(|e| format!("wslpath: {e}"))?;
    if !o.status.success() {
        return Err(format!("wslpath {flag} {}: ошибка", p.display()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// `wslpath -w` переводит только существующее: имя будущего файла приписывается к переводу каталога.
fn windows_path(p: &Path, convert: Convert) -> Result<String, String> {
    match (p.parent(), p.file_name()) {
        (Some(dir), Some(name)) if !p.exists() && !dir.as_os_str().is_empty() => {
            let dir = windows_path(dir, convert)?;
            Ok(format!("{}\\{}", dir.trim_end_matches('\\'), name.to_string_lossy()))
        }
        _ => convert(p),
    }
}

/// Путь WSL: абсолютный, и каталог над ним, отличный от корня, существует или существует он сам.
fn looks_like_path(s: &str) -> bool {
    let p = Path::new(s);
    s.starts_with('/') && (p.exists() || p.parent().is_some_and(|d| d.parent().is_some() && d.is_dir()))
}

fn arg_with(a: &str, convert: Convert) -> Result<String, String> {
    if looks_like_path(a) {
        return windows_path(Path::new(a), convert);
    }
    match a.split_once('=') {
        Some((flag, v)) if flag.starts_with("--") && looks_like_path(v) => {
            Ok(format!("{flag}={}", windows_path(Path::new(v), convert)?))
        }
        _ => Ok(a.to_string()),
    }
}

fn windows_absolute(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with(r"\\") || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(p: &Path) -> Result<String, String> {
        Ok(format!("W:{}", p.display()))
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("untra-winexe-{name}-{}", std::process::id())).join("папка с пробелом");
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn remove(d: &Path) {
        std::fs::remove_dir_all(d.parent().unwrap()).unwrap();
    }

    #[test]
    fn linux_program_gets_paths_untouched() {
        assert!(!foreign_exe(Path::new("/x/target/release/untra")));
        assert_eq!(foreign_exe(Path::new("/mnt/d/x/untra.exe")), !cfg!(windows));
        assert_eq!(native_path(Path::new("/нет такого/a b"), false).unwrap(), "/нет такого/a b");
        assert_eq!(native_arg("--net-log=/tmp/x", false).unwrap(), "--net-log=/tmp/x");
    }

    #[test]
    fn only_paths_are_translated_in_arguments() {
        let d = temp("args");
        std::fs::write(d.join("профиль.json"), "").unwrap();
        let have = d.join("профиль.json").display().to_string();
        assert_eq!(arg_with(&have, &fake).unwrap(), format!("W:{have}"));
        assert_eq!(arg_with(&format!("--profile={have}"), &fake).unwrap(), format!("--profile=W:{have}"));
        // будущий файл — имя к переводу существующего каталога
        let new = d.join("нет ещё").join("out.har");
        let want = format!("W:{}\\нет ещё\\out.har", d.display());
        assert_eq!(windows_path(&new, &fake).unwrap(), want);
        assert_eq!(arg_with(&d.join("out.har").display().to_string(), &fake).unwrap(), format!("W:{}\\out.har", d.display()));
        for same in [
            "http://127.0.0.1:1/a?x=/tmp",
            "--url=http://127.0.0.1/fp.html",
            "--allow-private",
            "--eval",
            "[a.b, devicePixelRatio].join()",
            "// комментарий",
            "/re/.test('a')",
            "30000",
        ] {
            assert_eq!(arg_with(same, &fake).unwrap(), same, "{same}");
        }
        remove(&d);
    }

    #[test]
    fn paths_named_by_the_program() {
        assert!(windows_absolute(r"C:\a b\файл"));
        assert!(windows_absolute(r"\\wsl.localhost\Ubuntu\x"));
        assert!(!windows_absolute("bodies/1"));
        assert_eq!(from_program(Path::new("/base"), "bodies/1").unwrap(), PathBuf::from("/base/bodies/1"));
        assert_eq!(from_program(Path::new("/base"), "/abs/1").unwrap(), PathBuf::from("/abs/1"));
    }

    #[test]
    fn wslpath_translates_both_ways() {
        if Command::new("wslpath").args(["-w", "/"]).output().is_err() {
            eprintln!("wslpath: не проверено — программы нет (не WSL)");
            return;
        }
        assert_eq!(native_path(Path::new("/mnt/c"), true).unwrap().trim_end_matches('\\'), "C:");
        let d = temp("wsl");
        let f = d.join("имя с пробелом.txt");
        let w = native_path(&f, true).unwrap();
        assert!(w.starts_with(r"\\wsl") && w.ends_with(r"\папка с пробелом\имя с пробелом.txt"), "{w}");
        std::fs::write(&f, "").unwrap();
        assert_eq!(native_path(&f, true).unwrap(), w);
        assert_eq!(from_program(Path::new("/base"), &w).unwrap(), f);
        remove(&d);
    }

    #[test]
    fn leftover_windows_process_is_found_and_stopped() {
        use std::io::BufRead;
        if Command::new("wslpath").args(["-w", "/"]).output().is_err() {
            eprintln!("процессы Windows: не проверено — не WSL");
            return;
        }
        let mark = format!("untra-leftover-{}", std::process::id());
        // держится на stdin: паника или гибель теста закрывает его, и процесс Windows выходит сам
        let sleep = format!("$PID; [void][Console]::OpenStandardInput().CopyToAsync([IO.Stream]::Null).Wait(240000) # {mark}");
        let sleeper = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &sleep])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let mut kid = sleeper.expect("WSL без powershell.exe в PATH: поиск процессов Windows не проверить");
        let mut up = String::new();
        std::io::BufReader::new(kid.stdout.take().unwrap()).read_line(&mut up).unwrap();
        let pid: u32 = up.trim().parse().unwrap();
        let find = || windows_leftovers("powershell.exe", &mark, Duration::from_secs(1)).unwrap();
        // порча: завершение не сработало — живой остаток обязан быть назван, а не принят за вышедший
        let spared = leftovers_by("powershell.exe", &mark, Duration::from_secs(1), "$null = 1", Duration::from_secs(2)).unwrap();
        let (first, second) = (find(), find());
        let _ = kid.kill();
        let _ = kid.wait();
        assert!(spared.contains(&format!("{pid} не завершён")), "живой остаток не назван: {spared:?}");
        assert!(first.contains(&format!("{pid} завершён")), "оставленный процесс не завершён: {first:?}");
        assert!(!first.iter().any(|l| l.contains(" не завершён")), "потомок не завершён: {first:?}");
        assert!(second.is_empty(), "не завершён: {second:?}");
    }

    fn sh(script: &str) -> (Bridge, ChildStdout) {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        Bridge::spawn(c).unwrap()
    }

    #[test]
    fn bridge_process_ends_with_its_owner() {
        let (mut b, mut out) = sh("cat");
        b.write_all(b"ping").unwrap();
        let mut got = [0; 4];
        out.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");
        let start = Instant::now();
        drop(b);
        assert!(start.elapsed() < Duration::from_secs(5), "вышел сам по концу stdin");
        assert_eq!(out.read(&mut got).unwrap(), 0);

        // не слушающий stdin завершается по сроку, и при панике владельца тоже
        let (mut b, mut out) = sh("exec sleep 60");
        b.limit = Duration::from_millis(200);
        let owner = std::thread::spawn(move || {
            let _b = b;
            panic!("паника владельца моста — так и задумано");
        });
        assert!(owner.join().is_err());
        assert_eq!(out.read(&mut got).unwrap(), 0);
    }

    #[test]
    fn bridge_names_its_failure() {
        let (mut b, _out) = sh("echo причина >&2; exit 1");
        assert_eq!(b.why().as_deref(), Some("причина"));
        assert_eq!(b.why().as_deref(), Some("причина"), "названная причина не забывается");
        let (mut silent, _out) = sh("exit 3");
        assert!(silent.why().unwrap().starts_with("вышел: "));
        let (mut quiet, _out) = sh("exit 0");
        assert_eq!(quiet.why(), None);
        // срок один на слова и выход: ждущий дольше него дождался бы кода 3
        let (mut stuck, _out) = sh("sleep 20; exit 3");
        stuck.limit = Duration::from_secs(60);
        let why = stuck.why_until(Instant::now());
        stuck.limit = Duration::ZERO;
        assert_eq!(why, None);
    }

    /// Слушатель — в WSL, мост — процесс Windows: порт ему виден через проброс localhost.
    #[test]
    fn bridge_carries_every_byte() {
        if Command::new("wslpath").args(["-w", "/"]).output().is_err() {
            eprintln!("мост Windows: не проверено — не WSL");
            return;
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        crate::collect::win_wait_listen_for(port, !matches!(windows_loopback_reachable(), Ok(true))).unwrap();
        let bytes: Vec<u8> = (0..=255).collect();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let sizes = [bytes.len(), big.len()];
        // порция принимается целиком и только потом возвращается
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            for n in sizes {
                let mut b = vec![0; n];
                c.read_exact(&mut b).unwrap();
                c.write_all(&b).unwrap();
            }
            // конец stdin моста закрывает соединение
            matches!(c.read(&mut [0]), Ok(0) | Err(_))
        });
        let (mut b, mut out) = Bridge::open(port).unwrap();
        for want in [&bytes, &big] {
            b.write_all(want).unwrap();
            let mut got = vec![0; want.len()];
            out.read_exact(&mut got).unwrap();
            assert!(got == *want, "байты {} испорчены", want.len());
        }
        drop(b);
        assert!(server.join().unwrap());
        let left = windows_leftovers("powershell.exe", &format!("{}{port}", bridge_mark()), Duration::from_secs(10)).unwrap();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn script_answers_and_limits() {
        assert_eq!(script_string("a’"), "(-join [char[]](97,8217))");
        assert_eq!(leftover("stopped 5").unwrap(), "5 завершён");
        assert_eq!(leftover("alive 5 Access is denied").unwrap(), "5 не завершён Access is denied");
        assert!(leftover("5").is_err() && leftover("gone x").is_err());
        let mut slow = Command::new("sleep");
        slow.arg("30");
        let why = output_within(slow, Duration::from_millis(200)).unwrap_err();
        assert!(why.contains("нет ответа"), "{why}");
    }

    #[test]
    fn unchecked_is_not_green() {
        let mut out = Out::default();
        assert!(!unchecked(&mut out, "size", "причина"));
        assert_eq!(out.lines, ["size: не проверено — причина"]);
        assert!(mirrored(b"mirrored\n"));
        assert!(!mirrored(b"nat\n"));
    }
}
