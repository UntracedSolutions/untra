#![forbid(unsafe_code)]
//! Рамка `img` без картинки (Blink `ImagePainter::PaintReplaced`, `!HasImage()`) пиксель в пиксель.
//! `missing_image.html` и `missing_image.txt` — ячейки и запись как в `text_decoration.rs`.

use crate::text_decoration::compare;

/// Ячейки с известным расхождением; наша точная запись — строка `! …` эталона.
const KNOWN: [&str; 4] = [
    // Нет значка запасного содержимого (`HTMLImageFallbackHelper`): как ячейка `empty` в Chrome.
    "src-empty",
    // Нет запасного содержимого у ошибки загрузки: в Chrome — точно как `src-empty`.
    "error",
    // Скругления рамки не рисуются: как Chrome без `border-radius`.
    "radius",
    // Картинка `content` у элемента не рисуется.
    "content",
];

#[test]
fn outline_matches_chrome() {
    compare(include_str!("missing_image.html"), include_str!("missing_image.txt"), &KNOWN);
}
