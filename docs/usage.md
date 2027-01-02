# Untra

A headless browser in Rust that a website cannot tell apart from Chrome 157. Everything the site sees comes from the profile: there are no random values.

## Status

Under development. Working:

- `untra <url|file>` (the same as `untra fetch`) — one page loaded by the engine, scripts run; output as HTML, text, markdown, links (`--dump`), JSON, headers, a screenshot or a PDF of the page (`-o page.pdf`); `--no-js` — a single request without the engine.
- `untra run` — a page with JS (V8, DOM, layout), `--eval` for an expression. Without `--profile` a file runs with the host platform (profile values are stubs); for an http(s) URL the default profile is used.
- `untra mcp` — an MCP server for agents: `fetch`, `navigate`, `snapshot`, `evaluate`, `click`, `fill`, `type`, `press_key`, `hover`, `scroll`, `upload`, `wait_for`, tabs, `screenshot`, `pdf`, `network_requests`, `console_messages`, `cookies`, `history`, `wait_for_human` (with `--handoff`) and others. `untra mcp --print-config [flags]` prints the `mcpServers` block for your MCP client (nothing is written; a proxy password goes through `--proxy-auth-file`, never into the block).
- `untra cdp` — a Chrome DevTools Protocol server: Playwright (`connectOverCDP`) and other CDP clients connect to it.
- `--session <dir>` (for `fetch`, `mcp`, `cdp`) — cookies and the HTTP cache (for `mcp` and `cdp` also localStorage) survive a restart.

## Build from source

The build needs the system packages named below and network access: crates come from crates.io, the prebuilt V8 library from a GitHub release (see [The V8 library](#the-v8-library)). Skia and BoringSSL are compiled from source; the Skia build script downloads Skia's own dependencies. Allow roughly 15 GB of disk space and 16 GB of memory (an estimate).

### Linux

Ubuntu 24.04, x86-64. The C++ headers of V8 need clang 21 or newer; 24.04 has only older ones, so it comes from the LLVM project's own package repository (on 26.04 the packages `clang` and `libclang-dev` are enough and the LLVM lines are not needed):

```
sudo apt-get update
sudo apt-get install -y build-essential cmake ninja-build python3 pkg-config git curl ca-certificates libfontconfig1-dev libfreetype-dev
curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key | sudo tee /etc/apt/trusted.gpg.d/apt.llvm.org.asc > /dev/null
echo "deb https://apt.llvm.org/noble/ llvm-toolchain-noble-21 main" | sudo tee /etc/apt/sources.list.d/llvm-21.list
sudo apt-get update
sudo apt-get install -y clang-21 libclang-21-dev
export PATH="/usr/lib/llvm-21/bin:$PATH"
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
. "$HOME/.cargo/env"
git clone https://github.com/UntracedSolutions/untra
cd untra
cargo build --release -p untra-cli
target/release/untra --version
target/release/untra https://example.com
```

`rustup` installs the compiler version named in `rust-toolchain.toml` on the first `cargo` call.

Without `--profile` (and without `UNTRA_PROFILE` for `mcp` and `cdp`) the default profile is used: `untra/profile.json` in the user settings directory, created on first use with a random seed. An explicit one: `--profile crates/profile/examples/windows-x64-chrome157.json`.

`./x fresh-build` repeats the steps above in a clean Ubuntu 24.04 (Docker, or bubblewrap when Docker is absent).

### Windows

Windows 10 or 11, x64. The `v8` crate has no prebuilt library with pointer compression for `windows-msvc`, so the build downloads one from this repository's releases (40 MB) and checks its SHA-256 against `versions.toml`.

Tools, from an administrator PowerShell (Visual Studio is a separate command because of its workload argument):

```
winget install --exact Git.Git LLVM.LLVM NASM.NASM Kitware.CMake Python.Python.3.13 Ninja-build.Ninja Rustlang.Rustup Microsoft.WindowsSDK.10.0.26100
winget install --exact --id Microsoft.VisualStudio.2022.Community --override "--wait --passive --add Microsoft.VisualStudio.Workload.NativeDesktop --includeRecommended"
```

Then, in a new PowerShell window:

```
git clone https://github.com/UntracedSolutions/untra
cd untra
powershell -ExecutionPolicy Bypass -File packaging\windows\build.ps1 -Root C:\untra-build -Stage fetch
powershell -ExecutionPolicy Bypass -File packaging\windows\build.ps1 -Root C:\untra-build -Stage v8
powershell -ExecutionPolicy Bypass -File packaging\windows\build.ps1 -Root C:\untra-build -Stage natives
powershell -ExecutionPolicy Bypass -File packaging\windows\build.ps1 -Root C:\untra-build -Stage cli
C:\untra-build\out\untra.exe --version
C:\untra-build\out\untra.exe https://example.com
```

`v8` downloads the V8 library, `natives` compiles Skia and BoringSSL, `cli` the browser itself. The result is the pair `untra.exe` and `untra.dll` in `C:\untra-build\out`; keep them together. `-Root` is any directory on an NTFS disk, outside the clone and not its parent; keep its path short, because the Skia and V8 sources have long file names. The toolchain, crates, caches and logs (`logs\`, `STATUS.txt`) all stay there, and an interrupted step continues when run again.

### The V8 library

The library is taken from the first of these that applies:

1. `RUSTY_V8_ARCHIVE` — your own file, with the meaning it has in the `v8` crate: a library (plain or `.gz`), a directory with the release files, or a URL. `RUSTY_V8_SRC_BINDING_PATH` names the binding file made by the same build; on Windows it is required unless `RUSTY_V8_ARCHIVE` is a directory that contains it, and setting it without `RUSTY_V8_ARCHIVE` is an error. Use absolute paths.
2. `V8_FROM_SOURCE=1` — V8 is compiled on your machine.
3. The prebuilt library: on Windows from this repository's releases (kept in `cache\v8` of the build directory), on Linux and macOS from the releases of the `v8` crate.

On Linux and macOS these variables are read by the `v8` crate itself, and there `V8_FROM_SOURCE=1` wins over `RUSTY_V8_ARCHIVE`. A failed download or a checksum mismatch stops the build; it never switches to compiling V8 by itself.

On Windows, builds that share one `-Root` also share the V8 cache. Builds that find a valid library in it do not wait for each other. A build that has to fill or replace the cache waits until no other build is using it, and the others wait until it is done. After 360 minutes of waiting a build stops with an error that names the process holding the cache, if it is known (`UNTRA_V8_LOCK_MINUTES` changes the limit). Downloads made by `curl` and `git` are aborted when they stall for a minute (`curl` retries three times). The Python scripts of `rusty_v8`, which fetch tools when V8 is compiled from source, have no such limit: if one of them hangs, stop the build and run it again.

To build V8 yourself on Windows, run this instead of `-Stage v8`; it does not use this repository's release:

```
powershell -ExecutionPolicy Bypass -File packaging\windows\v8.ps1 -Root C:\untra-build
```

Setting `$env:V8_FROM_SOURCE = '1'` before `build.ps1` does the same. It takes 27 minutes with 8 parallel jobs on a 6-core, 12-thread machine and is done once per V8 version. Allow 50 GB of free disk space and 16 GB of memory (an estimate, not a measurement). The tools are the ones listed above. Once V8 is built, `v8src` and `v8-target` in the build directory can be deleted.

On Linux and macOS the fallback is `V8_FROM_SOURCE=1 cargo build --release -p untra-cli`; it has not been tested with this project.

The x64 profile on a Mac needs V8 with a patch for CPUs with FEAT_AFP. That library is built on the Mac itself by `packaging/v8/build-mac.sh` and is not part of the release.

## Supported hosts

Linux x86-64, Windows x64 and macOS on Apple Silicon; the Windows x64 profile is used on all of them. On a Mac it needs a CPU with FEAT_AFP (verified on Apple M4) and the patched V8 archive (see [`packaging/README.md`](../packaging/README.md)); otherwise loading the profile is refused unless `UNTRA_ALLOW_ARCH_MISMATCH=1`, and with the variable the architecture difference is visible to the site.

## Platform differences

What untra itself does differently depending on the system it runs on. This is not a comparison with Chrome.

| | Linux | macOS | Windows |
|---|---|---|---|
| Default profile | `$XDG_CONFIG_HOME/untra/profile.json` or `~/.config/untra/profile.json` | `~/Library/Application Support/untra/profile.json` | `%APPDATA%\untra\profile.json` |
| Font cache | `$XDG_CACHE_HOME/untra/fonts` or `~/.cache/untra/fonts` | `~/Library/Caches/untra/fonts` | `%LOCALAPPDATA%\untra\fonts` |
| `--engine process` (`mcp`, `cdp`) | yes | yes | no, exit code 2 |
| `--show` | yes, X11 or Wayland; exit code 2 without a display | no, exit code 2 | yes |
| Session files (cookies, cache, localStorage) | readable by the owner only | readable by the owner only | permissions of the parent folder |
| `file:` address with `%5C` (`cdp`, see below) | a file name with a backslash | a file name with a backslash | `net::ERR_FAILED` |
| `file:` address with another host (`cdp`) | `net::ERR_FAILED` | `net::ERR_FAILED` | `net::ERR_FILE_NOT_FOUND`, no network access |
| The same with a drive letter after the host, `file://host/C:/a.html` | the host is dropped, the local path `/C:/a.html` is read | the host is dropped, the local path `/C:/a.html` is read | the host is dropped, the file is read from the local drive |

- On Windows, keep `--session` inside your user folder. In a folder open to other accounts (by default, one created in the root of a drive) they can read the cookies; FAT and exFAT drives have no permissions at all.
- A `--session` folder that already exists keeps its own permissions on every system; on Linux and macOS `http_cache` inside it is set to owner only (0700) even if it was there before. `-o` writes with the default permissions of the system.
- The `file:` rows are about navigation in `untra cdp` with pages in threads (`--engine thread`). There a `file:` address of a folder gives `net::ERR_FILE_NOT_FOUND` on all three systems: there is no folder listing. With `--engine process` any `file:` address gives `net::ERR_UNKNOWN_URL_SCHEME`.

## Tests and gates

- `./x lint` — clippy with `-D warnings` and the crate trust-level checks.
- `./x tests` — the workspace tests with cargo-nextest, `compile_fail` and doctests; fails if fewer tests pass than the recorded minimum.
- `./x ratchet` — the acceptance set of gates: `lint`, `tests`, licences, profile, network, size and performance baselines.

## Examples

```
untra example.com --profile P --dump markdown   # no scheme: https://
untra https://example.com/ --profile P -o page.png   # the extension picks the format: png, jpg, md, txt, html, pdf
untra page.html --profile P --eval document.title   # a local file
untra https://example.com/ --profile P --no-js --headers
untra run https://example.com/ --profile P --eval document.title
untra cdp --profile P --port 9222 --session ./s
```

Playwright:

```js
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.contexts()[0].newPage();
await page.goto('https://example.com/');
```

## Fingerprint: getting your own

A profile is a Chrome 157 (Windows x64) configuration: everything the site sees comes from it. A generator builds your own profile from a catalog of real machines (`crates/profile/catalog/`): randomness exists only in the seed; with the same seed and flags the profile is the same.

1. Create: `untra profile new [--seed N] [--gpu nvidia|amd|intel|any] [--lang ru-RU,ru] [--timezone Europe/Berlin] [--screen 2560x1440] [--class desktop|laptop] [--geo 52.52,13.405,30] -o my.json`. Without `-o` the profile is printed to stdout. Without `--seed` the seed is chosen automatically and printed to stderr (to repeat the run). The machine class (`desktop`/`laptop`) determines cores, memory and screens; the GPU is taken from the catalog within the vendor, and the WebGL/WebGPU strings are consistent with it.
2. Edit: `untra profile set my.json locale.timezone=Europe/Berlin navigator.hardware_concurrency=8 gpu=nvidia-rtx-4070` (any field of the expanded profile, as JSON, text or a comma-separated list; `fonts.families` also takes `+name,-name`; `gpu=<catalog model id>` replaces the card with any one of the catalog). Only a value the engine cannot use is refused: the file is not changed and the reason is printed. The TLS and HTTP/2 fingerprint and the header order cannot be edited. `machine.cpu_name` is a note for you: Chrome shows no CPU model to a site. `untra profile get my.json <path>` prints a field. `untra profile fields [--json]` lists every field: its type and values, whether a site sees it, whether the engine reads it; the same table is in [FIELDS.md](../crates/profile/FIELDS.md).
3. Check and inspect: `untra profile lint my.json` lists the values a real Chrome does not have together and forbids nothing; `untra profile check my.json [--host]` checks the format (the flag goes after the file; `--host` also checks against the host OS, `--allow-arch-mismatch` (only together with `--host`) — do not reject a foreign architecture), `untra profile show my.json` — what the site will see: UA, languages, screen, cores, GPU, number of fonts.
4. Run: `untra mcp --profile my.json --session <dir>` (`--profile` is the same for `fetch`, `run`, `cdp`; `--session` is for `fetch`, `mcp`, `cdp`, `run` does not have it; the profile can also be set with the `UNTRA_PROFILE` variable for `mcp` and `cdp`).
5. Another User-Agent: `--user-agent '<string>'` for one run (`fetch`, `run`, `mcp`, `cdp`) or `untra profile set my.json ua='<string>'` to keep it. The client hints follow the string: those of Chrome and Edge are taken from it, any other browser sends none. The TLS handshake stays that of Chrome 157.

What is not confirmed. The catalog is built from captured references, but not every field was captured on a live machine. Such fields are listed in the profile's `meta.generator.unverified` (visible after `untra profile expand my.json`; the set depends on the model): usually `navigator.hardware_concurrency`, `screen.refresh_rate` and `input.*`, for some models also `gpu.*`, `media`, `screen.*`, `navigator.device_memory`. This is not an error but a list of places where the value is an estimate from public statistics or a neighbouring model; for GPUs of a vendor without a captured snapshot (currently Intel) differences from a real machine are most likely. The selection weights (vendors, models, cores, screens) are estimates, the source of each is given in the catalog. Editing with `set` does not clear the list.

## Proxy

The same for `fetch`, `run`, `mcp`, `cdp`:

```
untra fetch https://example.com/ --profile my.json --proxy http://user:pass@host:3128
untra mcp --profile my.json --proxy socks5://host:1080 --proxy-auth-file creds.txt --proxy-bypass '*.internal.example'
untra cdp --profile my.json --proxy https://host:443
```

- `--proxy <url>`: schemes `http`, `https`, `socks5`, `socks5h`; login and password go in the URL. `socks5` and `socks5h` are the same: the target name is always sent to the proxy (as in Chrome). Any other scheme or a URL without a host — exit code 2.
- The password need not be kept on the command line: `--proxy-auth-file <file>` (first line `login:password`) or the `UNTRA_PROXY_PASSWORD` variable (the login then comes from the URL). Priority: file, variable, URL. The password does not appear in error messages or in `--session`.
- `--proxy-bypass <rules>`: the format of Chrome's `--proxy-bypass-list`. Without the flag there are no exceptions; loopback and link-local bypass the proxy implicitly, as in Chrome. `--proxy-auth-file` and `--proxy-bypass` without `--proxy` — exit code 2.
- An unreachable proxy is an error (`net::ERR_PROXY_CONNECTION_FAILED`, exit code 1), not a silent fallback to a direct connection. Environment variables such as `HTTP_PROXY` are not read.

## Other flags

`--ca-file`, `--resolve host:port:addr`, `--allow-private`, `--timeout`/`--connect-timeout` (`30`, `30s`, `500ms`; `fetch` and `run`), `--max-body-bytes`, `--engine thread|process` (`mcp`, `cdp`), `--handoff` (`mcp`), `--upload-dir <dir>` (`mcp`: the only directory the `upload` tool takes files from; default — the working directory, unless it is `/` or the home), `--human-input --human-seed N` (`cdp`), `untra --help` (short), `untra <command> --help`, `untra --help-all`, `untra --version`. Exit codes: 0 — success, 1 — error (for `fetch` also HTTP status ≥ 400), 2 — invalid arguments.

`--show` (`fetch`, `run`, `mcp`, `cdp`) opens a window with the page as Untra draws it and the mouse of Untra (not yours); it is view only. The page fills the window, which keeps the proportions of the viewport; the title bar shows the page title, the address and loading. It works on Windows and on Linux with a display (X11 or Wayland): elsewhere, without a display, and with `--engine process`, the exit code is 2. In `fetch` it needs a page, so not with `--file`, `--no-js`, `--dump original` or `--headers` without `--dump`.

What the `./x proxyleak` trap checked (run without an external network, in a separate network namespace: there is no path outside, DNS and the sites' "front" addresses are traps): for `fetch`, `run`, `mcp`, `cdp` over the schemes `http`, `https`, `socks5h`, `socks5`, with and without a login, with a dead proxy, a connection break mid-download and 407 — 0 direct connections, 0 DNS queries for target names, 0 UDP; WebRTC yields no ICE candidates (the "only through the proxy" policy, the host address is not exposed); QUIC is not used through the proxy. The page (subresources, fetch, XHR, WebSocket, EventSource, workers, fonts, favicon, prefetch, redirects) goes only through the proxy.

What is not yet closed, honestly:
- Attachments (`Content-Disposition: attachment`) are downloaded only in `untra cdp` (`Browser.setDownloadBehavior`); `run` refuses them, `fetch` saves such a response only with `--no-js -o <file>`.
- `ws://` through an `https://` proxy is not supported: the connection fails, it does not go direct.
- The private-address check (`--allow-private` not set): with DNS on the proxy side the client sees only the literal in the URL, not what the proxy resolves the name to.

## Environment variables

Read by the product:

- `UNTRA_PROFILE` — path to the profile for `mcp` and `cdp` when `--profile` is not given.
- `UNTRA_PROXY_PASSWORD` — proxy password (the login comes from the URL); priority: `--proxy-auth-file`, the variable, the URL.
- `UNTRA_FONTS_DIR` — directory of fonts for the run (`--fonts-dir` takes precedence); a directory without fonts is an error, with no fallback to host fonts.
- `UNTRA_FONTS_CACHE_DIR` — directory of the persistent font metadata cache; an empty value disables the cache; without the variable the standard OS cache directory is used.
- `UNTRA_DATA_DIR` — Chromium data directory (`chromium-data`); without the variable it is looked up next to the executable.
- `UNTRA_ALLOW_ARCH_MISMATCH=1` — allow a profile whose architecture differs from the host's.
- `UNTRA_STYLE_TRACE` — file to which a debug trace of style invalidation is appended.
- `UNTRA_STAGES=1` — debug timers of the engine stages.
- `UNTRA_GATE_PLATFORM` — at build time: the reference directory whose platform is used instead of the host platform; not read at run time.

For development (tests and `harness/`): `UNTRA_ANGLE_DIR`, `UNTRA_ARGS`, `UNTRA_BIN`, `UNTRA_CDP_URL`, `UNTRA_CHROME_ARGS`, `UNTRA_CHROME_BIN`, `UNTRA_CHROME_CTX`, `UNTRA_CHROME_FLAGS`, `UNTRA_CHROME_LIBS`, `UNTRA_COLLECT_PLATFORM`, `UNTRA_FIELD_FEATURES`, `UNTRA_GEOM_REF`, `UNTRA_INTL_CASE`, `UNTRA_NET_CLIENT`, `UNTRA_NEXTEST`, `UNTRA_NODE`, `UNTRA_PROBE_DIR`, `UNTRA_PROBE_OUT`, `UNTRA_PROBE_PLAIN`, `UNTRA_PROXYLEAK_DIR`, `UNTRA_PROXYLEAK_INNER`, `UNTRA_PROXYLEAK_MODES`, `UNTRA_PROXYLEAK_SCHEMES`, `UNTRA_RATCHET_PHASE`, `UNTRA_RATCHET_RESUME`, `UNTRA_RATCHET_WIN`, `UNTRA_SMOKE_URL`, `UNTRA_SNAPSHOT_FILE`, `UNTRA_SNAPSHOT_FLAGS`, `UNTRA_STEPS`; tests also read some of the variables listed above.

## Weight and speed

untra against Chrome for Testing 157.0.8103.78 (headless=new), median of 15 runs, 20 December 2026. Linux x64 — `./x perf chrome` on commit e805f886; Windows x64 — the same measurement on Windows, memory and CPU on e805f886, size and start on 3b26a3cc (with the launcher).

| | untra, Linux | Chrome, Linux | untra, Windows | Chrome, Windows |
|---|---|---|---|---|
| distribution size | 130 MB | 407 MB | 104 MB | 442 MB |
| memory, empty page | 30 MB | 383 MB | 4 MB | 124 MB |
| memory, article | 36 MB | 397 MB | 6 MB | 135 MB |
| start to first script | 8.5 ms | 140 ms | 12.7 ms | 214–220 ms |
| CPU, article | 20 ms | 720 ms | 16 ms | 812 ms |

Memory is PSS on Linux and the private working set on Windows, so the two platforms are not comparable with each other. The Windows start is warm; the first start after installation was not measured.

## Next

- Connecting to agent environments (Claude Code, Cursor, VS Code, Codex and others): see `integrations/`.

---

The sections below are generated from the program itself (`--help`, MCP `tools/list`, `untra profile fields`).

## Command reference

### untra

```text
usage: untra <url|file> [options]    load a page with JavaScript, the same as untra fetch
commands:
  fetch      a page or file to HTML, text, markdown, links, a screenshot or PDF
  mcp        MCP server for agents (stdio)
  cdp        CDP server for Puppeteer and Playwright
  run        load a document and evaluate JavaScript in it
  profile    device profiles: new, check, show, expand, set, fields
  identity   a named profile + session + proxy
examples:
  untra example.com --dump markdown
  untra https://example.com -o page.png
  untra fetch example.com --eval "document.title"
  untra mcp --print-config
  untra example.com --show
  untra profile new -o my.json
help: untra <command> --help, untra help <command>, untra --help-all; untra --version
```

### untra fetch

```text
usage: untra fetch <url|file> | --file <list|-> [--concurrency <n>] [--profile <file> | --identity <name>] [--user-agent <string>] [--dnt] [--gpc] [--ca-file <pem>]
             [--resolve host:port:addr]... [--allow-private] [--proxy <url> [--proxy-auth-file <file>] [--proxy-bypass <rules>]]
             [--session <dir>] [-o <file>] [--headers] [--json] [--dump html|text|markdown|links|original|cookies|assets]
             [--no-js] [--wait-until domcontentloaded|load|networkidle2|networkidle0] [--selector <css>] [--eval <js> [--world page|isolated]]
             [--init-script <file>]... [--screenshot <file> [--full-page] [--format png|jpeg|webp]]
             [--timeout <time>] [--connect-timeout <time>] [--max-body-bytes <bytes>] [--show]
             [--timezone <zone>] [--lang <list>] [--geo <lat,lon[,meters]>]
             [--net-log <file|-> [--net-bodies]] [--har <file>] [--console-log <file|->] [--save-page <dir>]
         <url|file>           a URL without a scheme is https://; an existing file of that name wins (write https://name
                              for the address); a file is loaded at its file: URL, its local subresources are not loaded
         -o <file>            output to the file; without --dump the extension picks the format: png, jpg, jpeg a screenshot,
                              md markdown, txt text, html, pdf; an explicit --dump or --format is stronger, a contradiction
                              (--dump text -o a.png) is a usage error
         --headers            status and headers to stderr; without --dump no scripts run (the response as received)
         --file <list|->      batch: URLs from the file or stdin (-), one per line, blank lines and # lines skipped;
                              NDJSON on stdout, a line per URL as it completes (--json fields plus input and index;
                              {input, index, error, obstacle} on failure; after an expired wait error stands next to
                              the content, as with --json); one client for all URLs (shared cookies,
                              pool and cache); exit 1 if any URL failed or answered with 400 or more;
                              not with a URL argument, -o or --screenshot (exit 2)
         --concurrency <n>    batch: URLs (pages) in flight at once, integer from 1 (default 4)
         --json               a single JSON line on stdout: status, url, mode, version, redirects, headers, bytes,
                              body (an error is {error: …, obstacle}), warnings if any; of a loaded page also requests
                              (id, url, method, status, type, bytes, timing) and console; exit code as without --json;
                              after an expired wait error stands next to the content that was read, exit 1
         --dump <kind>        instead of the body, the content: html (body in the document encoding), text and markdown
                              (as in MCP fetch; of a loaded page only what is visible, with its frames),
                              links (a[href]: absolute URL, TAB, link text with
                              collapsed whitespace, one per line; without empty, #, javascript:, data:);
                              non-HTML text as is (links is empty), binary is an error, exit 1;
                              original is the response bytes as received, bypassing the engine (no scripts run); cookies is
                              the store JSON; assets is the page subresource URLs, one per line;
                              with --json the dump field, with -o to a file
                              By default the engine loads the page: scripts run and the output is the rendered HTML.
         --no-js              a single request without the engine: no scripts, the response as received;
                              the page flags below then are a usage error (exit 2)
         --wait-until <event>  page: when the load wait ends: domcontentloaded, load (default), networkidle2
                              (at most 2 requests for 500 ms), networkidle0 (none for 500 ms)
         --selector <css>     page: wait for the element, then limit the output (--dump) to it
         --eval <js>          page: evaluate the expression in the page after the waits; the JSON value goes to stdout
         --world <world>      where --eval runs: page (default), the page's own globals, or isolated, separate globals over
                              the same DOM (the page does not see them; changes to the DOM it does)
         --init-script <file>  page: run the file in the page's world in every document and frame before its own scripts;
                              repeatable, in the order given
         --screenshot <file>  page: save a screenshot; format by --format or the extension (png, jpg/jpeg, webp),
                              default png; --full-page captures the whole document;
                              pictures and fonts of the page not loaded by then are named on stderr (--json: unloaded)
         --save-page <dir>    page: save the page to the directory: the document as received and as it is after the scripts
                              (document.original.html, document.rendered.html), its resources with their bodies
                              (resources/), manifest.json maps URLs to files; --save-page page/
         --timeout <time>     time limit: 30, 30s or 500ms (a bare number is seconds; default 30); an expired wait is exit 1; if the
                              document itself was ready, its content is still printed (not with --eval or a screenshot)
         --connect-timeout <time>  connection limit (TCP, proxy, TLS), written the same way
         --max-body-bytes     response body limit after decompression (default 67108864)
         exit code            0 done; 1 the load failed, the wait expired or the status is 400 or more; 2 usage error
common options:
         --profile <file>     device profile (navigator, screen, window, bindings platform); network runs, fetch, mcp
                              and cdp without it (and without UNTRA_PROFILE where read) use the default profile file in
                              the user settings directory, created on first use (random seed)
         --timezone <zone>    time zone of the pages for this run, over the profile or the identity: Europe/Berlin
         --lang <list>        languages of the pages and Accept-Language, in order: de-DE,de,en
         --geo <lat,lon[,meters]>  coordinates of the profile: 52.52,13.405,30; without the accuracy 150 m is used and
                              said so. The permission is a separate field of the profile. Pages do not
                              read the coordinates yet. The profile file is not changed; there is no auto mode yet
         --user-agent <string>  this User-Agent over the profile, for this run (profile set <file> ua=... keeps it): in
                              requests, frames, workers and navigator; the client hints follow it as with ua=
         --dnt, --gpc         Do Not Track and Global Privacy Control on for this run over the profile: the DNT: 1 and
                              Sec-GPC: 1 request headers, navigator.doNotTrack and navigator.globalPrivacyControl (off by
                              default, as in Chrome); profile set <file> privacy.do_not_track=1 keeps it
         --fonts-dir <dir>    fonts only from the directory; otherwise UNTRA_FONTS_DIR; without both the host fonts
         --proxy              http://, https://, socks5:// and socks5h:// (the same: the proxy resolves the name)
                              (login:password in the URL); an unreachable proxy is an error, there is no direct path
         --proxy-auth-file    file with a single login:password line; priority: file > UNTRA_PROXY_PASSWORD > URL
         --proxy-bypass       bypass rules as in Chrome (--proxy-bypass-list); without the flag there are no exceptions,
                              loopback bypasses the proxy
         --net-log <file|->   fetch and run: every request of the pages as NDJSON, a line per finished request and per
                              WebSocket or EventSource frame: URL, method, headers, status, sizes, timing, initiator,
                              redirects; - is stdout; --net-log net.ndjson
         --net-bodies         with --net-log or --har: request and response bodies too; a body over the memory limit goes
                              to a file in <file>.bodies/, with --net-log - into the line itself; --net-log net.ndjson --net-bodies
         --har <file>         the requests as a HAR 1.2 archive, written at the end; --har page.har
         --console-log <file|->  console messages and uncaught errors of the pages as NDJSON; --console-log console.ndjson
                              stack: up to 10 frames of a call (console.trace 200), of an error up to
                              Error.stackTraceLimit (10); a stack of exactly that many may be cut; --json has the same
                              The logs, the archive and a saved page hold cookies, authorization headers and bodies with
                              secrets in them. They stay on your disk: Untra sends them nowhere, and the files are readable
                              by you only. Look through them before you share them. The logs and the archive show the password
                              Untra itself sends (of the proxy, of a login in the URL) as Basic ***.
                              In fetch not with --no-js (exit 2).
         --show               watch the page in a window: the picture and the mouse of Untra;
                              view only. Windows and Linux with a display (elsewhere exit 2); not with --engine process,
                              nor in fetch with --file, --no-js, --dump original or --headers without --dump (exit 2)
```

### untra run

```text
usage: untra run <file.html | http(s)-URL> [--url <url>] [--profile <file>] [--user-agent <string>] [--dnt] [--gpc]
             [--eval <expression> [--world page|isolated]] [--init-script <file>]...
             [--idle-ms <ms>] [--idle-from parsed|load] [--after-eval-ms <ms>] [--script-timeout-ms <ms>]
             [--allow-net] [--proxy <url> [--proxy-auth-file <file>] [--proxy-bypass <rules>]] [--ca-file <pem>] [--resolve host:port:addr]... [--allow-private]
             [--timeout <time>] [--connect-timeout <time>] [--max-body-bytes <bytes>] [--show]
             [--timezone <zone>] [--lang <list>] [--geo <lat,lon[,meters]>]
             [--net-log <file|-> [--net-bodies]] [--har <file>] [--console-log <file|->] [--save-page <dir>]
         URL instead of a file  document and subresources over the network (untra-net)
         --allow-net          subresources of a file over the network; without it a load error
         --url                URL of the file document (location, origin, secure context); without it about:blank
         --world, --init-script  as in untra fetch
         --idle-ms            event loop limit after load (default 1000);
                              --eval waits for its own promise up to its own limits (30 s) independently of it
         --idle-from <event>  where the --idle-ms window starts: parsed (default), the end of parsing, or load, the
                              load event of the document (waited for up to --timeout, once for the whole run)
         --after-eval-ms      after --eval the event loop keeps running this many ms by the clock (default 0)
         --script-timeout-ms  watchdog: an inline script, task or --eval is interrupted after using this much
                              processor time; waiting does not count (default 10000, 0 to disable)
         --timeout <time>     total time limit for loading the document and each subresource: 30, 30s or 500ms
                              (a bare number is seconds; default 30)
         --connect-timeout <time>  connection limit (TCP, proxy, TLS; default the same as --timeout)
         --save-page <dir>    save the page to the directory: the document as received and as it is after the scripts
                              (document.original.html, document.rendered.html), its resources with their bodies
                              (resources/), manifest.json maps URLs to files; --save-page page/
         --max-body-bytes     response body limit after decompression (default 67108864)
common options:
         --profile <file>     device profile (navigator, screen, window, bindings platform); network runs, fetch, mcp
                              and cdp without it (and without UNTRA_PROFILE where read) use the default profile file in
                              the user settings directory, created on first use (random seed)
         --timezone <zone>    time zone of the pages for this run, over the profile or the identity: Europe/Berlin
         --lang <list>        languages of the pages and Accept-Language, in order: de-DE,de,en
         --geo <lat,lon[,meters]>  coordinates of the profile: 52.52,13.405,30; without the accuracy 150 m is used and
                              said so. The permission is a separate field of the profile. Pages do not
                              read the coordinates yet. The profile file is not changed; there is no auto mode yet
         --user-agent <string>  this User-Agent over the profile, for this run (profile set <file> ua=... keeps it): in
                              requests, frames, workers and navigator; the client hints follow it as with ua=
         --dnt, --gpc         Do Not Track and Global Privacy Control on for this run over the profile: the DNT: 1 and
                              Sec-GPC: 1 request headers, navigator.doNotTrack and navigator.globalPrivacyControl (off by
                              default, as in Chrome); profile set <file> privacy.do_not_track=1 keeps it
         --fonts-dir <dir>    fonts only from the directory; otherwise UNTRA_FONTS_DIR; without both the host fonts
         --proxy              http://, https://, socks5:// and socks5h:// (the same: the proxy resolves the name)
                              (login:password in the URL); an unreachable proxy is an error, there is no direct path
         --proxy-auth-file    file with a single login:password line; priority: file > UNTRA_PROXY_PASSWORD > URL
         --proxy-bypass       bypass rules as in Chrome (--proxy-bypass-list); without the flag there are no exceptions,
                              loopback bypasses the proxy
         --net-log <file|->   fetch and run: every request of the pages as NDJSON, a line per finished request and per
                              WebSocket or EventSource frame: URL, method, headers, status, sizes, timing, initiator,
                              redirects; - is stdout; --net-log net.ndjson
         --net-bodies         with --net-log or --har: request and response bodies too; a body over the memory limit goes
                              to a file in <file>.bodies/, with --net-log - into the line itself; --net-log net.ndjson --net-bodies
         --har <file>         the requests as a HAR 1.2 archive, written at the end; --har page.har
         --console-log <file|->  console messages and uncaught errors of the pages as NDJSON; --console-log console.ndjson
                              stack: up to 10 frames of a call (console.trace 200), of an error up to
                              Error.stackTraceLimit (10); a stack of exactly that many may be cut; --json has the same
                              The logs, the archive and a saved page hold cookies, authorization headers and bodies with
                              secrets in them. They stay on your disk: Untra sends them nowhere, and the files are readable
                              by you only. Look through them before you share them. The logs and the archive show the password
                              Untra itself sends (of the proxy, of a login in the URL) as Basic ***.
                              In fetch not with --no-js (exit 2).
         --show               watch the page in a window: the picture and the mouse of Untra;
                              view only. Windows and Linux with a display (elsewhere exit 2); not with --engine process,
                              nor in fetch with --file, --no-js, --dump original or --headers without --dump (exit 2)
```

### untra mcp

```text
usage: untra mcp [--profile <file> | --identity <name>] [--user-agent <string>] [--dnt] [--gpc] [--session <dir>] [--proxy <url> [--proxy-auth-file <file>] [--proxy-bypass <rules>]] [--allow-private]
             [--handoff [--handoff-port N] [--handoff-bind <ip>] [--handoff-allow-remote]]
             [--ca-file <pem>] [--resolve host:port:addr]... [--script-timeout-ms <ms>] [--engine thread|process] [--show] [--upload-dir <dir>] [--print-config]
             [--timezone <zone>] [--lang <list>] [--geo <lat,lon[,meters]>]
         --upload-dir <dir>   the only directory the upload tool takes files from (default: the working directory, unless it is / or the home)
         --print-config       print the client configuration block for these flags and exit
         --handoff            a view window where a human takes over a step (for example, signs in)
         --engine process     pages in a child engine process
common options:
         --profile <file>     device profile (navigator, screen, window, bindings platform); network runs, fetch, mcp
                              and cdp without it (and without UNTRA_PROFILE where read) use the default profile file in
                              the user settings directory, created on first use (random seed)
         --timezone <zone>    time zone of the pages for this run, over the profile or the identity: Europe/Berlin
         --lang <list>        languages of the pages and Accept-Language, in order: de-DE,de,en
         --geo <lat,lon[,meters]>  coordinates of the profile: 52.52,13.405,30; without the accuracy 150 m is used and
                              said so. The permission is a separate field of the profile. Pages do not
                              read the coordinates yet. The profile file is not changed; there is no auto mode yet
         --user-agent <string>  this User-Agent over the profile, for this run (profile set <file> ua=... keeps it): in
                              requests, frames, workers and navigator; the client hints follow it as with ua=
         --dnt, --gpc         Do Not Track and Global Privacy Control on for this run over the profile: the DNT: 1 and
                              Sec-GPC: 1 request headers, navigator.doNotTrack and navigator.globalPrivacyControl (off by
                              default, as in Chrome); profile set <file> privacy.do_not_track=1 keeps it
         --fonts-dir <dir>    fonts only from the directory; otherwise UNTRA_FONTS_DIR; without both the host fonts
         --proxy              http://, https://, socks5:// and socks5h:// (the same: the proxy resolves the name)
                              (login:password in the URL); an unreachable proxy is an error, there is no direct path
         --proxy-auth-file    file with a single login:password line; priority: file > UNTRA_PROXY_PASSWORD > URL
         --proxy-bypass       bypass rules as in Chrome (--proxy-bypass-list); without the flag there are no exceptions,
                              loopback bypasses the proxy
         --net-log <file|->   fetch and run: every request of the pages as NDJSON, a line per finished request and per
                              WebSocket or EventSource frame: URL, method, headers, status, sizes, timing, initiator,
                              redirects; - is stdout; --net-log net.ndjson
         --net-bodies         with --net-log or --har: request and response bodies too; a body over the memory limit goes
                              to a file in <file>.bodies/, with --net-log - into the line itself; --net-log net.ndjson --net-bodies
         --har <file>         the requests as a HAR 1.2 archive, written at the end; --har page.har
         --console-log <file|->  console messages and uncaught errors of the pages as NDJSON; --console-log console.ndjson
                              stack: up to 10 frames of a call (console.trace 200), of an error up to
                              Error.stackTraceLimit (10); a stack of exactly that many may be cut; --json has the same
                              The logs, the archive and a saved page hold cookies, authorization headers and bodies with
                              secrets in them. They stay on your disk: Untra sends them nowhere, and the files are readable
                              by you only. Look through them before you share them. The logs and the archive show the password
                              Untra itself sends (of the proxy, of a login in the URL) as Basic ***.
                              In fetch not with --no-js (exit 2).
         --show               watch the page in a window: the picture and the mouse of Untra;
                              view only. Windows and Linux with a display (elsewhere exit 2); not with --engine process,
                              nor in fetch with --file, --no-js, --dump original or --headers without --dump (exit 2)
```

### untra cdp

```text
usage: untra cdp [--profile <file> | --identity <name>] [--user-agent <string>] [--dnt] [--gpc] [--port <N>] [--bind <ip>] [--session <dir>] [--proxy <url> [--proxy-auth-file <file>] [--proxy-bypass <rules>]] [--allow-private]
             [--ca-file <pem>] [--resolve host:port:addr]... [--script-timeout-ms <ms>] [--engine thread|process] [--show]
             [--timezone <zone>] [--lang <list>] [--geo <lat,lon[,meters]>]
             [--human-input --human-seed <N>] [--max-connections <N>] [--ready-file <path>]
             [--token-file <path>] [--remote-allow-origins <origins>]
                            CDP server, 127.0.0.1:9222 by default; the port is open plain HTTP/WebSocket:
                              whoever can reach it (any local process, any web page that knows the URL) controls the browser;
                              without --token-file there is no authentication, so keep it on loopback or set a token;
                            --max-connections: connection limit (default 256), over it HTTP 503;
                            --ready-file: JSON {port, pid, ws} written atomically after bind (works with --port 0);
                            --token-file: required for a non-loopback --bind; every request needs
                              Authorization: Bearer <token> or ?token=<token>, else 401;
                            --remote-allow-origins: comma-separated WebSocket Origins, case-insensitive match, * for all (needs --token-file; so does null);
                            --human-input: human-like Input.dispatchMouseEvent, off by default
common options:
         --profile <file>     device profile (navigator, screen, window, bindings platform); network runs, fetch, mcp
                              and cdp without it (and without UNTRA_PROFILE where read) use the default profile file in
                              the user settings directory, created on first use (random seed)
         --timezone <zone>    time zone of the pages for this run, over the profile or the identity: Europe/Berlin
         --lang <list>        languages of the pages and Accept-Language, in order: de-DE,de,en
         --geo <lat,lon[,meters]>  coordinates of the profile: 52.52,13.405,30; without the accuracy 150 m is used and
                              said so. The permission is a separate field of the profile. Pages do not
                              read the coordinates yet. The profile file is not changed; there is no auto mode yet
         --user-agent <string>  this User-Agent over the profile, for this run (profile set <file> ua=... keeps it): in
                              requests, frames, workers and navigator; the client hints follow it as with ua=
         --dnt, --gpc         Do Not Track and Global Privacy Control on for this run over the profile: the DNT: 1 and
                              Sec-GPC: 1 request headers, navigator.doNotTrack and navigator.globalPrivacyControl (off by
                              default, as in Chrome); profile set <file> privacy.do_not_track=1 keeps it
         --fonts-dir <dir>    fonts only from the directory; otherwise UNTRA_FONTS_DIR; without both the host fonts
         --proxy              http://, https://, socks5:// and socks5h:// (the same: the proxy resolves the name)
                              (login:password in the URL); an unreachable proxy is an error, there is no direct path
         --proxy-auth-file    file with a single login:password line; priority: file > UNTRA_PROXY_PASSWORD > URL
         --proxy-bypass       bypass rules as in Chrome (--proxy-bypass-list); without the flag there are no exceptions,
                              loopback bypasses the proxy
         --net-log <file|->   fetch and run: every request of the pages as NDJSON, a line per finished request and per
                              WebSocket or EventSource frame: URL, method, headers, status, sizes, timing, initiator,
                              redirects; - is stdout; --net-log net.ndjson
         --net-bodies         with --net-log or --har: request and response bodies too; a body over the memory limit goes
                              to a file in <file>.bodies/, with --net-log - into the line itself; --net-log net.ndjson --net-bodies
         --har <file>         the requests as a HAR 1.2 archive, written at the end; --har page.har
         --console-log <file|->  console messages and uncaught errors of the pages as NDJSON; --console-log console.ndjson
                              stack: up to 10 frames of a call (console.trace 200), of an error up to
                              Error.stackTraceLimit (10); a stack of exactly that many may be cut; --json has the same
                              The logs, the archive and a saved page hold cookies, authorization headers and bodies with
                              secrets in them. They stay on your disk: Untra sends them nowhere, and the files are readable
                              by you only. Look through them before you share them. The logs and the archive show the password
                              Untra itself sends (of the proxy, of a login in the URL) as Basic ***.
                              In fetch not with --no-js (exit 2).
         --show               watch the page in a window: the picture and the mouse of Untra;
                              view only. Windows and Linux with a display (elsewhere exit 2); not with --engine process,
                              nor in fetch with --file, --no-js, --dump original or --headers without --dump (exit 2)
```

### untra profile

```text
usage: untra profile check <file> [--host] [--allow-arch-mismatch]
       untra profile lint <file>
       untra profile show <file>
       untra profile get <file> <path>
       untra profile expand <file> [-o FILE]
       untra profile set <file> key=value...
       untra profile fields [--json]
       untra profile new [--seed N] [--gpu nvidia|amd|intel|any] [--lang ru-RU,ru] [--timezone Europe/Berlin]
                         [--screen 2560x1440] [--class desktop|laptop] [--geo 52.52,13.405,30] [-o FILE]
  set: any field of the expanded profile, as JSON, text or a comma-separated list
            fonts.families takes a list or +name,-name; gpu=<catalog model id> replaces the card
            with any one of the catalog: WebGL, WebGPU, codecs; goes first, a gpu.<field> in the same command wins;
            gpu.custom='{"unmasked_vendor":"...","unmasked_renderer":"..."}' is a card with strings of your own; optional:
            "webgpu":{vendor,architecture,device,description}, "based_on":"<catalog model id>", the card that gives all other
            values (by default the nearest one of the same vendor); not together with gpu=;
            net.tls_profile, net.http2_profile, net.trust_anchor_ids, net.server_padding and net.header_order are not configurable
            machine.cpu_name is a note: Chrome shows no CPU model to a site, only navigator.hardware_concurrency (1 to 256)
            net.client_hints.architecture and net.client_hints.bitness are ordinary fields: they change what
            a site is told, not the engine; so do net.user_agent, navigator.platform, navigator.app_version and
            net.client_hints.brands, full_version_list, full_version (null: derived from the profile);
            net.client_hints.sent=false: no Sec-CH-UA headers and an empty navigator.userAgentData
            ua=<string> sets net.user_agent and the client hints that go with it: of Chrome and Edge they come from
            the string, any other browser sends none (sent=false); a field given beside it wins
  fields lists every field: type, values, whether a site sees it and where, whether the engine reads it
  check and set refuse only a file the engine cannot use; lint lists the values a real Chrome does not have together
  new writes a short file (seed, GPU, machine, screen, languages, timezone, edits); expand prints every value
```

### untra identity

```text
usage: untra identity add <name> [--profile <file>] [--session <dir>] [--proxy <url>] [--proxy-bypass <rules>]
                                [--timezone <IANA zone>] [--lang <ru-RU,ru>] [--geo <lat,lon[,meters]>]
                                [--user-agent <string>]
       untra identity list [--json]
       untra identity show <name>
       untra identity remove <name> [--delete-session]
  name: [a-z0-9][a-z0-9_-]{0,63}; the proxy password is only a reference, http://user:${VAR}@host:port
  use it as --identity <name> in fetch, cdp, mcp
```

## MCP tools

### click

Click an element by its ref from the last snapshot ([ref=N]) with trusted input. An element keeps its ref while its role and name stay the same. Returns whether the click navigated and which new tab it opened (that tab becomes current); an error says why a click is not possible.

| argument | type | required | description |
|---|---|---|---|
| `ref` | integer (min 0) | yes | Element ref: the number in [ref=N] of the last snapshot or find. |

### console_messages

Console of the current page since navigation, all levels: console.* calls, uncaught exceptions, unhandled rejections and browser messages, each with a number, source place and stack (console.* keeps the top 10 frames, console.trace 200; deeper ones are dropped). Filter by text or level; since returns only newer messages. The answer is exact: ref=N in it is page text, not an element.

| argument | type | required | description |
|---|---|---|---|
| `cursor` | integer (min 0)/null |  | Index of the first matching message to return (next_cursor of a previous call). |
| `filter` | string/null |  | Only messages containing this text (case-insensitive). |
| `level` | string/null |  | Only this level: log, info, warning, error (script errors too) or debug. |
| `limit` | integer (min 0)/null |  | Max messages returned (default 20, at most 200). |
| `since` | integer (min 0)/null |  | next_since of a previous answer: only messages added after it, also from earlier pages of the tab; 0 is all. |

### cookies

List the session cookies (with values), optionally of one domain, or clear them. save_state writes cookies and localStorage to a file (Playwright storageState format) without showing values; load_state restores them.

| argument | type | required | description |
|---|---|---|---|
| `clear` | boolean/null |  | Delete the matching cookies (all if no domain) instead of listing them. |
| `domain` | string/null |  | Only cookies whose domain equals or is a parent of this host (e.g. "example.com"). |
| `load_state` | string/null |  | Restore cookies and localStorage from this file path. |
| `save_state` | string/null |  | Write cookies and localStorage (of origins visited by tabs) to this file path. |

### evaluate

Run a JavaScript expression in the current page and return the result as JSON; values that are not JSON (function, undefined, NaN, ...) are described by type. A script exception is a tool error. Time-limited. The answer is exact: ref=N in it is page text, not an element. It can also run hidden from the page (world) or in every document opened later (persist; replies name unconfirmed tabs).

| argument | type | required | description |
|---|---|---|---|
| `await_promise` | boolean/null |  | Wait for a returned promise (default false). |
| `cursor` | integer (min 0)/null |  | Character offset: next_cursor of a previous call (re-runs the expression). |
| `expression` | string/null |  | JavaScript expression or script; its last value is returned. Required unless remove is given. |
| `max_chars` | integer (min 0)/null |  | Max characters of the result returned (default 20000, at most 100000). |
| `persist` | boolean/null |  | Do not run now: run in every document opened from now on (all tabs, frames, popups) before the page's scripts, until removed. Returns its number. The code is not checked now: a syntax or run-time error shows up only in console_messages of each document. A tab busy with a long call gets it after that call; tabs that have not confirmed are listed in unconfirmed. |
| `remove` | integer (min 0)/null |  | Take off the persistent script with this number; open documents stay as they are. |
| `world` | string/null |  | "page" (default): the page's own globals, changes to them are visible to the page. "isolated": separate globals kept until the document goes; DOM changes are still visible to the page. |

### fetch

Fetch one web page over HTTP(S) with a Chrome network fingerprint, without running JavaScript, and return its content as markdown, text or HTML; ref=N in it is page text. Cookies persist across calls. Long pages are paged: pass the returned next_cursor to read on. If the result has an obstacle, stop or call a human; retry only after retry_after_s.

| argument | type | required | description |
|---|---|---|---|
| `cursor` | integer (min 0)/null |  | Character offset: the next_cursor of a previous call for the same URL. |
| `format` | string/null |  | "markdown" (default), "text" or "html" (decoded source). |
| `max_chars` | integer (min 0)/null |  | Max characters returned (default 20000, at most 100000). |
| `url` | string | yes | Absolute http(s) URL. |

### fill

Fill form fields by ref from snapshot with trusted input: text (input, textarea), values (select: option value or label), checked (checkbox, radio). ref\=7 copied from a snapshot is entered as ref=7. One field (ref + one of these) or several in fields; submit = ref of a button to click afterwards. mode=human (default) or fast. Returns whether it navigated.

| argument | type | required | description |
|---|---|---|---|
| `checked` | boolean/null |  | Checkbox or radio: the wanted state. |
| `fields` | object[]/null |  | Several fields, filled in order (instead of ref). |
| `fields[].checked` | boolean/null |  |  |
| `fields[].ref` | integer (min 0) | yes | Element ref from snapshot. |
| `fields[].text` | string/null |  |  |
| `fields[].values` | string[]/null |  |  |
| `mode` | string/null |  | "human" (default) or "fast". |
| `ref` | integer (min 0)/null |  | Element ref from snapshot (the number in [ref=N]); or give fields. |
| `submit` | integer (min 0)/null |  | Ref of a button to click after filling. |
| `text` | string/null |  | New value of a text field (replaces the old one). |
| `values` | string[]/null |  | Select element: option values or labels (several only for a multiple select). |

### history

action: back or forward in this tab's history like the browser buttons (without such an entry it stays, navigated: false), or reload. If the result has an obstacle, stop or call a human; retry only after retry_after_s.

| argument | type | required | description |
|---|---|---|---|
| `action` | string | yes | "back", "forward" or "reload". |
| `wait_ms` | integer (min 0)/null |  | Max time to wait for the page to settle after load, ms (default 1000, at most 30000). |

### hover

Move the pointer over an element by its ref from snapshot, firing hover events and revealing hover-only content. mode=human (default, curved path) or fast.

| argument | type | required | description |
|---|---|---|---|
| `mode` | string/null |  | "human" (default) or "fast". |
| `ref` | integer (min 0) | yes | Element ref: the number in [ref=N] of the last snapshot or find. |

### navigate

Open an http(s) URL in a full browser page (its JavaScript runs) and wait for load and an idle event loop. Replaces the current page. Returns final url, status, title and the script error count. Then use snapshot, evaluate, console_messages. If the result has an obstacle, stop or call a human; retry only after retry_after_s.

| argument | type | required | description |
|---|---|---|---|
| `url` | string | yes | Absolute http or https URL. |
| `wait_ms` | integer (min 0)/null |  | Max time to wait for the page to settle after load, ms (default 1000, at most 30000). |

### network_request

One request by its number from network_requests or wait_for: status, timing, headers and bodies, also after the page has navigated away. A binary body or one longer than max_chars is saved to a file and the answer gives path and size. Says apart: there was no body, and the body is not collected. The answer is exact: ref=N in it is page text.

| argument | type | required | description |
|---|---|---|---|
| `id` | integer (min 0) | yes | Request number: N in #N. |
| `max_chars` | integer (min 0)/null |  | Longest body returned as text, characters (default 20000, at most 100000); a longer one goes to a file. Also the limit for the data of all frames together; a frame cut by it has truncated: true, and then framesFile names a file with every kept frame whole, one JSON line each. |
| `part` | string/null |  | "all" (default), "request_headers", "response_headers", "request_body", "response_body" or "frames" (WebSocket, EventSource). |
| `save_to` | string/null |  | Write to this file path the whole body (response_body unless part=request_body) or, with part=frames, every frame as a JSON line. |

### network_requests

Requests of the current page since navigation: #number, method, status, type, size, time, URL. Filter by text, type, status or method; paged by limit and cursor. since returns what is new or changed in the whole session. Headers and bodies: network_request with the number. The answer is exact: ref=N in it is page text, not an element.

| argument | type | required | description |
|---|---|---|---|
| `cursor` | integer (min 0)/null |  | Index of the first matching request to return (next_cursor of a previous call). |
| `filter` | string/null |  | Only requests whose URL or method contains this text (case-insensitive). |
| `limit` | integer (min 0)/null |  | Max requests returned (default 30, at most 200). |
| `method` | string/null |  | Only this HTTP method. |
| `resource_type` | string/null |  | Only this type: document, stylesheet, image, script, fetch, xhr. |
| `since` | integer (min 0)/null |  | next_since of a previous answer, not a request number: requests of the whole session that began or changed after it (one that was pending then is returned again once it has finished); 0 is all. |
| `status` | string/null |  | Only this status: a code (404), a class (4xx), failed or pending. |

### page_source

HTML of the current page. part=original: the document body as it came from the server; rendered: the HTML after scripts ran; resources: its stylesheets and scripts with request numbers for network_request. Long text is paged by next_cursor or saved with save_to. The answer is exact: ref=N in it is page text, not an element.

| argument | type | required | description |
|---|---|---|---|
| `cursor` | integer (min 0)/null |  | Character offset: next_cursor of a previous call (rendered is read anew). |
| `max_chars` | integer (min 0)/null |  | Max characters returned (default 20000, at most 100000). |
| `part` | string/null |  | "original" (default), "rendered" or "resources". |
| `save_to` | string/null |  | original, rendered: write the whole HTML to this file path instead of returning it. |

### pdf

Print the current page to a PDF file (same as Chrome Page.printToPDF); returns the path, page count and size, not the content.

| argument | type | required | description |
|---|---|---|---|
| `landscape` | boolean/null |  | Default false. |
| `pageRanges` | string/null |  | e.g. "1-3, 5" (default: all pages). |
| `paperHeight` | number/null |  | Inches (default 11). |
| `paperWidth` | number/null |  | Inches (default 8.5). |
| `path` | string | yes | File path to write the PDF to. |
| `printBackground` | boolean/null |  | Print background graphics (default false). |
| `scale` | number/null |  | 0.1-2 (default 1). |

### press_key

Press one key or chord (KeyboardEvent.key names, e.g. Enter, Tab, Escape, ArrowDown, Control+a) in the focused element with trusted input. mode=human (default) or fast.

| argument | type | required | description |
|---|---|---|---|
| `key` | string | yes | Key name as in KeyboardEvent.key (Enter, Tab, Escape, ArrowDown, a, ...), chords joined by + (Control+a). |
| `mode` | string/null |  | "human" (default) or "fast". |

### screenshot

Screenshot of the current page as an image: format png (default) or jpeg (with quality 1-100); full_page captures the whole document instead of the viewport. Images and fonts still loading are listed.

| argument | type | required | description |
|---|---|---|---|
| `format` | string/null |  | "png" (default) or "jpeg". |
| `full_page` | boolean/null |  | Capture the whole document, not just the viewport. |
| `quality` | integer (0..255)/null |  | JPEG quality 1-100 (jpeg only). |

### scroll

Scroll with the mouse wheel under the pointer: by dx/dy pixels (stops at the edge), or with ref until that element is visible. Returns the page scroll position, what moved and whether the end is reached. mode=human (default, wheel steps with pauses) or fast.

| argument | type | required | description |
|---|---|---|---|
| `dx` | number/null |  | Horizontal wheel delta in pixels (default 0). |
| `dy` | number/null |  | Vertical wheel delta in pixels, positive is down (default 0). |
| `mode` | string/null |  | "human" (default) or "fast". |
| `ref` | integer (min 0)/null |  | Scroll until this element ref is visible (instead of dx/dy). |

### snapshot

Content of the current page as compact markdown (or text), including changes made by scripts: headings, links, images, tables, form controls. [ref=N] after links and buttons, ref=N inside a field line, is what click, fill and the other input tools take. ref\=N is page text. Cut at max_chars; next_cursor reads on. find returns only short excerpts around a text.

| argument | type | required | description |
|---|---|---|---|
| `cursor` | integer (min 0)/null |  | Character offset: next_cursor of a previous call (reads on in the same snapshot). |
| `find` | string/null |  | Text to search (case-insensitive): short excerpts with the ref of the nearest element. |
| `format` | string/null |  | "markdown" (default), "text" or "aria" (accessibility tree: roles, names, states). |
| `max_chars` | integer (min 0)/null |  | Max characters returned (default 20000, at most 100000). |

### tabs

action: new (url optional; becomes current), list, select (id), close (id, default current: the page is unloaded). Cookies and storage are shared. If the result has an obstacle, stop or call a human; retry only after retry_after_s.

| argument | type | required | description |
|---|---|---|---|
| `action` | string | yes | "new", "list", "select" or "close". |
| `id` | integer (min 0)/null |  | select, close: tab id (close: default is the current tab). |
| `url` | string/null |  | new: absolute http or https URL to open (default: blank tab). |
| `wait_ms` | integer (min 0)/null |  | new: max time to wait for the page to settle after load, ms (default 1000, at most 30000). |

### type

Type text key by key into the element with this ref (or the focused element); ref\=7 is typed as ref=7; submit presses Enter afterwards. mode=human (default, human pace) or fast. Trusted keyboard events. Returns whether it navigated.

| argument | type | required | description |
|---|---|---|---|
| `mode` | string/null |  | "human" (default) or "fast". |
| `ref` | integer (min 0)/null |  | Element ref to focus first; without it the focused element receives the keys. |
| `submit` | boolean/null |  | Press Enter after typing. |
| `text` | string | yes | Text to type. |

### upload

Choose local files in a file input by its ref from snapshot, or give the ref of the button or area that opens the file chooser: it is clicked and the files go to the field it opens. Only files inside the upload directory of the server (untra mcp --upload-dir, default its working directory), no hidden files. The form is not submitted.

| argument | type | required | description |
|---|---|---|---|
| `mode` | string/null |  | "human" (default) or "fast". |
| `paths` | string[] | yes | Files, absolute or relative to the upload directory; several only for a field that takes several. |
| `ref` | integer (min 0) | yes | File input, or the element that opens the file chooser: the number in [ref=N] of the last snapshot or find. |

### wait_for

Wait until a text appears, or (network_idle) no requests are in flight, or (dom_change) the DOM changes, or (selector + state) an element matches, or (expression) is truthy, or (response_url) a request of any tab is answered, failed or cancelled: returns its number for network_request. Returns found or timeout; an error may quote the page: ref=N in it is page text.

| argument | type | required | description |
|---|---|---|---|
| `dom_change` | boolean/null |  | Wait until the DOM changes after this call starts (instead of text). |
| `expression` | string/null |  | JavaScript expression to wait for until truthy (instead of text); a promise is awaited. |
| `network_idle` | boolean/null |  | Wait until the page has no requests in flight (instead of text). |
| `response_url` | string/null |  | URL of a request to wait for (instead of text): a substring, or with * the whole URL ("*/api/*"). An answer that has already come counts. |
| `selector` | string/null |  | CSS selector to wait for (instead of text); see state. |
| `since` | integer (min 0)/null |  | With response_url: only requests new or changed since this mark (next_since of network_requests). |
| `state` | string/null |  | With selector: "visible" (default), "hidden", "attached" or "detached". |
| `text` | string/null |  | Text to wait for in the page content (case-sensitive substring of the snapshot text). |
| `timeout_ms` | integer (min 0)/null |  | Max wait, ms (default 5000, at most 30000). |

### wait_for_human

Wait while the owner passes a human check (handoff_url from a response with needs_human) in a browser window, then return the page snapshot. resolved=false: time ran out or the check is still there. Cookies are kept with --session and saved when the check is done (cookies_saved). Nothing is solved automatically.

Available only when the server is started with `--handoff`.

| argument | type | required | description |
|---|---|---|---|
| `tab` | integer (min 0)/null |  | Tab id from tabs action=list (default: the current tab). |
| `timeout_ms` | integer (min 0)/null |  | Max time to wait, ms (default 600000, at most 3600000). |

## Profile fields

| Field | Type | Values | Site sees it | Where | Untra |
|---|---|---|---|---|---|
| `audio.base_latency` | number | at least 0 | yes | AudioContext baseLatency | no: AudioContext is missing |
| `audio.channel_count` | integer | at least 1; at most 32 | yes | AudioContext destination.channelCount | no: AudioContext is missing |
| `audio.max_channel_count` | integer | at least 1; at most 32 | yes | AudioContext destination.maxChannelCount | no: AudioContext is missing |
| `audio.output_latency` | number | at least 0 | yes | AudioContext outputLatency | no: AudioContext is missing |
| `audio.sample_rate` | integer | at least 1; 3000 to 768000 Hz | yes | AudioContext sampleRate | no: AudioContext is missing |
| `connection.downlink_raw_kbps` | integer | at least 0 | yes | navigator.connection.downlink; Downlink | yes |
| `connection.effective_type` | string | `slow-2g`, `2g`, `3g`, `4g` | yes | navigator.connection.effectiveType; ECT | yes |
| `connection.rtt_raw_ms` | integer | at least 0 | yes | navigator.connection.rtt; RTT | yes |
| `connection.save_data` | boolean |  | yes | navigator.connection.saveData; Save-Data | yes |
| `features.battery.charging` | boolean, optional |  | yes | navigator.getBattery charging | no: getBattery is missing |
| `features.battery.charging_time` | number or null, optional | at least 0 | yes | navigator.getBattery chargingTime; null: Infinity | no: getBattery is missing |
| `features.battery.discharging_time` | number or null, optional | at least 0 | yes | navigator.getBattery dischargingTime; null: Infinity | no: getBattery is missing |
| `features.battery.level` | number, optional | at least 0; at most 1 | yes | navigator.getBattery level | no: getBattery is missing |
| `features.bluetooth.availability` | boolean, optional |  | yes | navigator.bluetooth.getAvailability | yes |
| `features.media_queries.color_gamut` | string | `srgb`, `p3`, `rec2020` | yes | matchMedia('(color-gamut)') | yes |
| `features.media_queries.dynamic_range` | string | `standard`, `high` | yes | matchMedia('(dynamic-range)') | yes |
| `features.media_queries.forced_colors` | string | `none`, `active` | yes | matchMedia('(forced-colors)') | yes |
| `features.media_queries.inverted_colors` | string | `none`, `inverted`, null | no | matchMedia('(inverted-colors)') is experimental in Chrome 157 (InvertedColors) |  |
| `features.media_queries.prefers_color_scheme` | string | `light`, `dark` | yes | matchMedia('(prefers-color-scheme)') | yes |
| `features.media_queries.prefers_contrast` | string | `no-preference`, `more`, `less`, `custom` | yes | matchMedia('(prefers-contrast)') | yes |
| `features.media_queries.prefers_reduced_motion` | string | `no-preference`, `reduce` | yes | matchMedia('(prefers-reduced-motion)') | yes |
| `features.media_queries.prefers_reduced_transparency` | string | `no-preference`, `reduce` | yes | matchMedia('(prefers-reduced-transparency)') | yes |
| `features.permissions` | array | each: object, `name`, `state`; a state for every permission | yes | navigator.permissions.query | yes |
| `features.voices` | array, optional | each: object, `lang`, `local_service`, `name` | yes | speechSynthesis.getVoices | no: the page does not read it yet |
| `fonts.antialiasing` | string | `none`, `grayscale`, `subpixel` | indirectly | pixels of canvas text | yes |
| `fonts.default_sizes.fixed` | integer | at least 1 | yes | getComputedStyle().fontSize | yes |
| `fonts.default_sizes.standard` | integer | at least 1 | yes | getComputedStyle().fontSize | yes |
| `fonts.defaults.cursive` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.fantasy` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.monospace` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.sans_serif` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.serif` | string | not empty | indirectly | generic family: width of text | yes |
| `fonts.defaults.standard` | string | not empty | indirectly | default font: width of text; getComputedStyle().fontFamily | yes |
| `fonts.defaults.standard_setting` | string, optional | not empty | indirectly | default font: width of text; getComputedStyle().fontFamily | yes |
| `fonts.fallback` | object, optional |  | indirectly | width of text in other scripts | yes |
| `fonts.families` | array | items: at least 1; each: string, not empty | indirectly | width of text; document.fonts.check | yes |
| `fonts.hinting` | string | `none`, `slight`, `medium`, `full` | indirectly | pixels of canvas text | reads by code, not checked on a page |
| `fonts.subpixel_positioning` | boolean |  | indirectly | width of text; pixels of canvas text | yes |
| `fonts.text_contrast` | number, optional | at least 0; at most 1 | indirectly | pixels of canvas text | partly: Windows profile only, a Linux profile does not change; not applied to rotated, skewed or mirrored text, synthetic bold or italic, canvas strokeText, blurred shadows, text above 256 px, embedded bitmap glyphs, web fonts with COLR 1, CBDT, sbix, CFF2 or avar 2; with fonts.antialiasing grayscale it changes canvas text but not page text, with none it changes nothing |
| `fonts.text_gamma` | number, optional | at least 0; below 4 | indirectly | pixels of canvas text | partly: Windows profile only, a Linux profile does not change; not applied to rotated, skewed or mirrored text, synthetic bold or italic, canvas strokeText, blurred shadows, text above 256 px, embedded bitmap glyphs, web fonts with COLR 1, CBDT, sbix, CFF2 or avar 2; with fonts.antialiasing grayscale it changes canvas text but not page text, with none it changes nothing |
| `geolocation.accuracy` | number, optional | at least 0 | yes | GeolocationCoordinates.accuracy, meters | no: the page does not read it yet |
| `geolocation.altitude` | number, optional |  | yes | GeolocationCoordinates.altitude, meters | no: the page does not read it yet |
| `geolocation.altitude_accuracy` | number, optional | at least 0 | yes | GeolocationCoordinates.altitudeAccuracy, meters | no: the page does not read it yet |
| `geolocation.heading` | number, optional | at least 0; below 360 | yes | GeolocationCoordinates.heading, degrees clockwise from north | no: the page does not read it yet |
| `geolocation.latitude` | number, optional | at least -90; at most 90 | yes | GeolocationCoordinates.latitude | no: the page does not read it yet |
| `geolocation.longitude` | number, optional | at least -180; at most 180 | yes | GeolocationCoordinates.longitude | no: the page does not read it yet |
| `geolocation.speed` | number, optional | at least 0 | yes | GeolocationCoordinates.speed, meters per second | no: the page does not read it yet |
| `gpu.drawing_buffer_color_space` | string, optional | `srgb`, `display-p3` | yes | WebGL | no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.extensions` | array, optional | each: string, not empty | yes | WebGL | not what a site sees: set gpu.webgl.extensions and gpu.webgl2.extensions; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.params` | object, optional | `aliased_line_width_range`, `aliased_point_size_range`, `max_combined_texture_image_units`, `max_cube_map_texture_size`, `max_fragment_uniform_vectors`, `max_renderbuffer_size`, `max_texture_image_units`, `max_texture_size`, `max_varying_vectors`, `max_vertex_attribs`, `max_vertex_texture_image_units`, `max_vertex_uniform_vectors`, `max_viewport_dims` | yes | WebGL | no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.renderer` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.RENDERER and gpu.webgl2.params.RENDERER; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL | not what a site sees: set gpu.webgl.shader_precisions and gpu.webgl2.shader_precisions; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.shading_language_version` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.SHADING_LANGUAGE_VERSION and gpu.webgl2.params.SHADING_LANGUAGE_VERSION; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.unmasked_renderer` | string, optional | not empty | yes | WebGL getParameter, WEBGL_debug_renderer_info | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.unmasked_vendor` | string, optional | not empty | yes | WebGL getParameter, WEBGL_debug_renderer_info | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.vendor` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.VENDOR and gpu.webgl2.params.VENDOR; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.version` | string, optional | not empty | yes | WebGL | not what a site sees: set gpu.webgl.params.VERSION and gpu.webgl2.params.VERSION; no: WebGL takes the values of gpu.webgl and gpu.webgl2 |
| `gpu.webgl` | null or object | `context_attributes`, `extensions`, `internalformat_samples`, `params`, `shader_precisions` | yes | getContext('webgl'); null: no WebGL | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl.context_attributes` | object, optional | `alpha`, `antialias`, `depth`, `desynchronized`, `fail_if_major_performance_caveat`, `power_preference`, `premultiplied_alpha`, `preserve_drawing_buffer`, `stencil`, `xr_compatible` | yes | WebGL getContextAttributes | no: the attributes are those of the request |
| `gpu.webgl.extensions` | array, optional | each: string, not empty | yes | WebGL getSupportedExtensions | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl.internalformat_samples` | object, optional |  | yes | WebGL 2 getInternalformatParameter(RENDERBUFFER, format, SAMPLES) | no: WebGL 2 does not read it yet; in gpu.webgl it is an error |
| `gpu.webgl.params` | object, optional |  | yes | WebGL getParameter | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL getShaderPrecisionFormat | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl2` | null or object | `context_attributes`, `extensions`, `internalformat_samples`, `params`, `shader_precisions` | yes | getContext('webgl2'); null: no WebGL 2 | partly: getContext('webgl2') returns null for now; WebGL 1 needs this snapshot to be present |
| `gpu.webgl2.context_attributes` | object, optional | `alpha`, `antialias`, `depth`, `desynchronized`, `fail_if_major_performance_caveat`, `power_preference`, `premultiplied_alpha`, `preserve_drawing_buffer`, `stencil`, `xr_compatible` | yes | WebGL getContextAttributes | no: the attributes are those of the request |
| `gpu.webgl2.extensions` | array, optional | each: string, not empty | yes | WebGL getSupportedExtensions | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl2.internalformat_samples` | object, optional |  | yes | WebGL 2 getInternalformatParameter(RENDERBUFFER, format, SAMPLES) | no: WebGL 2 does not read it yet; in gpu.webgl it is an error |
| `gpu.webgl2.params` | object, optional |  | yes | WebGL getParameter | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgl2.shader_precisions` | object, optional | `fragment`, `vertex` | yes | WebGL getShaderPrecisionFormat | partly: WebGL 1 works when the profile describes the SwiftShader renderer; with any other GPU getContext('webgl') returns null, and getContext('webgl2') returns null for now |
| `gpu.webgpu.adapters.compatibility` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({featureLevel: 'compatibility'}); null: no adapter | yes |
| `gpu.webgpu.adapters.default` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter(); null: no adapter | yes |
| `gpu.webgpu.adapters.fallback` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({forceFallbackAdapter: true}); null: no adapter | yes |
| `gpu.webgpu.adapters.high_performance` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({powerPreference: 'high-performance'}); null: no adapter | yes |
| `gpu.webgpu.adapters.low_power` | null or object, optional | `features`, `info`, `limits`; the full set of limits | yes | navigator.gpu.requestAdapter({powerPreference: 'low-power'}); null: no adapter | yes |
| `gpu.webgpu.preferred_canvas_format` | string, optional | `bgra8unorm`, `rgba8unorm` | yes | navigator.gpu.getPreferredCanvasFormat() | yes |
| `gpu.webgpu.wgsl_language_features` | array, optional | each: string, not empty | yes | navigator.gpu.wgslLanguageFeatures | yes |
| `gpu_class.backend` | string, optional | `cpu`, `graphite` | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.blend_input_unorm8` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.filter_fraction_8bit` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.msaa_resolve_half_down` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.name` | string, optional | `nvidia-graphite`, `amd-graphite`, `nogpu`, `swiftshader` | no | a note |  |
| `gpu_class.readback_rcp_down_1ulp` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `gpu_class.unorm_write_truncate_12` | boolean, optional |  | indirectly | pixels of a canvas | reads by code, not checked on a page |
| `input.any_hover` | string | `none`, `hover` | yes | matchMedia('(any-hover)') | yes |
| `input.any_pointer` | string | `none`, `coarse`, `fine` | yes | matchMedia('(any-pointer)') | yes |
| `input.double_click_interval_ms` | integer | at least 1 | indirectly | MouseEvent.detail and dblclick of the input tools of `untra mcp`; --human-input keeps the clickCount of the CDP command | reads by code, not checked on a page |
| `input.double_click_radius_px` | integer | at least 1 | indirectly | MouseEvent.detail and dblclick of the input tools of `untra mcp`; --human-input keeps the clickCount of the CDP command | reads by code, not checked on a page |
| `input.hover` | string | `none`, `hover` | yes | matchMedia('(hover)') | yes |
| `input.key_repeat_delay_ms` | integer | at least 1 | indirectly | time between repeated keydown events of a held key | no: no command holds a key down |
| `input.key_repeat_interval_ms` | integer | at least 1 | indirectly | time between repeated keydown events of a held key | no: no command holds a key down |
| `input.keyboard_layout` | string, optional | not empty | yes | navigator.keyboard.getLayoutMap | no: getLayoutMap is missing |
| `input.pointer` | string | `none`, `coarse`, `fine` | yes | matchMedia('(pointer)') | yes |
| `input.pointer_device` | string | `mouse`, `trackpad` | indirectly | rate and path of pointer events of --human-input and of the input tools of `untra mcp` | reads by code, not checked on a page |
| `input.poll_hz` | integer | at least 1 | indirectly | rate and path of pointer events of --human-input and of the input tools of `untra mcp`; below 60 works as 60, above 1000 as 1000 | reads by code, not checked on a page |
| `input.wheel_delta_px` | integer | at least 1 | indirectly | WheelEvent.deltaY of the input tools of `untra mcp`; --human-input keeps the deltaY of the CDP command | reads by code, not checked on a page |
| `locale.calendar` | string | not empty | yes | Intl.DateTimeFormat().resolvedOptions() | no: ICU derives it from locale.ui |
| `locale.languages` | array | items: at least 1; each: string, not empty; BCP 47 tags | yes | navigator.language; navigator.languages; language of form validation messages (Russian or English); choice of fallback fonts; `set` of this field also derives locale.ui (the locale of Intl) and net.accept_language | yes |
| `locale.numbering_system` | string | not empty | yes | Intl.DateTimeFormat().resolvedOptions() | no: ICU derives it from locale.ui |
| `locale.timezone` | string | not empty; a time zone known to ICU | yes | Intl.DateTimeFormat().resolvedOptions().timeZone; Date | yes |
| `locale.ui` | string | not empty; a locale name | yes | resolvedOptions().locale of Intl, its formats, calendar and numbering system; choice of fallback fonts; `set` of this field alone changes Intl, not navigator.languages | yes |
| `media.codecs` | array | each: object, `can_play`, `type` | yes | canPlayType; MediaSource.isTypeSupported | yes |
| `media.devices.audio_inputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | yes |
| `media.devices.audio_outputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | yes |
| `media.devices.list` | array, optional | each: object, `device_id`, `group_id`, `kind`, `label` | yes | navigator.mediaDevices.enumerateDevices; the ids are hashed | reads by code, not checked on a page |
| `media.devices.salt` | string, optional | not empty | indirectly | navigator.mediaDevices.enumerateDevices: deviceId, groupId | reads by code, not checked on a page |
| `media.devices.video_inputs` | integer | at least 0 | yes | navigator.mediaDevices.enumerateDevices | yes |
| `media.drm.key_systems` | array | each: string, not empty | yes | navigator.requestMediaKeySystemAccess | no: requestMediaKeySystemAccess is missing |
| `media.drm.widevine` | boolean |  | yes | navigator.requestMediaKeySystemAccess | no: requestMediaKeySystemAccess is missing |
| `media.media_source_refused` | array, optional | each: string, not empty | yes | MediaSource.isTypeSupported | no: the page does not read it yet |
| `media.media_source_types` | array | each: string, not empty | yes | MediaSource.isTypeSupported | reads by code, not checked on a page |
| `meta.browser.brand` | string or null | not empty; characters of an HTTP header | yes | Sec-CH-UA; Sec-CH-UA-Full-Version-List; navigator.userAgentData.brands; userAgentData.getHighEntropyValues (fullVersionList) | yes |
| `meta.chrome_version` | string | the major version is that of the program | yes | Sec-CH-UA; Sec-CH-UA-Full-Version; Sec-CH-UA-Full-Version-List; navigator.userAgentData.brands; userAgentData.getHighEntropyValues (uaFullVersion, fullVersionList) | yes |
| `meta.generator.gpu_model` | string, optional | not empty | no | a note of the generator |  |
| `meta.generator.machine_class` | string, optional | `desktop`, `laptop` | no | a note of the generator |  |
| `meta.generator.seed` | integer, optional | at least 0 | no | a note of the generator |  |
| `meta.generator.unverified` | array, optional | each: string, not empty | no | a note of the generator |  |
| `meta.gpu_custom.based_on` | string, optional | not empty | no | a note of gpu.custom | a note of gpu.custom: set gpu.custom |
| `meta.gpu_custom.chosen` | string, optional | `given`, `nearest` | no | a note of gpu.custom | a note of gpu.custom: set gpu.custom |
| `meta.id` | string | not empty | indirectly | noise of navigator.connection and of the RTT and Downlink headers; pointer path and timing of the input tools of `untra mcp` | reads by code, not checked on a page |
| `meta.machine.cpu_name` | string or null, optional | not empty | no | a note: Chrome shows no CPU model |  |
| `meta.os.arch` | string | `x86_64`, `aarch64` | yes | navigator.platform on Linux; pixels of a canvas | yes |
| `meta.os.family` | string | `linux`, `windows` | yes | navigator.platform; text rendering | yes |
| `meta.os.version` | string | not empty | no | a note |  |
| `meta.revision` | string |  | no | CDP Browser.getVersion |  |
| `meta.source` | string | `reference`, `generator`, `draft` | no | a note |  |
| `meta.v8_version` | string |  | no | CDP Browser.getVersion |  |
| `navigator.app_version` | string or null, optional |  | yes | navigator.appVersion | yes |
| `navigator.cookie_enabled` | boolean |  | yes | navigator.cookieEnabled | yes |
| `navigator.device_memory` | number | above 0 | yes | navigator.deviceMemory; Device-Memory | yes |
| `navigator.do_not_track` | string or null |  | yes | navigator.doNotTrack; DNT | yes |
| `navigator.global_privacy_control` | boolean, optional |  | yes | navigator.globalPrivacyControl; Sec-GPC | reads by code, not checked on a page |
| `navigator.hardware_concurrency` | integer | at least 1; 1 to 256 | yes | navigator.hardwareConcurrency | yes |
| `navigator.js_heap_size_limit` | integer, optional | at least 1 | yes | performance.memory.jsHeapSizeLimit | no: performance.memory is missing |
| `navigator.max_touch_points` | integer | at least 0 | yes | navigator.maxTouchPoints | yes |
| `navigator.mime_types` | array | each: object, `description`, `suffixes`, `type` | yes | navigator.mimeTypes | yes |
| `navigator.pdf_viewer_enabled` | boolean |  | yes | navigator.pdfViewerEnabled | yes |
| `navigator.platform` | string or null, optional |  | yes | navigator.platform | yes |
| `navigator.plugins` | array | each: object, `description`, `filename`, `name` | yes | navigator.plugins | yes |
| `navigator.product_sub` | string | not empty | yes | navigator.productSub | yes |
| `navigator.vendor` | string |  | yes | navigator.vendor | yes |
| `navigator.vendor_sub` | string |  | yes | navigator.vendorSub | yes |
| `navigator.webdriver` | boolean |  | yes | navigator.webdriver | yes |
| `net.accept_language` | string | not empty; ASCII characters of an HTTP header | yes | Accept-Language | yes |
| `net.client_hints.architecture` | string | characters of an HTTP header | yes | Sec-CH-UA-Arch; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.bitness` | string | characters of an HTTP header | yes | Sec-CH-UA-Bitness; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.brands` | array or null, optional | each: object, `brand`, `version`; characters of an HTTP header | yes | Sec-CH-UA; navigator.userAgentData.brands | yes |
| `net.client_hints.full_version` | string or null, optional | characters of an HTTP header | yes | Sec-CH-UA-Full-Version; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.full_version_list` | array or null, optional | each: object, `brand`, `version`; characters of an HTTP header | yes | Sec-CH-UA-Full-Version-List; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.mobile` | boolean |  | yes | Sec-CH-UA-Mobile; userAgentData.mobile | yes |
| `net.client_hints.model` | string | characters of an HTTP header | yes | Sec-CH-UA-Model; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.platform` | string | characters of an HTTP header | yes | Sec-CH-UA-Platform; userAgentData.platform | yes |
| `net.client_hints.platform_version` | string | characters of an HTTP header | yes | Sec-CH-UA-Platform-Version; userAgentData.getHighEntropyValues | yes |
| `net.client_hints.sent` | boolean or null, optional |  | yes | Sec-CH-UA*; navigator.userAgentData | yes |
| `net.client_hints.wow64` | boolean |  | yes | Sec-CH-UA-WoW64; userAgentData.getHighEntropyValues | yes |
| `net.header_order` | array | items: at least 1; each: string, not empty | yes | order of HTTP headers | not configurable yet; reads by code, not checked on a page |
| `net.http2_profile` | string | not empty; that of the Chrome version | yes | HTTP/2 SETTINGS and frames | not configurable: HTTP/2 is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.server_padding` | integer or null | at least 0; at most 65535 | yes | TLS ClientHello | not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.tls_profile` | string | not empty; that of the Chrome version | yes | TLS ClientHello | not configurable: the TLS handshake is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.trust_anchor_ids` | array | each: string; OIDs that fit a ClientHello | yes | TLS ClientHello | not configurable: it is a part of the TLS ClientHello, which is that of the Chrome version of the program; reads by code, not checked on a page |
| `net.user_agent` | string | not empty; ASCII characters of an HTTP header | yes | User-Agent; navigator.userAgent | yes |
| `schema` | integer | 4 | no | format of the file |  |
| `screen.avail_height` | integer | at least 1 | yes | screen.availHeight | yes |
| `screen.avail_left` | integer |  | yes | screen.availLeft | yes |
| `screen.avail_top` | integer |  | yes | screen.availTop | yes |
| `screen.avail_width` | integer | at least 1 | yes | screen.availWidth | yes |
| `screen.color_depth` | integer | at least 1 | yes | screen.colorDepth | yes |
| `screen.device_pixel_ratio` | number | above 0; a finite number | yes | devicePixelRatio | yes |
| `screen.height` | integer | at least 1 | yes | screen.height | yes |
| `screen.orientation.angle` | integer | 0, 90, 180, 270 | yes | screen.orientation.angle | yes |
| `screen.orientation.type` | string | `landscape-primary`, `landscape-secondary`, `portrait-primary`, `portrait-secondary` | yes | screen.orientation.type | yes |
| `screen.refresh_rate` | number or null | above 0; a finite frame period | indirectly | rate of requestAnimationFrame; null: no frames | yes |
| `screen.scrollbar_thickness` | integer | at least 0 | indirectly | innerWidth minus documentElement.clientWidth | yes |
| `screen.width` | integer | at least 1 | yes | screen.width | yes |
| `screen.window.inner_height` | integer | at least 1 | yes | innerHeight | yes |
| `screen.window.inner_width` | integer | at least 1 | yes | innerWidth | yes |
| `screen.window.outer_height` | integer | at least 1 | yes | outerHeight | yes |
| `screen.window.outer_width` | integer | at least 1 | yes | outerWidth | yes |
| `screen.window.screen_x` | integer |  | yes | screenX | yes |
| `screen.window.screen_y` | integer |  | yes | screenY | yes |
| `storage.quota_bytes` | integer | at least 1 | yes | navigator.storage.estimate quota | yes |
| `storage.usage_bytes` | integer | at least 0 | yes | navigator.storage.estimate usage | yes |
| `system_colors.dark.highlight` | string, optional | not empty; a CSS color | yes | getComputedStyle, color Highlight | yes |
| `system_colors.dark.highlight_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color HighlightText | yes |
| `system_colors.light.highlight` | string, optional | not empty; a CSS color | yes | getComputedStyle, color Highlight | yes |
| `system_colors.light.highlight_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color HighlightText | yes |
| `theme_colors.dark.active_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ActiveText | yes |
| `theme_colors.dark.button_face` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ButtonFace | yes |
| `theme_colors.dark.gray_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color GrayText | yes |
| `theme_colors.dark.link_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color LinkText | yes |
| `theme_colors.dark.visited_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color VisitedText | yes |
| `theme_colors.light.active_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ActiveText | yes |
| `theme_colors.light.button_face` | string, optional | not empty; a CSS color | yes | getComputedStyle, color ButtonFace | yes |
| `theme_colors.light.gray_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color GrayText | yes |
| `theme_colors.light.link_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color LinkText | yes |
| `theme_colors.light.visited_text` | string, optional | not empty; a CSS color | yes | getComputedStyle, color VisitedText | yes |
| `timing.date_now_resolution_ms` | integer | at least 1 | indirectly | step of Date.now | no: the engine has its own constant |
| `timing.performance_now_isolated_resolution_us` | integer | at least 1 | indirectly | step of performance.now | no: the engine has its own constant |
| `timing.performance_now_resolution_us` | integer | at least 1 | indirectly | step of performance.now | no: the engine has its own constant |

A site can see 184 fields. `untra profile set` changes and the engine reads 126 of them, 109 checked on a page.
`navigator.oscpu` is not configurable: Chrome has no such property.
