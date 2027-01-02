//! `untra fetch --file <list|->`: many URLs in one run, NDJSON on stdout, one line per URL in the
//! order they complete. One client serves them all (cookies, connection pool and cache are shared,
//! as between the tabs of one profile); at most `--concurrency` URLs (so pages) are in flight.

use std::{
    io::{Read, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};

use super::{check_url, fetch_doc, output, setup, Args, Mode, NoDoc, Shared};

pub const DEFAULT_CONCURRENCY: usize = 4;

/// URLs of the list, one per line (`-` is stdin); blank lines and `#` comments are skipped.
pub fn read_list(src: &str) -> Result<Vec<String>, String> {
    let mut text = String::new();
    if src == "-" {
        std::io::stdin().read_to_string(&mut text).map_err(|e| format!("--file: stdin: {e}"))?;
    } else {
        text = std::fs::read_to_string(src).map_err(|e| format!("--file: {}: {e}", crate::shown(src)))?;
    }
    let urls: Vec<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
    urls.iter().for_each(|u| crate::proxy::remember(u));
    if urls.is_empty() {
        return Err("--file: the list has no URLs".into());
    }
    Ok(urls)
}

static STDOUT: Mutex<()> = Mutex::new(());
/// A write to stdout failed (the reader is gone): no new URLs are taken.
static STDOUT_BROKEN: AtomicBool = AtomicBool::new(false);

/// One NDJSON line, written in one operation under the lock: lines never interleave.
pub fn emit(v: &serde_json::Value) -> std::io::Result<()> {
    let mut line = v.to_string();
    line.push('\n');
    let _g = STDOUT.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = std::io::stdout().lock();
    let r = out.write_all(line.as_bytes()).and_then(|_| out.flush());
    if r.is_err() {
        STDOUT_BROKEN.store(true, Ordering::Relaxed);
    }
    r
}

/// Runs `work` for every URL on at most `concurrency` threads. A failure or a panic of one URL
/// becomes its `error` line (the panic message stays on stderr); the others carry on. Once a line
/// cannot be written nothing new is started. True when every URL succeeded and every line was written.
fn process_all(
    urls: &[String],
    concurrency: usize,
    work: impl Fn(usize, &str) -> Result<ExitCode, String> + Sync,
    emit: impl Fn(&serde_json::Value) -> std::io::Result<()> + Sync,
) -> bool {
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let broken = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..concurrency.min(urls.len()) {
            s.spawn(|| loop {
                if broken.load(Ordering::Relaxed) || STDOUT_BROKEN.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(input) = urls.get(i) else { break };
                let r = catch_unwind(AssertUnwindSafe(|| work(i, input))).unwrap_or_else(|p| {
                    let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned());
                    Err(format!("internal error: the load panicked ({})", msg.unwrap_or_else(|| "no message".into())))
                });
                match r {
                    Ok(code) => {
                        if code != ExitCode::SUCCESS {
                            failed.store(true, Ordering::Relaxed);
                        }
                    }
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        eprintln!("untra: {input}: {e}");
                        let clean = crate::proxy::scrub_userinfo;
                        let line = serde_json::json!({"input": clean(input), "index": i, "error": clean(&e), "obstacle": serde_json::Value::Null});
                        if emit(&line).is_err() {
                            broken.store(true, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    !failed.load(Ordering::Relaxed) && !broken.load(Ordering::Relaxed) && !STDOUT_BROKEN.load(Ordering::Relaxed)
}

/// 0 when every URL succeeded; 1 when any failed or answered with a status of 400 or more, or
/// stdout was closed (as a plain `fetch`: `stdout: <error>` on stderr, exit 1).
pub fn run(mut a: Args) -> ExitCode {
    a.json = true;
    let urls = a.urls.take().unwrap_or_default();
    let setup = match setup(&a) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("untra: {e}");
            return ExitCode::FAILURE;
        }
    };
    let shared = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|rt| {
            let client = rt.block_on(async { setup.builder(&a, a.mode != Mode::Request).build() }).map_err(|e| a.proxy.scrub(crate::netloader::error_message(&e)))?;
            Ok(Shared { rt, client: std::sync::Arc::new(client) })
        });
    let shared = match shared {
        Ok(s) => s,
        Err(e) => {
            eprintln!("untra: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut capture = match super::capture(&a) {
        Ok(c) => crate::collect::Guard::new(c),
        Err(e) => {
            eprintln!("untra: {e}");
            return ExitCode::FAILURE;
        }
    };
    let ok = process_all(
        &urls,
        a.concurrency,
        |i, input| {
            // A list holds URLs only; without a scheme it is https://, as the argument is.
            let url = super::with_scheme(input);
            check_url(&url).map_err(|e| format!("invalid URL {input}: {e}"))?;
            // A session per URL: the numbers of its requests start from 1.
            let session = capture.0.as_ref().map(|c| c.session());
            let r = fetch_doc(&a, &setup, &url, Some(&shared), session.clone())
                .map_err(|(NoDoc::Failed(e) | NoDoc::NoWindow(e))| e)
                .and_then(|d| output(&a, &d, Some((input, i))));
            if let Some(s) = session {
                s.close();
            }
            r
        },
        emit,
    );
    let written = capture.0.take().map_or(Ok(()), |c| c.finish(crate::collect::CLOSED)).inspect_err(|e| eprintln!("untra: {e}"));
    let ok = ok && written.is_ok();
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_of_one_url_is_its_error_line_and_the_rest_carry_on() {
        let urls: Vec<String> = (0..6).map(|i| format!("http://h/{i}")).collect();
        let done = AtomicUsize::new(0);
        let lines = Mutex::new(Vec::new());
        let ok = process_all(
            &urls,
            2,
            |i, _| {
                if i == 1 {
                    panic!("boom {i}");
                }
                done.fetch_add(1, Ordering::Relaxed);
                Ok(ExitCode::SUCCESS)
            },
            |v| {
                lines.lock().unwrap().push(v.clone());
                Ok(())
            },
        );
        assert!(!ok);
        assert_eq!(done.load(Ordering::Relaxed), 5);
        let lines = lines.into_inner().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["index"], 1);
        assert_eq!(lines[0]["input"], "http://h/1");
        assert!(lines[0]["error"].as_str().unwrap().contains("boom 1"), "{}", lines[0]);
    }

    #[test]
    fn a_failed_write_stops_taking_urls() {
        let urls: Vec<String> = (0..50).map(|i| format!("http://h/{i}")).collect();
        let started = AtomicUsize::new(0);
        let ok = process_all(
            &urls,
            2,
            |_, _| {
                started.fetch_add(1, Ordering::Relaxed);
                Err("x".into())
            },
            |_| Err(std::io::ErrorKind::BrokenPipe.into()),
        );
        assert!(!ok);
        assert!(started.load(Ordering::Relaxed) <= 2);
    }
}
