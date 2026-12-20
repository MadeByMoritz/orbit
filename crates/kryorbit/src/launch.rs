// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Opt-in delivery. One inherited socket, no secret in argv, env or stdin.
use crate::vault::{Error, Result};
use orbit_auth::Secret;
use ring::digest;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::{fs::MetadataExt, net::UnixStream, process::CommandExt};
use std::{
    fs::File,
    path::Path,
    process::{Command, Stdio},
};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Program {
    pub path: String,
    fingerprint: Vec<u8>,
}
impl Program {
    pub fn inspect(path: &str) -> Result<(Self, File)> {
        if !Path::new(path).is_absolute() || path.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        let path = Path::new(path).canonicalize()?;
        if !(path.starts_with("/usr/bin")
            || path.starts_with("/opt")
            || path.starts_with("/usr/lib"))
            || !path.is_file()
        {
            return Err(Error::Invalid);
        }
        let mut file = File::open(&path)?;
        let m = file.metadata()?;
        if m.uid() != 0 || m.mode() & 0o6022 != 0 || m.mode() & 0o111 == 0 || !m.is_file() {
            return Err(Error::Invalid);
        }
        let mut magic = [0; 4];
        file.read_exact(&mut magic)?;
        if &magic != b"\x7fELF" {
            return Err(Error::Invalid);
        }
        let mut h = digest::Context::new(&digest::SHA256);
        h.update(&magic);
        let mut buf = [0; 65536];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok((
            Self {
                path: path.to_str().ok_or(Error::Invalid)?.into(),
                fingerprint: h.finish().as_ref().to_vec(),
            },
            file,
        ))
    }
    pub fn launch(&self, value: Option<&Secret>) -> Result<()> {
        let (seen, file) = Self::inspect(&self.path)?;
        if &seen != self {
            return Err(Error::Changed);
        }
        let mut command = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
        command
            .arg0(&self.path)
            .env_remove("KRYORBIT_FD")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (mut writer, reader) = UnixStream::pair()?;
        if let Some(secret) = value {
            let fd = reader.as_raw_fd();
            if fd < 3 {
                return Err(Error::Storage);
            }
            writer.write_all(secret.expose())?;
            command.env("KRYORBIT_FD", fd.to_string());
            // SAFETY: the live endpoint is held until spawn returns. Only an
            // async-signal-safe fcntl runs in the child, never in the parent.
            unsafe {
                command.pre_exec(move || {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        drop(writer);
        let mut child = command.spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn executable_binding() {
        assert!(Program::inspect("true").is_err());
        assert!(Program::inspect("/etc/passwd").is_err());
        let (mut p, _) = Program::inspect("/usr/bin/true").unwrap();
        p.launch(None).unwrap();
        p.launch(Some(&Secret::from("fixture"))).unwrap();
        p.fingerprint.clear();
        assert_eq!(p.launch(None), Err(Error::Changed));
    }
}
