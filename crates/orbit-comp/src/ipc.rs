// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! IPC server: line based JSON over a Unix socket (see docs/DESIGN.md).

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::OnceLock;

use orbit_ipc::{Action, Event, Request, Response};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use tracing::{debug, info, warn};

use crate::state::Comp;

/// Longest accepted request line.
const MAX_LINE: usize = 64 * 1024;
/// A client that does not read its events is dropped beyond this backlog.
const MAX_BACKLOG: usize = 1024 * 1024;

static SOCKET_PATH: OnceLock<String> = OnceLock::new();

/// The socket path, for the environment of started programs.
pub fn socket_path_string() -> Option<String> {
    SOCKET_PATH.get().cloned()
}

struct Conn {
    stream: UnixStream,
    input: Vec<u8>,
    output: Vec<u8>,
    subscribed: bool,
    /// Asked for the screens to stay on.
    awake: bool,
    /// Shows the desktop to others.
    presents: bool,
    /// Keys it holds down.
    keys: Vec<u32>,
    dead: bool,
}

impl Conn {
    fn flush(&mut self) {
        while !self.output.is_empty() {
            match self.stream.write(&self.output) {
                Ok(0) => {
                    self.dead = true;
                    return;
                }
                Ok(n) => {
                    self.output.drain(..n);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.dead = true;
                    return;
                }
            }
        }
        if self.output.len() > MAX_BACKLOG {
            debug!("dropping IPC client that does not read");
            self.dead = true;
        }
    }

    fn send<T: serde::Serialize>(&mut self, message: &T) {
        if let Ok(mut line) = serde_json::to_vec(message) {
            line.push(b'\n');
            self.output.extend_from_slice(&line);
            self.flush();
        }
    }
}

pub struct IpcServer {
    path: Option<PathBuf>,
    conns: HashMap<u64, Conn>,
    next_id: u64,
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn bind() -> Result<(PathBuf, UnixListener), String> {
    let path = orbit_ipc::socket_path().ok_or("XDG_RUNTIME_DIR is not set")?;
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(format!(
                "{} is in use by another compositor",
                path.display()
            ));
        }
        let _ = std::fs::remove_file(&path);
    }
    let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot make IPC socket non-blocking: {e}"))?;
    Ok((path, listener))
}

impl IpcServer {
    pub fn new(lh: &LoopHandle<'static, Comp>, greeter: bool) -> Self {
        let mut server = Self {
            path: None,
            conns: HashMap::new(),
            next_id: 1,
        };
        if greeter {
            return server;
        }
        let (path, listener) = match bind() {
            Ok(v) => v,
            Err(e) => {
                warn!("IPC disabled: {e}");
                return server;
            }
        };
        let inserted = lh.insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, comp| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => comp.ipc_accept(stream),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) => {
                            warn!("IPC accept failed: {e}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        );
        match inserted {
            Ok(_) => {
                info!(path = %path.display(), "IPC socket ready");
                let _ = SOCKET_PATH.set(path.to_string_lossy().into_owned());
                server.path = Some(path);
            }
            Err(e) => warn!("IPC disabled: {e}"),
        }
        server
    }

    /// A program keeps the screens on.
    pub fn keeps_awake(&self) -> bool {
        self.conns.values().any(|c| c.awake && !c.dead)
    }

    /// A program shows the desktop to others.
    pub fn presents(&self) -> bool {
        self.conns.values().any(|c| c.presents && !c.dead)
    }

    pub fn broadcast(&mut self, event: &Event) {
        for conn in self.conns.values_mut().filter(|c| c.subscribed && !c.dead) {
            conn.send(event);
        }
    }
}

impl Comp {
    fn ipc_accept(&mut self, stream: UnixStream) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let id = self.ipc.next_id;
        self.ipc.next_id += 1;
        self.ipc.conns.insert(
            id,
            Conn {
                stream: writer,
                input: Vec::new(),
                output: Vec::new(),
                subscribed: false,
                awake: false,
                presents: false,
                keys: Vec::new(),
                dead: false,
            },
        );
        // Edge triggered: the always-writable socket must not wake the loop.
        let inserted = self.lh.insert_source(
            Generic::new(stream, Interest::BOTH, Mode::Edge),
            move |readiness, stream, comp| {
                if readiness.readable {
                    comp.ipc_read(id, stream);
                }
                if let Some(conn) = comp.ipc.conns.get_mut(&id) {
                    if readiness.writable {
                        conn.flush();
                    }
                    if conn.dead {
                        let gone = comp.ipc.conns.remove(&id);
                        for code in gone.map(|c| c.keys).unwrap_or_default() {
                            let _ = comp.type_key(code, false);
                        }
                        comp.remove_virtuals(id);
                        comp.update_presenting();
                        return Ok(PostAction::Remove);
                    }
                    return Ok(PostAction::Continue);
                }
                Ok(PostAction::Remove)
            },
        );
        if inserted.is_err() {
            self.ipc.conns.remove(&id);
        }
    }

    fn ipc_read(&mut self, id: u64, stream: &UnixStream) {
        let mut reader = stream;
        let mut buf = [0u8; 4096];
        let mut lines = Vec::new();
        {
            let Some(conn) = self.ipc.conns.get_mut(&id) else {
                return;
            };
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => {
                        conn.dead = true;
                        break;
                    }
                    Ok(n) => conn.input.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => {
                        conn.dead = true;
                        break;
                    }
                }
            }
            while let Some(pos) = conn.input.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = conn.input.drain(..=pos).collect();
                lines.push(line);
            }
            if conn.input.len() > MAX_LINE {
                conn.dead = true;
            }
        }
        for line in lines {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<Request>(text) {
                Ok(request) => self.ipc_handle(id, request),
                Err(e) => Response::error(format!("invalid request: {e}")),
            };
            if let Some(conn) = self.ipc.conns.get_mut(&id) {
                conn.send(&response);
            }
        }
    }

    fn ipc_handle(&mut self, id: u64, request: Request) -> Response {
        match request {
            Request::State => match serde_json::to_value(self.state_data()) {
                Ok(v) => Response::ok(Some(v)),
                Err(e) => Response::error(e.to_string()),
            },
            Request::Outputs => match serde_json::to_value(self.head_infos()) {
                Ok(v) => Response::ok(Some(v)),
                Err(e) => Response::error(e.to_string()),
            },
            Request::Subscribe => {
                if let Some(conn) = self.ipc.conns.get_mut(&id) {
                    conn.subscribed = true;
                }
                Response::ok(None)
            }
            Request::Present { desktop } => {
                if let Some(conn) = self.ipc.conns.get_mut(&id) {
                    conn.awake = true;
                    conn.presents |= desktop;
                }
                self.activity();
                self.update_presenting();
                Response::ok(None)
            }
            Request::VirtualOutput {
                label,
                width,
                height,
            } => match self.add_virtual(id, &label, (width, height)) {
                Ok(name) => Response::ok(Some(serde_json::Value::String(name))),
                Err(e) => Response::error(e),
            },
            Request::Action { action } => match action.parse::<Action>() {
                Ok(action) => match self.run_action(&action) {
                    Ok(()) => Response::ok(None),
                    Err(e) => Response::error(e),
                },
                Err(e) => Response::error(e.to_string()),
            },
            Request::Screenshot {
                path,
                output,
                presented,
            } => {
                let output = match output {
                    Some(name) => self
                        .output_by_name(&name)
                        .or_else(|| self.mirror_output(&name)),
                    None => self.current_output(),
                };
                let Some(output) = output else {
                    return Response::error("no such output");
                };
                match crate::backend::screenshot(
                    self,
                    &output,
                    std::path::Path::new(&path),
                    presented,
                ) {
                    Ok(()) => Response::ok(Some(serde_json::Value::String(path))),
                    Err(e) => Response::error(e),
                }
            }
            Request::Key { code, pressed } => match self.type_key(code, pressed) {
                Ok(()) => {
                    if let Some(conn) = self.ipc.conns.get_mut(&id) {
                        conn.keys.retain(|k| *k != code);
                        if pressed {
                            conn.keys.push(code);
                        }
                    }
                    Response::ok(None)
                }
                Err(e) => Response::error(e),
            },
            Request::Type { text } => match self.type_text(&text) {
                Ok(()) => Response::ok(None),
                Err(e) => Response::error(e),
            },
            Request::InjectKey { combo } => match self.inject_combo(&combo) {
                Ok(()) => Response::ok(None),
                Err(e) => Response::error(e),
            },
            Request::InjectPointer {
                x,
                y,
                button,
                scroll,
            } => match self.inject_pointer(x, y, button.as_deref(), scroll) {
                Ok(()) => Response::ok(None),
                Err(e) => Response::error(e),
            },
            Request::InjectHotplug { name } => {
                match crate::backend::headless::hotplug(self, &name) {
                    Ok(()) => Response::ok(None),
                    Err(e) => Response::error(e),
                }
            }
            Request::Perf { reset } => {
                match serde_json::to_value(self.frame_stats.reports(reset)) {
                    Ok(v) => Response::ok(Some(v)),
                    Err(e) => Response::error(e.to_string()),
                }
            }
            Request::BenchDrag {
                window,
                resize,
                dx,
                dy,
                ms,
            } => match self.bench_drag(window, resize, (dx, dy), ms) {
                Ok(()) => Response::ok(None),
                Err(e) => Response::error(e),
            },
            Request::Reload => {
                self.reload_config();
                Response::ok(None)
            }
            Request::Quit => {
                self.signal.stop();
                Response::ok(None)
            }
        }
    }
}
