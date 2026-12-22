use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;

use crate::origin::SiteOrigin;

#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub url: Url,
    pub origin: SiteOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub location: Option<String>,
    pub body: Vec<u8>,
    pub ms: u32,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("the address is outside the site's own origin")]
    OutsideOrigin,
    #[error("the request timed out")]
    Timeout,
    #[error("the response is larger than the limit")]
    TooLarge,
    #[error("{0}")]
    Network(String),
}

pub type FetchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<FetchResponse, FetchError>> + Send + 'a>>;

pub type EncodingFuture<'a> = Pin<Box<dyn Future<Output = Option<Option<String>>> + Send + 'a>>;

pub trait Fetcher: Send + Sync + std::fmt::Debug {
    fn fetch(&self, req: FetchRequest) -> FetchFuture<'_>;

    fn encoding(&self, _req: FetchRequest) -> EncodingFuture<'_> {
        Box::pin(async { None })
    }
}

const KEPT_HEADERS: &[&str] = &[
    "cache-control",
    "expires",
    "etag",
    "last-modified",
    "age",
    "vary",
    "content-length",
    "content-language",
    "server",
    "link",
    "x-robots-tag",
    "strict-transport-security",
    "content-security-policy",
    "x-content-type-options",
    "x-frame-options",
    "referrer-policy",
    "permissions-policy",
];

pub const USER_AGENT: &str = concat!("ForgeSEO/", env!("CARGO_PKG_VERSION"));
const ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,text/plain;q=0.8";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HEADER_MAX: usize = 2_048;
const ERROR_MAX: usize = 200;
const LOCAL_SUFFIXES: &[&str] = &[
    ".localhost",
    ".local",
    ".test",
    ".internal",
    ".lan",
    ".home.arpa",
];
const METADATA_V4: &[Ipv4Addr] = &[
    Ipv4Addr::new(169, 254, 169, 254),
    Ipv4Addr::new(169, 254, 170, 2),
    Ipv4Addr::new(100, 100, 100, 200),
    Ipv4Addr::new(192, 0, 0, 192),
];
const METADATA_V6: &[Ipv6Addr] = &[Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrClass {
    Public,
    Local,
    Never,
}

pub fn addr_class(ip: IpAddr) -> AddrClass {
    match ip {
        IpAddr::V4(v4) => v4_class(v4),
        IpAddr::V6(v6) => v6_class(v6),
    }
}

fn v4_class(ip: Ipv4Addr) -> AddrClass {
    let [a, b, ..] = ip.octets();
    if METADATA_V4.contains(&ip)
        || a == 0
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || a >= 240
    {
        return AddrClass::Never;
    }
    if ip.is_loopback()
        || ip.is_private()
        || (a == 100 && (64..128).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 192 && b == 0 && ip.octets()[2] == 0)
    {
        return AddrClass::Local;
    }
    AddrClass::Public
}

fn v6_class(ip: Ipv6Addr) -> AddrClass {
    if ip.is_loopback() {
        return AddrClass::Local;
    }
    if METADATA_V6.contains(&ip) || ip.is_unspecified() || ip.is_multicast() {
        return AddrClass::Never;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return v4_class(v4);
    }
    let segments = ip.segments();
    if matches!(
        segments,
        [0x2002, ..] | [0x2001, 0, ..] | [0x0064, 0xff9b, 1, ..]
    ) {
        return AddrClass::Never;
    }
    if segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] || segments[..6] == [0, 0, 0, 0, 0, 0] {
        let [.., hi, lo] = segments;
        let [a, b] = hi.to_be_bytes();
        let [c, d] = lo.to_be_bytes();
        return v4_class(Ipv4Addr::new(a, b, c, d));
    }
    if ip.is_unicast_link_local() {
        return AddrClass::Never;
    }
    if ip.is_unique_local() || (segments[0] & 0xffc0) == 0xfec0 {
        return AddrClass::Local;
    }
    AddrClass::Public
}

pub fn is_local_name(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost"
        || !name.contains('.')
        || LOCAL_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

pub fn allowed(ip: IpAddr, local_ok: bool) -> bool {
    match addr_class(ip) {
        AddrClass::Public => true,
        AddrClass::Local => local_ok,
        AddrClass::Never => false,
    }
}

pub fn vet(name: &str, found: impl IntoIterator<Item = IpAddr>) -> Result<Vec<IpAddr>, String> {
    let local_ok = is_local_name(name);
    let mut kept = Vec::new();
    let mut refused = 0_u32;
    for ip in found {
        if allowed(ip, local_ok) {
            if !kept.contains(&ip) {
                kept.push(ip);
            }
        } else {
            refused += 1;
        }
    }
    if kept.is_empty() {
        return Err(if refused == 0 {
            format!("{name} did not resolve to any address")
        } else {
            format!(
                "{name} resolves only to addresses Forge does not crawl (loopback, private, link-local, multicast or cloud metadata); add the site by a local name or its address"
            )
        });
    }
    Ok(kept)
}

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub timeout: Duration,
    pub body_max: usize,
    pub hosts: Vec<(String, IpAddr)>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        FetchOptions {
            timeout: crate::crawl::REQUEST_TIMEOUT,
            body_max: crate::crawl::BODY_MAX_BYTES,
            hosts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct VettedResolver {
    hosts: Arc<Vec<(String, IpAddr)>>,
}

impl reqwest::dns::Resolve for VettedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let hosts = Arc::clone(&self.hosts);
        let name = name.as_str().to_ascii_lowercase();
        Box::pin(async move {
            let found: Vec<IpAddr> = if hosts.is_empty() {
                tokio::net::lookup_host((name.as_str(), 0))
                    .await?
                    .map(|addr| addr.ip())
                    .collect()
            } else {
                hosts
                    .iter()
                    .filter(|(host, _)| *host == name)
                    .map(|(_, ip)| *ip)
                    .collect()
            };
            let kept = vet(&name, found)?;
            let addrs: reqwest::dns::Addrs =
                Box::new(kept.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

#[derive(Debug, Clone)]
pub struct ReqwestFetcher {
    client: reqwest::Client,
    options: FetchOptions,
}

impl ReqwestFetcher {
    pub fn new() -> Result<Self, FetchError> {
        ReqwestFetcher::with_options(FetchOptions::default())
    }

    pub fn with_options(options: FetchOptions) -> Result<Self, FetchError> {
        let resolver = VettedResolver {
            hosts: Arc::new(
                options
                    .hosts
                    .iter()
                    .map(|(host, ip)| (host.to_ascii_lowercase(), *ip))
                    .collect(),
            ),
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .timeout(options.timeout)
            .connect_timeout(CONNECT_TIMEOUT.min(options.timeout))
            .no_proxy()
            .referer(false)
            .pool_max_idle_per_host(1)
            .dns_resolver(Arc::new(resolver))
            .build()
            .map_err(|err| FetchError::Network(short(&err.to_string())))?;
        Ok(ReqwestFetcher { client, options })
    }

    async fn get(&self, req: FetchRequest) -> Result<FetchResponse, FetchError> {
        if !req.origin.owns(&req.url) {
            return Err(FetchError::OutsideOrigin);
        }
        match req.url.host() {
            Some(url::Host::Ipv4(ip)) => check_literal(IpAddr::V4(ip))?,
            Some(url::Host::Ipv6(ip)) => check_literal(IpAddr::V6(ip))?,
            Some(url::Host::Domain(_)) => {}
            None => return Err(FetchError::OutsideOrigin),
        }
        let started = Instant::now();
        let mut resp = self
            .client
            .get(req.url.clone())
            .header(reqwest::header::ACCEPT, ACCEPT)
            .send()
            .await
            .map_err(|err| network(&err))?;
        let status = resp.status().as_u16();
        let content_type = header(&resp, reqwest::header::CONTENT_TYPE);
        let location = header(&resp, reqwest::header::LOCATION);
        let headers = KEPT_HEADERS
            .iter()
            .filter_map(|name| {
                let value = header(&resp, reqwest::header::HeaderName::from_static(name))?;
                Some(((*name).to_owned(), value))
            })
            .collect();
        let mut body = Vec::new();
        if readable(content_type.as_deref()) && !(300..400).contains(&status) {
            if resp
                .content_length()
                .is_some_and(|len| len > u64::try_from(self.options.body_max).unwrap_or(u64::MAX))
            {
                return Err(FetchError::TooLarge);
            }
            while let Some(chunk) = resp.chunk().await.map_err(|err| network(&err))? {
                if body.len() + chunk.len() > self.options.body_max {
                    return Err(FetchError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
        }
        Ok(FetchResponse {
            status,
            content_type,
            location,
            body,
            ms: u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX),
            headers,
        })
    }

    async fn compression(&self, req: FetchRequest) -> Option<Option<String>> {
        if !req.origin.owns(&req.url) {
            return None;
        }
        match req.url.host() {
            Some(url::Host::Ipv4(ip)) => check_literal(IpAddr::V4(ip)).ok()?,
            Some(url::Host::Ipv6(ip)) => check_literal(IpAddr::V6(ip)).ok()?,
            Some(url::Host::Domain(_)) => {}
            None => return None,
        }
        let resp = self
            .client
            .get(req.url)
            .header(reqwest::header::ACCEPT, ACCEPT)
            .header(reqwest::header::ACCEPT_ENCODING, "gzip, br, zstd")
            .send()
            .await
            .ok()?;
        Some(header(&resp, reqwest::header::CONTENT_ENCODING))
    }
}

fn check_literal(ip: IpAddr) -> Result<(), FetchError> {
    if addr_class(ip) == AddrClass::Never {
        return Err(FetchError::Network(format!(
            "{ip} is a link-local, multicast, unspecified or cloud metadata address; Forge does not crawl it"
        )));
    }
    Ok(())
}

fn readable(content_type: Option<&str>) -> bool {
    let Some(kind) = content_type else {
        return true;
    };
    let base = kind
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "text/html"
            | "application/xhtml+xml"
            | "text/plain"
            | "text/markdown"
            | "application/xml"
            | "text/xml"
    )
}

fn header(resp: &reqwest::Response, name: reqwest::header::HeaderName) -> Option<String> {
    let value = resp.headers().get(name)?;
    let text = String::from_utf8_lossy(value.as_bytes());
    Some(crate::page::cap(&text, HEADER_MAX))
}

fn short(text: &str) -> String {
    crate::page::cap(text, ERROR_MAX)
}

fn network(err: &reqwest::Error) -> FetchError {
    if err.is_timeout() {
        return FetchError::Timeout;
    }
    let mut text = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(inner) = source {
        text = format!("{text}: {inner}");
        source = inner.source();
    }
    FetchError::Network(short(&text))
}

impl Fetcher for ReqwestFetcher {
    fn fetch(&self, req: FetchRequest) -> FetchFuture<'_> {
        Box::pin(async move {
            let limit = self.options.timeout + Duration::from_secs(1);
            match tokio::time::timeout(limit, self.get(req)).await {
                Ok(result) => result,
                Err(_) => Err(FetchError::Timeout),
            }
        })
    }

    fn encoding(&self, req: FetchRequest) -> EncodingFuture<'_> {
        Box::pin(async move {
            tokio::time::timeout(self.options.timeout, self.compression(req))
                .await
                .ok()
                .flatten()
        })
    }
}
