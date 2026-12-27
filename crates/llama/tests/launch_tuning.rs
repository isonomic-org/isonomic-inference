// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Launch tuning owned by the config, and the server's own arguments for
//! fetching a model or reaching another machine refused.

use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::PathBuf;

use isonomic_llama::{
    GpuLayers, LaunchTuning, LlamaConfig, LlamaError, Pooling, ServerMode, WorkerAddress,
    RESERVED_ARGS,
};

#[cfg(unix)]
mod common;

fn config() -> LlamaConfig {
    LlamaConfig::new(
        PathBuf::from("/bin/server"),
        PathBuf::from("/models/m.gguf"),
    )
}

fn addr() -> WorkerAddress {
    WorkerAddress::Tcp("127.0.0.1:41234".parse().unwrap())
}

fn strings(args: Vec<OsString>) -> Vec<String> {
    args.into_iter()
        .map(|a| a.to_string_lossy().to_string())
        .collect()
}

/// The arguments a configuration sends after the ones every chat launch has
/// (`... -rea off --jinja`).
fn tuning_args(tuning: LaunchTuning) -> Vec<String> {
    let mut cfg = config();
    cfg.tuning = tuning;
    let args = strings(cfg.server_args(&addr()));
    let after = args.iter().position(|a| a == "--jinja").unwrap() + 1;
    // The worker spec builds the same command line.
    assert_eq!(strings((cfg.to_spec().args)(&addr())), args);
    args[after..].to_vec()
}

fn n(value: u32) -> Option<NonZeroU32> {
    NonZeroU32::new(value)
}

const TUNING_FLAGS: &[&str] = &["-ngl", "-t", "-b", "-ub", "--cache-ram", "--load-mode"];

#[test]
fn unset_tuning_sends_nothing() {
    assert_eq!(config().tuning, LaunchTuning::default());
    assert!(tuning_args(LaunchTuning::default()).is_empty());
    let args = strings(config().server_args(&addr()));
    for flag in TUNING_FLAGS {
        assert!(!args.iter().any(|a| a == flag), "{flag} sent while unset");
    }
}

#[test]
fn gpu_layers_are_a_count_auto_or_all() {
    for (layers, value) in [
        (GpuLayers::Count(0), "0"),
        (GpuLayers::Count(33), "33"),
        (GpuLayers::Auto, "auto"),
        (GpuLayers::All, "all"),
    ] {
        let tuning = LaunchTuning {
            gpu_layers: Some(layers),
            ..LaunchTuning::default()
        };
        assert_eq!(tuning_args(tuning), ["-ngl", value]);
    }
}

#[test]
fn threads_and_batch_size_are_sent_as_numbers() {
    let threads = LaunchTuning {
        threads: n(6),
        ..LaunchTuning::default()
    };
    assert_eq!(tuning_args(threads), ["-t", "6"]);
    let batch = LaunchTuning {
        batch_size: n(512),
        ..LaunchTuning::default()
    };
    assert_eq!(tuning_args(batch), ["-b", "512"]);
}

#[test]
fn memory_lock_maps_and_locks_or_asks_for_the_default_load() {
    let lock = LaunchTuning {
        memory_lock: Some(true),
        ..LaunchTuning::default()
    };
    assert_eq!(tuning_args(lock), ["--load-mode", "mmap+mlock"]);
    let no_lock = LaunchTuning {
        memory_lock: Some(false),
        ..LaunchTuning::default()
    };
    assert_eq!(tuning_args(no_lock), ["--load-mode", "auto"]);
}

#[test]
fn every_field_together_in_a_fixed_order_before_extra_args() {
    let mut cfg = config();
    cfg.mode = ServerMode::Embedding;
    cfg.tuning = LaunchTuning {
        gpu_layers: Some(GpuLayers::All),
        threads: n(4),
        batch_size: n(2048),
        micro_batch: n(1024),
        prompt_cache_mib: Some(0),
        memory_lock: Some(true),
    };
    cfg.pooling = Some(Pooling::Mean);
    cfg.extra_args = vec!["--threads-http".to_string(), "2".to_string()];
    assert!(cfg.validate().is_ok());
    let args = strings(cfg.server_args(&addr()));
    assert_eq!(
        &args[6..],
        [
            "--embeddings",
            "--pooling",
            "mean",
            "-c",
            "8192",
            "-np",
            "1",
            "-ngl",
            "all",
            "-t",
            "4",
            "-b",
            "2048",
            "-ub",
            "1024",
            "--load-mode",
            "mmap+mlock",
            "--threads-http",
            "2"
        ]
    );
    // Only a chat launch has conversations to set aside.
    cfg.mode = ServerMode::Chat;
    let args = strings(cfg.server_args(&addr()));
    let at = args.iter().position(|a| a == "--cache-ram").unwrap();
    assert_eq!(args[at + 1], "0");
}

#[test]
fn embedding_and_reranking_read_a_whole_input_in_one_step() {
    let batches = |cfg: &LlamaConfig| {
        let args = strings(cfg.server_args(&addr()));
        ["-b", "-ub"].map(|flag| {
            let at = args.iter().position(|a| a == flag)?;
            args[at + 1].parse::<u32>().ok()
        })
    };
    let mut cfg = config();
    cfg.context_size = 4096;
    cfg.parallel = 2;
    assert_eq!(batches(&cfg), [None, None]);
    assert_eq!(cfg.micro_batch(), None);
    for mode in [ServerMode::Embedding, ServerMode::Rerank] {
        cfg.mode = mode;
        cfg.tuning = LaunchTuning::default();
        // One slot has half the context, so no input is longer.
        assert_eq!(batches(&cfg), [Some(2048), Some(2048)]);
        assert_eq!(cfg.micro_batch(), n(2048));
        // Setting either one sets the other.
        cfg.tuning.micro_batch = n(1024);
        assert_eq!(batches(&cfg), [Some(1024), Some(1024)]);
        cfg.tuning = LaunchTuning {
            batch_size: n(512),
            ..LaunchTuning::default()
        };
        assert_eq!(batches(&cfg), [Some(512), Some(512)]);
    }
}

#[test]
fn tuning_flags_are_refused_in_extra_args() {
    for arg in [
        "-ngl",
        "--gpu-layers=99",
        "--n-gpu-layers",
        "-t",
        "--threads=8",
        "-b",
        "--batch-size",
        "-lm",
        "--load-mode=mlock",
        "--mlock",
        "--no-mmap",
    ] {
        assert_refused(arg);
    }
}

#[test]
fn arguments_that_fetch_a_model_are_refused() {
    for arg in [
        "-hf",
        "--hf-repo=someone/model-GGUF:Q4_K_M",
        "-hfr",
        "-hff",
        "--hf-file",
        "--hf-token=x",
        "-hfd",
        "--hf-repo-draft",
        "--spec-draft-hf",
        "-mu",
        "--model-url=https://example.invalid/m.gguf",
        "-mmu",
        "--mmproj-url",
        "-dr",
        "--docker-repo",
        "--embd-gemma-default",
        "--gpt-oss-20b-default",
        "--vision-gemma-4b-default",
        "--fim-qwen-7b-spec",
    ] {
        assert_refused(arg);
    }
}

#[test]
fn arguments_that_reach_another_machine_are_refused() {
    for arg in [
        "--rpc=10.0.0.2:50052",
        "--connect",
        "--connect-code",
        "--reuse-port",
        "--tools=all",
        "--tools-runtime",
        "--allow-unauthenticated-tools",
        "--mcp-servers-config",
        "--mcp-servers-json",
        "--ui-mcp-proxy",
        "--webui-mcp-proxy",
        "-ag",
        "--agent",
        "--media-allow-private-urls",
    ] {
        assert_refused(arg);
    }
}

#[test]
fn a_long_argument_is_refused_with_underscores_too() {
    for arg in [
        "--hf_repo",
        "--model_url=https://example.invalid/m.gguf",
        "--mcp_servers_json",
        "--n_gpu_layers",
        "--api_key",
        "--ctx_size=262144",
        "--load_mode",
        "--media_allow_private_urls",
    ] {
        assert_refused(arg);
    }
}

#[test]
fn every_reserved_argument_is_refused_and_listed_once() {
    for arg in RESERVED_ARGS {
        assert_refused(arg);
    }
    let mut sorted = RESERVED_ARGS.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        RESERVED_ARGS.len(),
        "a reserved argument is listed twice"
    );
}

#[test]
fn other_tuning_stays_open_to_extra_args() {
    let mut cfg = config();
    cfg.extra_args = ["-tb", "4", "--offline"]
        .iter()
        .map(|a| a.to_string())
        .collect();
    assert!(cfg.validate().is_ok());
}

fn assert_refused(arg: &str) {
    let mut cfg = config();
    cfg.extra_args = vec![arg.to_string()];
    assert!(
        matches!(cfg.validate(), Err(LlamaError::ReservedArg(ref got)) if got == arg),
        "{arg} must be refused"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_launch_passes_the_tuning_to_the_server() {
    use isonomic_inference_testkit::{read_lines, wait_until, RECORDING_STANDIN};

    let rig = common::Rig::new().await;
    let mut cfg = rig.config(RECORDING_STANDIN);
    cfg.tuning = LaunchTuning {
        gpu_layers: Some(GpuLayers::Count(20)),
        threads: n(2),
        prompt_cache_mib: Some(1024),
        memory_lock: Some(false),
        ..LaunchTuning::default()
    };
    let sup = rig.supervisor(cfg);
    sup.ensure_running().await.unwrap();
    let args_file = rig.dir.path().join("args.txt");
    wait_until("the stand-in to record its start", || args_file.exists()).await;
    let args = read_lines(&args_file);
    let after = args.iter().position(|a| a == "--jinja").unwrap() + 1;
    assert_eq!(
        &args[after..],
        [
            "-ngl",
            "20",
            "-t",
            "2",
            "--cache-ram",
            "1024",
            "--load-mode",
            "auto"
        ]
    );
}
