//! Trusted reverse-proxy parsing and matching for forwarded-header handling.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// A single trusted reverse-proxy IP address or CIDR range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedProxy {
    network: IpAddr,
    prefix_len: u8,
}

impl TrustedProxy {
    /// Parses an IP address or CIDR range such as `192.0.2.0/24` or `2001:db8::/32`.
    pub fn parse(entry: &str) -> Result<Self, String> {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err("empty trusted proxy entry".to_owned());
        }
        let (address_text, prefix_text) = trimmed
            .split_once('/')
            .map_or((trimmed, None), |(address, prefix)| (address, Some(prefix)));
        let address: IpAddr = address_text
            .parse()
            .map_err(|_| format!("invalid trusted proxy address '{address_text}'"))?;
        let max_prefix = match address {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        let prefix_len = match prefix_text {
            Some(text) => parse_prefix(text, max_prefix)?,
            None => max_prefix,
        };
        let network = mask_ip(address, prefix_len);
        Ok(Self {
            network,
            prefix_len,
        })
    }

    /// Returns whether `address` falls inside this trusted proxy entry.
    pub fn contains(&self, address: IpAddr) -> bool {
        let address = canonical_ip(address);
        match (self.network, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => {
                masked_v4(address, self.prefix_len) == u32::from(network)
            }
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                masked_v6(address, self.prefix_len) == u128::from(network)
            }
            _ => false,
        }
    }
}

/// Parses a comma-separated list of trusted proxy IPs and CIDR ranges.
pub fn parse_trusted_proxies(text: &str) -> Result<Vec<TrustedProxy>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split(',').map(TrustedProxy::parse).collect()
}

fn parse_prefix(text: &str, max_prefix: u8) -> Result<u8, String> {
    let prefix: u8 = text
        .parse()
        .map_err(|_| format!("invalid trusted proxy prefix '{text}'"))?;
    if prefix > max_prefix {
        return Err(format!("trusted proxy prefix must be 0..={max_prefix}"));
    }
    Ok(prefix)
}

fn mask_ip(address: IpAddr, prefix_len: u8) -> IpAddr {
    match address {
        IpAddr::V4(address) => IpAddr::V4(Ipv4Addr::from(masked_v4(address, prefix_len))),
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from(masked_v6(address, prefix_len))),
    }
}

fn masked_v4(address: Ipv4Addr, prefix_len: u8) -> u32 {
    let bits = u32::from(address);
    if prefix_len == 0 {
        0
    } else {
        bits & (u32::MAX << (32 - u32::from(prefix_len)))
    }
}

fn masked_v6(address: Ipv6Addr, prefix_len: u8) -> u128 {
    let bits = u128::from(address);
    if prefix_len == 0 {
        0
    } else {
        bits & (u128::MAX << (128 - u32::from(prefix_len)))
    }
}

fn canonical_ip(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        IpAddr::V4(_) => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn parses_cidr_and_bare_addresses() {
        let proxy = TrustedProxy::parse("192.0.2.0/24").unwrap();
        assert!(proxy.contains(ip("192.0.2.10")));
        assert!(!proxy.contains(ip("192.0.3.1")));
        let single = TrustedProxy::parse("198.51.100.7").unwrap();
        assert!(single.contains(ip("198.51.100.7")));
        assert!(!single.contains(ip("198.51.100.8")));
        let v6 = TrustedProxy::parse("2001:db8::/32").unwrap();
        assert!(v6.contains(ip("2001:db8:1::1")));
        assert!(!v6.contains(ip("2001:db9::1")));
    }

    #[test]
    fn matches_ipv4_mapped_ipv6_peer_against_ipv4_proxy() {
        let proxy = TrustedProxy::parse("192.0.2.0/24").unwrap();
        assert!(proxy.contains(ip("::ffff:192.0.2.10")));
    }

    #[test]
    fn rejects_invalid_entries() {
        assert!(TrustedProxy::parse("").is_err());
        assert!(TrustedProxy::parse("not-an-ip").is_err());
        assert!(TrustedProxy::parse("192.0.2.0/33").is_err());
        assert!(TrustedProxy::parse("2001:db8::/129").is_err());
        assert!(TrustedProxy::parse("192.0.2.0/-1").is_err());
        assert!(parse_trusted_proxies("192.0.2.1, ,198.51.100.1").is_err());
    }

    #[test]
    fn parses_empty_and_multiple_entries() {
        assert!(parse_trusted_proxies("  ").unwrap().is_empty());
        let list = parse_trusted_proxies("192.0.2.1, 2001:db8::/32").unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].contains(ip("192.0.2.1")));
        assert!(list[1].contains(ip("2001:db8::1")));
    }
}
