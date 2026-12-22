use std::fmt;

use url::{Host, Url};

const ORIGIN_MAX_BYTES: usize = 2_048;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OriginError {
    #[error("the address is empty")]
    Empty,
    #[error("the address is longer than 2048 bytes")]
    TooLong,
    #[error("the address has a space or control character")]
    Control,
    #[error("only http:// and https:// addresses are sites")]
    Scheme,
    #[error("the address is not a valid URL")]
    Invalid,
    #[error("the address has no host")]
    NoHost,
    #[error("the address has a user name or password")]
    Credentials,
    #[error("a site is an origin: no path, query or fragment")]
    NotAnOrigin,
    #[error("port 0 is not a port")]
    Port,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SiteOrigin {
    root: Url,
    text: String,
}

impl fmt::Debug for SiteOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SiteOrigin").field(&self.text).finish()
    }
}

impl fmt::Display for SiteOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl SiteOrigin {
    pub fn parse(text: &str) -> Result<Self, OriginError> {
        if text.is_empty() {
            return Err(OriginError::Empty);
        }
        if text.len() > ORIGIN_MAX_BYTES {
            return Err(OriginError::TooLong);
        }
        if text.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(OriginError::Control);
        }
        let lower = text.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(OriginError::Scheme);
        }
        let mut url = Url::parse(text).map_err(|_| OriginError::Invalid)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(OriginError::Scheme);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(OriginError::Credentials);
        }
        if url.port() == Some(0) {
            return Err(OriginError::Port);
        }
        if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
            return Err(OriginError::NotAnOrigin);
        }
        let trimmed = match url.host() {
            Some(Host::Domain(domain)) => {
                let trimmed = domain.strip_suffix('.').unwrap_or(domain);
                if trimmed.is_empty() || trimmed.ends_with('.') {
                    return Err(OriginError::NoHost);
                }
                Some(trimmed.to_owned())
            }
            Some(Host::Ipv4(_) | Host::Ipv6(_)) => None,
            None => return Err(OriginError::NoHost),
        };
        if let Some(domain) = trimmed {
            url.set_host(Some(&domain))
                .map_err(|_| OriginError::Invalid)?;
        }
        url.set_path("/");
        let text = url.as_str().trim_end_matches('/').to_owned();
        Ok(SiteOrigin { root: url, text })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn root(&self) -> &Url {
        &self.root
    }

    pub fn host(&self) -> &str {
        self.root.host_str().unwrap_or_default()
    }

    pub fn owns(&self, url: &Url) -> bool {
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        if url.scheme() != self.root.scheme() {
            return false;
        }
        if url.port_or_known_default() != self.root.port_or_known_default() {
            return false;
        }
        match (url.host(), self.root.host()) {
            (Some(Host::Domain(theirs)), Some(Host::Domain(ours))) => {
                theirs.strip_suffix('.').unwrap_or(theirs) == ours
            }
            (Some(Host::Ipv4(theirs)), Some(Host::Ipv4(ours))) => theirs == ours,
            (Some(Host::Ipv6(theirs)), Some(Host::Ipv6(ours))) => theirs == ours,
            _ => false,
        }
    }

    pub fn join(&self, href: &str) -> Option<Url> {
        let mut url = self.root.join(href.trim()).ok()?;
        if !self.owns(&url) {
            return None;
        }
        url.set_fragment(None);
        Some(url)
    }
}
