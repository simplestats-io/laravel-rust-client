//! The visitor's IP address and the `blocked_ips` check, as laravel-client `CheckTracking`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicI64, Ordering};

use laravel::http::HeaderMap;

/// Checked in this order when the connection's address is not public (a proxy or load balancer
/// in front of the app); the first public address wins.
const PROXY_HEADERS: [&str; 4] = ["cf-connecting-ip", "true-client-ip", "x-forwarded-for", "x-real-ip"];

/// The first public address of the connection and the proxy headers, else the connection's.
pub(crate) fn resolve(peer: IpAddr, headers: &HeaderMap) -> String {
    let peer = peer.to_canonical();

    if is_public(peer) {
        return peer.to_string();
    }

    PROXY_HEADERS
        .iter()
        .filter_map(|name| headers.get(*name).and_then(|value| value.to_str().ok()))
        .flat_map(|value| value.split(','))
        .filter_map(|candidate| parse(candidate.trim()))
        .find(|candidate| is_public(*candidate))
        .unwrap_or(peer)
        .to_string()
}

const PROXY_WARNING_INTERVAL: i64 = 3600;

static LAST_PROXY_WARNING: AtomicI64 = AtomicI64::new(i64::MIN);

/// A visitor with a private address in production almost always means a reverse proxy or load
/// balancer the framework does not trust: it strips `X-Forwarded-For` then, so every visitor gets
/// the proxy's address. Reading that header ourselves would let any client spoof its address, so
/// the fix is the app's `trust_proxies`. Warns at most once an hour per process.
pub(crate) fn warn_about_private_ip(ip: &str) {
    if parse(ip).is_none_or(is_public) || !laravel::config().app.env.is_production() {
        return;
    }

    if claim_warning(&LAST_PROXY_WARNING, laravel::now().timestamp().as_second()) {
        tracing::warn!(
            "[simplestats] Tracked a visitor with the private IP address {ip}. Your app runs behind a reverse proxy or load balancer that Laravel Rust does not trust, so every visitor gets the proxy's address (visitors collapse into one, countries are wrong). Trust it in src/app.rs: .with_middleware(|middleware, _| {{ middleware.trust_proxies([\"10.0.0.0/8\"]); }}), see \"Trust your reverse proxy\" in the SimpleStats README."
        );
    }
}

fn claim_warning(last: &AtomicI64, now: i64) -> bool {
    let previous = last.load(Ordering::Relaxed);

    if previous != i64::MIN && now - previous < PROXY_WARNING_INTERVAL {
        return false;
    }

    last.compare_exchange(previous, now, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

fn parse(candidate: &str) -> Option<IpAddr> {
    candidate.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// PHP's `FILTER_FLAG_NO_PRIV_RANGE | FILTER_FLAG_NO_RES_RANGE`, which the other clients use.
/// Documentation ranges (`198.51.100.0/24`, ...) count as public there, so they do here.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();

    !(first == 10
        || (first == 172 && (16..=31).contains(&second))
        || (first == 192 && second == 168)
        || first == 0
        || first == 127
        || (first == 169 && second == 254)
        || first >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let first = segments[0];

    !(ip.is_unspecified()
        || ip.is_loopback()
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80
        || ip.to_ipv4_mapped().is_some()
        // NAT64 (64:ff9b::/96), reserved in PHP's filter as well.
        || segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0])
}

/// Whether `ip` equals a listed address or lies in a listed CIDR range (IPv4 and IPv6).
pub(crate) fn is_blocked(ip: &str, blocked: &[String]) -> bool {
    let parsed = parse(ip);

    blocked.iter().any(|entry| match entry.split_once('/') {
        Some((subnet, bits)) => parsed.is_some_and(|ip| in_range(ip, subnet, bits)),
        // Compared parsed, so `2001:DB8::1` blocks `2001:db8::1`.
        None => match (parse(entry.trim()), parsed) {
            (Some(entry), Some(ip)) => entry == ip,
            _ => entry == ip,
        },
    })
}

fn in_range(ip: IpAddr, subnet: &str, bits: &str) -> bool {
    let (Some(subnet), Ok(bits)) = (parse(subnet), bits.parse::<u32>()) else {
        return false;
    };

    match (ip, subnet) {
        (IpAddr::V4(ip), IpAddr::V4(subnet)) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            u32::from(ip) & mask == u32::from(subnet) & mask
        }
        (IpAddr::V6(ip), IpAddr::V6(subnet)) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            u128::from(ip) & mask == u128::from(subnet) & mask
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use laravel::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.parse().unwrap(), HeaderValue::from_static(value)))
            .collect()
    }

    fn private() -> IpAddr {
        "10.0.0.1".parse().unwrap()
    }

    #[test]
    fn uses_a_public_peer_address_directly() {
        let resolved = resolve(
            "198.51.100.75".parse().unwrap(),
            &headers(&[("x-forwarded-for", "203.0.113.1")]),
        );

        assert_eq!(resolved, "198.51.100.75");
    }

    #[test]
    fn resolves_each_proxy_header_behind_a_private_peer() {
        for header in PROXY_HEADERS {
            assert_eq!(
                resolve(private(), &headers(&[(header, "203.0.113.50")])),
                "203.0.113.50",
                "{header}"
            );
        }
    }

    #[test]
    fn prioritizes_cf_connecting_ip() {
        let resolved = resolve(
            private(),
            &headers(&[
                ("x-forwarded-for", "203.0.113.1"),
                ("x-real-ip", "203.0.113.2"),
                ("cf-connecting-ip", "203.0.113.3"),
            ]),
        );

        assert_eq!(resolved, "203.0.113.3");
    }

    #[test]
    fn finds_the_first_public_address_in_a_chain_and_skips_invalid_values() {
        let resolved = resolve(
            private(),
            &headers(&[
                ("cf-connecting-ip", "not-an-ip"),
                ("x-forwarded-for", "192.168.1.1, 203.0.113.9, 203.0.113.10"),
            ]),
        );

        assert_eq!(resolved, "203.0.113.9");
    }

    #[test]
    fn normalizes_ipv6_mapped_addresses() {
        assert_eq!(
            resolve("::ffff:203.0.113.5".parse().unwrap(), &HeaderMap::new()),
            "203.0.113.5"
        );
        assert_eq!(
            resolve(
                "::ffff:172.17.0.1".parse().unwrap(),
                &headers(&[("x-real-ip", "::ffff:203.0.113.6")])
            ),
            "203.0.113.6"
        );
    }

    #[test]
    fn falls_back_to_the_peer_when_every_header_is_private() {
        let resolved = resolve(private(), &headers(&[("x-forwarded-for", "192.168.0.1, 127.0.0.1")]));

        assert_eq!(resolved, "10.0.0.1");
    }

    #[test]
    fn warns_about_private_addresses_at_most_once_an_hour() {
        let last = AtomicI64::new(i64::MIN);

        assert!(claim_warning(&last, 1_000));
        assert!(!claim_warning(&last, 1_001));
        assert!(!claim_warning(&last, 4_599));
        assert!(claim_warning(&last, 4_600));
        assert!(!claim_warning(&last, 4_601));
    }

    #[test]
    fn treats_nat64_addresses_as_not_public() {
        assert!(!is_public("64:ff9b::cb00:7101".parse().unwrap()));
        assert!(is_public("64:ff9c::1".parse().unwrap()));
        assert!(is_public("2001:4860:4860::8888".parse().unwrap()));
    }

    #[test]
    fn blocks_addresses_and_cidr_ranges() {
        let blocked = vec![
            "192.0.2.1".to_owned(),
            "10.0.0.0/8".to_owned(),
            "2001:db8::/32".to_owned(),
            "bogus/xx".to_owned(),
        ];

        assert!(is_blocked("192.0.2.1", &blocked));
        assert!(is_blocked("10.20.30.40", &blocked));
        assert!(is_blocked("2001:db8::1", &blocked));
        assert!(!is_blocked("192.0.2.2", &blocked));
        assert!(!is_blocked("11.0.0.1", &blocked));
        assert!(is_blocked("1.2.3.4", &["0.0.0.0/0".to_owned()]));
    }

    #[test]
    fn compares_listed_addresses_parsed() {
        let blocked = vec![
            "2001:DB8::1".to_owned(),
            "2001:0db8:0:0:0:0:0:2".to_owned(),
            "::ffff:192.0.2.9".to_owned(),
        ];

        assert!(is_blocked("2001:db8::1", &blocked));
        assert!(is_blocked("2001:db8::2", &blocked));
        assert!(is_blocked("192.0.2.9", &blocked));
        assert!(!is_blocked("2001:db8::3", &blocked));
    }
}
