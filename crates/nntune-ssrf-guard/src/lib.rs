//! The predicate rejects every non-public destination: v4 loopback,
//! link-local (incl. the cloud metadata endpoint), private, carrier-grade
//! NAT, multicast, broadcast, documentation, `0.0.0.0/8`, IETF protocol
//! assignments, deprecated 6to4 relay, benchmarking and reserved space.
//! IPv6 is limited to native global unicast, excluding transition and
//! special-use addresses such as 6to4, Teredo and documentation ranges.
//! Resolve-ALL callers reject when any answer is forbidden. IP literals
//! are checked directly without DNS.

use std::net::{IpAddr, Ipv4Addr};

pub fn v4_is_forbidden(o: &[u8; 4]) -> bool {
    let v4 = Ipv4Addr::from(*o);
    v4.is_loopback()
        || v4.is_multicast()
        || v4.is_link_local()
        || v4.is_private()
        || v4.is_broadcast()
        || v4.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xC0) == 64)
        || matches!(o[..3], [192, 0, 0] | [192, 88, 99])
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || o[0] >= 240
}

/// True when `ip` must never be dialed/fetched (see module docs).
pub fn ip_is_forbidden(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_is_forbidden(&v4.octets()),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xE000) != 0x2000
                || s[0] == 0x2002
                || (s[0] == 0x2001 && s[1] < 0x0200)
                || (s[0] == 0x2001 && s[1] == 0x0DB8)
                || (s[0] == 0x3FFF && (s[1] & 0xF000) == 0)
        }
    }
}

/// Forbidden destinations, one per required family. Every entry parses as
/// an `IpAddr` and is forbidden by [`ip_is_forbidden`]. Payloads are
/// public-looking on purpose: a translator embedding a public address is
/// still blocked.
pub const FORBIDDEN_VECTORS: &[&str] = &[
    "::ffff:93.184.216.34",
    "2002:a00:1::1",
    "2001:db8::1",
    "2001:0:4136:e378:8000:63bf:3fff:fdd2",
    "64:ff9b::5db8:d822",
];

/// Public-address controls. Every entry parses as an `IpAddr` and is NOT
/// forbidden by [`ip_is_forbidden`]: a guard that blocks these is broken.
pub const PUBLIC_CONTROL_VECTORS: &[&str] = &["93.184.216.34", "2606:4700:4700::1111"];

pub fn forbidden_addrs() -> Vec<IpAddr> {
    FORBIDDEN_VECTORS
        .iter()
        .map(|s| s.parse().expect("forbidden vector must parse"))
        .collect()
}

pub fn public_addrs() -> Vec<IpAddr> {
    PUBLIC_CONTROL_VECTORS
        .iter()
        .map(|s| s.parse().expect("public control must parse"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_vectors_have_the_promised_verdicts() {
        for raw in FORBIDDEN_VECTORS {
            let ip: IpAddr = raw.parse().expect("forbidden vector must parse");
            assert!(ip_is_forbidden(&ip), "must be forbidden: {raw}");
        }
        for raw in PUBLIC_CONTROL_VECTORS {
            let ip: IpAddr = raw.parse().expect("public control must parse");
            assert!(!ip_is_forbidden(&ip), "must NOT be blocked: {raw}");
        }
    }

    #[test]
    fn shared_table_covers_every_required_family() {
        let table = FORBIDDEN_VECTORS.join(" ");
        for family in ["::ffff:", "2002:", "2001:db8::", "2001:0:", "64:ff9b::"] {
            assert!(
                table.contains(family),
                "shared table must cover family {family}"
            );
        }
        assert!(!PUBLIC_CONTROL_VECTORS.is_empty());
    }
}
