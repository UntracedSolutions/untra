//! На aarch64: копии заголовков из исходников Skia крейта skia-bindings с патчем
//! `x86-results.patch` в OUT_DIR и сборка `src/x86_stages.cpp` (ADR 145, 147). На других архитектурах
//! ничего не собирается: стадии и так x86 (или ничьи), крейт — пустая обёртка. Таблица `vrcp14ps`
//! раскладывается в OUT_DIR везде: на x86 её берёт только `tests/rcp14.rs`.

use std::path::{Path, PathBuf};
use std::{env, fs};

/// Версия skia-bindings из `Cargo.toml` (`=0.157.0`): её исходники Skia и компонуются.
const SKIA_BINDINGS: &str = "skia-bindings-0.157.0";
const HEADER: &str = "src/opts/SkRasterPipeline_opts.h";
const PATCH: &str = include_str!("x86-results.patch");
/// Мантиссы ответов `vrcp14ps` процессора эталона, 65536 чисел u16 LE (ADR 147, `SPEC.md`).
const RCP14: &str = "rcp14/rcp14-zen5.u16le";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=x86-results.patch");
    println!("cargo:rerun-if-changed=src/x86_stages.cpp");
    println!("cargo:rerun-if-changed=src/x86_math.h");
    println!("cargo:rerun-if-changed=src/rcp14.h");
    println!("cargo:rerun-if-changed={RCP14}");
    println!("cargo:rerun-if-env-changed=SKIA_SOURCE_DIR");
    println!("cargo:rerun-if-env-changed=CARGO_HOME");
    println!("cargo:rerun-if-env-changed=CLANGCXX");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out.join("rcp14_zen5.inc"), rcp14_inc()).expect("запись rcp14_zen5.inc");
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("aarch64") {
        return;
    }
    let skia = skia_source_dir();
    // Файлы патча — `--- a/<путь>`; копии лежат в OUT_DIR с теми же путями и находятся раньше исходных.
    for part in PATCH.split("--- a/").skip(1) {
        let name = part.lines().next().expect("имя файла патча");
        let original = skia.join(name);
        println!("cargo:rerun-if-changed={}", original.display());
        let text = fs::read_to_string(&original).unwrap_or_else(|e| panic!("{}: {e}", original.display()));
        let patched = apply(&text, part).unwrap_or_else(|e| panic!("x86-results.patch к {}: {e}", original.display()));
        let copy = out.join("skia").join(name);
        fs::create_dir_all(copy.parent().expect("каталог копии")).expect("каталог копии");
        fs::write(&copy, patched).expect("запись пропатченной копии");
    }

    // Флаги — как у Skia (gn/skia/BUILD.gn, `obj/skia.ninja`): без сжатия a*b+c в FMA, без исключений и RTTI.
    let clang = env::var("CLANGCXX").unwrap_or_else(|_| "clang++".into());
    let mut build = cc::Build::new();
    // Skia на Linux — с N32 = BGRA (BUILD.gn, `skia_public`: `is_linux`); на Mac и Windows порядок выбирает `SkTypes.h`.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        build.define("SK_R32_SHIFT", "16");
    }
    build
        .cpp(true)
        .compiler(clang)
        .cpp_link_stdlib(None)
        .file("src/x86_stages.cpp")
        .include("src")
        .include(&out)
        .include(out.join("skia"))
        .include(&skia)
        .define("NDEBUG", None)
        .flag("-std=c++20")
        .flag("-fno-exceptions")
        .flag("-fno-rtti")
        .flag("-ffp-contract=off")
        .flag("-fstrict-aliasing")
        .flag("-fvisibility=hidden")
        .flag("-fvisibility-inlines-hidden")
        .flag("-Wno-attributes")
        .warnings(false)
        .compile("untra_rasterarch");
}

/// Таблица как числа C++: порядок байтов машины сборки и цели на неё не влияет.
fn rcp14_inc() -> String {
    let bytes = fs::read(RCP14).unwrap_or_else(|e| panic!("{RCP14}: {e}"));
    assert_eq!(bytes.len(), 2 * 65536, "{RCP14}: другой размер");
    bytes.chunks(2).map(|b| format!("{},\n", u16::from_le_bytes([b[0], b[1]]))).collect()
}

/// Каталог исходников Skia, из которого собрана libskia: `SKIA_SOURCE_DIR` (офлайн-сборка
/// skia-bindings), иначе каталог `skia` крейта в реестре cargo (полная сборка skia-bindings).
fn skia_source_dir() -> PathBuf {
    if let Some(dir) = env::var_os("SKIA_SOURCE_DIR") {
        return PathBuf::from(dir);
    }
    let home = env::var_os("CARGO_HOME").map(PathBuf::from).unwrap_or_else(|| {
        let user = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")).expect("ни CARGO_HOME, ни HOME");
        Path::new(&user).join(".cargo")
    });
    let src = home.join("registry").join("src");
    let mut found: Vec<PathBuf> = fs::read_dir(&src)
        .unwrap_or_else(|e| panic!("{}: {e}", src.display()))
        .filter_map(Result::ok)
        .map(|d| d.path().join(SKIA_BINDINGS).join("skia"))
        .filter(|p| p.join(HEADER).is_file())
        .collect();
    found.sort();
    found.pop().unwrap_or_else(|| panic!("нет исходников Skia {SKIA_BINDINGS} в {}; задайте SKIA_SOURCE_DIR", src.display()))
}

/// Единый diff без смещений: каждый фрагмент (контекст и удаляемые строки) обязан встретиться в
/// тексте ровно один раз и заменяется на контекст с добавленными строками.
fn apply(text: &str, patch: &str) -> Result<String, String> {
    let mut out = text.to_owned();
    let mut hunks = 0;
    for hunk in patch.split("\n@@").skip(1) {
        let (mut old, mut new) = (String::new(), String::new());
        for line in hunk.lines().skip(1) {
            match line.split_at_checked(1) {
                Some((" ", rest)) => {
                    old.push_str(rest);
                    old.push('\n');
                    new.push_str(rest);
                    new.push('\n');
                }
                Some(("-", rest)) => {
                    old.push_str(rest);
                    old.push('\n');
                }
                Some(("+", rest)) => {
                    new.push_str(rest);
                    new.push('\n');
                }
                _ => return Err(format!("строка фрагмента {}: {line:?}", hunks + 1)),
            }
        }
        match out.matches(old.as_str()).count() {
            1 => out = out.replacen(old.as_str(), &new, 1),
            n => return Err(format!("фрагмент {} найден {n} раз", hunks + 1)),
        }
        hunks += 1;
    }
    if hunks == 0 { Err("в патче нет фрагментов".into()) } else { Ok(out) }
}
