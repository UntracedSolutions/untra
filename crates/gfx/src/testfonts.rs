//! Шрифты хоста для тестов. Тесты рассчитаны на шрифты Debian/Ubuntu в `/usr/share/fonts` (DejaVu,
//! Liberation, Noto), которые на Linux видны через fontconfig. Где их нет (Mac), задайте
//! `UNTRA_TEST_FONTS_ROOT` — корень с той же раскладкой (`$ROOT/usr/share/fonts/...`): тогда на
//! весь процесс заданный каталог шрифтов — `$ROOT/usr/share/fonts`. Не задана — поведение прежнее
//! (корень `/`, системные шрифты). Файл общий для юнит-тестов и `tests/it` (`#[path]`).
#![allow(dead_code)]

use std::path::PathBuf;

fn root_var() -> Option<PathBuf> {
    std::env::var_os("UNTRA_TEST_FONTS_ROOT").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Шрифты хоста — Linux-набор (системный Linux или `UNTRA_TEST_FONTS_ROOT` на Mac): тесты с профилем
/// Windows подставляют раздел `fonts` профиля linux-x64, семейства которого в этом наборе есть.
pub fn host_has_linux_fonts() -> bool {
    cfg!(target_os = "linux") || root_var().is_some()
}

/// Путь шрифта хоста: абсолютный путь Linux (`/usr/share/fonts/...`) под корнем тестовых шрифтов.
pub fn host_path(abs: &str) -> PathBuf {
    root_var().unwrap_or_else(|| PathBuf::from("/")).join(abs.trim_start_matches('/'))
}

/// Включает шрифты тестового корня (если он задан); вызывать до `Fonts::new`.
pub fn setup() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if root_var().is_some() {
            let dir = reference_host_view(&host_path("/usr/share/fonts"));
            untra_gfx::set_fonts_dir(&dir).unwrap_or_else(|e| panic!("UNTRA_TEST_FONTS_ROOT: {e}"));
        }
    });
}

/// Файлы пакета `fonts-dejavu-extra` (начертания Oblique/Italic Sans и Serif, Condensed и пр.): на
/// хосте эталона Chrome его нет (в `geom.json` наклонные DejaVu Sans/Serif равны прямым: наклон
/// синтетический), а в полном наборе тестовых шрифтов Mac он есть. Каталог шрифтов для тестов —
/// копия дерева без них (символьные ссылки, не на Unix — копии файлов), чтобы набор совпал с набором хоста эталона.
///
/// Так же скрыты файлы `fonts-noto-core` (`Noto*`, кроме `NotoColorEmoji`): у хоста эталона их нет —
/// `fonts.families` эталона Linux содержит лишь DejaVu и Ubuntu, и с ними
/// последний запасной шрифт («первое найденное семейство профиля») зависел бы от хоста теста.
const NOT_ON_REFERENCE_HOST: [&str; 4] = ["DejaVuSans-Oblique", "DejaVuSans-BoldOblique", "DejaVuSerif-Italic", "DejaVuSerif-BoldItalic"];

/// Ставит файл шрифта в каталог тестов; уже стоит — `AlreadyExists`.
#[cfg(unix)]
fn place(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(from, to)
}

/// Не Unix: символьная ссылка Windows требует прав, поэтому копия. Она появляется под своим именем
/// целиком (переименованием): тот же каталог читают параллельные процессы тестов.
#[cfg(not(unix))]
fn place(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    std::fs::copy(from, &tmp)?;
    std::fs::rename(&tmp, to).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        // Файл успел поставить (и, возможно, открыл) другой процесс.
        if to.exists() { std::io::ErrorKind::AlreadyExists.into() } else { e }
    })
}

fn reference_host_view(src: &std::path::Path) -> PathBuf {
    fn walk(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<bool> {
        std::fs::create_dir_all(to)?;
        let mut any = false;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let (path, name) = (e.path(), e.file_name());
            if path.is_dir() {
                any |= walk(&path, &to.join(&name))?;
                continue;
            }
            let stem = name.to_string_lossy();
            let stem = stem.strip_suffix(".ttf").unwrap_or(&stem);
            if NOT_ON_REFERENCE_HOST.contains(&stem) || stem.starts_with("DejaVuSansCondensed") || stem.starts_with("DejaVuSerifCondensed") || (stem.starts_with("Noto") && stem != "NotoColorEmoji") {
                continue;
            }
            match place(&path, &to.join(&name)) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
                _ => any = true,
            }
        }
        Ok(any)
    }
    // Один каталог на все процессы тестов: создание идемпотентно.
    let dst = std::env::temp_dir().join("untra-test-fonts-reference-host-v2");
    walk(src, &dst).unwrap_or_else(|e| panic!("UNTRA_TEST_FONTS_ROOT: {e}"));
    dst
}
