# Test data: canvas raster by GPU class

`*.png` are `toDataURL` results of Chrome 157 on Windows for three classes: `nvidia-graphite`, `amd-graphite`, `nogpu` (`--disable-gpu`); see `crates/gfx/tests/gpu/measure.py`. `renderer.txt` records the WebGL vendor and renderer strings of the machine.

Scenes come from `harness/collect/fp.js`; `fpjs_*` reproduce the scenes read by FingerprintJS v4 (comments in that file). Whether any FingerprintJS code was copied: unknown. License of the images: unknown (own measurements).
