# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Older entries of 9 December 2026 are in
[status-archive-3.md](status-archive-3.md), those from 6 to 8 December in
[status-archive-2.md](status-archive-2.md), and earlier ones in
[status-archive.md](status-archive.md).

## 2026-12-09 · A start counts only after the server says it listens

- A healthy answer during a start counts only once the worker has logged
  that it listens on its own address; until then the probe is asked
  again, and the start still ends at its timeout.
- `WorkerSpec::ready_line` holds that check for any worker; the log pump
  marks the launch as ready when a line passes it. For the model server,
  `LlamaConfig::wait_for_listening_line` (on by default) accepts a line
  containing `listening on http://<address>`, the form the tested build
  logs, and not a longer port with the same leading digits. While it is
  on, `extra_args` may not silence the log (`--log-disable`, `-lv`,
  `--verbosity`, `--log-verbosity`). Tests whose stand-ins answer through
  the fake server turn it off. The unit tests of the configuration moved
  to `crates/llama/src/config_tests.rs`.
- Tests: `crates/llama/tests/listening.rs` (an answer before the line is
  not a start; a server that never says it listens times out; the default,
  the line it accepts, and the refused arguments). The first fails without
  the change; 200 runs under full load passed.
- A server build that logs its address in another form would never be
  taken as started: the opt-in build check (`minimum_build`) and
  `TESTED_BUILD` say which build this was checked against.

## 2026-12-09 · The memory gate is asked about every file of a split model

- `WorkerSpec::model_parts` and `LlamaConfig::model_parts` list the other
  files of a model split into several, after `model_path`;
  `LlamaConfig::for_model_files` fills them in. Before every start the
  memory gate is asked about the sum of all files, not the first alone.
  The server is still pointed at the first file and finds the others.
- Both fields are new and empty by default, so a single-file model is
  asked about as before. No interface changed: the gate is still asked
  with a number of bytes. Asking it about more than the files (context,
  slots) is still F7.
- Test: `a_model_split_into_files_is_asked_about_as_one_load` in
  `crates/llama/tests/gate.rs`; it fails without the change.

## 2026-12-09 · Keep a model loaded longer, or unload it now (F19)

Fixes #121.

- `WorkerSupervisor::keep_loaded_for(duration)` holds off idle unload
  until that long from now. The longest extension asked for wins; a
  shorter one asked later never shortens it. The worker is unloaded at the
  first idle check (every half idle timeout) after both the idle timeout
  and the extension have passed. It does not start the worker, and holds
  across crash restarts. An extension longer than `LONGEST_KEEP_ALIVE`
  (a year) counts as that, so a huge duration cannot overflow the clock.
  Like `touch`, an extension asked just as an idle unload has been decided
  does not call it off.
- `WorkerSupervisor::unload()` frees the memory without waiting for the
  idle timeout: it stops the worker as soon as no request is in flight (no
  `ActivityGuard` held). A request that starts meanwhile keeps it loaded
  until that request ends; the same check as idle unload decides a
  request that starts at that moment. It returns once the worker is gone,
  at once if nothing runs, and ends a start or a restart under way when no
  `ActivityGuard` is held (callers waiting on that start without one get
  `WorkerError::Stopped`). An unload asked while a start is being checked
  is answered when that start ends. The state's reason is the new
  `StateReason::Unload`.
- `unload` and `stop` drop pending extensions, so the next start gets the
  plain idle timeout. Nothing changes on `ChatRequest`: the engine calls
  these on the supervisor.
- A failed start, and a worker that turns degraded, now publish the new
  state and its reason before the waiting callers get their error, so a
  caller that sees the error also sees why in `metrics()`.
- Tests: `crates/worker/tests/keep_alive.rs` on `ManualClock` (an
  extension holds the worker past the idle timeout until it ends and a
  shorter one does not shorten it; without one the timeout is unchanged;
  unload waits for the request in flight, through an idle check, and then
  stops the worker at once; unload drops the extension; a huge extension;
  an unload asked during a start's check is answered when the check
  fails). The last two fail without their fixes. 100 runs in a row passed
  with all cores busy.

## 2026-12-09 · Models split into several files (F18)

Fixes #134.

- **Catalogue.** An entry may list `files`, each with `file_name`,
  `source_url`, `sha256` and `size_bytes` (`ModelFile`). With files, the
  entry's own file name, address and hash are those of the first file (the
  one the server loads) and its `size_bytes` is the sum of all. Loading
  refuses a list of one file, a first file that is not the entry's own,
  names out of the server's split naming `<name>-0000k-of-0000n.gguf` or
  out of order, a file without a plain name, an https address, a hash or a
  size, and sizes that do not add up. An entry without `files` reads and
  serializes as before; no built-in entry has files yet.
- `ModelEntry::specs()` gives every file in order (one for a single-file
  entry); `spec()` is unchanged for a single file and gives the first file
  of a split one.
- **Download.** `ensure_model_files(client, specs, dir, options, progress)`
  refuses an empty list, a bad name, a name listed twice (in any case) and
  a size over the limit before anything is touched, then ensures
  each file in turn with every guarantee of `ensure_model_using` (verified,
  resumable, locked per file). It returns all paths, the first being the
  one to load, only once every file verified. Progress covers the set: one
  `Started` with the size of all files, `Received` counted from the first
  byte of the first file (a file that starts over from zero is announced
  with `Started` again), one `Done` (or `Cached` when nothing was fetched)
  at the end.
- **Launch.** `LlamaConfig::for_model_files(binary, &paths)` points the
  server at the first file; the server finds the others next to it by
  name.
- Not done: the memory gate is asked about the size of the file the server
  is pointed at, so for a split model it sees the first file only (done on
  9 Dec, entry above). Free space is
  checked per file, not for the whole set up front. `cargo xtask fetch`
  fetches only the first file of a split entry, and `cargo xtask
  check-catalogue` would report a size mismatch for one (it compares the
  first file with the size of all); both wait until split entries exist.
- Tests: `crates/library/tests/model_files.rs`, unit tests in
  `model_files.rs` and `crates/llama/src/config.rs`.

## 2026-12-09 · Downloads resume, check free space and give up on a stalled server (F13)

Fixes #130.

- **Resume.** A download that is interrupted (the connection drops, the
  server stalls, the caller drops the future, the process is killed) keeps
  its part file when the models directory has the lock across processes.
  The next call takes the longest part file of that model under the lock,
  removes the others, hashes the bytes already there, and only then asks
  for the rest with `Range: bytes=<n>-`; the new bytes join the same hash,
  so the whole file's SHA-256 is checked before the rename, as before. If
  that hash does not match, the part file is removed and the file is
  fetched once more from zero within the same call (progress then reports
  `Started` again and `Received` counts from zero). A part file that cannot
  be read is removed with the error, so the next call starts afresh. A 206 is used
  only when its `Content-Range` starts at `n` and runs to the end of the
  file; a server that ignores the range (200) is read from zero, the part
  file truncated; one that refuses it (416) or names another range is asked
  again for the whole file. A part file as long as the expected size is
  verified without a request and used when it matches.
- **What is removed.** A part file with wrong bytes (a checksum mismatch)
  or too many (over the size limit) is removed at once, and so is any part
  file of a model whose cached file verifies. Without the lock across
  processes nothing is kept and nothing is resumed, as before: a part file
  left then could never safely be taken over.
- **Free space.** Once the size is known, before the first byte is
  written, an injected `FreeSpace` probe is asked; less room than the rest
  of the file is `ModelError::NotEnoughSpace` with required and available
  bytes. `SystemFreeSpace` uses `statvfs` on Unix and knows nothing
  elsewhere (then nothing is checked).
- **Stall limit.** Waiting for the server's answer and for each next byte
  goes through the `Clock`; nothing for the limit (60 s by default) is
  `ModelError::Stalled`, and what arrived is kept for a resume. Time spent
  waiting for the disk does not count. One sleep per stall period, not one
  per chunk. A zero limit waits for good.
- **Off the async threads.** Writing, hashing and the final sync run on a
  blocking thread (`writer.rs`); the cached-file hash too. That thread holds
  the file's lock until its last write is on disk, so a caller that drops
  the future lets go of the lock only then.
- **Progress** `Received` is reported at most once per interval (100 ms by
  default, on the clock) and always for the last byte; on a resume it
  counts the bytes the part file already had.
- **API.** `ensure_model` and `ensure_model_with` keep their signatures and
  use `DownloadOptions::default()`. The new `ensure_model_using` takes
  `DownloadOptions` (clock, free-space probe, stall limit, progress
  interval). `ModelError` gains `NotEnoughSpace` and `Stalled`.
- Not done: no retry of an interrupted transfer within one call; the
  caller calls again and the download resumes. No validator (`If-Range`) is
  sent: the pinned hash catches a file that changed behind the address. A
  206 that stops before the end of the file is not used (the whole file is
  asked for). That the hashing runs off the async threads is by
  construction; no test measures it.
- Tests: `crates/library/tests/download_resume.rs`,
  `download_clock.rs` (stall, progress, free space on `ManualClock`),
  `download_failures.rs` (a cut-off and a dropped download are resumed;
  without the lock nothing is left), and unit tests in `part_file.rs` and
  `options.rs`.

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

## 2026-12-09 · No worker starts where there is no guardian (F20)

Fixes #111.

- Off Unix the guardian was a no-op and there is no process group, so a
  worker could have outlived this process. Now `WorkerSpec::validate`
  refuses every start there with `WorkerError::UnsupportedPlatform`
  (naming the operating system) before the memory gate is asked or
  anything is spawned, and the guardian itself fails to start there
  instead of doing nothing (`crates/worker/src/process.rs`, `spec.rs`).
  The local provider reports it as `GatewayError::Unavailable`.
- `docs/spec.md` names the supported platforms: macOS and Linux.
- Test: a unit test of the platform check, both ways. The non-Unix build
  was checked to compile (`cargo check --target x86_64-pc-windows-gnu`);
  no test runs there, since nothing targets it.
