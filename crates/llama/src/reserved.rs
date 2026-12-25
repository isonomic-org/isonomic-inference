// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The server arguments `extra_args` may not set.

/// Arguments the supervisor owns. They may not appear in `extra_args`.
///
/// Besides where to listen, what to load and the launch settings, these are
/// every argument of the tested server build (see `docs/status.md`) that
/// makes it fetch a model or reach another machine: models come from the
/// verified download, never from the server itself, and the server talks to
/// nobody but its caller. The environment variables that set the same
/// options are not on [`ENV_ALLOW_LIST`](crate::ENV_ALLOW_LIST). The server reads `_` as `-` in a
/// long argument, and so does the check: `--hf_repo` is refused like
/// `--hf-repo`.
pub const RESERVED_ARGS: &[&str] = &[
    "--host",
    "--port",
    "-m",
    "--model",
    "--api-key",
    "--api-key-file",
    "--embedding",
    "--embeddings",
    "--rerank",
    "--reranking",
    "-c",
    "--ctx-size",
    "-np",
    "--parallel",
    "-rea",
    "--reasoning",
    "--jinja",
    "--no-jinja",
    // Sharing the port with another process.
    "--reuse-port",
    // Launch tuning (`LaunchTuning`).
    "-ngl",
    "--gpu-layers",
    "--n-gpu-layers",
    "-t",
    "--threads",
    "-b",
    "--batch-size",
    "-ub",
    "--ubatch-size",
    "-cram",
    "--cache-ram",
    "-lm",
    "--load-mode",
    // Memory locking and mapping as older builds spell them.
    "--mlock",
    "--no-mmap",
    // Fetch a model, a projector or a draft model from the network.
    "-mu",
    "--model-url",
    "-mmu",
    "--mmproj-url",
    "-hf",
    "-hfr",
    "--hf-repo",
    "-hff",
    "--hf-file",
    "-hft",
    "--hf-token",
    "-hfd",
    "-hfrd",
    "--hf-repo-draft",
    "--spec-draft-hf",
    "-dr",
    "--docker-repo",
    // Built-in presets that download their own model.
    "--embd-gemma-default",
    "--fim-qwen-1.5b-default",
    "--fim-qwen-3b-default",
    "--fim-qwen-7b-default",
    "--fim-qwen-7b-spec",
    "--fim-qwen-14b-spec",
    "--fim-qwen-30b-default",
    "--gpt-oss-20b-default",
    "--gpt-oss-120b-default",
    "--vision-gemma-4b-default",
    "--vision-gemma-12b-default",
    // Reach other machines: remote compute, a tunnel that makes the server
    // reachable from elsewhere, remote tool runtimes, tool servers and the
    // web interface's proxy to them, media addresses on the local network.
    // The server's own tools run on this machine outside the engine's
    // permissions, so they are reserved with them.
    "--rpc",
    "--connect",
    "--connect-code",
    "--tools",
    "--tools-runtime",
    "--allow-unauthenticated-tools",
    "--mcp-servers-config",
    "--mcp-servers-json",
    "--ui-mcp-proxy",
    "--webui-mcp-proxy",
    "-ag",
    "--agent",
    "--media-allow-private-urls",
    "--pooling",
];

/// Arguments that keep the server from logging, refused while a start waits
/// for its listening line (`LlamaConfig::wait_for_listening_line`): with
/// them, every start would run into its timeout.
pub const LOG_SILENCING_ARGS: &[&str] = &["--log-disable", "-lv", "--verbosity", "--log-verbosity"];
