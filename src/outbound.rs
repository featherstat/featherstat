//! Addresses that Featherstat never calls for anyone. An editor types the addresses of
//! uptime checks and webhooks, and on a cloud machine the link-local addresses answer
//! with the machine's own credentials. Private addresses stay allowed: watching what runs
//! next to it is what a self-hosted server is for.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

pub fn refused(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => v.is_link_local() || v.is_unspecified() || v.is_multicast() || v.is_broadcast() || v.octets() == [100, 100, 100, 200] || v.octets() == [192, 0, 0, 192],
        IpAddr::V6(v) => {
            let mapped = matches!(v.segments(), [0x64, 0xff9b, 0, 0, 0, 0, a, _] if a == 0xa9fe);
            mapped || (v.segments()[0] & 0xffc0) == 0xfe80 || v.is_unspecified() || v.is_multicast() || v == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
        }
    }
}

const WHY: &str = "this address is not allowed: it belongs to the machine's own network or cloud metadata";

/// An address written as a number is not looked up, so the resolver below never sees it.
pub fn check(url: &reqwest::Url) -> Result<(), &'static str> {
    let ip = url.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']')).and_then(|h| h.parse::<IpAddr>().ok());
    if ip.is_some_and(refused) { Err(WHY) } else { Ok(()) }
}

struct Resolver;

impl reqwest::dns::Resolve for Resolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let all: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            // the connection goes to what was checked here, so a name cannot change in between
            if all.iter().any(|a| refused(a.ip())) {
                return Err(WHY.into());
            }
            Ok(Box::new(all.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// A client for addresses that people typed in.
pub fn client(agent: &str, redirects: usize) -> reqwest::ClientBuilder {
    let policy = reqwest::redirect::Policy::custom(move |a| {
        if a.previous().len() > redirects {
            a.error("too many redirects")
        } else if let Err(e) = check(a.url()) {
            a.error(e)
        } else {
            a.follow()
        }
    });
    reqwest::Client::builder().user_agent(agent).redirect(policy).dns_resolver(std::sync::Arc::new(Resolver))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn metadata_addresses_are_refused() {
        let url = |u: &str| reqwest::Url::parse(u).unwrap();
        for bad in ["http://169.254.169.254/latest/meta-data/", "http://2852039166/", "http://0xa9fea9fe/", "http://[::ffff:169.254.169.254]/", "http://[fd00:ec2::254]/", "http://[fe80::1]/", "http://0.0.0.0/", "http://100.100.100.200/"] {
            assert!(check(&url(bad)).is_err(), "{bad}");
        }
        for ok in ["https://example.com/", "http://10.0.0.5:8080/", "http://127.0.0.1:7700/", "http://192.168.1.2/", "http://[::1]/"] {
            assert!(check(&url(ok)).is_ok(), "{ok}");
        }
        // a redirect is checked too
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut s, _) = l.accept().await.unwrap();
            let _ = s.read(&mut [0u8; 1024]).await;
            s.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        });
        let e = client("t", 3).build().unwrap().get(format!("http://{at}/")).send().await.unwrap_err();
        assert!(e.is_redirect(), "{e:?}");
    }
}
