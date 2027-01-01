# Test data: DirectWrite probes

| Files | Source | Version | License |
|---|---|---|---|
| `nat.ttf`, `sym.ttf` | Synthetic fonts, family name `UntraProbe`, described as synthetic in `crates/gfx/tests/it/winhinting.rs`; generator: unknown | unknown | unknown (no license or copyright in the name table) |
| `s32-*.a8`, `n32-*.a8` | Alpha rows captured from Chrome on Windows (no GPU) drawing the synthetic fonts (`winhinting.rs`) | Chrome 157 | unknown |
| `a2-tnr14.a8`, `a2-arial15.a8` | Alpha rows captured from Chrome on Windows drawing Times New Roman 14px and Arial 15px (`winhinting.rs`). These are renderings of Microsoft-distributed fonts; the fonts themselves are not included | Chrome 157; font versions unknown | unknown |
