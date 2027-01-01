# Картинки с профилем и пометками цвета для `tests/it/color.rs`

- `small-square-*.jpg`, `ycbcr-*.jpg`, `palatted-*.png`, `color-checker-*.png` — Chromium 157.0.8103.78, `third_party/blink/web_tests/images/resources/` (BSD-3-Clause, лицензия Chromium).
- Прочие PNG 64×64 записаны сценарием: градиент с альфой и блоки `iCCP`, `gAMA`, `cHRM`, `sRGB` (`p3` — Display P3, `s` — основные цвета sRGB, число у `gama` — сотые доли; `dup` — повторные блоки в порядке имени).
- `*.chrome.png` — вырезки из снимка Chrome for Testing 157 (linux, `--disable-gpu`, плотность 1): тот же файл в `img` на белом; у PNG 64×64 ниже — он же на чёрном.
