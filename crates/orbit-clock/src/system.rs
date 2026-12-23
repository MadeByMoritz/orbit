// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The clock of this computer, its name servers and its time service.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use zbus::Connection;

use crate::{Server, DNS_OVER_TLS};

const RESOLVED: &str = "org.freedesktop.resolve1";
const RESOLVED_PATH: &str = "/org/freedesktop/resolve1";
const MANAGER: &str = "org.freedesktop.resolve1.Manager";

/// Whether the time service has set the clock: the kernel carries that
/// mark for chrony.
pub fn synchronised() -> bool {
    // SAFETY: `timex` is plain data that may be all zero; with no mode set
    // adjtimex changes nothing and only fills the structure it is handed.
    let (state, status) = unsafe {
        let mut timex: libc::timex = std::mem::zeroed();
        let state = libc::adjtimex(&mut timex);
        (state, timex.status)
    };
    state >= 0 && status & libc::STA_UNSYNC == 0
}

/// The clock, in seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Sets the clock to a moment in seconds since 1970.
pub fn set(to: u64) -> io::Result<()> {
    let moment = libc::timespec {
        tv_sec: libc::time_t::try_from(to).map_err(io::Error::other)?,
        tv_nsec: 0,
    };
    // SAFETY: the pointer is to a complete timespec that lives through the
    // call; clock_settime reads it and keeps nothing.
    if unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &moment) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// One entry of the property `DNSEx` of systemd-resolved: interface,
/// address family, address, port (0: the usual one), name for TLS.
type Entry = (i32, i32, Vec<u8>, u16, String);

fn server(entry: &Entry) -> Option<Server> {
    let (_, family, address, port, name) = entry;
    if name.is_empty() {
        return None;
    }
    let address = match (*family, address.len()) {
        (libc::AF_INET, 4) => IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(&address[..]).ok()?)),
        (libc::AF_INET6, 16) => {
            IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&address[..]).ok()?))
        }
        _ => return None,
    };
    let port = if *port == 0 { DNS_OVER_TLS } else { *port };
    Some(Server {
        address: SocketAddr::new(address, port),
        name: name.clone(),
    })
}

/// The name servers systemd-resolved asks over TLS with a certificate it
/// insists on. Empty when it does not insist (`DNSOverTLS` is not `yes`):
/// then names are resolved whatever the clock shows, and nothing has to be
/// done here.
pub fn strict_servers() -> zbus::Result<Vec<Server>> {
    zbus::block_on(async {
        let conn = Connection::system().await?;
        let manager = zbus::Proxy::new(&conn, RESOLVED, RESOLVED_PATH, MANAGER).await?;
        let mode: String = manager.get_property("DNSOverTLS").await?;
        if mode != "yes" {
            return Ok(Vec::new());
        }
        let entries: Vec<Entry> = manager.get_property("DNSEx").await?;
        Ok(entries.iter().filter_map(server).collect())
    })
}

/// After the clock was moved: systemd-resolved forgets which servers it
/// had given up on, and the time service starts again, which makes it look
/// up its servers at once instead of at its next attempt (up to an hour
/// away).
pub fn start_over() {
    let asked = zbus::block_on(async {
        let conn = Connection::system().await?;
        for method in ["ResetServerFeatures", "FlushCaches"] {
            conn.call_method(Some(RESOLVED), RESOLVED_PATH, Some(MANAGER), method, &())
                .await?;
        }
        zbus::Result::Ok(())
    });
    if let Err(e) = asked {
        tracing::warn!(error = %e, "systemd-resolved was not told");
    }
    match Command::new("/usr/bin/systemctl")
        .args(["--no-block", "try-restart", "chrony.service"])
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => tracing::warn!(%status, "the time service was not started again"),
        Err(e) => tracing::warn!(error = %e, "the time service was not started again"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_of_resolved_become_servers() {
        let v4 = (
            0,
            libc::AF_INET,
            vec![85, 121, 53, 68],
            0,
            "a.example".to_owned(),
        );
        assert_eq!(
            server(&v4).map(|s| s.address.to_string()).as_deref(),
            Some("85.121.53.68:853")
        );
        let mut six = vec![0u8; 16];
        six[0] = 0x2a;
        six[15] = 1;
        let v6 = (0, libc::AF_INET6, six, 8853, "b.example".to_owned());
        assert_eq!(
            server(&v6).map(|s| s.address.to_string()).as_deref(),
            Some("[2a00::1]:8853")
        );
        // No name: resolved does not check a certificate there either.
        let plain = (2, libc::AF_INET, vec![192, 168, 1, 1], 0, String::new());
        assert_eq!(server(&plain), None);
        let odd = (0, libc::AF_INET, vec![1, 2, 3], 0, "c.example".to_owned());
        assert_eq!(server(&odd), None);
    }
}
