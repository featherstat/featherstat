//! Which callers may speak for another address. A reverse proxy tells the
//! server who the visitor is through headers (`X-Forwarded-For` and friends);
//! anyone else sending those headers is making it up. They are believed only
//! when the TCP peer is in `FEATHERSTAT_TRUSTED_PROXIES`.

use anyhow::{anyhow, Result};
use std::net::IpAddr;

const DEFAULT: &str = "127.0.0.0/8, ::1/128, 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, fc00::/7";

pub struct Trusted(Vec<(u128, u128)>);

/// Every address as 128 bits, IPv4 in the v4-mapped range.
fn bits(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(v4) => u128::from(v4.to_ipv6_mapped()),
        IpAddr::V6(v6) => u128::from(v6),
    }
}

impl Trusted {
    /// A comma-separated list of addresses and CIDR blocks. None = loopback and private ranges; `none` = nobody.
    pub fn parse(spec: Option<&str>) -> Result<Trusted> {
        let spec = match spec.map(str::trim) {
            Some(s) if !s.is_empty() => s,
            _ => DEFAULT,
        };
        let mut out = Vec::new();
        if spec.eq_ignore_ascii_case("none") {
            return Ok(Trusted(out));
        }
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (addr, len) = match part.split_once('/') {
                Some((a, l)) => (a, Some(l)),
                None => (part, None),
            };
            let ip: IpAddr = addr.parse().map_err(|_| anyhow!("FEATHERSTAT_TRUSTED_PROXIES: '{part}' is not an address or CIDR block"))?;
            let max = if ip.is_ipv4() { 32 } else { 128 };
            let len: u32 = match len {
                Some(l) => l.parse().ok().filter(|n| *n <= max).ok_or_else(|| anyhow!("FEATHERSTAT_TRUSTED_PROXIES: bad prefix length in '{part}'"))?,
                None => max,
            };
            let len = if ip.is_ipv4() { len + 96 } else { len };
            let mask = if len == 0 { 0 } else { u128::MAX << (128 - len) };
            out.push((bits(ip) & mask, mask));
        }
        Ok(Trusted(out))
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let b = bits(ip.to_canonical());
        self.0.iter().any(|(net, mask)| b & mask == *net)
    }

    /// The visitor's address: the peer itself, unless the peer is a trusted proxy, in which
    /// case what it reports. `header(name)` returns the header's value or "".
    pub fn client_ip<'a>(&self, peer: IpAddr, header: impl Fn(&str) -> &'a str) -> String {
        let peer = peer.to_canonical();
        if !self.contains(peer) {
            return peer.to_string();
        }
        for name in ["cf-connecting-ip", "fly-client-ip", "x-real-ip"] {
            let v = header(name).trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
        // each proxy appends the address it saw: walk back from our own proxy to the
        // first hop that is not one of ours. Everything left of it is the client's claim.
        let xff = header("x-forwarded-for");
        let mut last = "";
        for hop in xff.rsplit(',').map(str::trim).filter(|h| !h.is_empty()) {
            last = hop;
            match hop.parse::<IpAddr>() {
                Ok(ip) if self.contains(ip) => continue,
                _ => break,
            }
        }
        if last.is_empty() { peer.to_string() } else { last.to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn default_trusts_loopback_and_private_only() {
        let t = Trusted::parse(None).unwrap();
        for a in ["127.0.0.1", "::1", "10.1.2.3", "172.20.0.1", "192.168.1.9", "fd12::1", "::ffff:10.0.0.1"] {
            assert!(t.contains(ip(a)), "{a}");
        }
        for a in ["8.8.8.8", "172.32.0.1", "2001:db8::1", "11.0.0.1"] {
            assert!(!t.contains(ip(a)), "{a}");
        }
        assert!(!Trusted::parse(Some("none")).unwrap().contains(ip("127.0.0.1")));
        assert!(Trusted::parse(Some("0.0.0.0/0")).unwrap().contains(ip("8.8.8.8")));
        assert!(Trusted::parse(Some("10.0.0.0/33")).is_err());
        assert!(Trusted::parse(Some("proxy.local")).is_err());
    }

    #[test]
    fn forwarded_headers_only_from_trusted_peers() {
        let t = Trusted::parse(Some("10.0.0.0/8, 203.0.113.7")).unwrap();
        let xff = |v: &'static str| move |n: &str| if n == "x-forwarded-for" { v } else { "" };
        // a stranger's headers are ignored
        assert_eq!(t.client_ip(ip("198.51.100.4"), xff("1.2.3.4")), "198.51.100.4");
        assert_eq!(t.client_ip(ip("198.51.100.4"), |n| if n == "x-real-ip" { "1.2.3.4" } else { "" }), "198.51.100.4");
        // a trusted proxy's are believed; the right-most hop that is not ours is the client
        assert_eq!(t.client_ip(ip("10.0.0.2"), xff("1.2.3.4")), "1.2.3.4");
        assert_eq!(t.client_ip(ip("10.0.0.2"), xff("6.6.6.6, 1.2.3.4, 203.0.113.7, 10.0.0.9")), "1.2.3.4");
        assert_eq!(t.client_ip(ip("10.0.0.2"), xff("10.0.0.5, 10.0.0.9")), "10.0.0.5");
        assert_eq!(t.client_ip(ip("10.0.0.2"), |_| ""), "10.0.0.2");
        assert_eq!(t.client_ip(ip("10.0.0.2"), |n| if n == "cf-connecting-ip" { "9.9.9.9" } else { "8.8.8.8" }), "9.9.9.9");
    }
}
