// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Small secrets bound to this computer and account by systemd-creds. Any
//! process of the account can open them, so only what the user released from
//! the password belongs here. Never a master password or second factor.
use crate::vault::{Error, Result};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

const LIMIT: u64 = 65536;
/// Seconds. The service must not hang with it.
const PATIENCE: &str = "20";

fn run(name: &str, mode: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(Error::Invalid);
    }
    let mut child = Command::new("/usr/bin/timeout")
        .args([PATIENCE, "/usr/bin/systemd-creds", mode, "--user"])
        .args([&format!("--name=kryorbit-{name}"), "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Seal)?;
    let mut input = child.stdin.take().ok_or(Error::Seal)?;
    let mut stdout = child.stdout.take().ok_or(Error::Seal)?;
    let mut out = Zeroizing::new(Vec::with_capacity(LIMIT as usize));
    // It reads everything before it writes, so one after the other is fine.
    let mut ok = input.write_all(data).is_ok();
    drop(input);
    ok &= stdout.by_ref().take(LIMIT).read_to_end(&mut out).is_ok();
    drop(stdout);
    if !child.wait()?.success() || !ok || out.is_empty() || out.len() as u64 == LIMIT {
        return Err(Error::Seal);
    }
    Ok(out)
}
pub fn seal(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    run(name, "encrypt", data).map(|v| v.to_vec())
}
pub fn open(name: &str, data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    run(name, "decrypt", data)
}
