// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Repository tasks. Run with `cargo xtask <task>`.

mod args;
mod models;
mod smoke;

use std::io::Write;
use std::process::ExitCode;

/// `println!` that ends the task quietly when stdout is closed, as when the
/// output is piped into `head`.
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::out(format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// Write to stdout; a closed stdout ends the task with success, since
/// whoever read it has what they wanted.
pub(crate) fn out(text: std::fmt::Arguments<'_>) {
    let mut stdout = std::io::stdout().lock();
    if let Err(err) = stdout.write_fmt(text).and_then(|()| stdout.flush()) {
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
        [--max-tokens <n>] [--start-timeout <secs>]
      Run one chat completion and one embedding against a real model server
      and print a report to paste back.

  models
      List the models in the library manifest.

  fetch <model-id> [--dir <dir>]
      Download a model from the manifest and verify its hash.

  help
      Print this message.
";

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1);
    let task = argv.next();
    let rest: Vec<String> = argv.collect();
    let outcome = match task.as_deref() {
        None | Some("help") | Some("--help") | Some("-h") => {
            out(format_args!("{USAGE}"));
            return ExitCode::SUCCESS;
        }
        Some("smoke") => smoke::run(&rest),
        Some("models") => models::list(),
        Some("fetch") => models::fetch(&rest),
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
