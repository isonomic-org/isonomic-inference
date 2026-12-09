// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Starting and stopping the worker process.
//!
//! A worker is started with an environment built from scratch, in its own
//! process group, with a guardian that kills the group if this process dies.

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};

/// A worker process that has just been started.
pub(crate) struct Spawned {
    pub child: Child,
    pub pid: u32,
    pub guardian: Guardian,
}

/// Whether this platform has the guardian and the process groups a worker
/// needs: Unix (Linux and macOS) only. Elsewhere no worker is started.
pub(crate) const GUARDIAN_SUPPORTED: bool = cfg!(unix);

/// Start `binary` with exactly `env` as its environment. Nothing is inherited
/// from this process. The worker leads its own process group so teardown can
/// signal the whole tree.
pub(crate) fn spawn_worker(
    binary: &Path,
    args: &[OsString],
    env: &[(String, String)],
) -> std::io::Result<Spawned> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn()?;
    let pid = child.id().unwrap_or(0);
    if pid == 0 {
        return Err(std::io::Error::other("worker exited before it had a pid"));
    }
    match Guardian::watch(pid) {
        Ok(guardian) => Ok(Spawned {
            child,
            pid,
            guardian,
        }),
        Err(err) => {
            // No guardian means the worker could outlive us: refuse to run it.
            // The worker is not reaped yet, so its group id is still ours.
            kill_group_now(pid);
            Err(err)
        }
    }
}

/// Makes the worker die with its parent.
///
/// A small `/bin/sh` process holds the read end of a pipe whose only write
/// end lives in this process. If this process dies for any reason, including
/// SIGKILL, the pipe closes and the guardian kills the worker's process
/// group. The guardian is itself a member of that group, which keeps the
/// group id reserved for as long as the guardian lives, so signalling the
/// group can never hit an unrelated process. It ignores SIGTERM so that it
/// survives a graceful stop of the group and keeps that guarantee until the
/// worker is gone.
pub(crate) struct Guardian {
    #[cfg(unix)]
    child: Child,
    #[cfg(unix)]
    _alive: std::io::PipeWriter,
}

#[cfg(unix)]
// `kill -s KILL -- -<pgid>` is the POSIX spelling. Shorter forms are not
// portable: dash rejects `kill -KILL -- -<pgid>`.
const GUARDIAN_SCRIPT: &str = "trap '' TERM INT HUP; read ignored; kill -s KILL -- \"-$1\"";

impl Guardian {
    #[cfg(unix)]
    fn watch(pgid: u32) -> std::io::Result<Self> {
        let (reader, writer) = std::io::pipe()?;
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(GUARDIAN_SCRIPT)
            .arg("isonomic-worker-guardian")
            .arg(pgid.to_string())
            .env_clear()
            .stdin(Stdio::from(reader))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(pgid as i32);
        let child = cmd.spawn()?;
        Ok(Self {
            child,
            _alive: writer,
        })
    }

    /// There is no guardian here; [`GUARDIAN_SUPPORTED`] keeps a worker
    /// from being started, and this refuses one that got this far.
    #[cfg(not(unix))]
    fn watch(_pgid: u32) -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no guardian on this platform",
        ))
    }

    /// Whether the guardian is still running, which also means the worker's
    /// process group id is still reserved.
    pub(crate) fn is_alive(&mut self) -> bool {
        #[cfg(unix)]
        {
            matches!(self.child.try_wait(), Ok(None))
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

/// Kill whatever is left of the worker's process group once its leader has
/// exited. Only done while the guardian is alive, because only then is the
/// group id guaranteed to still be ours.
pub(crate) fn reap_group(guardian: &mut Guardian, pgid: u32) {
    if guardian.is_alive() {
        kill_group_now(pgid);
    }
}

#[cfg(unix)]
fn signal_group(pgid: u32, signal: libc::c_int) {
    if pgid != 0 {
        // SAFETY: kill(2) has no memory-safety preconditions. A negative pid
        // addresses the process group; zero is excluded above because it
        // would address our own group.
        unsafe {
            libc::kill(-(pgid as libc::pid_t), signal);
        }
    }
}

/// SIGKILL the whole process group.
pub(crate) fn kill_group_now(pgid: u32) {
    #[cfg(unix)]
    signal_group(pgid, libc::SIGKILL);
    #[cfg(not(unix))]
    let _ = pgid;
}

/// Ask the whole process group to stop (SIGTERM).
pub(crate) fn stop_group(pgid: u32) {
    #[cfg(unix)]
    signal_group(pgid, libc::SIGTERM);
    #[cfg(not(unix))]
    let _ = pgid;
}

/// The address a launch listens on: always loopback. With no port given, the
/// operating system picks a free one.
pub(crate) fn alloc_loopback_addr(port: Option<u16>) -> std::io::Result<SocketAddr> {
    let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    match port {
        Some(p) => Ok(SocketAddr::new(ip, p)),
        None => {
            // Bind port 0, record what the OS gave us. Another process can
            // take the port before the worker binds it; the worker then
            // exits, and the start is retried on a new port
            // (`retry_on_taken_port`).
            let listener = std::net::TcpListener::bind((ip, 0))?;
            let addr = listener.local_addr()?;
            drop(listener);
            Ok(addr)
        }
    }
}

/// Whether another process listens on `addr`: a connection to it is
/// accepted. Asked once this launch's worker is gone and reaped, so the
/// worker is not the listener. Binding the port would not tell: on Linux
/// the worker's own closed connections (the health probes it answered)
/// can keep a bind refused for a minute after it exits. A holder that has
/// bound the port but does not listen is not seen, which only means the
/// start fails as it would have without the check.
///
/// The worker is not the listener as long as it did not hand its socket to
/// a process of its own that outlives it; the model server does not. The
/// call blocks the caller for at most a second, when a holder's queue of
/// connections is full; a connection on loopback is otherwise accepted or
/// refused at once.
pub(crate) fn port_taken(addr: SocketAddr) -> bool {
    // A bound on one call to the operating system, not a policy wait.
    match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
        // A connection to itself (the source port picked equal to the
        // destination) means nothing listens there.
        Ok(stream) => stream.local_addr().ok() != stream.peer_addr().ok(),
        Err(_) => false,
    }
}

/// A fresh random secret: 32 bytes from the operating system, as hex.
pub(crate) fn new_secret() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listener on a loopback port of its own, bound without
    /// SO_REUSEADDR, as a worker's server may be.
    #[cfg(unix)]
    fn listener_without_reuse() -> (libc::c_int, SocketAddr) {
        // SAFETY: plain socket calls on a socket this test owns, with a
        // zeroed address of the right size.
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            assert!(fd >= 0);
            let mut sin: libc::sockaddr_in = std::mem::zeroed();
            #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
            {
                sin.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
            }
            sin.sin_family = libc::AF_INET as libc::sa_family_t;
            sin.sin_addr.s_addr = u32::from(Ipv4Addr::LOCALHOST).to_be();
            let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
            let sa = &mut sin as *mut libc::sockaddr_in as *mut libc::sockaddr;
            assert_eq!(libc::bind(fd, sa, len), 0);
            assert_eq!(libc::listen(fd, 4), 0);
            let mut got = len;
            assert_eq!(libc::getsockname(fd, sa, &mut got), 0);
            let port = u16::from_be(sin.sin_port);
            (fd, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_port_counts_as_taken_only_while_something_listens_on_it() {
        use std::io::Read;
        let (fd, addr) = listener_without_reuse();
        assert!(port_taken(addr), "a listener holds it");
        // SAFETY: accept and close the check's own connection.
        unsafe {
            let probe = libc::accept(fd, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(probe >= 0);
            libc::close(probe);
        }

        // The server answers one connection and closes it first, as a
        // worker does with a health probe, then exits. Its side of the
        // connection lingers, which can keep a bind of the port refused.
        let mut client = std::net::TcpStream::connect(addr).unwrap();
        // SAFETY: accept and close on sockets this test owns.
        unsafe {
            let conn = libc::accept(fd, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(conn >= 0);
            libc::close(conn);
        }
        let mut buf = [0u8; 1];
        assert_eq!(client.read(&mut buf).unwrap(), 0);
        drop(client);
        // SAFETY: closing the listener this test owns.
        unsafe {
            libc::close(fd);
        }
        assert!(!port_taken(addr), "nothing listens any more");
    }

    #[test]
    fn an_unspecified_port_is_a_free_loopback_port() {
        let addr = alloc_loopback_addr(None).unwrap();
        assert!(addr.ip().is_loopback());
        assert_ne!(addr.port(), 0);
        let fixed = alloc_loopback_addr(Some(4242)).unwrap();
        assert!(fixed.ip().is_loopback());
        assert_eq!(fixed.port(), 4242);
    }

    #[test]
    fn secrets_are_long_hex_and_never_repeat() {
        let a = new_secret().unwrap();
        let b = new_secret().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
