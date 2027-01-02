//! Окно `--show` (ADR 141): зритель на своём потоке смотрит журналы вкладок ([`untra_page::Watch`]).

#[cfg(test)]
mod after_timer;
pub mod args;
mod hub;
mod trace;
mod view;
mod viewer;

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use untra_profile::Profile;

pub(crate) use hub::{Hub, Sight, Tab};
use trace::Trace;
use viewer::Output;

/// Окно закрывается само через столько миллисекунд (для проверок).
const EXIT_ENV: &str = "UNTRA_SHOW_EXIT_MS";
/// Размер окна, когда профиля нет.
const NO_PROFILE: (u32, u32) = (1280, 720);
const THREAD: &str = "untra-show";
/// Шаги ожидания в разовых командах.
const TURN: Duration = Duration::from_millis(5);
const POLL: Duration = Duration::from_millis(50);

/// Работающий зритель; вместе с ним закрывается окно.
pub(crate) struct Show {
    hub: Arc<Hub>,
    viewer: Option<JoinHandle<()>>,
    /// Показ кончится сам: окно закроет пользователь или срок.
    ends: Arc<AtomicBool>,
}

impl Show {
    /// `profile` — запуска: начальный размер окна. Ошибка — дисплей не открыл окно (только Linux): вызывающий
    /// печатает её и выходит с кодом 2.
    pub fn start(profile: Option<&Profile>) -> Result<Show, String> {
        let dump = args::dir(args::DUMP_ENV);
        let trace = args::dir(args::TRACE_ENV).map(Trace::new);
        let life = std::env::var(EXIT_ENV).ok().and_then(|v| v.parse().ok()).map(Duration::from_millis);
        let size = first_size(profile);
        let traced = trace.is_some();
        // Здесь, а не на потоке зрителя: закрытый или молчащий дисплей — отказ команде, пока она ничего не загрузила.
        #[cfg(target_os = "linux")]
        let window = args::display().then(|| viewer::Window::open(size, traced)).transpose().map_err(|e| refusal(&e))?;
        Ok(Show::spawn(life, trace, move || {
            #[cfg(windows)]
            let window = Some(viewer::Window::open(size, traced)?);
            #[cfg(any(windows, target_os = "linux"))]
            let outs = window.into_iter().map(|w| Box::new(w) as Box<dyn Output>).collect();
            #[cfg(not(any(windows, target_os = "linux")))]
            let outs = Vec::new();
            open(outs, size, dump, traced)
        }))
    }

    /// `outputs` исполняется на потоке зрителя: выводы и есть ли среди них окно, которое закроет пользователь.
    /// `trace` сохраняется, когда показ кончился.
    fn spawn(life: Option<Duration>, mut trace: Option<Trace>, outputs: impl FnOnce() -> Result<(Vec<Box<dyn Output>>, bool), String> + Send + 'static) -> Show {
        quiet_viewer();
        let (hub, ends) = (Hub::new(), Arc::new(AtomicBool::new(true)));
        let (theirs, theirs_ends) = (hub.clone(), ends.clone());
        let end = life.map(|l| Instant::now() + l);
        let spawned = std::thread::Builder::new().name(THREAD.into()).spawn(move || {
            let shown = catch_unwind(AssertUnwindSafe(|| {
                let (outs, window) = outputs()?;
                theirs_ends.store(window || end.is_some(), SeqCst);
                viewer::run(&theirs, outs, end, trace.as_mut())
            }));
            theirs.close();
            match shown {
                Ok(Ok(())) => {}
                Ok(Err(e)) => say(&e),
                Err(_) => say("internal error"),
            }
            if let Some(Err(e)) = trace.map(Trace::save) {
                note(&format!("the trace is not saved: {e}"));
            }
        });
        let viewer = match spawned {
            Ok(t) => Some(t),
            Err(e) => {
                hub.close();
                say(&e.to_string());
                None
            }
        };
        Show { hub, viewer, ends }
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// Ждёт конца показа. Кончиться он сам не может (только каталог, без срока) — не ждёт.
    pub fn wait(self) {
        while self.ends.load(SeqCst) && self.viewer.as_ref().is_some_and(|v| !v.is_finished()) {
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Show {
    fn drop(&mut self) {
        self.hub.stop();
        if let Some(v) = self.viewer.take() {
            let _ = v.join();
        }
    }
}

impl Sight {
    /// Страница разовой команды живёт, пока окно открыто: `turn` исполняет назревшее и говорит, когда следующее.
    pub fn hold(&self, mut turn: impl FnMut() -> Option<Duration>) {
        while self.open() {
            let due = turn().unwrap_or(POLL);
            std::thread::sleep(due.clamp(TURN, POLL));
        }
    }
}

/// Начальный размер картинки в точках 96 DPI: viewport страницы один к одному.
fn first_size(profile: Option<&Profile>) -> (u32, u32) {
    profile.map(|p| &p.screen.window).map_or(NO_PROFILE, |w| (w.inner_width, w.inner_height))
}

/// Отказ дисплея одной строкой: причину пишет и сам сервер.
#[cfg(target_os = "linux")]
fn refusal(why: &str) -> String {
    let why: Vec<&str> = why.split_whitespace().collect();
    format!("--show: {}", why.join(" "))
}

/// `outs` — окно, если оно есть. `traced` — нужны отметки времени: окно сообщает о нарисованном, а без окна и каталога
/// картинки не нужны никому.
fn open(mut outs: Vec<Box<dyn Output>>, size: (u32, u32), dump: Option<PathBuf>, traced: bool) -> Result<(Vec<Box<dyn Output>>, bool), String> {
    let window = !outs.is_empty();
    if let Some(dir) = dump {
        outs.push(Box::new(viewer::Dump::new(dir, size)?));
    }
    if traced && outs.is_empty() {
        outs.push(Box::new(viewer::Blank::new(size)));
    }
    Ok((outs, window))
}

/// Одна строка о конце показа; stderr может быть закрыт.
fn say(why: &str) {
    note(&format!("the window is closed: {why}"));
}

fn note(what: &str) {
    let _ = writeln!(std::io::stderr(), "untra: --show: {what}");
}

/// Паника зрителя — одна строка [`say`], без отчёта обработчика паник; у прочих потоков всё как было.
fn quiet_viewer() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name() != Some(THREAD) {
                before(info);
            }
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use untra_gfx::show::RawFrame;
    use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page};

    pub(super) fn profile() -> untra_profile::Profile {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[derive(Clone, Default)]
    struct Screen {
        frames: Arc<Mutex<Vec<RawFrame>>>,
        titles: Arc<Mutex<Vec<String>>>,
        closed: Arc<AtomicBool>,
        broken: bool,
    }

    impl Output for Screen {
        fn size(&self) -> (u32, u32) {
            (640, 400)
        }
        fn present(&mut self, frame: &RawFrame) -> Result<(), String> {
            assert!(!self.broken, "сломанный вывод");
            self.frames.lock().unwrap().push(frame.clone());
            Ok(())
        }
        fn set_title(&mut self, title: &str) {
            self.titles.lock().unwrap().push(title.into());
        }
        fn closed(&self) -> bool {
            self.closed.load(SeqCst)
        }
    }

    fn show(screen: &Screen) -> Show {
        let s = screen.clone();
        Show::spawn(None, None, move || Ok((vec![Box::new(s) as Box<dyn Output>], true)))
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_viewer_draws_until_the_window_is_closed() {
        let screen = Screen::default();
        let s = show(&screen);
        let tab = s.hub().register();
        until("картинка", || !screen.frames.lock().unwrap().is_empty());
        let before = screen.frames.lock().unwrap().last().cloned();
        let opts = LoadOptions { profile: Some(Arc::new(profile())), watch: Some(tab.sight().watch), ..LoadOptions::DEFAULT };
        let mut page = Page::load_with(b"<!DOCTYPE html><p>x", opts).unwrap();
        page.dispatch_mouse(&MouseInput { action: MouseAction::Move, x: 40.0, y: 50.0, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None });
        let page = std::cell::RefCell::new(page);
        until("курсор", || {
            page.borrow_mut().serve_watch();
            screen.frames.lock().unwrap().last().cloned() != before
        });
        assert_eq!(screen.titles.lock().unwrap().first().map(String::as_str), Some("Untra"));
        assert!(tab.sight().open());
        screen.closed.store(true, SeqCst);
        s.wait();
        assert!(!tab.sight().open(), "закрытое окно страницу больше не занимает");
    }

    #[test]
    fn a_broken_viewer_leaves_the_session_alone() {
        let s = show(&Screen { broken: true, ..Screen::default() });
        let tab = s.hub().register();
        until("конец показа", || !tab.sight().open());
        tab.touch();
        drop(s.hub().register());
        tab.sight().hold(|| unreachable!("окна нет"));
        s.wait();
    }

    #[test]
    fn the_first_size_is_the_viewport() {
        let p = profile();
        let w = &p.screen.window;
        assert_eq!(first_size(Some(&p)), (w.inner_width, w.inner_height));
        assert_eq!(first_size(None), (1280, 720));
    }

    #[test]
    fn a_directory_alone_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b");
        let to = path.clone();
        let s = Show::spawn(None, None, move || Ok((vec![Box::new(viewer::Dump::new(to, (640, 400))?) as Box<dyn Output>], false)));
        until("файл", || path.join("000001.png").exists());
        s.wait();
        assert!(std::fs::read(path.join("000001.png")).unwrap().starts_with(b"\x89PNG"));
        let s = Show::spawn(Some(Duration::from_millis(50)), None, move || Ok((vec![Box::new(viewer::Dump::new(path, (640, 400))?) as Box<dyn Output>], false)));
        let tab = s.hub().register();
        s.wait();
        assert!(!tab.sight().open());
    }

    #[test]
    fn a_trace_is_saved_when_the_show_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b");
        // Показ кончается после первой картинки, а не по сроку: занятая машина могла бы не успеть её собрать.
        let traced = |dir: PathBuf| {
            let screen = Screen::default();
            let s = screen.clone();
            let show = Show::spawn(None, Some(Trace::new(dir)), move || Ok((vec![Box::new(s) as Box<dyn Output>], true)));
            let tab = show.hub().register();
            until("картинка", || !screen.frames.lock().unwrap().is_empty());
            assert!(tab.sight().open());
            screen.closed.store(true, SeqCst);
            show.wait();
            assert!(!tab.sight().open());
        };
        traced(path.clone());
        let text = std::fs::read_to_string(path.join(format!("show-{}.tsv", std::process::id()))).unwrap();
        assert!(text.contains("\tcomposed\t") && text.contains("\n# pictures\t"), "{text}");
        // Каталог не создать: показ идёт и кончается как обычно.
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        traced(file.clone());
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
    }
}
