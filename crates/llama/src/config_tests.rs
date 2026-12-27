// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Unit tests of the server configuration.
use super::*;

fn config() -> LlamaConfig {
    LlamaConfig::new(
        PathBuf::from("/bin/server"),
        PathBuf::from("/models/m.gguf"),
    )
}

fn strings(args: Vec<OsString>) -> Vec<String> {
    args.into_iter()
        .map(|a| a.to_string_lossy().to_string())
        .collect()
}

#[test]
fn the_command_line_binds_the_given_loopback_address_and_model() {
    let addr = WorkerAddress::Tcp("127.0.0.1:41234".parse().unwrap());
    let args = strings(config().server_args(&addr));
    assert_eq!(
        args,
        [
            "--host",
            "127.0.0.1",
            "--port",
            "41234",
            "-m",
            "/models/m.gguf",
            "-c",
            "8192",
            "-np",
            "1",
            "-rea",
            "off",
            "--jinja"
        ]
    );
}

#[test]
fn embedding_mode_adds_its_flag_and_extra_args_come_last() {
    let addr = WorkerAddress::Tcp("127.0.0.1:1".parse().unwrap());
    let mut cfg = config();
    cfg.mode = ServerMode::Embedding;
    cfg.extra_args = vec!["--threads".to_string(), "4".to_string()];
    let args = strings(cfg.server_args(&addr));
    assert_eq!(
        &args[6..],
        [
            "--embeddings",
            "-c",
            "8192",
            "-np",
            "1",
            "-b",
            "8192",
            "-ub",
            "8192",
            "--threads",
            "4"
        ]
    );
}

#[test]
fn rerank_mode_adds_its_flag_and_nothing_of_the_other_modes() {
    let addr = WorkerAddress::Tcp("127.0.0.1:1".parse().unwrap());
    let mut cfg = config();
    cfg.mode = ServerMode::Rerank;
    // Pooling is the reranking switch's own: the typed field is ignored.
    cfg.pooling = Some(Pooling::Mean);
    let args = strings(cfg.server_args(&addr));
    assert_eq!(
        &args[6..],
        [
            "--reranking",
            "-c",
            "8192",
            "-np",
            "1",
            "-b",
            "8192",
            "-ub",
            "8192"
        ]
    );
    assert_eq!(strings((cfg.to_spec().args)(&addr)), args);
    // Only the mode can turn reranking on.
    for arg in ["--rerank", "--reranking"] {
        let mut chat = config();
        chat.extra_args = vec![arg.to_string()];
        assert!(matches!(chat.validate(), Err(WorkerError::ReservedArg(_))));
    }
}

#[test]
fn a_split_model_is_served_from_its_first_file() {
    let addr = WorkerAddress::Tcp("127.0.0.1:1".parse().unwrap());
    let files = ["m-00001-of-00002.gguf", "m-00002-of-00002.gguf"]
        .map(|name| PathBuf::from("/models").join(name));
    let cfg = LlamaConfig::for_model_files(PathBuf::from("/bin/server"), &files).unwrap();
    let args = strings(cfg.server_args(&addr));
    let at = args.iter().position(|a| a == "-m").unwrap();
    assert_eq!(args[at + 1], "/models/m-00001-of-00002.gguf");
    assert!(!args.iter().any(|a| a.contains("00002-of")));
    assert!(LlamaConfig::for_model_files(PathBuf::from("/bin/server"), &[]).is_none());
}

#[test]
fn pooling_is_a_typed_setting_of_embedding_launches_only() {
    let addr = WorkerAddress::Tcp("127.0.0.1:1".parse().unwrap());
    let mut cfg = config();
    cfg.mode = ServerMode::Embedding;
    // Unset: the model's own pooling, no flag.
    assert!(!strings(cfg.server_args(&addr)).contains(&"--pooling".to_string()));
    for (pooling, arg) in [
        (Pooling::Mean, "mean"),
        (Pooling::Cls, "cls"),
        (Pooling::Last, "last"),
    ] {
        cfg.pooling = Some(pooling);
        let args = strings(cfg.server_args(&addr));
        assert_eq!(&args[6..9], ["--embeddings", "--pooling", arg]);
        // The same command line through the worker spec.
        assert_eq!(strings((cfg.to_spec().args)(&addr)), args);
    }
    // A chat launch has nothing to pool.
    cfg.mode = ServerMode::Chat;
    assert!(!strings(cfg.server_args(&addr)).contains(&"--pooling".to_string()));
    // The typed field is the only way to set it.
    cfg.extra_args = vec!["--pooling=cls".to_string()];
    assert!(matches!(cfg.validate(), Err(WorkerError::ReservedArg(_))));
}

#[test]
fn the_defaults_are_the_production_values() {
    let cfg = config();
    assert_eq!(cfg.port, None);
    assert_eq!(cfg.context_size, DEFAULT_CONTEXT_SIZE);
    assert_eq!(cfg.parallel, 1);
    assert_eq!(cfg.reasoning, Reasoning::Off);
    assert_eq!(cfg.api_key, ApiKeyMode::PerLaunch);
    assert_eq!(cfg.idle_unload, Some(Duration::from_secs(300)));
    assert_eq!(cfg.steady_probe_interval, Duration::from_secs(30));
    assert_eq!((cfg.backoff)(0), Duration::from_secs(1));
    assert_eq!((cfg.backoff)(10), Duration::from_secs(60));
    assert_eq!(cfg.minimum_build, None);
    assert!(cfg.to_spec().preflight.is_none());
    assert_eq!(cfg.version_timeout, Duration::from_secs(10));
    assert!(cfg.validate().is_ok());
}

#[test]
fn context_slots_and_reasoning_are_set_by_the_config() {
    let addr = WorkerAddress::Tcp("127.0.0.1:1".parse().unwrap());
    let mut cfg = config();
    cfg.context_size = 32768;
    cfg.parallel = 2;
    cfg.reasoning = Reasoning::On;
    let args = strings(cfg.server_args(&addr));
    assert_eq!(
        &args[6..],
        ["-c", "32768", "-np", "2", "-rea", "on", "--jinja"]
    );
    cfg.reasoning = Reasoning::Auto;
    let args = strings(cfg.server_args(&addr));
    assert_eq!(args[args.len() - 2], "auto");
}

#[test]
fn chat_launches_turn_the_template_engine_on_for_tool_calls() {
    let addr = WorkerAddress::Tcp("127.0.0.1:1".parse().unwrap());
    let mut cfg = config();
    let args = strings(cfg.server_args(&addr));
    assert_eq!(args.iter().filter(|a| *a == "--jinja").count(), 1);
    // The same command line through the worker spec.
    let spec_args: Vec<String> = strings((cfg.to_spec().args)(&addr));
    assert!(spec_args.contains(&"--jinja".to_string()));
    // Embedding launches have no chat template to run.
    cfg.mode = ServerMode::Embedding;
    assert!(!strings(cfg.server_args(&addr)).contains(&"--jinja".to_string()));
}

#[test]
fn variables_off_the_allow_list_are_refused() {
    let mut cfg = config();
    cfg.env = vec![("TMPDIR".to_string(), "/tmp".to_string())];
    assert!(cfg.validate().is_ok());
    for mode in [ApiKeyMode::PerLaunch, ApiKeyMode::Disabled] {
        cfg.api_key = mode;
        for name in ["DYLD_INSERT_LIBRARIES", "LD_PRELOAD", "PATH", API_KEY_ENV] {
            cfg.env = vec![(name.to_string(), "x".to_string())];
            match cfg.validate() {
                Err(WorkerError::EnvNotAllowed(got)) => assert_eq!(got, name),
                other => panic!("expected EnvNotAllowed for {name} ({mode:?}), got {other:?}"),
            }
        }
    }
}

#[test]
fn reserved_arguments_are_refused_in_either_spelling() {
    for arg in [
        "--host",
        "--host=0.0.0.0",
        "--port",
        "--api-key=x",
        "-m",
        "-c",
        "--ctx-size=262144",
        "-np",
        "--reasoning=on",
        "--no-jinja",
        "--jinja",
    ] {
        let mut cfg = config();
        cfg.extra_args = vec![arg.to_string()];
        assert!(
            matches!(cfg.validate(), Err(WorkerError::ReservedArg(_))),
            "{arg} must be refused"
        );
    }
}

#[test]
fn on_a_socket_the_host_is_the_socket_path() {
    let addr = WorkerAddress::Unix(PathBuf::from("/run/me/llama-1.sock"));
    let args = strings(config().server_args(&addr));
    assert_eq!(args[..2], ["--host", "/run/me/llama-1.sock"]);
    assert!(!args.iter().any(|a| a == "--port"));
}
