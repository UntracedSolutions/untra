//! Окно против сервера, который отказывает, молчит, рвёт соединение или не читает. К дисплею из окружения тесты не
//! подключаются: адрес настоящего сервера — только из `UNTRA_SHOW_TEST_X11` и
//! `UNTRA_SHOW_TEST_WAYLAND`.

mod fake_wayland;
mod fake_x11;
mod live_wayland;
mod live_x11;
mod wayland;
mod x11;

use std::io::Read;
use std::net::TcpListener;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::dial;
use crate::dial::tests::{FOREIGN, allow};
use crate::wayland::Place;
use crate::window::{Limits, Places, Window};

const QUICK: Limits = Limits { open: Duration::from_millis(300), close: Duration::from_millis(300) };
/// Здесь ответ обязан прийти; срок — на медленную машину.
const CALM: Limits = Limits { open: Duration::from_secs(20), close: Duration::from_secs(20) };

/// Сокет во временном каталоге; каталог убирается вместе с ним.
struct Socket {
    dir: PathBuf,
    listener: UnixListener,
}

impl Socket {
    fn new() -> Socket {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("untra-show-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).expect("временный каталог");
        let listener = UnixListener::bind(dir.join("s")).expect("сокет");
        allow(&dir.join("s"));
        Socket { dir, listener }
    }

    /// Соединение окна. Не пришло в срок — окно подключилось не сюда.
    fn accept(&self) -> UnixStream {
        self.listener.set_nonblocking(true).expect("сокет");
        let mut stream = None;
        soon("окно подключилось к подставному серверу", || {
            stream = self.listener.accept().ok();
            stream.is_some()
        });
        let (stream, _) = stream.expect("соединение");
        stream.set_nonblocking(false).expect("сокет");
        stream
    }

    fn path(&self) -> PathBuf {
        self.dir.join("s")
    }

    fn x11(&self) -> Places {
        Places { wayland: None, x11: Some(self.path().to_str().expect("путь в UTF-8").into()) }
    }
}

impl Socket {
    fn wayland(&self) -> Places {
        Places { wayland: Some(Place { socket: self.path(), ask_frame: true }), x11: None }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Ждёт условие, не дольше срока на медленную машину.
#[track_caller]
fn soon(what: &str, ready: impl FnMut() -> bool) {
    within(CALM.open, what, ready);
}

/// Сколько ждали.
fn within(limit: Duration, what: &str, mut ready: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < limit, "не дождались: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
    start.elapsed()
}

fn refused(places: Places, limits: Limits) -> String {
    let refusal = Window::open_at(places, "t", (320, 200), limits).err().expect("окна быть не должно");
    assert!(!refusal.contains(FOREIGN), "{refusal}");
    refusal
}

#[test]
fn no_display_is_an_error_at_once() {
    assert!(refused(Places::default(), CALM).contains("no display"));
}

#[test]
fn missing_server_is_an_error_at_once() {
    let places = {
        let socket = Socket::new();
        socket.x11()
    };
    assert!(refused(places, CALM).contains("X11 display"));
    assert!(refused(Places { wayland: None, x11: Some("мусор".into()) }, CALM).contains("X11 display"));
}

/// Молчащий сервер: `open` возвращается в срок, а поток окна отпускает соединение.
#[test]
fn silent_server_is_an_error_in_time() {
    let socket = Socket::new();
    let start = Instant::now();
    assert!(refused(socket.x11(), QUICK).contains("X11 display"));
    assert!(start.elapsed() >= QUICK.open);
    let mut stream = socket.accept();
    stream.set_read_timeout(Some(CALM.open)).expect("срок чтения");
    stream.read_to_end(&mut Vec::new()).expect("соединение закрыто");
}

#[test]
fn server_hanging_up_during_open_is_an_error() {
    let socket = Socket::new();
    let places = socket.x11();
    let server = std::thread::spawn(move || drop(socket.accept()));
    assert!(refused(places, CALM).contains("X11 display"));
    server.join().expect("сервер");
}

/// Сервер не принимает соединения, и его очередь полна: подключение кончается само, поток окна не остаётся.
#[test]
fn full_queue_is_an_error_in_time() {
    fn fill<T>(connect: impl Fn() -> std::io::Result<T>) {
        assert!((0..100_000).any(|_| connect().is_err()), "очередь не кончается");
    }
    let brief = Duration::from_millis(200);
    let socket = Socket::new();
    fill(|| dial::unix(&socket.path(), brief));
    let tcp = TcpListener::bind(("127.0.0.1", 0)).expect("порт");
    let port = tcp.local_addr().expect("порт").port();
    allow(format!("127.0.0.1:{port}").as_ref());
    fill(|| dial::tcp("127.0.0.1", port, brief));
    let remote = Places { wayland: None, x11: Some(format!("127.0.0.1:{}", port - 6000)) };
    for places in [socket.x11(), socket.wayland(), remote] {
        let start = Instant::now();
        let refusal = refused(places, CALM);
        // Отказал поток, а не срок `open`: значит, он кончился.
        assert!(!refusal.contains("window thread"), "{refusal}");
        assert!(start.elapsed() > dial::LIMIT / 2, "{refusal}");
    }
}
