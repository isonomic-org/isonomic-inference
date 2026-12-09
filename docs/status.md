# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Older entries of 9 December 2026 are in
[status-archive-3.md](status-archive-3.md), those from 6 to 8 December in
[status-archive-2.md](status-archive-2.md), and earlier ones in
[status-archive.md](status-archive.md).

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
  refuses a bad or repeated name before anything is touched, then ensures
  each file in turn with every guarantee of `ensure_model_using` (verified,
  resumable, locked per file). It returns all paths, the first being the
  one to load, only once every file verified. Progress covers the set: one
  `Started` with the size of all files, `Received` counted from the first
  byte of the first file, one `Done` (or `Cached` when nothing was
  fetched) at the end.
- **Launch.** `LlamaConfig::for_model_files(binary, &paths)` points the
  server at the first file; the server finds the others next to it by
  name.
- Not done: the memory gate is asked about the size of the file the server
  is pointed at, so for a split model it sees the first file only; that
  belongs with asking the gate about the whole load (F7). Free space is
  checked per file, not for the whole set up front. `cargo xtask
  check-catalogue` checks an entry's own address, the first file of a split
  entry.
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
  fetched once more from zero within the same call. A 206 is used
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

## 2026-12-09 · The local chat stream is decoded by the protocol crate (F4)

Fixes #116.

- `LocalLlama::chat` feeds the response bytes to the protocol crate's event
  framing (`SseParser`) and chat decoder (`Chat::parse_event`,
  `ChatDecoder`) under the default `Limits`, and maps each event's deltas
  to one `ChatChunk` (`ChatStreamDecoder` in `crates/provider/src/sse.rs`).
  The provider's own line parser (`LineBuffer`, `parse_stream_line`) is
  gone: one line and one event are held at a time, each under a limit, and
  at most 512 tool-call ids are remembered. Nothing after `[DONE]` is
  read, so a bad line after it does not fail a complete reply.
- A line over `max_line_bytes` (1 MiB) or an event over `max_event_bytes`
  (4 MiB) ends the stream with `GatewayError::Protocol`; the chunks before
  it are still delivered (`a_line_over_the_limit_is_a_protocol_error` in
  `tests/stress.rs`, unit tests with small limits).
- Kept, with their tests: an error event or an `error:` line ends the
  stream with `GatewayError::Protocol` and the server's message; a stream
  without `[DONE]` is an error; a line ends at LF, CRLF or a bare CR; a
  last line without an ending still counts (the end of the bytes ends it);
  tool calls without an index are placed by their id (`ToolIndexer`, which
  reads such an event again with the places filled in). The provider's
  integration tests pass unchanged.
- Protocol crate, internal only: the event framing reads a line
  `error: <value>` (not a standard field) as an event named `error`, and
  the chat decoder reads an event named `error` as an error (an error
  object, wrapped or not, a JSON string or plain text). Remote chat
  streams get the same; the messages and responses formats now also get
  an event for such a line and read its data as usual. No public API changed
  (`crates/protocol/tests/wire_tolerance.rs`).
- Differences from the old parser: a line that is not UTF-8 is a protocol
  error rather than decoded lossily; at most 512 tool calls per stream
  (`max_stream_tool_calls`); a call's id and name come only on its first
  fragment, and a fragment with no new text gives no `ToolCallDelta`;
  several `data:` lines of one event are joined, as event streams define;
  a line with leading spaces is not read (event streams define that too);
  an `error` field that is `true` is no longer an error. An error without
  a message names its code or type. A refusal is still not carried by
  `ChatChunk`.

## 2026-12-09 · Launch tuning owned by the config; fetch arguments reserved (F8)

Fixes #113.

- **Launch tuning** is a typed field, `LlamaConfig::tuning`
  (`LaunchTuning` in `crates/llama/src/tuning.rs`): GPU layers (`-ngl`, a
  count, `auto` or `all`), CPU threads (`-t`), batch size (`-b`) and
  memory locking (`--load-mode mmap+mlock` when on, `--load-mode auto`
  when explicitly off). Every field is unset by default and an unset field
  sends nothing, so the command line is unchanged byte for byte. The
  engine's hardware profile chooses the values.
- **Memory locking on the tested build.** b12387 has no `--mlock` or
  `--no-mmap`; locking is a loading mode (`-lm`/`--load-mode`: `auto`,
  `none`, `mmap`, `mlock`, `mmap+mlock`, `dio`). The older spellings are
  reserved too, so a newer config cannot pass them to an older build.
- **Reserved arguments added** (`RESERVED_ARGS`, now in
  `crates/llama/src/reserved.rs`), every spelling checked against the argument
  table of the tested server build (b12387); the environment variables for
  the same options were already off the allow-list:
  - tuning: `-ngl`, `--gpu-layers`, `--n-gpu-layers`, `-t`, `--threads`,
    `-b`, `--batch-size`, `-lm`, `--load-mode`, and the older `--mlock`,
    `--no-mmap`;
  - fetching a model, projector or draft model: `-mu`/`--model-url`,
    `-mmu`/`--mmproj-url`, `-hf`/`-hfr`/`--hf-repo`, `-hff`/`--hf-file`,
    `-hft`/`--hf-token`, `-hfd`/`-hfrd`/`--hf-repo-draft`/`--spec-draft-hf`,
    `-dr`/`--docker-repo`;
  - built-in presets that download their own model: `--embd-gemma-default`,
    `--fim-qwen-1.5b-default`, `--fim-qwen-3b-default`,
    `--fim-qwen-7b-default`, `--fim-qwen-7b-spec`, `--fim-qwen-14b-spec`,
    `--fim-qwen-30b-default`, `--gpt-oss-20b-default`,
    `--gpt-oss-120b-default`, `--vision-gemma-4b-default`,
    `--vision-gemma-12b-default`;
  - reaching another machine: `--rpc` (remote compute),
    `--connect`/`--connect-code` (a tunnel that makes the server reachable
    from elsewhere), `--tools-runtime`
    (which can run tools over SSH), `--mcp-servers-config`,
    `--mcp-servers-json`, `--ui-mcp-proxy`/`--webui-mcp-proxy`,
    `-ag`/`--agent`, `--media-allow-private-urls`; with them `--tools` and
    `--allow-unauthenticated-tools`, because the server's own tools read
    and write files and run commands on this machine outside the engine's
    permissions;
  - `--reuse-port`, which would let another process share the launch's port.
- **Underscore spellings.** The server reads `_` as `-` in a long argument
  (`--hf_repo` is `--hf-repo`). The worker's reserved-argument check now
  does the same for every `--` argument, so those spellings are refused too;
  that also closes `--api_key` and `--ctx_size`, which passed before.
- Not reserved: download-only options the server does not take (`--mtp`,
  `--dflash`, `--eagle3`), `--offline` (it only narrows), the router
  options (`--models-*`: a launch always names its model with `-m`, so the
  server never runs as a router), local-file options such as a draft model
  (`-md`), and the other tuning flags (`-tb`, `-ub`).
- **Open:** the tested build fetches public `http(s)` media addresses in a
  request by default. The local provider sends no image content today;
  vision input (F17) has to send image bytes, not addresses.
- Tests: `crates/llama/tests/launch_tuning.rs` (each field's arguments,
  the fixed order before `extra_args`, the same line through the worker
  spec and a stand-in launch, every reserved argument refused).
