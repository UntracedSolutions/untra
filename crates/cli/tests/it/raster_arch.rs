//! Растр canvas по архитектуре профиля (ADR 145): `untra run` с профилем windows-x64 даёт пиксели
//! Chrome x86 (lowp-стадии Skia с формулами x86 и на хосте ARM64), с профилем aarch64 на хосте
//! ARM64 — родные NEON. Каждый запуск — свой процесс: один процесс — один профиль.

use std::process::Command;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Сцена `multiply_shadow` эталона (`crates/gfx/tests/data/canvas/scenes.html`) и проба lowp `multiply`
/// над непрозрачным: s = 100, d = 200 -> `div255(20000)`: x86 `(v+255)>>8` = 79, NEON точно = 78.
const PAGE: &str = "<!DOCTYPE html><script>
function scene() {
  const cv = document.createElement('canvas'); cv.width = 160; cv.height = 100; const c = cv.getContext('2d');
  c.fillStyle = '#9e9'; c.fillRect(10, 10, 110, 70); c.shadowColor = 'rgba(200,0,0,0.6)'; c.shadowBlur = 5;
  c.shadowOffsetX = -6; c.shadowOffsetY = 7; c.globalCompositeOperation = 'multiply';
  c.fillStyle = 'rgba(0,120,255,0.8)'; c.fillRect(50, 25, 90, 55);
  return cv.toDataURL();
}
function probe() {
  const cv = document.createElement('canvas'); cv.width = 4; cv.height = 4; const c = cv.getContext('2d');
  c.fillStyle = 'rgb(200,200,200)'; c.fillRect(0, 0, 4, 4); c.globalCompositeOperation = 'multiply';
  c.fillStyle = 'rgb(100,100,100)'; c.fillRect(0, 0, 4, 4);
  return c.getImageData(0, 0, 1, 1).data[0];
}
</script>";

/// `[проба, dataURL сцены]` под профилем `profile` (имя в `crates/profile/examples` или полный путь).
fn run(profile: &str) -> (String, String) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let name = std::path::Path::new(profile).file_name().unwrap().to_str().unwrap();
    let path = dir.join(format!("raster-arch-{}-{name}.html", std::process::id()));
    std::fs::write(&path, PAGE).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .arg("run")
        .arg(&path)
        .arg("--profile")
        .arg(std::path::Path::new(ROOT).join("crates/profile/examples").join(profile))
        .args(["--eval", "probe() + ' ' + scene()"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{profile}: {}", String::from_utf8_lossy(&out.stderr));
    let (probe, url) = stdout.trim().split_once(' ').unwrap_or_else(|| panic!("{profile}: {stdout}"));
    (probe.to_owned(), url.to_owned())
}

/// PNG эталона Chrome x86 как `toDataURL` (кодер canvas повторяет байты Chrome: `png_encoder_matches_chrome`).
fn reference_url() -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let png = std::fs::read(format!("{ROOT}/crates/gfx/tests/data/canvas/multiply_shadow.png")).unwrap();
    let mut s = String::from("data:image/png;base64,");
    for ch in png.chunks(3) {
        let n = (u32::from(ch[0]) << 16) | (u32::from(*ch.get(1).unwrap_or(&0)) << 8) | u32::from(*ch.get(2).unwrap_or(&0));
        for i in 0..4 {
            s.push(if i <= ch.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

#[test]
fn windows_x64_profile_gives_x86_raster() {
    let (probe, url) = run("windows-x64-chrome157.json");
    assert_eq!(probe, "79");
    assert!(url == reference_url(), "multiply_shadow: не эталон Chrome x86");
}

#[test]
#[cfg(target_arch = "aarch64")]
fn aarch64_profile_keeps_neon_raster() {
    let (probe, url) = run(&super::fpu_arch::linux_aarch64_profile("raster"));
    assert_eq!(probe, "78");
    assert!(url != reference_url(), "multiply_shadow: у NEON `div255` точный, эталон x86 совпадать не должен");
}
