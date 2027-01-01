#![forbid(unsafe_code)]
//! Кэш геттера `document` (`[CachedAccessor=kWindowDocument]`): страница пишет обёртку
//! документа после `bind_global` и при каждой смене документа окна (в том числе кадра).

use std::time::{Duration, Instant};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn page(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").unwrap()),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).unwrap()
}

#[test]
fn document_identity() {
    let mut p = page("<!DOCTYPE html><script>window.early = document === window.document && typeof document</script>");
    assert_eq!(p.evaluate("early").unwrap(), "object");
    assert_eq!(p.evaluate("document === window.document && document === self.document").unwrap(), "true");
    assert_eq!(p.evaluate("document.nodeType").unwrap(), "9");
    p.evaluate("window.d0 = document; document.open(); document.write('<p id=x>1</p>'); document.close()").unwrap();
    idle(&mut p);
    assert_eq!(
        p.evaluate("document === window.document && document === d0 && !!document.getElementById('x')").unwrap(),
        "true"
    );
}

/// Документ кадра: первый (`about:blank`) и после фиксации `srcdoc` (окно переиспользовано).
#[test]
fn frame_document() {
    let mut p = page("<!DOCTYPE html><iframe id=f></iframe>");
    assert_eq!(
        p.evaluate("const w = f.contentWindow; w.document === f.contentDocument && w.document.nodeType === 9").unwrap(),
        "true"
    );
    p.evaluate("f.srcdoc = '<p id=y>2</p>'").unwrap();
    idle(&mut p);
    assert_eq!(
        p.evaluate("const v = f.contentWindow; v.document === f.contentDocument && !!v.document.getElementById('y')")
            .unwrap(),
        "true"
    );
}

/// Замер: 1e6 чтений `document` в цикле страницы (печать, без порога).
#[test]
fn document_loop_timing() {
    let mut p = page("<!DOCTYPE html>");
    let t = Instant::now();
    assert_eq!(p.evaluate("let n = 0; for (let i = 0; i < 1e6; i++) if (document) n++; n").unwrap(), "1000000");
    eprintln!("1e6 document: {:?}", t.elapsed());
}
