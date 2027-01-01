//! Профиль-макет Windows x64 проходит через `Config` → `build_client` до проводa:
//! UA и клиентские подсказки уходят из профиля, без предположений об ОС хоста.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use untra_mcp::{build_client, Config};
use untra_net::FetchRequest;

const LINUX_REF: &str = include_str!("../../profile/examples/linux-x64-cft157-ref.json");
const WIN_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36";

fn windows_mock() -> untra_profile::types::Profile {
    let mut v: serde_json::Value = serde_json::from_str(LINUX_REF).unwrap();
    v["meta"]["id"] = "windows-x64-mock".into();
    v["meta"]["os"] = serde_json::json!({"arch": "x86_64", "family": "windows", "version": "10.0.26100"});
    v["net"]["user_agent"] = WIN_UA.into();
    v["net"]["client_hints"]["platform"] = "Windows".into();
    v["net"]["client_hints"]["platform_version"] = "19.0.0".into();
    untra_profile::load(&v.to_string()).unwrap()
}

#[test]
fn windows_profile_reaches_the_wire() {
    let profile = windows_mock();
    assert_eq!(profile.net.user_agent, WIN_UA);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let srv = thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = [0u8; 8192];
        let n = s.read(&mut buf).unwrap();
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
        String::from_utf8_lossy(&buf[..n]).to_string()
    });
    let client = build_client(Config { profile, ca_pem: None, resolve: vec![], allow_private: true, proxy: None, session: None }).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(client.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/")))).unwrap();
    let head = srv.join().unwrap().to_ascii_lowercase();
    assert!(head.contains(&format!("user-agent: {}", WIN_UA.to_ascii_lowercase())), "{head}");
    assert!(head.contains("sec-ch-ua-platform: \"windows\""), "{head}");
    assert!(!head.contains("linux") && !head.contains("macos"), "{head}");
}
