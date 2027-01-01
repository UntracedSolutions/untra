//! На не-Windows загрузчик ничего не изображает: сообщение и ненулевой код.
#![cfg(not(windows))]

fn launcher_exe() -> std::path::PathBuf {
    // target/<профиль>/deps/<тест> -> target/<профиль>/untra-launcher
    let me = std::env::current_exe().unwrap();
    me.parent().unwrap().parent().unwrap().join("untra-launcher")
}

#[test]
fn refuses_honestly() {
    let o = std::process::Command::new(launcher_exe()).output().unwrap();
    assert_eq!(o.status.code(), Some(untra_launcher::EXIT_LAUNCH_FAILED));
    assert!(String::from_utf8_lossy(&o.stderr).contains("Windows only"));
}
