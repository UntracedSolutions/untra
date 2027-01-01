//! Запрет частных адресов и переопределение DNS.
//!
//! Проверяется литеральный адрес в URL (на каждом шаге редиректа) и каждый
//! адрес, полученный от DNS или из переопределений, — до соединения. Имя
//! прокси-сервера не проверяется: его задал пользователь. При DNS на стороне
//! прокси (`socks5h://`, HTTP CONNECT) имя цели здесь не разрешается, и
//! проверяется только литеральный адрес.

use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, SocketAddr},
    str::FromStr,
    sync::{Arc, atomic::{AtomicU64, Ordering}},
};

use serde::{Deserialize, Serialize};
use untra_url::Url;
use wreq::dns::{Addrs, Name, Resolve, Resolving};

use crate::{NetError, ssrf::is_forbidden_ip, subresource::host_ip};

/// Переопределение DNS в форме `host:port:addr` (как `curl --resolve`).
/// Адрес IPv6 — в квадратных скобках. Действует только для URL с этим портом.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveOverride {
    pub host: String,
    pub port: u16,
    pub addr: IpAddr,
}

impl FromStr for ResolveOverride {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("expected host:port:addr, got {s}");
        let (host, rest) = s.split_once(':').ok_or_else(bad)?;
        let (port, addr) = rest.split_once(':').ok_or_else(bad)?;
        let port = port.parse().map_err(|_| bad())?;
        let addr = addr.trim_start_matches('[').trim_end_matches(']');
        let addr = addr.parse().map_err(|_| bad())?;
        if host.is_empty() {
            return Err(bad());
        }
        Ok(ResolveOverride {
            host: host.to_ascii_lowercase(),
            port,
            addr,
        })
    }
}

/// Ошибка распознавателя: адрес под запретом.
#[derive(Debug)]
pub(crate) struct Forbidden(pub(crate) String);

impl Forbidden {
    pub(crate) const PREFIX: &str = "untra: private address blocked: ";
}

impl fmt::Display for Forbidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", Self::PREFIX, self.0)
    }
}

impl std::error::Error for Forbidden {}

pub(crate) struct Guard {
    pub(crate) allow_private: bool,
    /// Имя прокси-сервера: не проверяется.
    proxy_host: Option<String>,
    /// Имя цели резолвим мы (`socks4://`); у `socks5`, `socks5h`, `socks4a`,
    /// `http`, `https` её резолвит прокси.
    proxy_local_dns: bool,
    /// Имена целей, разрешённые у нас (DNS или `--resolve`); имя прокси и
    /// литералы не считаются. Общий у клиентов сессии.
    resolutions: Arc<AtomicU64>,
}

impl Guard {
    pub(crate) fn new(allow_private: bool, proxy_host: Option<String>, proxy_local_dns: bool) -> Guard {
        Guard {
            proxy_local_dns,
            allow_private,
            proxy_host: proxy_host.map(|h| h.to_ascii_lowercase()),
            resolutions: Arc::default(),
        }
    }

    /// Общий счётчик разрешений имён.
    pub(crate) fn counting(mut self, resolutions: Arc<AtomicU64>) -> Guard {
        self.resolutions = resolutions;
        self
    }

    /// Проверка литерального адреса в URL перед запросом.
    pub(crate) fn check_url(&self, url: &Url) -> Result<(), NetError> {
        if url.host().is_empty() {
            return Err(NetError::InvalidUrl(format!("no host: {url}")));
        }
        let Some(ip) = host_ip(url.host()) else {
            // Распознаватель не отличает цель от самого прокси (имя без порта) и
            // не фильтрует имя прокси; цель с тем же именем прошла бы фильтр.
            if !self.allow_private && self.proxy_local_dns && self.proxy_host.as_deref() == Some(&url.host().to_ascii_lowercase()) {
                return Err(NetError::Forbidden(url.host().to_string()));
            }
            return Ok(());
        };
        if !self.allow_private && is_forbidden_ip(ip) {
            return Err(NetError::Forbidden(ip.to_string()));
        }
        Ok(())
    }
}

/// Переопределения одного порта: имя → адреса. Распознаватель `wreq` знает
/// только имя, поэтому на каждый порт из `--resolve` — свой клиент со своим
/// распознавателем; запросы на другие порты идут через обычный DNS (как curl).
pub(crate) fn overrides_by_port(
    resolve: &[ResolveOverride],
) -> HashMap<u16, HashMap<String, Vec<IpAddr>>> {
    let mut out: HashMap<u16, HashMap<String, Vec<IpAddr>>> = HashMap::new();
    for r in resolve {
        out.entry(r.port)
            .or_default()
            .entry(r.host.clone())
            .or_default()
            .push(r.addr);
    }
    out
}

/// `localhost`, `*.localhost` (без учёта регистра, с одной завершающей точкой)
/// Chrome разрешает в loopback без DNS: `::1`, затем `127.0.0.1`
/// (`net/base/url_util.cc` `IsLocalHostname`, `net/dns/host_resolver_manager.cc`
/// `ResolveLocalHostname`).
pub(crate) fn local_hostname_addrs(host: &str) -> Option<Vec<IpAddr>> {
    let h = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if h == "localhost" || h.ends_with(".localhost") {
        Some(vec![IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)])
    } else {
        None
    }
}

/// Распознаватель `wreq`: переопределения, затем `localhost`/`*.localhost`
/// (loopback без DNS, не учитывается в `local_resolutions`), затем системный
/// DNS; фильтр запрета. При `socks4://` у имён цели остаются только IPv4.
pub(crate) struct GuardResolver {
    pub(crate) guard: Arc<Guard>,
    pub(crate) overrides: HashMap<String, Vec<IpAddr>>,
}

impl Resolve for GuardResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = self.guard.clone();
        let host = name.as_str().to_ascii_lowercase();
        let fixed = self.overrides.get(&host).cloned();
        Box::pin(async move {
            let literal = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
            let is_proxy = guard.proxy_host.as_deref() == Some(&host);
            let local = if fixed.is_none() && literal.is_none() { local_hostname_addrs(&host) } else { None };
            if literal.is_none() && !is_proxy && local.is_none() {
                guard.resolutions.fetch_add(1, Ordering::Relaxed);
            }
            let ips: Vec<IpAddr> = if let Some(ips) = fixed {
                ips
            } else if let Some(ip) = literal {
                vec![ip]
            } else {
                let ips: Vec<IpAddr> = match local {
                    Some(ips) => ips,
                    None => tokio::net::lookup_host((host.as_str(), 0)).await?.map(|a| a.ip()).collect(),
                };
                // SOCKS4 не передаёт IPv6: Chrome запрашивает только A
                // (`SOCKSClientSocket::DoResolveHost`, `DnsQueryType::A`).
                if guard.proxy_local_dns && !is_proxy {
                    ips.into_iter().filter(IpAddr::is_ipv4).collect()
                } else {
                    ips
                }
            };
            let exempt = guard.allow_private || is_proxy;
            let total = ips.len();
            let ips: Vec<IpAddr> = ips
                .into_iter()
                .filter(|ip| exempt || !is_forbidden_ip(*ip))
                .collect();
            if ips.is_empty() && total > 0 {
                return Err(Box::new(Forbidden(host)) as _);
            }
            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        untra_url::Url::parse(s)
    }

    #[test]
    fn target_named_like_proxy_is_forbidden() {
        let g = Guard::new(false, Some("localhost".into()), true);
        assert!(matches!(g.check_url(&url("http://localhost:8080/")), Err(NetError::Forbidden(_))));
        assert!(matches!(g.check_url(&url("http://LocalHost/")), Err(NetError::Forbidden(_))));
        assert!(g.check_url(&url("http://example.test/")).is_ok());
        assert!(Guard::new(true, Some("localhost".into()), true).check_url(&url("http://localhost/")).is_ok());
        // Цель резолвит прокси — проверка не применяется.
        assert!(Guard::new(false, Some("localhost".into()), false).check_url(&url("http://localhost/")).is_ok());
    }

    #[tokio::test]
    async fn localhost_names_resolve_to_loopback_without_dns() {
        let count = Arc::new(AtomicU64::new(0));
        let guard = Arc::new(Guard::new(true, None, false).counting(count.clone()));
        let r = GuardResolver { guard, overrides: HashMap::new() };
        let strict = GuardResolver { guard: Arc::new(Guard::new(false, None, false)), overrides: HashMap::new() };
        assert!(strict.resolve(Name::new("foo.localhost".into())).await.is_err());
        for h in ["foo.localhost", "localhost.", "LocalHost", "a.B.LOCALHOST."] {
            let got: Vec<IpAddr> = r.resolve(Name::new(h.into())).await.unwrap().map(|a| a.ip()).collect();
            assert_eq!(got, vec![IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1]), IpAddr::from([127, 0, 0, 1])], "{h}");
        }
        assert_eq!(count.load(Ordering::Relaxed), 0);
        assert!(local_hostname_addrs("notlocalhost").is_none());
        assert!(local_hostname_addrs("localhost.example").is_none());
    }

    #[tokio::test]
    async fn socks4_keeps_only_ipv4_for_localhost() {
        let guard = Arc::new(Guard::new(true, Some("proxy.test".into()), true));
        let r = GuardResolver { guard, overrides: HashMap::new() };
        for h in ["localhost", "foo.localhost."] {
            let got: Vec<IpAddr> = r.resolve(Name::new(h.into())).await.unwrap().map(|a| a.ip()).collect();
            assert_eq!(got, vec![IpAddr::from([127, 0, 0, 1])], "{h}");
        }
    }
}
