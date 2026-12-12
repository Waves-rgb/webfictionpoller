//! Safety: scheme policy and the SSRF guard, with a cached Hickory resolver.
//!
//! Every URL that is about to leave the process — the initial URL *and every
//! redirect hop* — goes through [`Safety::check_url`]. The guard resolves the
//! host (IPv4-only when the request asks for [`IpPreference::V4Only`]) and
//! rejects loopback, private, link-local, multicast and unspecified addresses
//! unless the host is explicitly allow-listed.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::RecordType;
use url::Url;
use wf_core::fetch::IpPreference;
use wf_core::{Error, Result};

/// Cached TTL for our own host-to-addresses memo (hickory caches records
/// internally; this saves the re-check on hot paths).
const RESOLVE_MEMO_TTL: Duration = Duration::from_secs(300);

/// A resolved target: the URL host and the addresses it maps to.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    /// Host as it appears in the URL (no port).
    pub host: String,
    /// Resolved addresses (IPv4-only for [`IpPreference::V4Only`]).
    pub addrs: Vec<SocketAddr>,
    /// Port for the connection.
    pub port: u16,
}

/// Pure decision core, unit-testable without DNS.
#[derive(Debug, Clone)]
pub(crate) struct SafetyPolicy {
    plain_http: HashSet<String>,
    private_ok: HashSet<String>,
}

impl SafetyPolicy {
    pub(crate) fn new(plain_http: HashSet<String>, private_ok: HashSet<String>) -> Self {
        Self {
            plain_http,
            private_ok,
        }
    }

    /// `true` when an address is in one of the guarded ranges.
    fn is_private(ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_multicast()
                    || v4.is_unspecified()
                    || v4.is_broadcast()
                    || is_cgnat(v4)
            }
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_multicast()
                    || v6.is_unspecified()
                    || v6.is_unicast_link_local()
                    || v6.is_unique_local()
            }
        }
    }

    fn scheme_allowed(&self, host: &str, scheme: &str) -> bool {
        match scheme {
            "https" => true,
            "http" => self.plain_http.contains(host),
            _ => false,
        }
    }

    /// Checks a target's resolved addresses (scheme was validated separately).
    pub(crate) fn check(&self, target: &ResolvedTarget) -> Result<()> {
        let host = target.host.as_str();
        if host.is_empty() {
            return Err(Error::InvalidInput("URL has no host".into()));
        }
        if self.private_ok.contains(host) {
            return Ok(());
        }
        if target.addrs.is_empty() {
            return Err(Error::Network(format!(
                "host {host} resolved to no addresses"
            )));
        }
        for addr in &target.addrs {
            if Self::is_private(addr.ip()) {
                return Err(Error::Network(format!(
                    "host {host} resolves to a private address ({}) and is not allow-listed",
                    addr.ip()
                )));
            }
        }
        Ok(())
    }

    /// Scheme + userinfo checks that do not need DNS.
    pub(crate) fn check_url_basic(&self, url: &Url) -> Result<()> {
        let scheme = url.scheme();
        let host = url.host_str().unwrap_or_default();
        if host.is_empty() {
            return Err(Error::InvalidInput(format!("URL has no host: {url}")));
        }
        if !self.scheme_allowed(host, scheme) {
            return Err(Error::InvalidInput(format!(
                "scheme {scheme:?} is not allowed for {host} (https only unless allow-listed)"
            )));
        }
        if !url.username().is_empty() {
            return Err(Error::InvalidInput(format!(
                "URL carries credentials: {url}"
            )));
        }
        Ok(())
    }
}

/// RFC 6598 carrier-grade NAT range, which `Ipv4Addr::is_private` misses.
const fn is_cgnat(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (o[1] & 0b1100_0000) == 0b0100_0000
}

/// Scheme, SSRF and address-family checks backed by a cached resolver.
pub struct Safety {
    policy: SafetyPolicy,
    resolver: TokioResolver,
    memo:
        std::sync::Mutex<std::collections::HashMap<String, (Vec<SocketAddr>, std::time::Instant)>>,
    /// Fixed DNS answers (test-only; consulted before the real resolver).
    fixed: std::collections::HashMap<String, Vec<IpAddr>>,
}

impl Safety {
    /// Builds the guard from the config's allow-lists.
    ///
    /// # Errors
    /// When the system resolver configuration cannot be read.
    pub fn new(
        allow_plain_http_hosts: HashSet<String>,
        allow_private_hosts: HashSet<String>,
    ) -> Result<Self> {
        let resolver = TokioResolver::builder_tokio()
            .and_then(hickory_resolver::ResolverBuilder::build)
            .map_err(|e| Error::Network(format!("DNS resolver init: {e}")))?;
        Ok(Self {
            policy: SafetyPolicy::new(allow_plain_http_hosts, allow_private_hosts),
            resolver,
            memo: std::sync::Mutex::new(std::collections::HashMap::new()),
            fixed: std::collections::HashMap::new(),
        })
    }

    /// Validates `url` fully: scheme, userinfo, and resolved addresses.
    ///
    /// Returns the resolved target (addresses pinned for the transport when
    /// `ip` is [`IpPreference::V4Only`]).
    ///
    /// # Errors
    /// Invalid scheme/credentials, resolution failure, or a guarded address.
    pub async fn check_url(&self, url: &Url, ip: IpPreference) -> Result<ResolvedTarget> {
        self.policy.check_url_basic(url)?;
        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| Error::InvalidInput(format!("URL has no host: {url}")))?;
        let port = target_port(url);
        let addrs = self.resolve(host, port, ip).await?;
        let target = ResolvedTarget {
            host: host.to_string(),
            addrs,
            port,
        };
        self.policy.check(&target)?;
        Ok(target)
    }

    /// Resolves `host`, preferring IPv4 when requested. Memoised.
    async fn resolve(&self, host: &str, port: u16, ip: IpPreference) -> Result<Vec<SocketAddr>> {
        if let Ok(literal) = host.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(literal, port)]);
        }

        if let Some(ips) = self.fixed.get(host) {
            let ips = if ip == IpPreference::V4Only {
                ips.iter()
                    .filter(|i| i.is_ipv4())
                    .copied()
                    .collect::<Vec<_>>()
            } else {
                ips.clone()
            };
            if ips.is_empty() {
                return Err(Error::Network(format!(
                    "host {host} resolved to no addresses"
                )));
            }
            return Ok(ips.into_iter().map(|a| SocketAddr::new(a, port)).collect());
        }

        let memo_key = format!("{ip:?}\u{1}{host}");
        if let Some((addrs, at)) = self
            .memo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&memo_key)
            && at.elapsed() < RESOLVE_MEMO_TTL
        {
            return Ok(addrs.clone());
        }

        let to_ip = |r: &hickory_resolver::proto::rr::Record| match r.data {
            hickory_resolver::proto::rr::RData::A(a) => Some(IpAddr::V4(a.0)),
            hickory_resolver::proto::rr::RData::AAAA(aaaa) => Some(IpAddr::V6(aaaa.0)),
            _ => None,
        };
        let lookup: std::result::Result<Vec<IpAddr>, _> = match ip {
            IpPreference::V4Only => self
                .resolver
                .lookup(host, RecordType::A)
                .await
                .map(|l| l.answers().iter().filter_map(&to_ip).collect()),
            IpPreference::Any => self
                .resolver
                .lookup_ip(host)
                .await
                .map(|l| l.as_lookup().answers().iter().filter_map(&to_ip).collect()),
        };
        let ips: Vec<IpAddr> =
            lookup.map_err(|e| Error::Network(format!("DNS for {host}: {e}")))?;
        if ips.is_empty() {
            return Err(Error::Network(format!(
                "host {host} resolved to no addresses"
            )));
        }
        if ip == IpPreference::V4Only && ips.iter().any(std::net::IpAddr::is_ipv6) {
            return Err(Error::Network(format!(
                "host {host} returned AAAA records under an IPv4-only policy"
            )));
        }
        let addrs = ips
            .into_iter()
            .map(|a| SocketAddr::new(a, port))
            .collect::<Vec<_>>();
        self.memo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(memo_key, (addrs.clone(), std::time::Instant::now()));
        Ok(addrs)
    }
}

/// The connection port for a URL (scheme default when not explicit).
#[must_use]
pub fn target_port(url: &Url) -> u16 {
    url.port_or_known_default().unwrap_or(443)
}

/// Shared alias used by the pipeline.
pub type SharedSafety = Arc<Safety>;

#[cfg(test)]
impl Safety {
    /// A guard with fixed DNS answers, for tests that must not touch the network.
    pub(crate) fn for_testing(
        plain_http: &[&str],
        private_ok: &[&str],
        fixed_dns: &[(&str, &[&str])],
    ) -> Self {
        let mut base = Safety::new(
            plain_http.iter().map(|s| (*s).to_string()).collect(),
            private_ok.iter().map(|s| (*s).to_string()).collect(),
        )
        .expect("test safety");
        for (host, ips) in fixed_dns {
            let ips = ips.iter().map(|i| i.parse().expect("test ip")).collect();
            base.fixed.insert((*host).to_string(), ips);
        }
        base
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::*;

    fn target(host: &str, ip: IpAddr) -> ResolvedTarget {
        ResolvedTarget {
            host: host.to_string(),
            addrs: vec![SocketAddr::new(ip, 443)],
            port: 443,
        }
    }

    fn policy(plain: &[&str], private: &[&str]) -> SafetyPolicy {
        SafetyPolicy::new(
            plain.iter().map(|s| (*s).to_string()).collect(),
            private.iter().map(|s| (*s).to_string()).collect(),
        )
    }

    #[test]
    fn private_ranges_are_guarded() {
        let p = policy(&[], &[]);
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.1",
            "169.254.3.4",
            "224.0.0.5",
            "0.0.0.0",
            "255.255.255.255",
            "100.64.0.1",
            "::1",
            "fe80::1",
            "fc00::1",
        ] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(
                p.check(&target("host.example", ip)).is_err(),
                "{ip} must be guarded"
            );
        }
    }

    #[test]
    fn public_addresses_pass() {
        let p = policy(&[], &[]);
        assert!(
            p.check(&target("host.example", "93.184.216.34".parse().unwrap()))
                .is_ok()
        );
        assert!(
            p.check(&target(
                "host.example",
                "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
            ))
            .is_ok()
        );
    }

    #[test]
    fn allow_list_grants_private() {
        let p = policy(&[], &["127.0.0.1"]);
        assert!(
            p.check(&target("127.0.0.1", "127.0.0.1".parse().unwrap()))
                .is_ok()
        );
        assert!(
            p.check(&target("10.0.0.5", "10.0.0.5".parse().unwrap()))
                .is_err()
        );
    }

    #[test]
    fn scheme_rules() {
        let p = policy(&["solver.lan"], &[]);
        let ok = Url::parse("http://solver.lan:8191/v1").unwrap();
        assert!(p.check_url_basic(&ok).is_ok());
        let bad = Url::parse("http://www.royalroad.com/").unwrap();
        assert!(p.check_url_basic(&bad).is_err());
        let ftp = Url::parse("ftp://example.com/x").unwrap();
        assert!(p.check_url_basic(&ftp).is_err());
        let creds = Url::parse("https://user:pw@example.com/").unwrap();
        assert!(p.check_url_basic(&creds).is_err());
    }
}
