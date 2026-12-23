// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! A usable clock for a computer that lost its time.
//!
//! PinkStarOS asks its name servers over TLS and insists on their
//! certificates, and it takes the time from a server that proves who it is.
//! Both need a clock that is roughly right: with a clock far in the past
//! (an empty clock battery, a firmware that was reset) every certificate
//! counts as "not valid yet", no name is resolved, and the time service
//! never finds its servers. Without a clock no names, without names no
//! clock.
//!
//! The way out is in the certificate of a name server itself. It carries
//! the moment from which it is valid, signed by a certificate authority.
//! When the certificate is genuine in every other respect (the chain leads
//! to an authority this system trusts, the name is the expected one, and
//! the server proves in the handshake that the key is its own), then that
//! moment has passed: the clock can be moved forward to it. From there the
//! name servers answer again and the time service fetches the real time.
//!
//! The clock is only ever moved forward, only when no name server is
//! acceptable with the clock as it is, and only to a moment an authority
//! has signed. Nobody can move it past the present with a forged
//! certificate, and an old genuine one moves it no further than its own
//! beginning.

use std::net::{IpAddr, SocketAddr};

pub mod probe;
pub mod system;

/// The port of DNS over TLS.
pub const DNS_OVER_TLS: u16 = 853;

/// A name server that takes queries over TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub address: SocketAddr,
    /// The name its certificate has to carry.
    pub name: String,
}

impl Server {
    /// From `ADDRESS#NAME`, the form systemd-resolved uses; the address may
    /// carry a port (`1.2.3.4:853`, `[2001:db8::1]:853`).
    pub fn parse(text: &str) -> Option<Server> {
        let (address, name) = text.split_once('#')?;
        if name.is_empty() {
            return None;
        }
        let address = address.parse::<SocketAddr>().ok().or_else(|| {
            Some(SocketAddr::new(
                address.parse::<IpAddr>().ok()?,
                DNS_OVER_TLS,
            ))
        })?;
        Some(Server {
            address,
            name: name.to_owned(),
        })
    }
}

/// What the certificate of a name server says about the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finding {
    /// It is valid at the time the clock shows.
    Valid,
    /// It is genuine, but only valid from this moment on (seconds since
    /// 1970), which the clock has not reached.
    NotYet(u64),
}

/// The moment to move the clock to, if it has to be moved: none while one
/// name server is acceptable as the clock is, otherwise just past the
/// latest beginning of a certificate, where every one of them is valid.
pub fn decide(now: u64, findings: &[Finding]) -> Option<u64> {
    if findings.contains(&Finding::Valid) {
        return None;
    }
    findings
        .iter()
        .filter_map(|finding| match finding {
            Finding::NotYet(from) if *from >= now => Some(from.saturating_add(1)),
            _ => None,
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_read_as_resolved_writes_it() {
        let a = Server::parse("85.121.53.68#1.dns.frankfurt.moritzlabs.de");
        assert_eq!(
            a.as_ref().map(|s| s.address.to_string()).as_deref(),
            Some("85.121.53.68:853")
        );
        assert_eq!(
            a.map(|s| s.name).as_deref(),
            Some("1.dns.frankfurt.moritzlabs.de")
        );
        let b = Server::parse("[2a06:a880:4:85c0::1]:8853#x.example");
        assert_eq!(
            b.map(|s| s.address.to_string()).as_deref(),
            Some("[2a06:a880:4:85c0::1]:8853")
        );
        assert_eq!(
            Server::parse("2a06:a880:4:85c0::1#x.example").map(|s| s.address.port()),
            Some(853)
        );
        // Without a name there is nothing to check a certificate against.
        assert_eq!(Server::parse("1.1.1.1"), None);
        assert_eq!(Server::parse("1.1.1.1#"), None);
        assert_eq!(Server::parse("nowhere#x.example"), None);
    }

    #[test]
    fn a_clock_that_one_server_accepts_stays() {
        assert_eq!(decide(1_000, &[]), None);
        assert_eq!(decide(1_000, &[Finding::Valid]), None);
        assert_eq!(
            decide(1_000, &[Finding::NotYet(5_000), Finding::Valid]),
            None
        );
    }

    #[test]
    fn a_clock_behind_every_certificate_moves_past_the_latest_beginning() {
        assert_eq!(decide(1_000, &[Finding::NotYet(5_000)]), Some(5_001));
        assert_eq!(
            decide(1_000, &[Finding::NotYet(5_000), Finding::NotYet(7_000)]),
            Some(7_001)
        );
    }

    #[test]
    fn the_clock_never_moves_back() {
        // A finding from before the clock was set by something else.
        assert_eq!(decide(9_000, &[Finding::NotYet(5_000)]), None);
        assert_eq!(
            decide(6_000, &[Finding::NotYet(5_000), Finding::NotYet(7_000)]),
            Some(7_001)
        );
    }
}
