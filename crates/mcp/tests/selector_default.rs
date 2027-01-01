//! Публичный интерфейс `wait_for` по селектору: бэкенд без поддержки отвечает отказом, как соседи.
use std::time::Duration;

use untra_mcp::{CapturePage, ConsoleLog, ElementState, Evaluated, Navigated, PageBackend, SnapshotTree};
use url::Url;

struct Bare;

impl CapturePage for Bare {}
impl PageBackend for Bare {
    fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
        Err("no".into())
    }
    fn snapshot(&mut self) -> Result<SnapshotTree, String> {
        Err("no".into())
    }
    fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
        Err("no".into())
    }
    fn console(&mut self) -> Result<ConsoleLog, String> {
        Ok(ConsoleLog::default())
    }
    fn close(&mut self) -> bool {
        false
    }
}

struct Sel;

impl CapturePage for Sel {}
impl PageBackend for Sel {
    fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
        Err("no".into())
    }
    fn snapshot(&mut self) -> Result<SnapshotTree, String> {
        Err("no".into())
    }
    fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
        Err("no".into())
    }
    fn console(&mut self) -> Result<ConsoleLog, String> {
        Ok(ConsoleLog::default())
    }
    fn close(&mut self) -> bool {
        false
    }
    fn query_selector(&mut self, s: &str) -> Result<ElementState, String> {
        match s {
            "#shown" => Ok(ElementState::Visible),
            "#hidden" => Ok(ElementState::Hidden),
            "" => Err("empty selector".into()),
            _ => Ok(ElementState::Absent),
        }
    }
}

#[test]
fn default_query_selector_is_refused() {
    let e = Bare.query_selector("#a").unwrap_err();
    assert!(e.contains("not supported by this page backend"), "{e}");
}

#[test]
fn backend_reports_element_state() {
    let mut p = Sel;
    assert_eq!(p.query_selector("#shown"), Ok(ElementState::Visible));
    assert_eq!(p.query_selector("#hidden"), Ok(ElementState::Hidden));
    assert_eq!(p.query_selector("#none"), Ok(ElementState::Absent));
    assert!(p.query_selector("").is_err());
}
