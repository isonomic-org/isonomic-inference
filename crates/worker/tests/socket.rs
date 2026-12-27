// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! A worker with no secret option listens on a Unix socket in a private
//! folder: a fresh name at every launch, probed over the socket, and the
//! file gone once the worker is.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use isonomic_inference_core::FixedGate;
use isonomic_inference_testkit::{
    process_gone, read_lines, wait_until, write_model, write_script, RECORDING_STANDIN,
};
use isonomic_worker::{
    HttpProbe, ListenOn, ServiceState, WorkerAddress, WorkerError, WorkerSpec, WorkerSupervisor,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

fn spec(dir: &Path, sockets: PathBuf) -> WorkerSpec {
    let bin = write_script(dir, "audio-stand-in", RECORDING_STANDIN);
    let mut spec = WorkerSpec::new(
        "audio worker",
        bin,
        write_model(dir),
        |addr| vec!["--host".into(), addr.to_string().into()],
        HttpProbe::get("/health"),
    );
    spec.listen = ListenOn::UnixSocket { dir: sockets };
    spec.idle_unload = None;
    spec
}

/// Answers every request on `socket` with 200, as a healthy server would.
fn serve_health(socket: &Path) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        }
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_on_a_socket_is_started_probed_and_cleaned_up() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("sockets");
    let sup = Arc::new(WorkerSupervisor::new(
        spec(dir.path(), sockets.clone()),
        Arc::new(FixedGate::unlimited()),
    ));
    let starting = tokio::spawn({
        let sup = Arc::clone(&sup);
        async move { sup.ensure_running().await }
    });

    // The stand-in is told where to listen; the test listens there for it.
    let args_file = dir.path().join("args.txt");
    wait_until("the stand-in to record its start", || args_file.exists()).await;
    let args = read_lines(&args_file);
    assert_eq!(args[0], "--host");
    let socket = PathBuf::from(args[1].strip_prefix("unix:").unwrap());
    // Links resolved: on macOS the temporary folder is under one.
    let real = std::fs::canonicalize(&sockets).unwrap();
    assert_eq!(socket.parent(), Some(real.as_path()));
    let mode = std::fs::metadata(&sockets).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    serve_health(&socket);

    let endpoint = starting.await.unwrap().unwrap();
    assert_eq!(endpoint.addr, WorkerAddress::Unix(socket.clone()));
    assert_eq!(endpoint.api_key, None);
    assert_eq!(endpoint.base_url(), None);
    assert_eq!(sup.state(), ServiceState::Healthy);

    let pid = sup.pid().await.unwrap();
    sup.stop().await;
    assert!(process_gone(pid));
    assert!(!socket.exists(), "the socket outlived its worker");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_socket_folder_others_can_open_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = dir.path().join("open");
    std::fs::create_dir(&sockets).unwrap();
    std::fs::set_permissions(&sockets, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sup = WorkerSupervisor::new(spec(dir.path(), sockets), Arc::new(FixedGate::unlimited()));
    let err = sup.ensure_running().await.unwrap_err();
    assert!(
        matches!(&err, WorkerError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied),
        "{err}"
    );
    assert!(
        !dir.path().join("args.txt").exists(),
        "the worker was started"
    );
}
