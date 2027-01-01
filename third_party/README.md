# third_party

The project is proprietary ([`../LICENSE`](../LICENSE)); the components listed here keep their own licenses.

Code and data taken from other projects. The Rust crates below are wired in through `[patch.crates-io]` in the root `Cargo.toml`; they are not workspace members. Paths are relative to `third_party/`.

| Directory | What it is | Origin and version | License (file) | Our changes |
|---|---|---|---|---|
| `btls-sys/` | FFI bindings and build script for BoringSSL | crates.io `btls-sys` 0.5.6; repository https://github.com/0x676e67/btls, commit `4edbf5d716ba014384569ac5c631cea83827abfc` (`.cargo_vcs_info.json` in the cargo cache) | MIT (`btls-sys/LICENSE-MIT`); BoringSSL itself: `btls-sys/LICENSE-BoringSSL` | Removed the bundled `deps/boringssl` and `patches/`. `build/main.rs` sets `BUILD_TESTING=OFF`. Built from `boringssl/` (`versions.toml` [boringssl], `.cargo/config.toml`); see `btls-sys/UNTRA-CHANGES`, ADR 017 |
| `boringssl/` | TLS and cryptography library | https://boringssl.googlesource.com/boringssl, revision `5b83e5d1abf0ae0033ae52ab579d906b67633b2c` (the one in Chromium 157 `DEPS`) | Apache-2.0 and the notices in `boringssl/LICENSE` | No code changes. Tests, test data, fuzzers, Go and Rust sources, `googletest`, `benchmark`, Wycheproof vectors, and the FIPS policy documents and images are left out |
| `btls/` | TLS API over BoringSSL | crates.io `btls` 0.5.6; same repository and commit | Apache-2.0 (`btls/LICENSE` is the upstream notice; the license text, `btls/LICENSE-2.0.txt`, was added here from apache.org) | `src/ssl/mod.rs`: removed APIs that need btls patches, added access to standard BoringSSL functions; removed tests and examples (`btls/UNTRA-CHANGES`) |
| `chromium-data/` | Data and definition files (features, IDL, HSTS preload list, public suffix list, UA stylesheets) | Chromium 157.0.8103.78 (`chromium-data/VERSION`: version, number of files and their common sha256) | Chromium BSD-3 (`chromium-data/LICENSE`). Exceptions below | Data files; `./x bump --check` compares them with the checksum in `VERSION` (`harness/SPEC.md`) |
| `http2/` | HTTP/2 implementation | crates.io `http2` 0.5.20, https://github.com/0x676e67/http2, commit `5a9a1fe28154461318310e6044959c6dc8a60d17` | MIT (`http2/LICENSE`) | Stream priorities, HPACK encoder, write queue, flow control, GOAWAY and limits ported to match Chromium 157 (`http2/UNTRA-CHANGES`) |
| `libcxx-hash/` | License and notice for a hash function ported from libc++ (no code here; the port is `crates/net/src/libcxx_hash.rs`) | llvm-project `libcxx/include/__functional/hash.h`, the copy shipped in the Chromium 157 tree; LLVM commit not recorded | Apache-2.0 WITH LLVM-exception (`libcxx-hash/LICENSE`, `NOTICE`) | Translated to Rust, 64-bit branch only |
| `taffy/` | Box layout library | crates.io `taffy` 0.15.1, https://github.com/DioxusLabs/taffy, commit `0064bd54cbe38bf1d8bcd6ec6ab0704d45fb048a` | MIT (`taffy/LICENSE`; the crates.io package has none, the file was taken from the upstream repository at that commit, see `taffy/UNTRA-CHANGES`) | Block clearance and floats, measurement cache, subgrid, following Blink 157; removed examples |
| `wreq-proto/` | HTTP/1 and HTTP/2 protocol layer | crates.io `wreq-proto` 0.2.6, https://github.com/0x676e67/wreq-proto; the package records commit `6481a17b03abaf205a88b39a0f8dd6c5e3b07033` with `dirty: true` | Apache-2.0 (`wreq-proto/LICENSE`) | HTTP/1 response head parsing as in Chrome 157 and related changes (`wreq-proto/UNTRA-CHANGES`, ADR 017) |
| `wreq/` | HTTP client | crates.io `wreq` 6.0.0-rc.31, https://github.com/0x676e67/wreq (`versions.toml` [net]) | Apache-2.0 (`wreq/LICENSE`, identical to the upstream file at tag `v6.0.0-rc.31`). Some added code is marked as Chromium BSD-style | TLS options, pool limits, proxy tunnel, retries, decompression, timings (`wreq/UNTRA-CHANGES`) |

## Files in `chromium-data/` under other licenses

| Files | License | Evidence |
|---|---|---|
| `net/base/registry_controlled_domains/effective_tld_names.dat` (Public Suffix List) | MPL-2.0 | `LICENSE-MPL-2.0` and `NOTICE` in the same directory |
| 130 `.idl` files whose headers name the GNU Library/Lesser General Public License | LGPL (version 2 or later, per the headers) | file headers; text of version 2 in `chromium-data/LICENSE-LGPL-2` |
| 2 `.css` files whose headers name the GNU Library General Public License, including `third_party/blink/renderer/core/html/resources/html.css` | LGPL | file headers; `LICENSE-LGPL-2` next to `html.css` (ADR 040) |

## BoringSSL

`boringssl/` holds the sources of revision `5b83e5d1abf0ae0033ae52ab579d906b67633b2c` without tests; they are built and linked through `btls-sys`. A copy of its `LICENSE` is `btls-sys/LICENSE-BoringSSL`.

## Third-party material outside `third_party/`

| Where | What | License and origin |
|---|---|---|
| `crates/*/tests/data/` | Test vectors, fonts, WPT data | `README.md` in each directory |
| `reference/wpt/` | Per test, hashes of the names of web-platform-tests subtests that pass in Chrome 157 (`harness/wpt/gate.py`); the tests themselves are not included | https://github.com/web-platform-tests/wpt, BSD-3-Clause (text: [`LICENSE-WPT.md`](../crates/url/tests/data/LICENSE-WPT.md)). WPT revision used for each file: not established |
