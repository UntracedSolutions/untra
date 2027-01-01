//! Длинный адрес `data:`: запись журнала хранит его начало, а CDP отдаёт целиком. Журнал ведёт только `data:`, прошедший
//! через загрузчик, — документ.

use serde_json::json;

use crate::cdp_net_bodies::Tab;

fn cdp(engine: &str) {
    let url = format!("data:text/html,<!DOCTYPE html><title>long</title><p>{}</p>", "a".repeat(5000));
    let mut t = Tab::at(engine, &[], "");
    t.navigate(&url);
    let id = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == url.as_str())["requestId"].clone();
    let got = t.wait("Network.responseReceived", |p| p["requestId"] == id);
    assert_eq!(got["response"]["url"], json!(url));
}

#[test]
fn cdp_thread_has_the_whole_address() {
    cdp("thread");
}

#[test]
fn cdp_process_has_the_whole_address() {
    cdp("process");
}
