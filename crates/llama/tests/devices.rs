// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The device list is read from the build itself, run the way the build
//! check runs it.
#![cfg(unix)]

mod common;

use common::Rig;
use isonomic_llama::{server_devices, DevicesError, LlamaError};

/// A stand-in whose `--list-devices` prints `list` and exits.
fn lists(list: &str) -> String {
    format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"--list-devices\" ]; then\n\
           printf '{list}'\n\
           exit 0\n\
         fi\n\
         exec /bin/sleep 3600\n"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_build_lists_its_devices() {
    let rig = Rig::new().await;
    let config = rig.config(&lists(
        "Available devices:\\n  MTL0: Apple M2 Pro (21845 MiB, 21844 MiB free)\\n",
    ));
    let devices = server_devices(&config, rig.clock.as_ref()).await.unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].backend(), "MTL");
    assert_eq!(devices[0].description, "Apple M2 Pro");
    assert_eq!(devices[0].total_bytes, 21845 * 1024 * 1024);
}

#[tokio::test(flavor = "multi_thread")]
async fn output_without_a_list_and_a_refused_config_are_errors() {
    let rig = Rig::new().await;
    let config = rig.config(&lists("usage: server [options]\\n"));
    let err = server_devices(&config, rig.clock.as_ref())
        .await
        .unwrap_err();
    assert!(matches!(err, DevicesError::Unreadable), "{err:?}");

    let mut config = rig.config(&lists("Available devices:\\n"));
    config.env = vec![("LD_PRELOAD".to_string(), "/x".to_string())];
    let err = server_devices(&config, rig.clock.as_ref())
        .await
        .unwrap_err();
    assert!(
        matches!(err, DevicesError::Config(LlamaError::EnvNotAllowed(_))),
        "{err:?}"
    );
}
