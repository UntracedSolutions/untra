use bytes::Bytes;
use tokio_btls::SslStream;

use crate::tls::{TlsInfo, conn::MaybeHttpsStream};

/// A trait for extracting TLS information from a connection.
pub trait TlsInfoFactory {
    #[inline]
    fn tls_info(&self) -> Option<TlsInfo> {
        None
    }
}

fn extract_tls_info<S>(ssl_stream: &SslStream<S>) -> TlsInfo {
    let ssl = ssl_stream.ssl();
    TlsInfo {
        peer_certificate: ssl
            .peer_certificate()
            .and_then(|cert| cert.to_der().ok())
            .map(Bytes::from),
        peer_certificate_chain: ssl.peer_cert_chain().map(|chain| {
            chain
                .iter()
                .filter_map(|cert| cert.to_der().ok())
                .map(Bytes::from)
                .collect()
        }),
    }
}

/// Untra: параметры TLS-сессии для журнала сети.
pub(crate) fn tls_details<S>(ssl_stream: &SslStream<S>) -> crate::conn_info::TlsDetails {
    use btls::nid::Nid;

    let ssl = ssl_stream.ssl();
    let cert = ssl.peer_certificate();
    let cn = |name: &btls::x509::X509NameRef| {
        name.entries_by_nid(Nid::COMMONNAME)
            .next()
            .and_then(|e| e.data().as_utf8().ok().map(|s| s.to_string()))
            .unwrap_or_default()
    };
    let unix = |t: &btls::asn1::Asn1TimeRef| -> i64 {
        btls::asn1::Asn1Time::from_unix(0)
            .ok()
            .and_then(|epoch| epoch.diff(t).ok())
            .map(|d| i64::from(d.days) * 86_400 + i64::from(d.secs))
            .unwrap_or(0)
    };
    let mut san = Vec::new();
    if let Some(names) = cert.as_ref().and_then(|c| c.subject_alt_names()) {
        for n in names.iter() {
            if let Some(d) = n.dnsname() {
                san.push(d.to_owned());
            } else if let Some(ip) = n.ipaddress() {
                match ip.len() {
                    4 => san.push(std::net::Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3]).to_string()),
                    16 => {
                        let mut b = [0u8; 16];
                        b.copy_from_slice(ip);
                        san.push(std::net::Ipv6Addr::from(b).to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    crate::conn_info::TlsDetails {
        version: ssl.version_str(),
        cipher: ssl.current_cipher().and_then(|c| c.standard_name()),
        group: ssl.curve_name(),
        peer_signature_algorithm: ssl.peer_signature_algorithm(),
        ech_accepted: ssl.ech_accepted(),
        subject_cn: cert.as_ref().map(|c| cn(c.subject_name())).unwrap_or_default(),
        issuer_cn: cert.as_ref().map(|c| cn(c.issuer_name())).unwrap_or_default(),
        san,
        valid_from: cert.as_ref().map(|c| unix(c.not_before())).unwrap_or(0),
        valid_to: cert.as_ref().map(|c| unix(c.not_after())).unwrap_or(0),
        certificate: cert.and_then(|c| c.to_der().ok()).unwrap_or_default(),
    }
}

// Generic impl: any SslStream can provide TLS info.
impl<T> TlsInfoFactory for SslStream<T> {
    #[inline]
    fn tls_info(&self) -> Option<TlsInfo> {
        Some(extract_tls_info(self))
    }
}

// Generic impl: MaybeHttpsStream delegates to the inner stream.
impl<T: TlsInfoFactory> TlsInfoFactory for MaybeHttpsStream<T> {
    fn tls_info(&self) -> Option<TlsInfo> {
        match self {
            MaybeHttpsStream::Https(tls) => tls.tls_info(),
            MaybeHttpsStream::Http(_) => None,
        }
    }
}
