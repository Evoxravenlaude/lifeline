//! Port of `lifeline-ts/src/core/safefetch.ts` (86 lines of TypeScript).
//!
//! Fetching an address a person gave us (a site to watch, a status page, a link to summarise): only the
//! public internet. Loopback, private ranges, link-local (cloud metadata at 169.254.169.254), the platform's
//! own private network and non-http schemes are refused, and every redirect hop is checked again.
//! DNS rebinding (a name that answers with a public address when checked, then a private one when fetched) is
//! stopped too: the connection itself resolves through [`SafeResolver`], which refuses private answers, so the
//! address checked is the address connected to. The TLS probe uses the same lookup ([`safe_lookup`]).
//!
//! TypeScript threw `BlockedAddress` with three messages. Here the error is always a [`BlockedAddress`] (so
//! `e.downcast_ref::<BlockedAddress>()` is `instanceof BlockedAddress`), with the other two messages put on it as
//! anyhow context, so `e.to_string()` is the TypeScript message.

use crate::prelude::*;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::LazyLock;

/// The address isn't on the public internet. Display is the TypeScript PRIVATE message.
#[derive(Debug, thiserror::Error)]
#[error("That address isn't on the public internet (it points to a private or local address), so I won't open it. I only check public websites.")]
pub struct BlockedAddress;

/// `new BlockedAddress(msg)` for the messages other than PRIVATE.
fn blocked_with(msg: &'static str) -> anyhow::Error {
    anyhow::Error::new(BlockedAddress).context(msg)
}

/// `fetch` options: method (default GET), headers, body, per-request timeout.
#[derive(Debug, Clone, Default)]
pub struct FetchInit { pub method: Option<String>, pub headers: Vec<(String, String)>, pub body: Option<Vec<u8>>, pub timeout: Option<std::time::Duration> }

const BLOCKED_V4: [(Ipv4Addr, u8); 15] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];
const BLOCKED_V6: [(Ipv6Addr, u8); 11] = [
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0), 127),
    (Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96),
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
    (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64),
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
];

fn in_v4(ip: Ipv4Addr) -> bool {
    let a = u32::from(ip);
    BLOCKED_V4.iter().any(|(net, bits)| {
        let mask = if *bits == 0 { 0 } else { u32::MAX << (32 - bits) };
        a & mask == u32::from(*net) & mask
    })
}

fn in_v6(ip: Ipv6Addr) -> bool {
    let a = u128::from(ip);
    BLOCKED_V6.iter().any(|(net, bits)| {
        let mask = if *bits == 0 { 0 } else { u128::MAX << (128 - bits) };
        a & mask == u128::from(*net) & mask
    })
}

/// A public unicast address (not loopback, private, link-local, reserved or an IPv4 address hidden in IPv6).
pub fn is_public_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !in_v4(*v4),
        // IPv4-mapped IPv6 (::ffff:a.b.c.d) is checked against the IPv4 ranges too, as node's BlockList does.
        IpAddr::V6(v6) => !(in_v6(*v6) || v6.to_ipv4_mapped().is_some_and(in_v4)),
    }
}

/// Every address a host name resolves to (`dns.lookup(host, { all: true, verbatim: true })`). A name that doesn't
/// resolve fails the way node's did: "getaddrinfo ENOTFOUND host".
async fn lookup_all(host: &str) -> Result<Vec<IpAddr>> {
    match tokio::net::lookup_host((host, 0)).await {
        Ok(addrs) => {
            let mut out: Vec<IpAddr> = Vec::new();
            for a in addrs {
                if !out.contains(&a.ip()) {
                    out.push(a.ip());
                }
            }
            Ok(out)
        }
        Err(_) => bail!("getaddrinfo ENOTFOUND {host}"),
    }
}

/// Resolves a host and refuses private or local addresses (BlockedAddress).
pub async fn safe_lookup(host: &str) -> Result<Vec<IpAddr>> {
    let list = lookup_all(host).await?;
    if list.is_empty() || list.iter().any(|a| !is_public_ip(a)) {
        return Err(BlockedAddress.into());
    }
    Ok(list)
}

/// Thrown inside the connection when a name resolves to a private address (node's EBLOCKEDADDR).
#[derive(Debug, thiserror::Error)]
#[error("EBLOCKEDADDR")]
struct Rebind;

/// The connection-time lookup for every request [`public_fetch`] makes: whatever the name resolves to at that moment
/// is what's checked, so a second, different answer can't slip through.
struct SafeResolver;

impl reqwest::dns::Resolve for SafeResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let list = lookup_all(&host).await.map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            if list.is_empty() || list.iter().any(|a| !is_public_ip(a)) {
                return Err(Box::new(Rebind) as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: reqwest::dns::Addrs = Box::new(list.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// Connections for addresses people give us: every socket resolves through [`SafeResolver`], and redirects are
/// followed by hand. Never through a proxy, as the TypeScript's own undici Agent never was: a proxy would resolve the
/// name itself and the private-address check would see nothing.
static PINNED: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("lifeline")
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(SafeResolver))
        .pool_idle_timeout(std::time::Duration::from_secs(30))
        .tcp_keepalive(std::time::Duration::from_secs(60)) // as base::http: no probes on connections about to be dropped
        .build()
        .expect("safefetch client")
});

/// The URL, if it's http(s) on a public host. Errors with BlockedAddress otherwise; a name that doesn't resolve gives
/// the DNS error.
pub async fn check_public(raw: &str) -> Result<url::Url> {
    let u = url::Url::parse(raw).map_err(|_| anyhow!("Invalid URL"))?;
    if !js_re!(r"^https?:$").test(&format!("{}:", u.scheme())) {
        return Err(blocked_with("I can only open http and https addresses."));
    }
    let hostname = u.host_str().unwrap_or("");
    let host = js_re!(r"^\[|\]$", "g").replace(hostname, "");
    let host = js_re!(r"\.$").replace(&host, "").to_lowercase();
    if host.is_empty() || js_re!(r"(?:^|\.)(?:localhost|local|internal|lan|home\.arpa|localdomain)$").test(&host) {
        return Err(BlockedAddress.into());
    }
    let ips = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => lookup_all(&host).await?,
    };
    if ips.is_empty() || ips.iter().any(|ip| !is_public_ip(ip)) {
        return Err(BlockedAddress.into());
    }
    Ok(u)
}

fn is_rebind(e: &reqwest::Error) -> bool {
    let mut src: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(s) = src {
        if s.downcast_ref::<Rebind>().is_some() {
            return true;
        }
        src = s.source();
    }
    false
}

/// Fetches only public addresses, following up to `max_redirects` (TypeScript default 5) and checking each hop.
/// The timeout spans every hop, as the one AbortSignal did.
pub async fn public_fetch(url: &str, init: FetchInit, max_redirects: usize) -> Result<reqwest::Response> {
    let mut current = url.to_string();
    let mut method = init.method.clone().unwrap_or_else(|| "GET".into());
    let mut body = init.body.clone();
    let deadline = init.timeout.map(|t| tokio::time::Instant::now() + t);
    let mut hop = 0usize;
    loop {
        check_public(&current).await?;
        let m = reqwest::Method::from_bytes(method.to_uppercase().as_bytes()).map_err(|_| anyhow!("'{method}' is not a valid HTTP method."))?;
        let mut req = PINNED.request(m, &current);
        for (k, v) in &init.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(b) = &body {
            req = req.body(b.clone());
        }
        if let Some(d) = deadline {
            let left = d.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                bail!("The operation was aborted due to timeout");
            }
            req = req.timeout(left);
        }
        let r = match req.send().await {
            Ok(r) => r,
            Err(e) if is_rebind(&e) => return Err(BlockedAddress.into()),
            Err(e) => return Err(e.into()),
        };
        let status = r.status().as_u16();
        let loc = if (300..400).contains(&status) {
            r.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string).filter(|l| !l.is_empty())
        } else {
            None
        };
        let Some(loc) = loc else { return Ok(r) };
        drop(r);
        if hop >= max_redirects {
            return Err(blocked_with("That address redirects too many times, so I stopped following it."));
        }
        let base = url::Url::parse(&current).map_err(|_| anyhow!("Invalid URL"))?;
        current = base.join(&loc).map_err(|_| anyhow!("Invalid URL"))?.to_string();
        if status == 303 && !js_re!(r"^(?:GET|HEAD)$", "i").test(&method) {
            method = "GET".into();
            body = None;
        }
        hop += 1;
    }
}
