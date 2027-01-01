# Test data: profile

`gen-sums.txt`, `set-gpu-sums.txt`, `short-v1.txt`, `example-hashes.txt`: checksums and short profile files produced by this project's own generator at commit `c0db5dbb` of the project's earlier history, not present in this repository (file headers). No third-party source is named. License: project.

`short-v2.txt`: the `short-v1.txt` files with expansion catalog 2, checksums produced by this project's own expansion code (`UNTRA_WRITE_FROZEN=1`, `tests/short.rs`). `short-v3.txt`: the same files with expansion catalog 3. `short-v5.txt`: the same files with expansion catalog 5. `example-hashes.txt`: the five `windows-x64-*` lines are of the examples rebuilt from the reference with the codec answers of 29.12, `input.keyboard_layout`, `features.battery` and `navigator.js_heap_size_limit`; `linux-x64-cft157-ref.json` gained the last one. On 31.12 the `windows-x64-*` examples gained `theme_colors`.
