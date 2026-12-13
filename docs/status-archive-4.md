# Isonomic Inference: status, entries of 9 December 2026

Entries moved out of [status.md](status.md) to keep it small, newest first.
Older ones of the same day are in [status-archive-3.md](status-archive-3.md),
those before in [status-archive-2.md](status-archive-2.md) and
[status-archive.md](status-archive.md).

## 2026-12-09 · Worker metrics and a reason for every state change (F16)

Fixes #120.

- `WorkerSupervisor::metrics()` returns a `WorkerMetrics` snapshot, all
  on the supervisor's clock: the state and the `StateReason` it was
  entered for, launches (first starts, restarts and relaunches on a new
  port), restarts, the last load time (spawn to first passing probe), the
  last exit status, the memory gate's last refusal, the time since last
  activity, and the last time to first chunk (`crates/worker/src/metrics.rs`).
- Reasons: created, lazy start, ready, crash, hung (killed after two
  failed steady probes), idle, stop (also every caller giving up on a
  start), gate, start failed (also a restart that timed out), breaker.
  `subscribe_changes()` streams each state with its reason; `subscribe()`
  is unchanged.
- Every log line, the worker's and the supervisor's own, is cut at
  `MAX_LOG_LINE` (4096 bytes) at a character boundary. Before, only the
  worker's output was cut, and its `[stderr] ` prefix came on top.
- `LocalLlama::chat` records the time from sending a request to its first
  streamed chunk with `WorkerSupervisor::record_first_chunk`, measured on
  the supervisor's clock (`now()`). Only the last request's time is kept;
  the engine reads it from the snapshot. Nothing is exported.
- Tests: `crates/worker/tests/metrics.rs` (the snapshot across a start, a
  crash and an idle unload; the gate, hung and stop reasons; a restart
  that times out; long log lines) and `crates/provider/tests/first_chunk.rs`, on `ManualClock`.
  100 runs in a row passed with all cores busy.

## 2026-12-09 · Error lines in every format; errors without a message

Fixes #124.

- An `error: ...` line now ends a messages or responses stream with
  `Delta::Error` carrying the server's message, as in chat: for
  `{"error": {...}}`, the error object itself, and plain text. The
  messages format's own `event: error` is read as before.
- An `error:` line keeps the event name `error` even if an `event:` line
  follows it in the same event.
- An error whose message is empty (`{"code":500}`, `42`, `{"error":null}`)
  carries the text the server sent instead.
- Tests: `crates/protocol/tests/error_lines.rs`; four of its five tests
  fail without the change.

## 2026-12-09 · A crash line says how the worker ended

Fixes #128.

- The log line of an unexpected exit carries the process's exit status
  again, as before the lifecycle rewrite: `<name> exited unexpectedly
  (exit status: 1)`, or `(signal: 9 (SIGKILL))`. When the status cannot be
  read, the line ends after `unexpectedly`.
- Tests: the breaker test in `crates/llama/tests/lifecycle.rs` and the
  gate test in `crates/worker/tests/gate.rs` check the exact form; both
  fail without the change.

## 2026-12-09 · One download per file across processes

Fixes #106.

- `lock_file` (`crates/library/src/lock.rs`) now also takes an advisory
  lock from the operating system on `<file>.lock` next to the model
  (`std::fs::File::lock`, on a blocking thread, after the lock within the
  process), and holds it while the file is checked, fetched and renamed
  into place. Two processes that share a models directory now download a
  file once: the later one waits, then finds the verified file. The
  operating system lets go of the lock when its holder exits, even when it
  is killed.
- While the lock is held, part files of that model
  (`<file>.<pid>-<n>.part`) are left over from a download that was killed,
  and are removed (`remove_stale_parts` in `part_file.rs`).
- The lock file stays next to the model: removing it while another process
  waits on it would let two holders in.
- The workspace's minimum Rust version is now 1.89 (for `File::lock`).
- The lock is let go explicitly when the guard is dropped, not only when
  the file is closed.
- Tests: `crates/library/tests/download_processes.rs` (another opener of
  the lock file stands in for another process, since the lock belongs to an
  open file) and unit tests in `lock.rs` and `part_file.rs`. The lock test
  fails without the change.
- Where no lock file can be made or locked (a read-only models directory,
  a file system without locks), only the lock within the process is taken,
  as before, and part files are left alone, since another process may be
  writing one. The wait for another process runs on a thread of its own:
  a caller that gives up stops waiting, the process keeps its place in the
  queue until the other process lets go (at most one waiting thread per
  file), and a runtime that shuts down does not wait for it. A lock file
  that exists but cannot be written is opened to read; a lock works on
  either. A file name ending in `.lock` is refused, like one ending in
  `.part`.
- On a case-insensitive file system, `M.gguf` and `m.gguf` share one lock
  file, so the lock across processes also orders those two calls. Still
  open: on Windows an open part file may stay; on a shared directory whose
  locks are local to one machine (some network mounts), two machines are
  not ordered, and a stale-part sweep on one could remove the other's part
  file, whose download then fails at its rename.

## 2026-12-09 · Server build checked before a start (F11)

Fixes #115.

- **Tested build: b12387**, in one constant, `isonomic_llama::TESTED_BUILD`.
- `LlamaConfig::minimum_build` (`None` by default: no check). When set,
  the first start reads the binary's build from `--version` before it asks
  the memory gate; a build below the minimum fails the start with
  `WorkerError::BuildTooOld { found, minimum }`, and output without a build
  number, a binary that cannot run or one that does not answer within
  `version_timeout` (10 s, on the supervisor's clock) with
  `WorkerError::BuildUnreadable`. Nothing is admitted or launched then. A
  passed check is not repeated for the same supervisor; a failed one is,
  at the next start. Restarts go through the same check.
- The version run is started like a worker (and refused like one where
  there is no guardian): the allow-listed environment
  only (no secret), no input, its own process group with a guardian; its
  group is killed after a time-out, and what it leaves behind after it
  exits. `isonomic_worker::run_once` does this, called from a new
  `WorkerSpec::preflight` hook that runs before the gate on every start and
  restart.
- Both version formats are read: `version: <release> (build <n>, commit
  <hash>)` (current builds, on stderr) and `version: <n> (<hash>)` (older
  ones). A build made without its source history reports build 0, read as
  unreadable, and a shallow clone a low number such as 1; leave
  `minimum_build` unset for such a build.
- While the check runs, a `stop` waits for it (at most `version_timeout`).
- `server_build(&config, &clock)` reads the build on its own;
  `cargo xtask smoke` reports it next to the tested build.
- Tests: `crates/llama/tests/build_check.rs` with stand-ins (new enough,
  too old, an older format, garbage, no output, a hang killed on the
  clock, checked once), stressed 100 times under full CPU load.
