# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Older entries of 9 December 2026 are in
[status-archive-4.md](status-archive-4.md) and, before those,
[status-archive-3.md](status-archive-3.md); those from 6 to 8 December in
[status-archive-2.md](status-archive-2.md), and earlier ones in
[status-archive.md](status-archive.md).

## 2026-12-13 · Models on the person's other devices: probe, estimate, transfer

Spec: [spec-compute.md](spec-compute.md). This repository's part of the
first release, whole models between two computers.

- `crates/probe` (new): the fixed and live halves of the capacity record.
  Linux reads `/proc`, `/sys` and `/etc/os-release` under a root; macOS
  reads `sysctl`. `Sampler` keeps the last live sample.
- `crates/estimate` (new): the memory a load needs from the GGUF metadata
  (weights, context cache, working buffers), the label rule when the
  metadata is short, a device's budget by kind of memory, and the fit.
- `crates/llama`: `server_devices` and `parse_devices` read the model
  server's `--list-devices`, run like the build check.
- `crates/library`: a download reads from any `WeightSource`. The HTTP
  code moved unchanged into `PublishedSource`; `StoreSource` reads another
  store. `ensure_model_from_any` and `ensure_model_files_from` try sources
  in order and resume across them. `WeightStore` serves catalogue files by
  hash; `plan_eviction` and `default_keep_free` are the store's limit.
  New error `ModelError::Source`, and `ModelError::is_source_failure`.
- The model server is still reached on loopback only; the spec says so.
- Tests: `crates/probe/tests/linux.rs`, `crates/estimate/tests/estimate.rs`,
  `crates/llama/tests/devices.rs`, `crates/library/tests/peer.rs` (two
  stores, catalogue-only serving, a link refused, a corrupt copy dropped
  and the next source used, a lost device resumed by the next source, a
  reply from the wrong offset refused, a silent device given up on at the
  stall limit on the manual clock), `crates/library/tests/store_limit.rs`.
  Every earlier download test passes unchanged.

Deviations and deferrals, stated plainly:

- The stall limit now covers the whole request to a source. For the
  published address, a refused range and the request for the whole file
  that follows share one limit instead of one each.
- Not read yet, so reported unknown: the thermal state on Linux and macOS;
  power and processor use on macOS; NVIDIA memory on Linux and the
  accelerator's share of unified memory on macOS until the model server's
  device list fills them in.
- Performance and efficiency cores are counted as logical processors. A
  processor whose kinds Linux does not list is unknown, not "all
  performance".
- The estimate has not been checked against measured loads. Its working
  buffer figure is a rough rule. Sliding-window caches are counted as full,
  so they are overestimated. The state of recurrent layers is not counted.
- Not done here: builds of the model server for CUDA and Vulkan (packaged
  with the engine), the benchmark table and self-calibration, files named
  by hash with an index, a check per chunk before it is written, and
  splitting a model across devices (the server's flag stays reserved).
- The `weights` stream's framing belongs to the SDK and the role check and
  priority to the engine. Neither exists yet. The interfaces they must match
  are in the spec.

## 2026-12-13 · Architecture documents moved out; the state of the work

Fixes #54.

- `docs/architecture.md`, `docs/architecture-backlog.md` and
  `docs/architecture-backlog-2.md` are no longer in this repository; the
  README says the architecture documentation is maintained outside it.
  No architecture document is added here from now on.
- What they said about remaining work is kept as a table in
  [PROGRESS.md](PROGRESS.md): fifteen of the features F1 to F23 are done,
  and F5, F6, F14, F15, F17, F21, F23 and the rest of F7 remain.
- Deferral, stated plainly: none of the eight was done here. F5, F15 and
  F17 add fields to the frozen chat types and need a numbered decision;
  F6 and the rest of F7 change `GatewayError` and the memory gate, which
  the engine matches on and implements; F14 contradicts the spec's
  re-hash on every call until that is approved; F21 needs the test
  machine, real models and the network; F23 needs a spec.
- Every issue of this repository is closed with this change; no test is
  ignored because of a known defect. A stale comment on
  `a_request_during_a_crash_backoff_joins_the_restart` that still called
  the test ignored is corrected.
- No production code changed.

## 2026-12-09 · The model server reads no settings file

- The model server reads settings from `config.ini` in the user's
  configuration directory. The supervisor now sets that directory itself on
  every launch (`XDG_CONFIG_HOME`, exported as `SETTINGS_DIR_ENV`) to a path
  under `/dev/null`, which can never exist, so the server runs with the
  command line it is given: the reserved arguments and the listening line
  hold whatever is in the user's files.
- `WorkerSpec::owned_env` holds variables the supervisor sets on every
  launch; a configuration's `env` may not name them.
- Tests: `crates/llama/tests/hardening.rs` (the variable reaches the worker
  with that value; a configuration cannot set it).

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

