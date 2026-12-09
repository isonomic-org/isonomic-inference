# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Older entries of 9 December 2026 are in
[status-archive-3.md](status-archive-3.md), those from 6 to 8 December in
[status-archive-2.md](status-archive-2.md), and earlier ones in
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

## 2026-12-09 · The restart backoff starts again after ten healthy minutes (F12)

Fixes #110.

- The wait before a crash restart doubled with every crash for as long
  as the worker stayed loaded, so a worker that is never unloaded (idle
  unload off, or always in use) waited the full 60 s from its seventh
  crash on, however far apart the crashes were. Now a crash after the
  worker has been healthy for the breaker window (`BREAKER_WINDOW`, 10
  minutes) since its last start restarts after 1 s again, and the backoff
  grows from there (`crashed` in `crates/worker/src/actor/upkeep.rs`).
- The breaker's count of restarts in the window is unchanged.
- Test: `crates/worker/tests/backoff.rs` on `ManualClock`: crashes close
  together wait 1 s, 2 s and, after 599 s healthy, 4 s; after 600 s
  healthy the next waits 1 s and the one after 2 s. It fails without the
  change.
- `docs/spec.md` now says precisely when the start timeout ends a start:
  it is checked after each failed start probe, so the first probe at or
  past 120 s ends it.

## 2026-12-09 · Embeddings in batches, read as numbers (F10)

Fixes #87.

- `LocalLlama::embeddings` sends its inputs in requests of at most
  `DEFAULT_EMBEDDING_BATCH` (32), or the count given to
  `with_embedding_batch` (at least one), one after another, and returns
  the vectors as one list in input order (`crates/provider/src/local/embed.rs`).
  The activity guard is held for the whole call, so the worker is not
  unloaded between batches, and each batch restarts the idle timer.
- Each reply is read straight into `f32` vectors, placed by the item's
  `index` (in order when it has none). A value that is not a number, out of
  `f32` range, a missing or empty vector, a reply with the wrong number of
  vectors, and vectors of different lengths (within a batch or across
  batches) are a `GatewayError::Protocol`. Before, a non-number became
  `0.0` and the reply was held as a JSON tree.
- A batch the server refuses (status 413, or 400 or 500 with a reason
  about size, such as the server's "input is too large to process") is sent
  again one input at a time. The first input it refuses is named by its
  index in the request, with the server's reason, as
  `GatewayError::Unavailable`; if it accepts each one alone, their vectors
  are the batch's. A typed variant for a refused input needs a
  `GatewayError` change, which is a shared contract (F6). Any other 400 or
  500 and every other failure keep their HTTP error.
- Each batch asks the supervisor for the running endpoint, so batches after
  a restart between two of them go to the new launch; a batch in flight
  when the worker dies fails the call. A stop between two batches does not
  end the call: the next batch starts the worker again.
- An empty input list returns no vectors without starting the server.
- `LlamaConfig::pooling` (`Pooling::Mean`, `Cls`, `Last`; unset keeps the
  model's own) adds `--pooling` to embedding launches; `--pooling` is now
  reserved in `extra_args`. `cargo xtask smoke` sets mean pooling through
  it when it reuses the chat model for embeddings.
- The fake server answers one vector per input (`fake_embedding`), last
  input first with each index, refuses an input over
  `FAKE_EMBED_INPUT_LIMIT` bytes, and can hold every embeddings request
  after the next one. Tests: `crates/provider/tests/embeddings.rs`, unit tests in
  `embed.rs` and `crates/llama/src/config.rs`; the repro
  `a_malformed_embedding_is_an_error` in `tests/stress.rs` now runs. The
  test of the worker staying loaded passed 100 runs with all cores busy.
- Not done: splitting batches by estimated tokens against the context
  window; the count is the only limit.

## 2026-12-09 · Start probes back off from 100 ms (F9)

Fixes #109.

- While a worker starts, its first probe runs at once and each failed
  probe is followed by a wait of 100 ms, then 200 ms, 400 ms and so on up
  to the start interval, 5 s by default. Before, every wait was 5 s, so a
  model that loads in under a second was reported ready up to 5 s late.
  The schedule is in `docs/spec.md`.
- `WorkerSpec::first_probe_interval` (100 ms) is the first wait;
  `probe_interval` is now the longest one. The steady-state probe (30 s)
  and the start timeout (120 s) are unchanged; the first probe at or past
  the deadline still ends the start.
- `cargo xtask smoke` keeps its 250 ms ceiling, so its measured load time
  stays within a quarter second.
- Tests: `crates/worker/tests/readiness.rs` (a worker healthy after
  300 ms is reported healthy at 300 ms; the waits double to 5 s and a start
  that never becomes healthy fails with the timeout) on `ManualClock`. The
  first fails without the change.
