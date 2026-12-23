// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Repository tasks. Run with `cargo xtask <task>`.

mod args;
mod bench;
mod catalogue;
mod models;
mod smoke;
mod smoke_steps;

use std::io::Write;
use std::process::ExitCode;

/// `println!` for output that is the whole point of the task (a listing,
/// the usage): a closed stdout ends the task quietly with success, as when
/// the output is piped into `head`.
#[macro_export]
macro_rules! say {
    () => {
        $crate::out_or_exit(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::out_or_exit(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// `println!` for progress lines: if stdout is closed they are dropped and
/// the task goes on, so its outcome is still reported by its exit status.
#[macro_export]
macro_rules! note {
    ($($arg:tt)*) => {{
        let _ = $crate::out(format_args!("{}\n", format_args!($($arg)*)));
    }};
}

/// Write to stdout and flush.
pub(crate) fn out(text: std::fmt::Arguments<'_>) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_fmt(text).and_then(|()| stdout.flush())
}

/// Write to stdout; a closed stdout ends the task with success, since
/// whoever read it has what they wanted. Any other failure ends it with an
/// error.
pub(crate) fn out_or_exit(text: std::fmt::Arguments<'_>) {
    if let Err(err) = out(text) {
        if err.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("cannot write to stdout: {err}");
        std::process::exit(1);
    }
}

const USAGE: &str = "\
usage: cargo xtask <task>

tasks:
  smoke --server <path> --model <gguf> [--embedding-model <gguf>]
        [--rerank-model <gguf>] [--max-tokens <n>] [--start-timeout <secs>]
      Run one chat completion, one tool call, one embedding and, with a
      reranking model, one rerank against a real model server, and print a
      report to paste back.

  bench --server <path> --model <gguf> [--id <model-id>] [--rounds <n>]
        [--on processor]
      Measure how fast a model reads and writes on this machine, and with
      --id print a line for the table of rates.

  models
      List the models in the library manifest.

  fetch <model-id> [--dir <dir>]
      Download a model from the manifest and verify its hash.

  check-catalogue [<model-id>...]
      Ask the model host, with one HEAD request per entry and no download,
      whether each address still serves the entry's size and sha256.
      Needs the network; run by hand, not in CI.

  help
      Print this message.
";

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1);
    let task = argv.next();
    let rest: Vec<String> = argv.collect();
    let outcome = match task.as_deref() {
        None | Some("help") | Some("--help") | Some("-h") => {
            out_or_exit(format_args!("{USAGE}"));
            return ExitCode::SUCCESS;
        }
        Some("smoke") => smoke::run(&rest),
        Some("bench") => bench::run(&rest),
        Some("models") => models::list(),
        Some("fetch") => models::fetch(&rest),
        Some("check-catalogue") => catalogue::check(&rest),
        Some(other) => Err(format!("unknown task: {other}\n\n{USAGE}")),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// A runtime for the tasks that need one.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}
