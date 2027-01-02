//! Справка: короткая (`--help`), по командам (`<команда> --help`, `help <команда>`) и полная
//! (`--help-all`). Ключи разработчика — только в полной.

/// `untra --help`.
pub const SHORT: &str = "usage: untra <url|file> [options]    load a page with JavaScript, the same as untra fetch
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
  untra fetch example.com --eval \"document.title\"
  untra mcp --print-config
  untra example.com --show
  untra profile new -o my.json
help: untra <command> --help, untra help <command>, untra --help-all; untra --version";

const FETCH: &str = "usage: untra fetch <url|file> | --file <list|-> [--concurrency <n>] [--profile <file> | --identity <name>] [--user-agent <string>] [--dnt] [--gpc] [--ca-file <pem>]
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
         --screenshot <file>  page: save a screenshot; format by --format or the extension (png, jpg/jpeg), default png;
                              webp is refused (the engine cannot encode it); --full-page captures the whole document;
                              pictures and fonts of the page not loaded by then are named on stderr (--json: unloaded)
         --save-page <dir>    page: save the page to the directory: the document as received and as it is after the scripts
                              (document.original.html, document.rendered.html), its resources with their bodies
                              (resources/), manifest.json maps URLs to files; --save-page page/
         --timeout <time>     time limit: 30, 30s or 500ms (a bare number is seconds; default 30); an expired wait is exit 1; if the
                              document itself was ready, its content is still printed (not with --eval or a screenshot)
         --connect-timeout <time>  connection limit (TCP, proxy, TLS), written the same way
         --max-body-bytes     response body limit after decompression (default 67108864)
         exit code            0 done; 1 the load failed, the wait expired or the status is 400 or more; 2 usage error";

const RUN: &str = "usage: untra run <file.html | http(s)-URL> [--url <url>] [--profile <file>] [--user-agent <string>] [--dnt] [--gpc]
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
         --max-body-bytes     response body limit after decompression (default 67108864)";

const MCP: &str = "usage: untra mcp [--profile <file> | --identity <name>] [--user-agent <string>] [--dnt] [--gpc] [--session <dir>] [--proxy <url> [--proxy-auth-file <file>] [--proxy-bypass <rules>]] [--allow-private]
             [--handoff [--handoff-port N] [--handoff-bind <ip>] [--handoff-allow-remote]]
             [--ca-file <pem>] [--resolve host:port:addr]... [--script-timeout-ms <ms>] [--engine thread|process] [--show] [--upload-dir <dir>] [--print-config]
             [--timezone <zone>] [--lang <list>] [--geo <lat,lon[,meters]>]
         --upload-dir <dir>   the only directory the upload tool takes files from (default: the working directory, unless it is / or the home)
         --print-config       print the client configuration block for these flags and exit
         --handoff            a view window where a human takes over a step (for example, signs in)
         --engine process     pages in a child engine process";

const CDP: &str = "usage: untra cdp [--profile <file> | --identity <name>] [--user-agent <string>] [--dnt] [--gpc] [--port <N>] [--bind <ip>] [--session <dir>] [--proxy <url> [--proxy-auth-file <file>] [--proxy-bypass <rules>]] [--allow-private]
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
                            --human-input: human-like Input.dispatchMouseEvent, off by default";

const PROFILE: &str = "usage: untra profile check <file> [--host] [--allow-arch-mismatch]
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
            gpu.custom='{\"unmasked_vendor\":\"...\",\"unmasked_renderer\":\"...\"}' is a card with strings of your own; optional:
            \"webgpu\":{vendor,architecture,device,description}, \"based_on\":\"<catalog model id>\", the card that gives all other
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
  new writes a short file (seed, GPU, machine, screen, languages, timezone, edits); expand prints every value";

const IDENTITY: &str = "usage: untra identity add <name> [--profile <file>] [--session <dir>] [--proxy <url>] [--proxy-bypass <rules>]
                                [--timezone <IANA zone>] [--lang <ru-RU,ru>] [--geo <lat,lon[,meters]>]
                                [--user-agent <string>]
       untra identity list [--json]
       untra identity show <name>
       untra identity remove <name> [--delete-session]
  name: [a-z0-9][a-z0-9_-]{0,63}; the proxy password is only a reference, http://user:${VAR}@host:port
  use it as --identity <name> in fetch, cdp, mcp";

/// Общее для команд с сетью и страницей: в полной справке — один раз.
const COMMON: &str = "common options:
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
                              view only. Windows only for now (elsewhere exit 2); not with --engine process,
                              nor in fetch with --file, --no-js, --dump original or --headers without --dump (exit 2)";

/// Для разработчиков: только в `--help-all`.
const DEVELOPER: &str = "for developers:
       untra run ... [--virtual-time] [--stats] [--unimplemented] [--stress-gc]
         --virtual-time       timers run on virtual time
         --stats              timings and memory to stderr
         --unimplemented      at the end, to stderr, the members called without an implementation:
                              \"Interface.member<TAB>count\" in descending order of count
         --stress-gc          collect garbage aggressively
       untra features [--all]  Blink feature gates (JSON on one line); --all for every reference platform";

const FEATURES: &str = "usage: untra features [--all]   Blink feature gates (JSON on one line); --all for every reference platform";

/// Справка одной команды; `None` — такой команды нет.
pub fn command(cmd: &str) -> Option<String> {
    let (text, common) = match cmd {
        "fetch" => (FETCH, true),
        "run" => (RUN, true),
        "mcp" => (MCP, true),
        "cdp" => (CDP, true),
        "profile" => (PROFILE, false),
        "identity" => (IDENTITY, false),
        "features" => (FEATURES, false),
        _ => return None,
    };
    Some(if common { format!("{text}\n{COMMON}") } else { text.to_string() })
}

/// `untra --help-all`.
pub fn all() -> String {
    [SHORT, FETCH, RUN, MCP, CDP, PROFILE, IDENTITY, COMMON, DEVELOPER].join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Принимаются, но в справке команды не видны: прежние имена и ключи разработчика.
    const HIDDEN: &[&str] = &["--timeout-ms", "--connect-timeout-ms", "--mode", "--tz"];
    const DEVELOPER_FLAGS: &[&str] = &["--virtual-time", "--stats", "--unimplemented", "--stress-gc"];

    /// Ключ назван в тексте целиком (`--timeout` не находится внутри `--timeout-ms`).
    fn names(text: &str, flag: &str) -> bool {
        text.match_indices(flag).any(|(i, _)| !text[i + flag.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-'))
    }

    /// Все строки вида `"--ключ"` в исходнике разбора.
    fn literals(source: &str) -> Vec<&str> {
        let code = source.split("#[cfg(test)]").next().unwrap_or(source);
        code.split('"')
            .filter(|s| s.len() > 2 && s.starts_with("--") && s[2..].chars().all(|c| c.is_ascii_lowercase() || c == '-'))
            .collect()
    }

    fn check(cmd: &str, flags: &[&str]) {
        let help = command(cmd).unwrap();
        for f in flags {
            // `mcp` takes `--bind` as a short name of `--handoff-bind`; in `cdp` it is a flag of its own.
            if HIDDEN.contains(f) || (cmd, *f) == ("mcp", "--bind") {
                assert!(!names(&help, f), "{cmd}: {f} is hidden but shown");
            } else if DEVELOPER_FLAGS.contains(f) {
                assert!(!names(&help, f) && names(&all(), f), "{cmd}: {f} belongs to --help-all only");
            } else {
                assert!(names(&help, f), "{cmd}: {f} is accepted but not in the help");
            }
        }
    }

    #[test]
    fn every_accepted_flag_is_in_the_help_or_hidden() {
        check("run", crate::RUN_FLAGS);
        // The sources of the parsers: a flag one of them matches cannot be left out.
        check("fetch", &literals(include_str!("fetch.rs")));
        check("cdp", &literals(include_str!("cdp.rs")));
        check("mcp", &literals(include_str!("mcp.rs")));
        check("profile", &literals(include_str!("profile_cmd.rs")));
        let identity: Vec<&str> =
            literals(include_str!("identity.rs")).into_iter().filter(|f| !matches!(*f, "--proxy-auth-file")).collect();
        check("identity", &identity);
    }

    #[test]
    fn the_short_help_is_short() {
        assert!(SHORT.lines().count() <= 18);
    }
}
