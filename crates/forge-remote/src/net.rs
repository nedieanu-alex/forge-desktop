use std::net::IpAddr;

use forge_core::ipc_remote::RemoteMode;

use crate::RemoteError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    pub addr: IpAddr,
    pub prefix: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub nets: Vec<IpNet>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrKind {
    Lan,
    Tailnet,
    Loopback,
    LinkLocal,
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickRefusal {
    NoMatch { valid: Vec<String> },
    Several { valid: Vec<String> },
    Public { name: String },
}

impl IpNet {
    pub fn network(&self) -> IpNet {
        match canonical(self.addr) {
            IpAddr::V4(v4) => {
                let prefix = self.prefix.min(32);
                let mask = u32::MAX.checked_shl(u32::from(32 - prefix)).unwrap_or(0);
                IpNet {
                    addr: IpAddr::V4((u32::from(v4) & mask).into()),
                    prefix,
                }
            }
            IpAddr::V6(v6) => {
                let prefix = self.prefix.min(128);
                let mask = u128::MAX.checked_shl(u32::from(128 - prefix)).unwrap_or(0);
                IpNet {
                    addr: IpAddr::V6((u128::from(v6) & mask).into()),
                    prefix,
                }
            }
        }
    }

    pub fn contains(&self, other: IpAddr) -> bool {
        match (canonical(self.addr), canonical(other)) {
            (IpAddr::V4(net), IpAddr::V4(peer)) => {
                let prefix = u32::from(self.prefix.min(32));
                let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
                u32::from(net) & mask == u32::from(peer) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(peer)) => {
                let prefix = u32::from(self.prefix.min(128));
                let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
                u128::from(net) & mask == u128::from(peer) & mask
            }
            _ => false,
        }
    }
}

pub fn canonical(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(addr, IpAddr::V4),
        IpAddr::V4(_) => addr,
    }
}

pub fn interfaces() -> Result<Vec<Iface>, RemoteError> {
    let found = if_addrs::get_if_addrs().map_err(|err| RemoteError::Interfaces(err.to_string()))?;
    let mut out: Vec<Iface> = Vec::new();
    for iface in found {
        let net = match &iface.addr {
            if_addrs::IfAddr::V4(v4) => IpNet {
                addr: IpAddr::V4(v4.ip),
                prefix: v4.prefixlen,
            },
            if_addrs::IfAddr::V6(v6) => IpNet {
                addr: IpAddr::V6(v6.ip),
                prefix: v6.prefixlen,
            },
        };
        match out.iter_mut().find(|known| known.name == iface.name) {
            Some(known) => known.nets.push(net),
            None => out.push(Iface {
                name: iface.name,
                nets: vec![net],
            }),
        }
    }
    Ok(out)
}

const TAILNET_V4: IpNet = IpNet {
    addr: IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 0)),
    prefix: 10,
};
const TAILNET_V6: IpNet = IpNet {
    addr: IpAddr::V6(std::net::Ipv6Addr::new(
        0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0,
    )),
    prefix: 48,
};
const ULA: IpNet = IpNet {
    addr: IpAddr::V6(std::net::Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)),
    prefix: 7,
};
const LINK_LOCAL_V6: IpNet = IpNet {
    addr: IpAddr::V6(std::net::Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)),
    prefix: 10,
};

pub fn kind(addr: IpAddr) -> AddrKind {
    let addr = canonical(addr);
    if addr.is_loopback() {
        return AddrKind::Loopback;
    }
    if TAILNET_V4.contains(addr) || TAILNET_V6.contains(addr) {
        return AddrKind::Tailnet;
    }
    match addr {
        IpAddr::V4(v4) if v4.is_link_local() => AddrKind::LinkLocal,
        IpAddr::V4(v4) if v4.is_private() => AddrKind::Lan,
        IpAddr::V6(_) if LINK_LOCAL_V6.contains(addr) => AddrKind::LinkLocal,
        IpAddr::V6(_) if ULA.contains(addr) => AddrKind::Lan,
        _ => AddrKind::Public,
    }
}

fn wanted_kind(mode: RemoteMode) -> Option<AddrKind> {
    match mode {
        RemoteMode::Off => None,
        RemoteMode::Lan => Some(AddrKind::Lan),
        RemoteMode::Tailscale => Some(AddrKind::Tailnet),
    }
}

fn best(iface: &Iface, want: AddrKind) -> Option<IpNet> {
    if want == AddrKind::Tailnet && !iface.nets.iter().any(|net| TAILNET_V6.contains(net.addr)) {
        return None;
    }
    let mut nets = iface.nets.iter().filter(|net| kind(net.addr) == want);
    let first = nets.clone().next().copied();
    nets.find(|net| net.addr.is_ipv4()).copied().or(first)
}

pub fn pick(
    mode: RemoteMode,
    wanted: Option<&str>,
    all: &[Iface],
) -> Result<(String, IpNet), PickRefusal> {
    let Some(want) = wanted_kind(mode) else {
        return Err(PickRefusal::NoMatch { valid: Vec::new() });
    };
    let valid: Vec<String> = all
        .iter()
        .filter(|iface| best(iface, want).is_some())
        .map(|iface| iface.name.clone())
        .collect();
    match wanted {
        Some(name) => {
            let Some(iface) = all.iter().find(|iface| iface.name == name) else {
                return Err(PickRefusal::NoMatch { valid });
            };
            if let Some(net) = best(iface, want) {
                return Ok((iface.name.clone(), net));
            }
            if mode == RemoteMode::Lan
                && iface
                    .nets
                    .iter()
                    .any(|net| kind(net.addr) == AddrKind::Public)
            {
                return Err(PickRefusal::Public {
                    name: iface.name.clone(),
                });
            }
            Err(PickRefusal::NoMatch { valid })
        }
        None => {
            let mut matches = all
                .iter()
                .filter_map(|iface| best(iface, want).map(|net| (iface.name.clone(), net)));
            match (matches.next(), matches.next()) {
                (Some(only), None) => Ok(only),
                (Some(_), Some(_)) => Err(PickRefusal::Several { valid }),
                _ => Err(PickRefusal::NoMatch { valid }),
            }
        }
    }
}

pub fn peer_allowed(mode: RemoteMode, bound: &IpNet, peer: IpAddr) -> bool {
    let peer = canonical(peer);
    match mode {
        RemoteMode::Off => false,
        RemoteMode::Lan => {
            kind(bound.addr) == AddrKind::Lan && kind(peer) == AddrKind::Lan && bound.contains(peer)
        }
        RemoteMode::Tailscale => {
            kind(bound.addr) == AddrKind::Tailnet && kind(peer) == AddrKind::Tailnet
        }
    }
}

pub fn bindable(mode: RemoteMode, addr: IpAddr) -> bool {
    !addr.is_unspecified() && wanted_kind(mode) == Some(kind(addr))
}
