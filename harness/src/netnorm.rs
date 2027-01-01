//! Нормализация записи ловушки (одна функция для эталона и проверки) и сравнение.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::trap::{Cur, Hello, Rec};

/// Пути (через `/`), которые законно различаются между соединениями; уходят в `volatile`.
/// Список продублирован в harness/SPEC.md.
pub const NET_VOLATILE: &[&str] = &[
    "client_hello/extension_order",
    "client_hello/extensions/encrypted_client_hello/payload_len",
];
/// Заголовки, значение которых зависит от ОС профиля: сравниваются наличие и позиция.
pub const PROFILE_DEPENDENT: &[&str] = &["user-agent", "sec-ch-ua-platform"];

pub fn is_grease(v: u16) -> bool {
    v & 0x0f0f == 0x0a0a && (v >> 8) == (v & 0xff)
}

fn hx(v: u16) -> String {
    if is_grease(v) {
        "GREASE".into()
    } else {
        format!("0x{v:04x}")
    }
}

fn ext_name(id: u16) -> String {
    if is_grease(id) {
        return "GREASE".into();
    }
    match id {
        0 => "server_name",
        5 => "status_request",
        10 => "supported_groups",
        11 => "ec_point_formats",
        13 => "signature_algorithms",
        16 => "alpn",
        18 => "signed_certificate_timestamp",
        21 => "padding",
        23 => "extended_master_secret",
        27 => "compress_certificate",
        35 => "session_ticket",
        41 => "pre_shared_key",
        42 => "early_data",
        43 => "supported_versions",
        45 => "psk_key_exchange_modes",
        51 => "key_share",
        17513 => "application_settings_old",
        17613 => "application_settings",
        65037 => "encrypted_client_hello",
        65281 => "renegotiation_info",
        n => return format!("ext_{n}"),
    }
    .to_string()
}

fn u16_list(c: &mut Cur, len_bytes: usize) -> Option<Vec<String>> {
    let n = if len_bytes == 1 {
        usize::from(c.u8()?)
    } else {
        usize::from(c.u16()?)
    };
    let mut l = Cur {
        d: c.bytes(n)?,
        i: 0,
    };
    let mut v = vec![];
    while l.i < l.d.len() {
        v.push(hx(l.u16()?));
    }
    Some(v)
}

fn str_list(c: &mut Cur) -> Option<Vec<String>> {
    let n = usize::from(c.u16()?);
    let mut l = Cur {
        d: c.bytes(n)?,
        i: 0,
    };
    let mut v = vec![];
    while l.i < l.d.len() {
        let k = usize::from(l.u8()?);
        v.push(String::from_utf8_lossy(l.bytes(k)?).to_string());
    }
    Some(v)
}

fn ext_content(id: u16, d: &[u8]) -> Value {
    let mut c = Cur { d, i: 0 };
    let r = (|| -> Option<Value> {
        Some(match id {
            0 => {
                c.u16()?;
                let _ty = c.u8()?;
                let n = usize::from(c.u16()?);
                json!({"host_name": String::from_utf8_lossy(c.bytes(n)?)})
            }
            5 => json!({"status_type": c.u8()?, "len": d.len()}),
            10 | 13 => json!(u16_list(&mut c, 2)?),
            11 | 45 => {
                let n = usize::from(c.u8()?);
                json!(c.bytes(n)?.to_vec())
            }
            16 | 17513 | 17613 => json!(str_list(&mut c)?),
            27 | 43 => json!(u16_list(&mut c, 1)?),
            51 => {
                let n = usize::from(c.u16()?);
                let mut l = Cur {
                    d: c.bytes(n)?,
                    i: 0,
                };
                let mut v = vec![];
                while l.i < l.d.len() {
                    let g = l.u16()?;
                    let k = usize::from(l.u16()?);
                    l.skip(k)?;
                    v.push(json!({"group": hx(g), "key_len": k}));
                }
                json!(v)
            }
            65037 => match c.u8()? {
                0 => {
                    let kdf = c.u16()?;
                    let aead = c.u16()?;
                    c.u8()?; // config_id: случайный байт
                    let enc = usize::from(c.u16()?);
                    c.skip(enc)?;
                    let pl = usize::from(c.u16()?);
                    c.skip(pl)?;
                    json!({"type": "outer", "kdf_id": hx(kdf), "aead_id": hx(aead),
                           "config_id": "<random:1>", "enc_len": enc, "payload_len": pl})
                }
                1 => json!({"type": "inner"}),
                t => json!({"type": t}),
            },
            4832 | 51764 => {
                json!({"len": d.len(), "hex": d.iter().map(|b| format!("{b:02x}")).collect::<String>()})
            }
            _ => json!({"len": d.len()}),
        })
    })();
    r.unwrap_or_else(|| json!({"len": d.len(), "parse_error": true}))
}

fn norm_hello(h: &Hello) -> Value {
    let mut exts: Vec<(String, Value)> = h
        .extensions
        .iter()
        .map(|(id, d)| (ext_name(*id), ext_content(*id, d)))
        .collect();
    let order: Vec<String> = exts.iter().map(|e| e.0.clone()).collect();
    let mut set = order.clone();
    set.sort();
    // дубликаты (два GREASE) получают суффикс по порядку длины данных
    exts.sort_by(|a, b| {
        (a.0.as_str(), a.1.to_string().len()).cmp(&(b.0.as_str(), b.1.to_string().len()))
    });
    let mut map = Map::new();
    for (n, v) in exts {
        let mut k = n.clone();
        let mut i = 1;
        while map.contains_key(&k) {
            i += 1;
            k = format!("{n}#{i}");
        }
        map.insert(k, v);
    }
    json!({
        "record_version": format!("0x{:04x}", h.record_version),
        "handshake_version": format!("0x{:04x}", h.handshake_version),
        "random_len": h.random.len(),
        "session_id_len": h.session_id.len(),
        "ciphers": h.ciphers.iter().map(|c| hx(*c)).collect::<Vec<_>>(),
        "compression": h.compression,
        "extension_order": order,
        "extension_set": set,
        "extensions": map,
    })
}

pub fn norm_headers(v: &Value, port: u16) -> Value {
    let a: Vec<Value> = v
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or(&[])
        .iter()
        .map(|h| {
            let (n, val) = (h[0].as_str().unwrap_or(""), h[1].as_str().unwrap_or(""));
            let val = val.replace(&format!(":{port}"), ":<port>");
            json!(format!("{n}: {val}"))
        })
        .collect();
    json!(a)
}

fn conn_info(r: &Rec, same: Option<bool>, diffs: &[String]) -> Value {
    let order: Vec<String> = r
        .hello
        .as_ref()
        .map(|h| h.extensions.iter().map(|(id, _)| ext_name(*id)).collect())
        .unwrap_or_default();
    json!({"extension_order": order, "alpn": r.alpn, "path": r.path, "complete": r.complete, "has_hello": r.hello.is_some(), "frames": r.h2_frames.len(),
           "same_hello_as_first": same, "hello_differences": diffs})
}

/// Нормализация всех соединений запуска: `client_hello` — первый ClientHello,
/// `h2`/`http1` — первое соединение, дошедшее до запроса `/`; `connections` — сводка
/// по соединениям (в сравнении не участвует).
pub fn normalize(recs: &[Rec], port: u16) -> Value {
    let mut o = Map::new();
    let first = recs.iter().find(|r| r.hello.is_some());
    let req = recs
        .iter()
        .find(|r| r.complete && r.path.as_deref() == Some("/"));
    if let Some(r) = req {
        o.insert("alpn".into(), json!(r.alpn));
        if r.alpn.as_deref() == Some("h2") {
            let frames: Vec<Value> = r
                .h2_frames
                .iter()
                .map(|f| {
                    let mut f = f.clone();
                    if let Some(h) = f.get("headers").cloned() {
                        f["headers"] = norm_headers(&h, port);
                    }
                    f.as_object_mut().map(|m| m.remove("len"));
                    f
                })
                .collect();
            o.insert("h2".into(), json!({"frames": frames}));
        } else if let Some(h1) = &r.http1 {
            o.insert(
                "http1".into(),
                json!({"request_line": h1["request_line"].as_str().unwrap_or("").replace(&format!(":{port}"), ":<port>"),
                       "headers": norm_headers(&h1["headers"], port)}),
            );
        }
    }
    let mut conns = vec![];
    let mut first_hello = None;
    if let Some(h) = first.and_then(|r| r.hello.as_ref()) {
        let n = norm_hello(h);
        o.insert("client_hello".into(), n.clone());
        first_hello = Some(strip_order(n));
    }
    for r in recs {
        match (&r.hello, &first_hello) {
            (Some(h), Some(f)) => {
                let mut d = vec![];
                diff(f, &strip_order(norm_hello(h)), "", &mut d);
                let l: Vec<String> = d
                    .iter()
                    .map(|x| format!("{}: {} -> {}", x.path, x.want, x.got))
                    .collect();
                conns.push(conn_info(r, Some(l.is_empty()), &l));
            }
            _ => conns.push(conn_info(r, None, &[])),
        }
    }
    o.insert(
        "connections".into(),
        json!({"count": recs.len(), "list": conns}),
    );
    Value::Object(o)
}

fn strip_order(mut h: Value) -> Value {
    if let Some(m) = h.as_object_mut() {
        m.remove("extension_order");
    }
    h
}

// ---------- сравнение ----------

pub fn take_path(v: &mut Value, path: &str) -> Option<Value> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut cur = v;
    for p in &parts[..parts.len() - 1] {
        cur = cur.get_mut(*p)?;
    }
    cur.as_object_mut()?.remove(parts[parts.len() - 1])
}

/// Маскирует значения заголовков, зависящих от профиля.
pub fn mask_profile(v: &mut Value) {
    match v {
        Value::Object(m) => m.values_mut().for_each(mask_profile),
        Value::Array(a) => {
            for x in a.iter_mut() {
                if let Some(s) = x.as_str()
                    && let Some((n, _)) = s.split_once(": ")
                    && PROFILE_DEPENDENT.contains(&n)
                {
                    *x = json!(format!("{n}: <profile>"));
                } else {
                    mask_profile(x);
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Diff {
    pub path: String,
    pub want: String,
    pub got: String,
}

fn short(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        o => o.to_string(),
    };
    if s.chars().count() > 70 {
        format!("{}…", s.chars().take(70).collect::<String>())
    } else {
        s
    }
}

fn scalars(a: &[Value]) -> bool {
    a.iter().all(|x| !x.is_object() && !x.is_array())
}

pub fn diff(want: &Value, got: &Value, path: &str, acc: &mut Vec<Diff>) {
    let mut push = |p: &str, w: String, g: String| {
        acc.push(Diff {
            path: p.into(),
            want: w,
            got: g,
        })
    };
    match (want, got) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                let p = format!("{path}/{k}");
                match (x.get(k), y.get(k)) {
                    (Some(l), Some(r)) => diff(l, r, &p, acc),
                    (Some(l), None) => acc.push(Diff {
                        path: p,
                        want: short(l),
                        got: "<нет>".into(),
                    }),
                    (None, Some(r)) => acc.push(Diff {
                        path: p,
                        want: "<нет>".into(),
                        got: short(r),
                    }),
                    _ => {}
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if scalars(x) && scalars(y) => {
            if x == y {
                return;
            }
            let missing: Vec<&Value> = x.iter().filter(|e| !y.contains(e)).collect();
            let extra: Vec<&Value> = y.iter().filter(|e| !x.contains(e)).collect();
            let j = |v: &[&Value]| v.iter().map(|e| short(e)).collect::<Vec<_>>().join(" | ");
            if !missing.is_empty() {
                push(&format!("{path} (нет у клиента)"), j(&missing), "-".into());
            }
            if !extra.is_empty() {
                push(&format!("{path} (лишнее у клиента)"), "-".into(), j(&extra));
            }
            let cx: Vec<&Value> = x.iter().filter(|e| y.contains(e)).collect();
            let cy: Vec<&Value> = y.iter().filter(|e| x.contains(e)).collect();
            if cx != cy {
                push(&format!("{path} (порядок)"), j(&cx), j(&cy));
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                push(
                    &format!("{path} (длина)"),
                    x.len().to_string(),
                    y.len().to_string(),
                );
            }
            for (i, (l, r)) in x.iter().zip(y).enumerate() {
                diff(l, r, &format!("{path}/{i}"), acc);
            }
        }
        _ => {
            if want != got {
                push(path, short(want), short(got));
            }
        }
    }
}
