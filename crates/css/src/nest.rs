//! Предел вложенности блоков при разборе: без него `'('.repeat(1e6)` или `'@media all{'.repeat(1e5)`
//! переполняют стек. Значение вне реальных страниц; сверх предела разбор вложенного отвергает.

use std::cell::Cell;

/// Наибольшая глубина вложенных блоков.
pub(crate) const MAX_NESTING: u32 = 256;

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Охрана одного уровня вложенности.
pub(crate) struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Входит на уровень глубже; `None` — предел исчерпан.
pub(crate) fn enter() -> Option<Guard> {
    DEPTH.with(|d| {
        if d.get() >= MAX_NESTING {
            None
        } else {
            d.set(d.get() + 1);
            Some(Guard)
        }
    })
}

/// Наибольшая глубина скобок `(`, `[`, `{` в тексте (строки и комментарии не различаются: оценка
/// сверху).
pub(crate) fn bracket_depth(text: &str) -> u32 {
    let (mut depth, mut max) = (0u32, 0u32);
    for b in text.bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}
