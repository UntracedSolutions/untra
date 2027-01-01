# Test data: canvas 2D references

| Files | Source | Version | License |
|---|---|---|---|
| scene `.png` and `.rgba` files | Output of Chrome running `scenes.html` (command in its header) | Chrome for Testing 157 (`versions.toml`) | unknown (own measurements) |
| `t5_*.png` | `getImageData` in Chrome on Windows x64 with `--disable-gpu` (`crates/gfx/tests/it/nonsep_blend.rs`) | 157.0.8103.78 | unknown (own measurements) |
| `metrics.json`, `metrics.html` | `measureText` results from Chrome (`crates/gfx/tests/it/canvas_text.rs`) | Chrome 157 | unknown (own measurements) |
| `scenes.html`, `pre.py`, `split.py` | Written for this project | - | project |

Fonts used when rendering text: unknown for the recorded files.
