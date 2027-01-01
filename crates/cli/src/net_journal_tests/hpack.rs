//! Разбор блоков полей HTTP/2 (RFC 7541) для тестового сервера: порядок и повторы — как на проводе.

use std::collections::VecDeque;

/// Приложение A.
const STATIC: [(&str, &str); 61] = [
    (":authority", ""), (":method", "GET"), (":method", "POST"), (":path", "/"), (":path", "/index.html"),
    (":scheme", "http"), (":scheme", "https"), (":status", "200"), (":status", "204"), (":status", "206"),
    (":status", "304"), (":status", "400"), (":status", "404"), (":status", "500"), ("accept-", ""),
    ("accept-encoding", "gzip, deflate"), ("accept-language", ""), ("accept-ranges", ""), ("accept", ""),
    ("access-control-allow-origin", ""), ("age", ""), ("allow", ""), ("authorization", ""), ("cache-control", ""),
    ("content-disposition", ""), ("content-encoding", ""), ("content-language", ""), ("content-length", ""),
    ("content-location", ""), ("content-range", ""), ("content-type", ""), ("cookie", ""), ("date", ""), ("etag", ""),
    ("expect", ""), ("expires", ""), ("from", ""), ("host", ""), ("if-match", ""), ("if-modified-since", ""),
    ("if-none-match", ""), ("if-range", ""), ("if-unmodified-since", ""), ("last-modified", ""), ("link", ""),
    ("location", ""), ("max-forwards", ""), ("proxy-authenticate", ""), ("proxy-authorization", ""), ("range", ""),
    ("referer", ""), ("refresh", ""), ("retry-after", ""), ("server", ""), ("set-cookie", ""),
    ("strict-transport-security", ""), ("transfer-encoding", ""), ("user-agent", ""), ("vary", ""), ("via", ""),
    ("www-authenticate", ""),
];

/// Приложение B: длины кодов Хаффмана в битах; сами коды идут подряд в порядке (длина, символ).
const BITS: [u8; 257] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 30, 28, 28, 28, 28, 28,
    28, 28, 28, 28, 6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6, 5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6,
    12, 10, 13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6, 15,
    5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6, 6, 5, 6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28, 20, 22, 20, 20,
    22, 22, 22, 23, 22, 23, 23, 23, 23, 23, 24, 23, 24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24,
    22, 21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, 21, 21, 22, 21, 23, 22, 23, 23, 20, 22, 22, 22,
    23, 22, 22, 23, 26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, 19, 21, 26, 27, 27, 26, 27, 24,
    21, 21, 26, 26, 28, 27, 27, 27, 20, 24, 20, 21, 22, 21, 21, 23, 22, 22, 25, 25, 24, 24, 26, 23, 26, 27, 26, 26,
    27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26, 30,
];

fn huffman(b: &[u8]) -> Vec<u8> {
    let mut order: Vec<usize> = (0..BITS.len()).collect();
    order.sort_by_key(|s| BITS[*s]);
    let (mut out, mut code, mut len) = (Vec::new(), 0u32, 0u8);
    for bit in b.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)) {
        (code, len) = (code << 1 | u32::from(bit), len + 1);
        // Первый код этой длины и место его символа.
        let (mut first, mut at, mut n) = (0u32, 0, 0);
        while n < len {
            n += 1;
            first <<= 1;
            if n < len {
                let same = BITS.iter().filter(|l| **l == n).count();
                (first, at) = (first + u32::try_from(same).unwrap(), at + same);
            }
        }
        let same = BITS.iter().filter(|l| **l == len).count();
        if let Some(i) = code.checked_sub(first).map(|i| i as usize).filter(|i| *i < same) {
            out.push(u8::try_from(order[at + i]).expect("EOS внутри строки"));
            (code, len) = (0, 0);
        }
    }
    assert!(len < 8 && code == (1 << len) - 1, "дополнение строки");
    out
}

pub(super) struct Decoder {
    /// Новые записи — впереди.
    dynamic: VecDeque<(String, String)>,
    limit: usize,
}

impl Decoder {
    pub(super) fn new() -> Decoder {
        Decoder { dynamic: VecDeque::new(), limit: 4096 }
    }

    pub(super) fn decode(&mut self, mut b: &[u8]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Some(&first) = b.first() {
            let (prefix, keep) = match first {
                0x80.. => {
                    out.push(self.entry(int(&mut b, 7)));
                    continue;
                }
                0x40.. => (6, true),
                0x20.. => {
                    self.limit = int(&mut b, 5);
                    self.fit();
                    continue;
                }
                _ => (4, false),
            };
            let name = match int(&mut b, prefix) {
                0 => string(&mut b),
                i => self.entry(i).0,
            };
            let field = (name, string(&mut b));
            if keep {
                self.dynamic.push_front(field.clone());
                self.fit();
            }
            out.push(field);
        }
        out
    }

    fn entry(&self, i: usize) -> (String, String) {
        match STATIC.get(i - 1) {
            Some((n, v)) => (n.to_string(), v.to_string()),
            None => self.dynamic[i - 1 - STATIC.len()].clone(),
        }
    }

    fn fit(&mut self) {
        while self.dynamic.iter().map(|(n, v)| n.len() + v.len() + 32).sum::<usize>() > self.limit {
            self.dynamic.pop_back();
        }
    }
}

/// Целое с префиксом `prefix` бит (5.1).
fn int(b: &mut &[u8], prefix: u32) -> usize {
    let mut next = || {
        let (first, rest) = b.split_first().unwrap();
        *b = rest;
        usize::from(*first)
    };
    let max = (1 << prefix) - 1;
    let mut n = next() & max;
    if n == max {
        for shift in (0..).step_by(7) {
            let v = next();
            n += (v & 0x7f) << shift;
            if v & 0x80 == 0 {
                break;
            }
        }
    }
    n
}

fn string(b: &mut &[u8]) -> String {
    let packed = b[0] & 0x80 != 0;
    let n = int(b, 7);
    let (s, rest) = b.split_at(n);
    *b = rest;
    String::from_utf8(if packed { huffman(s) } else { s.to_vec() }).unwrap()
}

/// Приложение C.4: три запроса одного соединения, строки — кодом Хаффмана.
#[test]
fn rfc_examples() {
    let hex = |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
    let mut d = Decoder::new();
    let mut last = |s: &str| {
        let all = d.decode(&hex(s));
        assert_eq!((all.len() >= 4, all[3].1.as_str()), (true, "www.example.com"));
        all.last().unwrap().clone()
    };
    last("828684418cf1e3c2e5f23a6ba0ab90f4ff");
    assert_eq!(last("828684be5886a8eb10649cbf"), ("cache-control".into(), "no-cache".into()));
    assert_eq!(last("828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf"), ("custom-key".into(), "custom-value".into()));
}
