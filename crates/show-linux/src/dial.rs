//! Все подключения крейта к серверам окон — только отсюда. В тестах сюда пускают лишь подставные серверы и те
//! настоящие, которые названы в `UNTRA_SHOW_TEST_X11` и `UNTRA_SHOW_TEST_WAYLAND`: рабочий стол того, кто запускает
//! тесты, не должен их видеть, даже если окно ошиблось адресом.

use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use wayland_client::Connection;
use x11rb::reexports::x11rb_protocol::{parse_display::ConnectAddress, xauth::Family};
use x11rb::rust_connection::DefaultStream;

use crate::window::{Fail, fail};

/// Сколько ждать соединения. Само подключение не оборвать, поэтому срок заметно меньше того, что есть у `open`.
pub(crate) const LIMIT: Duration = Duration::from_secs(2);

/// Композитор.
pub(crate) fn wayland(socket: &Path) -> Result<Connection, Fail> {
    #[cfg(test)]
    tests::only_named(socket)?;
    Ok(Connection::from_socket(unix(socket, LIMIT)?)?)
}

/// Сервер X11 и кто он для `Xauthority`.
pub(crate) fn x11(address: &ConnectAddress<'_>) -> Result<(DefaultStream, (Family, Vec<u8>)), Fail> {
    #[cfg(test)]
    tests::only_named(Path::new(&name(address)))?;
    Ok(match address {
        ConnectAddress::Socket(path) => DefaultStream::from_unix_stream(unix(Path::new(path), LIMIT)?)?,
        ConnectAddress::Hostname(host, port) => DefaultStream::from_tcp_stream(tcp(host, *port, LIMIT)?)?,
        _ => return Err(fail("unknown kind of address")),
    })
}

/// Адрес, как его понял разбор.
pub(crate) fn name(address: &ConnectAddress<'_>) -> String {
    match address {
        ConnectAddress::Socket(path) => path.clone(),
        ConnectAddress::Hostname(host, port) => format!("{host}:{port}"),
        _ => "?".into(),
    }
}

/// У сервера, который не принимает соединения, очередь кончается, и обычный `connect` ждёт в ней без срока. Срок
/// отправки ядро относит и к нему.
pub(crate) fn unix(path: &Path, limit: Duration) -> io::Result<UnixStream> {
    let socket = socket_with(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
    set_socket_timeout(&socket, Timeout::Send, Some(limit))?;
    connect(&socket, &SocketAddrUnix::new(path)?)?;
    let stream = UnixStream::from(socket);
    stream.set_write_timeout(None)?;
    Ok(stream)
}

/// Срок делится на все адреса узла: молчащий первый не отнимает его у остальных.
pub(crate) fn tcp(host: &str, port: u16, limit: Duration) -> io::Result<TcpStream> {
    let until = Instant::now() + limit;
    let addresses: Vec<_> = (host, port).to_socket_addrs()?.collect();
    let mut refused = io::ErrorKind::AddrNotAvailable.into();
    for (at, address) in addresses.iter().enumerate() {
        let left = until.saturating_duration_since(Instant::now()) / (addresses.len() - at) as u32;
        match TcpStream::connect_timeout(address, left.max(Duration::from_millis(1))) {
            Ok(stream) => return Ok(stream),
            Err(e) => refused = e,
        }
    }
    Err(refused)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::{ConnectAddress, wayland, x11};
    use crate::window::{Fail, fail};

    /// С этого начинается отказ.
    pub(crate) const FOREIGN: &str = "в тестах нельзя подключаться к чужому дисплею";

    static FAKES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Сокет подставного сервера или его `узел:порт`.
    pub(crate) fn allow(fake: &Path) {
        FAKES.lock().unwrap_or_else(|e| e.into_inner()).push(fake.into());
    }

    /// Сокет дисплея X11 с этим именем: путь или `:N`, `:N.S`. Разбирается здесь отдельно, а не кодом окна: ошибку в
    /// нём и ловим.
    fn socket_of(display: &str) -> Option<PathBuf> {
        let name = display.strip_prefix("unix:").unwrap_or(display);
        if name.starts_with('/') {
            return Some(name.into());
        }
        let number = name.strip_prefix(':')?.split('.').next()?.parse::<u16>().ok()?;
        Some(format!("/tmp/.X11-unix/X{number}").into())
    }

    fn named(socket: &Path, fakes: &[PathBuf], x11: Option<&str>, wayland: Option<&Path>) -> bool {
        fakes.iter().any(|fake| fake == socket)
            || x11.and_then(socket_of).as_deref() == Some(socket)
            || wayland == Some(socket)
    }

    pub(super) fn only_named(socket: &Path) -> Result<(), Fail> {
        let fakes = FAKES.lock().unwrap_or_else(|e| e.into_inner());
        let x11 = std::env::var("UNTRA_SHOW_TEST_X11").ok();
        let wayland = std::env::var_os("UNTRA_SHOW_TEST_WAYLAND").map(PathBuf::from);
        if named(socket, &fakes, x11.as_deref(), wayland.as_deref()) {
            return Ok(());
        }
        let refusal = format!("{FOREIGN}: {}", socket.display());
        // После отказа в Wayland окно пробует X11, и текст мог бы пропасть.
        eprintln!("{refusal}");
        Err(fail(refusal))
    }

    #[test]
    fn only_named_sockets_are_allowed() {
        let (fake, real) = ([PathBuf::from("/a/s")], Path::new("/run/w"));
        let desktop = ["/tmp/.X11-unix/X0", "/run/user/1000/wayland-0", "wayland-0", "localhost:6000"];
        for path in desktop.map(Path::new) {
            assert!(!named(path, &[], None, None) && !named(path, &fake, Some(":61"), Some(real)), "{path:?}");
        }
        assert!(named(Path::new("/a/s"), &fake, None, None));
        assert!(named(real, &[], None, Some(real)));
        for name in [":61", ":61.0", "unix:/tmp/.X11-unix/X61", "/tmp/.X11-unix/X61"] {
            assert!(named(Path::new("/tmp/.X11-unix/X61"), &[], Some(name), None), "{name}");
        }
        for name in ["", ":", ":6", "localhost:61", "61"] {
            assert!(!named(Path::new("/tmp/.X11-unix/X61"), &[], Some(name), None), "{name}");
        }
    }

    /// Отказ приходит до подключения: сокета здесь нет, и при попытке ошибка была бы другой.
    #[test]
    fn foreign_display_is_refused_before_connecting() {
        let nowhere = "/nonexistent/untra-show";
        let refused = [
            wayland(Path::new(nowhere)).map(drop),
            x11(&ConnectAddress::Socket(nowhere.into())).map(drop),
            x11(&ConnectAddress::Hostname("untra.invalid", 6000)).map(drop),
        ];
        for refused in refused {
            assert!(refused.expect_err("отказ").0.starts_with(FOREIGN));
        }
    }
}
