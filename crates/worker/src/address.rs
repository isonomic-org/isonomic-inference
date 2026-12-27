// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a worker listens: a loopback port, or a Unix socket in a folder
//! only this user can open.
//!
//! A worker that takes a secret listens on a loopback port: any local
//! program can connect, but only the holder of the secret is served. A
//! server with no secret option is to be put on a socket in a private
//! folder instead (the spec says so; nothing picks it by itself), so the
//! folder's permissions keep other users out.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::process;

/// The longest socket path, in bytes. The system limit is 104 on macOS and
/// 108 on Linux, counting the closing zero.
pub const MAX_SOCKET_PATH: usize = 100;

/// Where a running worker can be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerAddress {
    /// A port on the loopback address.
    Tcp(SocketAddr),
    /// A Unix socket.
    Unix(PathBuf),
}

impl WorkerAddress {
    /// The port address, for a worker on one.
    pub fn tcp(&self) -> Option<SocketAddr> {
        match self {
            WorkerAddress::Tcp(addr) => Some(*addr),
            WorkerAddress::Unix(_) => None,
        }
    }

    /// The socket's path, for a worker on one.
    pub fn socket_path(&self) -> Option<&Path> {
        match self {
            WorkerAddress::Tcp(_) => None,
            WorkerAddress::Unix(path) => Some(path),
        }
    }

    /// The `Host` header for a request: the port address, or `localhost`
    /// over a socket, which has no host name.
    pub fn host(&self) -> String {
        match self {
            WorkerAddress::Tcp(addr) => addr.to_string(),
            WorkerAddress::Unix(_) => "localhost".to_string(),
        }
    }
}

impl fmt::Display for WorkerAddress {
    /// `127.0.0.1:port`, or `unix:<path>` as servers write it on their
    /// command lines.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkerAddress::Tcp(addr) => write!(f, "{addr}"),
            WorkerAddress::Unix(path) => write!(f, "unix:{}", path.display()),
        }
    }
}

/// How a worker is to listen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ListenOn {
    /// A free loopback port chosen at every launch.
    #[default]
    Loopback,
    /// A socket with a fresh name at every launch, in this folder. The
    /// folder (and any missing folder above it) is made if missing, open to
    /// this user only; it must belong to this user and be closed to
    /// everyone else, or the worker is not started. The socket keeps out
    /// other users, not other programs of the same user, which can read
    /// this user's files and memory anyway.
    UnixSocket { dir: PathBuf },
}

/// The address for one launch.
pub(crate) fn for_launch(
    listen: &ListenOn,
    port: Option<u16>,
    name: &str,
) -> std::io::Result<WorkerAddress> {
    match listen {
        ListenOn::Loopback => process::alloc_loopback_addr(port).map(WorkerAddress::Tcp),
        ListenOn::UnixSocket { dir } => socket_in(dir, name).map(WorkerAddress::Unix),
    }
}

/// A new socket path in `dir`, which is made private first. The path is
/// built on the folder as checked, links resolved, so a link changed later
/// cannot move it.
fn socket_in(dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    let dir = private_dir(dir)?;
    let stem: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(24)
        .collect();
    let tag = &process::new_secret()?[..12];
    let path = dir.join(format!("{stem}-{tag}.sock"));
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "socket path {} is longer than {MAX_SOCKET_PATH} bytes",
                path.display()
            ),
        ));
    }
    Ok(path)
}

/// Make `dir` if missing, open to this user only, and check that it is a
/// real folder (not a link) that this user owns and no one else can enter.
/// Returns the folder with links resolved. Permission bits are read, not
/// access lists, which this crate never sets.
#[cfg(unix)]
fn private_dir(dir: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    let refuse = |why: &str| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("socket folder {}: {why}", dir.display()),
        ))
    };
    if !meta.file_type().is_dir() {
        return refuse("not a folder");
    }
    if meta.uid() != me {
        return refuse("belongs to another user");
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return refuse("others can open it");
    }
    // Whoever can rename a folder above could swap this one: its owner, and
    // anyone who may write in it unless the sticky bit stops them renaming
    // what is not theirs. So every folder above, as it really is (links
    // resolved, from the root), must be this user's or root's, and closed
    // to others' writes or sticky.
    let real = std::fs::canonicalize(dir)?;
    for above in real.ancestors().skip(1) {
        let meta = std::fs::metadata(above)?;
        let mode = meta.permissions().mode();
        let owner_ok = meta.uid() == me || meta.uid() == 0;
        if !owner_ok || (mode & 0o022 != 0 && mode & 0o1000 == 0) {
            // Group write counts too: a group may hold other users (on
            // macOS every user is in `staff`), and which it holds cannot be
            // told reliably here.
            return refuse(&format!(
                "{} above it can be changed by others; use a folder under one that only this user can change",
                above.display()
            ));
        }
    }
    Ok(real)
}

#[cfg(not(unix))]
fn private_dir(_dir: &Path) -> std::io::Result<PathBuf> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Unix sockets need a Unix system",
    ))
}

/// Remove a launch's socket file once its worker is gone. A worker on a
/// port has none; a file already gone is fine.
pub(crate) fn remove_socket(address: &WorkerAddress) {
    if let Some(path) = address.socket_path() {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_socket_gets_a_fresh_name_in_a_private_folder() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sockets");
        let listen = ListenOn::UnixSocket { dir: dir.clone() };
        let one = for_launch(&listen, None, "audio cpp").unwrap();
        let two = for_launch(&listen, None, "audio cpp").unwrap();
        assert_ne!(one, two);
        let path = one.socket_path().unwrap();
        let real = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(path.parent(), Some(real.as_path()));
        assert!(path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("audio-cpp-"));
        assert!(one.to_string().starts_with("unix:"));
        assert_eq!(one.host(), "localhost");
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn an_open_folder_a_link_or_a_long_path_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let open = root.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(socket_in(&open, "w").is_err());

        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(socket_in(&link, "w").is_err());

        let shared = root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        let inside = shared.join("inner");
        assert!(
            socket_in(&inside, "w").is_err(),
            "a folder others can change is above"
        );

        // A link above that leads into the shared folder is followed.
        let via = root.path().join("via");
        std::os::unix::fs::symlink(&shared, &via).unwrap();
        assert!(socket_in(&via.join("inner2"), "w").is_err());

        let deep = real.join("d".repeat(MAX_SOCKET_PATH));
        assert!(socket_in(&deep, "w").is_err());
    }

    #[test]
    fn missing_folders_above_are_made_too() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("a").join("b");
        assert!(socket_in(&dir, "w").is_ok());
        assert!(dir.is_dir());
    }

    #[test]
    fn loopback_is_a_port() {
        let address = for_launch(&ListenOn::Loopback, None, "w").unwrap();
        assert!(address.tcp().unwrap().ip().is_loopback());
        assert_eq!(address.socket_path(), None);
    }
}
