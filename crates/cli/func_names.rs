//! Имена функций в списке порядка (ADR 156): общее правило для обёртки линковки (`build_order.rs`) и ворот `./x order`.

/// Имя без того, что меняется между сборками: хеши крейтов (`Cs…_`) и суффикс `.llvm.…`. То же правило —
/// `normalize` в `harness/funcorder/funcorder.py`.
pub fn normalize(name: &str) -> String {
    let base = match name.rsplit_once(".llvm.") {
        Some((b, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) => b,
        _ => name,
    };
    if !base.starts_with("_R") {
        return base.to_string();
    }
    let mut out = String::with_capacity(base.len());
    let mut rest = base;
    while let Some(i) = rest.find("Cs") {
        out.push_str(&rest[..=i]);
        let tail = &rest[i + 2..];
        let hash = tail.bytes().take_while(u8::is_ascii_alphanumeric).count();
        let after = tail[hash..].strip_prefix('_').filter(|a| a.starts_with(|c: char| c.is_ascii_digit()));
        rest = after.unwrap_or(&rest[i + 1..]);
    }
    out + rest
}
