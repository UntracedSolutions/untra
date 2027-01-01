//! Адреса, на которые клиент не ходит без явного разрешения (`allow_private`): внутренние,
//! служебные и не принадлежащие никому диапазоны. Составлено по реестрам IANA «IPv4 / IPv6
//! Special-Purpose Address Registry»; у каждой строки таблиц — документ, который её вводит.
//!
//! Это не классификация Chromium (`IPAddress::IsPubliclyRoutable`, `net/base/ip_address.cc`):
//! там решается вопрос Private Network Access, здесь — защита внутренних служб, поэтому адрес
//! IPv6, внутри которого лежит IPv4, проверяется по этому IPv4.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Запрещённые сети IPv4: адрес сети и длина префикса.
const V4_NETS: &[(Ipv4Addr, u32)] = &[
    // «Эта сеть»: 0.0.0.0 ОС ведёт на свою же машину (RFC 791, RFC 1122).
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    // Частные (RFC 1918).
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    // Общий блок операторов связи (RFC 6598).
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    // Loopback (RFC 1122).
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    // Link-local, метаданные облаков (RFC 3927).
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    // Протокольные назначения IETF (RFC 6890); исключения — `V4_GLOBAL_ANYCAST`.
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    // Документация (RFC 5737).
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    // Бывший anycast ретрансляторов 6to4 (RFC 7526).
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    // Замеры производительности (RFC 2544).
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    // Multicast (RFC 5771).
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    // Зарезервировано, вместе с широковещательным 255.255.255.255 (RFC 1112, RFC 919).
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

/// Глобально достижимые адреса внутри 192.0.0.0/24: anycast PCP (RFC 7723) и TURN (RFC 8155).
const V4_GLOBAL_ANYCAST: [Ipv4Addr; 2] = [Ipv4Addr::new(192, 0, 0, 9), Ipv4Addr::new(192, 0, 0, 10)];

/// Запрещённые сети IPv6: адрес сети и длина префикса.
const V6_NETS: &[(Ipv6Addr, u32)] = &[
    // Неуказанный и loopback (RFC 4291).
    (Ipv6Addr::UNSPECIFIED, 128),
    (Ipv6Addr::LOCALHOST, 128),
    // Unique local (RFC 4193).
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    // Link-local (RFC 4291).
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    // Multicast (RFC 4291).
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
    // NAT64 местного применения: где внутри IPv4, решает сеть (RFC 8215).
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
    // Discard-only (RFC 6666).
    (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64),
    // Документация (RFC 3849, RFC 9637).
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

/// Запрещён ли адрес для запросов страницы.
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => forbidden_v4(v4),
        IpAddr::V6(v6) => forbidden_v6(v6),
    }
}

fn forbidden_v4(ip: Ipv4Addr) -> bool {
    let bits = ip.to_bits();
    let listed = V4_NETS.iter().any(|&(net, len)| (bits ^ net.to_bits()) >> (u32::BITS - len) == 0);
    listed && !V4_GLOBAL_ANYCAST.contains(&ip)
}

fn forbidden_v6(ip: Ipv6Addr) -> bool {
    let bits = ip.to_bits();
    V6_NETS.iter().any(|&(net, len)| (bits ^ net.to_bits()) >> (u128::BITS - len) == 0)
        || embedded_v4(ip).into_iter().flatten().any(forbidden_v4)
}

/// Адреса IPv4, до которых на деле доходит пакет, посланный на `ip`. Два — только у Teredo:
/// сервер и клиент.
fn embedded_v4(ip: Ipv6Addr) -> [Option<Ipv4Addr>; 2] {
    let v4 = |high: u16, low: u16| Ipv4Addr::from_bits(u32::from(high) << 16 | u32::from(low));
    match ip.segments() {
        // IPv4-mapped и IPv4-compatible (RFC 4291 §2.5.5), NAT64 с известным префиксом (RFC 6052).
        [0, 0, 0, 0, 0, 0 | 0xffff, a, b] | [0x64, 0xff9b, 0, 0, 0, 0, a, b] => [Some(v4(a, b)), None],
        // 6to4 (RFC 3056): адрес маршрутизатора сразу за префиксом.
        [0x2002, a, b, ..] => [Some(v4(a, b)), None],
        // Teredo (RFC 4380 §4): адрес клиента записан инвертированным.
        [0x2001, 0, server_high, server_low, _, _, client_high, client_low] => {
            [Some(v4(server_high, server_low)), Some(v4(!client_high, !client_low))]
        }
        _ => [None, None],
    }
}

#[cfg(test)]
mod tests {
    use super::is_forbidden_ip;

    fn check(forbidden: bool, addrs: &[&str]) {
        for a in addrs {
            assert_eq!(is_forbidden_ip(a.parse().unwrap()), forbidden, "{a}");
        }
    }

    #[test]
    fn special_purpose_v4_is_forbidden() {
        check(true, &["0.0.0.0", "0.1.2.3", "0.255.255.255"]);
        check(true, &["10.0.0.1", "10.255.255.255", "172.16.0.1", "172.31.255.255", "192.168.0.1", "192.168.255.255"]);
        check(true, &["100.64.0.1", "100.100.100.200", "100.127.255.255"]);
        check(true, &["127.0.0.1", "127.255.255.254"]);
        check(true, &["169.254.0.1", "169.254.169.254"]);
        check(true, &["192.0.0.1", "192.0.0.8", "192.0.0.11", "192.0.0.255"]);
        check(true, &["192.0.2.1", "198.51.100.1", "203.0.113.0", "203.0.113.255"]);
        check(true, &["192.88.99.1"]);
        check(true, &["198.18.0.1", "198.19.255.255"]);
        check(true, &["224.0.0.1", "239.255.255.255", "240.0.0.1", "254.255.255.255", "255.255.255.255"]);
    }

    #[test]
    fn neighbours_of_forbidden_v4_are_allowed() {
        check(false, &["8.8.8.8", "1.1.1.1", "93.184.215.14", "1.0.0.0", "223.255.255.255"]);
        check(false, &["9.255.255.255", "11.0.0.0", "172.15.255.255", "172.32.0.0", "192.167.255.255", "192.169.0.0"]);
        check(false, &["100.63.255.255", "100.128.0.0", "126.255.255.255", "128.0.0.0", "169.253.255.255", "169.255.0.0"]);
        check(false, &["192.0.0.9", "192.0.0.10", "191.255.255.255", "192.0.1.0"]);
        check(false, &["192.0.1.255", "192.0.3.0", "198.51.99.255", "198.51.101.0", "203.0.112.255", "203.0.114.0"]);
        check(false, &["192.88.98.255", "192.88.100.0", "198.17.255.255", "198.20.0.0"]);
        // Записи реестра, достижимые глобально.
        check(false, &["192.31.196.1", "192.52.193.1", "192.175.48.1"]);
    }

    #[test]
    fn special_purpose_v6_is_forbidden() {
        check(true, &["::", "::1"]);
        check(true, &["fc00::1", "fd12:3456::1", "fdff:ffff::1"]);
        check(true, &["fe80::1", "febf::1", "ff02::1", "ff0e::1"]);
        check(true, &["64:ff9b:1::1", "100::1", "2001:db8::1", "3fff::1", "3fff:fff:ffff::1"]);
    }

    #[test]
    fn embedded_v4_decides() {
        // Mapped, compatible, NAT64, 6to4.
        check(true, &["::ffff:127.0.0.1", "::ffff:10.0.0.1", "::ffff:169.254.169.254"]);
        check(true, &["::127.0.0.1", "::10.1.2.3"]);
        check(true, &["64:ff9b::7f00:1", "64:ff9b::a9fe:a9fe"]);
        check(true, &["2002:7f00:1::1", "2002:c0a8:101::1"]);
        check(false, &["::ffff:8.8.8.8", "::8.8.8.8", "64:ff9b::808:808", "2002:808:808::1"]);
        // Teredo: сервер 127.0.0.1; клиент 127.0.0.1; оба 8.8.8.8.
        check(true, &["2001:0:7f00:1::f7f7:f7f7", "2001:0:808:808::80ff:fffe"]);
        check(false, &["2001:0:808:808::f7f7:f7f7"]);
    }

    #[test]
    fn other_v6_is_allowed() {
        check(false, &["2606:4700:4700::1111", "2001:4860:4860::8888", "4000::1"]);
        check(false, &["2001:db7:ffff::1", "2001:db9::1", "3fff:1000::1", "3ffe::1", "fe00::1", "fbff::1"]);
        check(false, &["100:0:0:1::1", "64:ff9b:2::1", "64:ff9b:0:1::7f00:1"]);
        // Устаревшие site-local (RFC 3879) и IPv4-translated не входят в множество.
        check(false, &["fec0::1", "::ffff:0:127.0.0.1"]);
    }
}
