# WebP для `tests/it/webp.rs`

- `*.webp` — Chromium 157.0.8103.78, `third_party/blink/web_tests/images/resources/` и `media/test/data/` (`RGB_noise_*`) (BSD-3-Clause, лицензия Chromium).
- `*.png` — вырезки из снимка Chrome for Testing 157 (linux, `--disable-gpu`, плотность 1, белый фон): тот же файл в `img` в натуральную величину. `x-f0-*` — первый кадр анимации отдельным файлом, `x-noflag-vp8l` — `VP8L` из `test3.webp` в `VP8X` без флага альфы.
- `anim-*`, `icc-*` (`-white.png`, `-black.png` — снимок на белом и на чёрном) собраны из кадров `test2.webp` (`alph`) и `test3.webp` (`vp8l`): флаг альфы в `VP8X` есть или нет, анимация из одного кадра (`sub` — кадр меньше холста), профиль ICC — sRGB из `blue-wheel-srgb-color-profile.webp`, `gamma` из `webp-color-profile-lossy.webp`, `p3-para` — Display P3, записан сценарием.
