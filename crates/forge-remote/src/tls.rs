use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::RemoteError;

pub struct TlsIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Zeroizing<Vec<u8>>,
    pub fingerprint: String,
}

impl std::fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[tls identity]")
    }
}

fn tls_err(err: impl std::fmt::Display) -> RemoteError {
    RemoteError::Tls(err.to_string())
}

pub fn fingerprint(cert_der: &[u8]) -> String {
    let hex: Vec<String> = Sha256::digest(cert_der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    hex.join(":")
}

pub const CERT_LIFE: Duration = Duration::from_secs(396 * DAY_S);
pub const RENEW_BEFORE: Duration = Duration::from_secs(30 * DAY_S);
const DAY_S: u64 = 86_400;

fn unix_now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
}

pub fn generate(hosts: &[String], ip: IpAddr) -> Result<TlsIdentity, RemoteError> {
    generate_at(hosts, ip, unix_now())
}

pub fn generate_at(
    hosts: &[String],
    ip: IpAddr,
    now: Duration,
) -> Result<TlsIdentity, RemoteError> {
    let mut names = vec![ip.to_string()];
    for host in hosts {
        let host = host.to_ascii_lowercase();
        if !names.contains(&host) {
            names.push(host);
        }
    }
    let mut params = rcgen::CertificateParams::new(names).map_err(tls_err)?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Forge remote access");
    let start = now.saturating_sub(Duration::from_secs(3_600));
    params.not_before = rcgen::date_time_ymd(1970, 1, 1) + start;
    params.not_after = rcgen::date_time_ymd(1970, 1, 1) + start + CERT_LIFE;
    params.is_ca = rcgen::IsCa::ExplicitNoCa;
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let key = rcgen::KeyPair::generate().map_err(tls_err)?;
    let cert = params.self_signed(&key).map_err(tls_err)?;
    let cert_der = cert.der().to_vec();
    Ok(TlsIdentity {
        fingerprint: fingerprint(&cert_der),
        cert_der,
        key_der: Zeroizing::new(key.serialize_der()),
    })
}

fn pem_block(label: &str, der: &[u8]) -> Zeroizing<String> {
    let body = Zeroizing::new(STANDARD.encode(der));
    let mut out = Zeroizing::new(format!("-----BEGIN {label}-----\n"));
    for line in body.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

pub fn to_pem(id: &TlsIdentity) -> Zeroizing<String> {
    let mut out = pem_block("CERTIFICATE", &id.cert_der);
    out.push_str(&pem_block("PRIVATE KEY", &id.key_der));
    out
}

pub fn from_pem(pem: &str) -> Result<TlsIdentity, RemoteError> {
    let cert = CertificateDer::from_pem_slice(pem.as_bytes())
        .map_err(|_| RemoteError::Tls("the stored certificate could not be read".into()))?;
    let key = PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes())
        .map_err(|_| RemoteError::Tls("the stored key could not be read".into()))?;
    let cert_der = cert.to_vec();
    Ok(TlsIdentity {
        fingerprint: fingerprint(&cert_der),
        cert_der,
        key_der: Zeroizing::new(key.secret_pkcs8_der().to_vec()),
    })
}

struct Der<'a> {
    rest: &'a [u8],
}

impl<'a> Der<'a> {
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.rest.split_first()?;
        let (&first, mut rest) = rest.split_first()?;
        let len = if first < 0x80 {
            usize::from(first)
        } else {
            let count = usize::from(first & 0x7f);
            if count == 0 || count > 4 || rest.len() < count {
                return None;
            }
            let (bytes, tail) = rest.split_at(count);
            rest = tail;
            bytes
                .iter()
                .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte))
        };
        if rest.len() < len {
            return None;
        }
        let (value, tail) = rest.split_at(len);
        self.rest = tail;
        Some((tag, value))
    }
}

const SAN_OID: &[u8] = &[0x55, 0x1d, 0x11];

fn san_names(value: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut outer = Der { rest: value };
    let Some((0x30, names)) = outer.next() else {
        return out;
    };
    let mut names = Der { rest: names };
    while let Some((tag, name)) = names.next() {
        match (tag, name.len()) {
            (0x82, _) => out.push(String::from_utf8_lossy(name).into_owned()),
            (0x87, 4) => {
                let octets: [u8; 4] = [name[0], name[1], name[2], name[3]];
                out.push(std::net::Ipv4Addr::from(octets).to_string());
            }
            (0x87, 16) => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(name);
                out.push(std::net::Ipv6Addr::from(octets).to_string());
            }
            _ => {}
        }
    }
    out
}

fn find_sans(der: &[u8], depth: u8) -> Option<Vec<String>> {
    if depth > 8 {
        return None;
    }
    let mut items = Der { rest: der };
    while let Some((tag, value)) = items.next() {
        if tag == 0x30 {
            let mut ext = Der { rest: value };
            if let Some((0x06, oid)) = ext.next()
                && oid == SAN_OID
            {
                let mut field = ext.next();
                if let Some((0x01, _)) = field {
                    field = ext.next();
                }
                if let Some((0x04, inner)) = field {
                    return Some(san_names(inner));
                }
            }
        }
        if tag & 0x20 != 0
            && let Some(found) = find_sans(value, depth + 1)
        {
            return Some(found);
        }
    }
    None
}

pub fn sans(id: &TlsIdentity) -> Vec<String> {
    find_sans(&id.cert_der, 0).unwrap_or_default()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn der_time(tag: u8, value: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(value).ok()?.strip_suffix('Z')?;
    let (year, rest) = match tag {
        0x17 => {
            let short: i64 = text.get(..2)?.parse().ok()?;
            (
                if short >= 50 {
                    1900 + short
                } else {
                    2000 + short
                },
                &text[2..],
            )
        }
        0x18 => (text.get(..4)?.parse().ok()?, &text[4..]),
        _ => return None,
    };
    let field = |at: usize| -> Option<i64> { rest.get(at..at + 2)?.parse().ok() };
    let days = days_from_civil(year, field(0)?, field(2)?);
    Some(days * 86_400 + field(4)? * 3_600 + field(6)? * 60 + field(8)?)
}

pub fn validity(id: &TlsIdentity) -> Option<(i64, i64)> {
    let (0x30, cert) = (Der { rest: &id.cert_der }).next()? else {
        return None;
    };
    let (0x30, tbs) = (Der { rest: cert }).next()? else {
        return None;
    };
    let mut fields = Der { rest: tbs };
    let mut next = fields.next()?;
    if next.0 == 0xa0 {
        next = fields.next()?;
    }
    let _serial = next;
    let _algorithm = fields.next()?;
    let _issuer = fields.next()?;
    let (0x30, window) = fields.next()? else {
        return None;
    };
    let mut times = Der { rest: window };
    let (tag, from) = times.next()?;
    let from = der_time(tag, from)?;
    let (tag, until) = times.next()?;
    Some((from, der_time(tag, until)?))
}

pub fn needs_renewal(id: &TlsIdentity, now: Duration) -> bool {
    let now = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
    let early = i64::try_from(RENEW_BEFORE.as_secs()).unwrap_or(0);
    validity(id).is_none_or(|(from, until)| now < from || now >= until.saturating_sub(early))
}

pub fn renewal_due(id: &TlsIdentity) -> bool {
    needs_renewal(id, unix_now())
}

const SERVER_AUTH_OID: &[u8] = &[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

pub fn serves_tls_servers(id: &TlsIdentity) -> bool {
    id.cert_der
        .windows(SERVER_AUTH_OID.len())
        .any(|window| window == SERVER_AUTH_OID)
}

pub fn acceptor(id: &TlsIdentity) -> Result<tokio_rustls::TlsAcceptor, RemoteError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cert = CertificateDer::from(id.cert_der.clone());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(id.key_der.to_vec()));
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(tls_err)?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(tls_err)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
}
