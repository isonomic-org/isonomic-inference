# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Older entries, from 6 December 2026 to the
log capture fix of 8 December, are in
[status-archive-2.md](status-archive-2.md); earlier ones are in
[status-archive.md](status-archive.md).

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
- The version run is started like a worker: the allow-listed environment
  only (no secret), no input, its own process group with a guardian; its
  group is killed after a time-out, and what it leaves behind after it
  exits. `isonomic_worker::run_once` does this, called from a new
  `WorkerSpec::preflight` hook that runs before the gate on every start and
  restart.
- Both version formats are read: `version: <release> (build <n>, commit
  <hash>)` (current builds, on stderr) and `version: <n> (<hash>)` (older
  ones). A build made from a source tree without its history reports a low
  number such as 1; leave `minimum_build` unset for such a build.
- While the check runs, a `stop` waits for it (at most `version_timeout`).
- `server_build(&config, &clock)` reads the build on its own;
  `cargo xtask smoke` reports it next to the tested build.
- Tests: `crates/llama/tests/build_check.rs` with stand-ins (new enough,
  too old, an older format, garbage, no output, a hang killed on the
  clock, checked once), stressed 100 times under full CPU load.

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

## 2026-12-09 · A start whose port was taken goes on on a new port (F22)

Fixes #104.

- The supervisor picks a free loopback port, releases it, and hands it to
  the worker, so another process can take it in between. A launch that
  exits while starting is now checked: if something still accepts a
  connection on its port once the worker is reaped, another process listens
  there, and the start is launched again on a new port
  (`retry_on_taken_port` in `crates/worker/src/actor/upkeep.rs`,
  `port_taken` in `process.rs`). Binding the port would not tell: on Linux
  the worker's own closed probe connections can keep a bind refused for a
  minute after it exits.
- At most `MAX_PORT_RETRIES` (3) such relaunches per start; then the start
  fails as before (`StartFailed`, or a crash for a restart). They are not
  counted as crashes or restarts, and the memory admitted for the start
  stays held for the new launch. Each relaunch gets its own start
  timeout. A timed-out start, and a configuration with a fixed port
  (`port: Some`), are not retried. Giving up is logged.
- A launch that ends now gives its memory back before the stop or the
  failure is answered, so a caller that sees the stop also sees the
  memory free (a race the gate test showed under load).
- Tests: `crates/worker/tests/port.rs`. A stand-in records its address;
  the test takes that port and lets the launch exit, then checks that the
  next launch gets a new port, that a start gives up after three, and that
  a crash restart whose port was taken counts one restart. The first two
  fail without the change; 100 runs in a row passed with all cores busy.
  A unit test in `process.rs` shows that a port whose listener closed its
  last connection first does not count as taken.
- Still not covered: a process that takes the port and answers while the
  worker is alive and has not yet failed to bind. Passing the listening
  socket to the worker would close that, and stays out of scope.

## 2026-12-09 · Catalogue: entries that cannot answer left out; always-reasoning models

Fixes #56 and #58; part of #59.

- **Left out until a chat template override exists:**
  `olmo-3-7b-instruct-q4-k-m` and `olmo-3.1-32b-instruct-q4-k-m` (their
  built-in template fails to parse with `--jinja` when a request has no
  tools: the 7B never loads, the 32B answers every chat request 400), and
  `magistral-small-2509-q4-k-m` (its file's template is only the name
  `mistral-v7-tekken`, so the prompt is that text and the replies are
  unrelated to the conversation). The catalogue now has 27 chat models and
  6 embedding models. A test keeps the three out.
- **Catalogue rule** (`docs/spec.md`): an entry joins once its file has
  loaded on the bundled server and answered.
- **`always_reasons`** (optional row field, default false) on `ModelEntry`:
  the model reasons before every answer and ignores the switch that turns
  reasoning off. Set on `deepseek-r1-0528-qwen3-8b-q4-k-m`, whose `about`
  now says so.
- **`LocalLlama::with_always_reasons`**: for such a model, a chat request
  that would go out with reasoning off (asked by the request, or forced by
  `ReasoningPolicy::AlwaysOff`) is refused before the server starts, with
  `GatewayError::Unavailable` naming the model and saying to ask with
  reasoning on. Before, it reasoned until the token limit and the reply had
  no text. Requests with reasoning on or unset are served as before (unset
  still sends nothing and keeps the launch default); the model reasons
  either way, so a small token limit can still be used up before the
  answer. Tests
  in `crates/provider/tests/always_reasons.rs`. Neither frozen file
  changes.
- **Still open in #59:** the engine has to pass the catalogue's
  `always_reasons` to `with_always_reasons` when it builds the provider,
  and decide how its own reasoning-off requests use such a model (on an
  Intel Mac, where reasoning is always off, the model is refused every
  time). A way to stop this model's reasoning that it honours is not found.
- `cargo xtask models` notes an always-reasoning entry.

## 2026-12-09 · The start-interval test waits for the right sleep

Fixes #101.

- `ManualClock::sleeping_for(duration)` counts the waiting sleeps that end
  exactly that long from now, so a test can tell a retry interval from a
  probe timeout that is running at the same time.
- `a_worker_is_probed_at_the_start_interval_until_its_probe_passes` waits
  for the 5 s wait between start probes before it moves the clock; before,
  it could move the clock while only the probe's timeout was waiting, and
  then hang. 200 runs in a row passed with all cores busy.

## 2026-12-09 · Catalogue addresses pinned to a commit

Fixes #57.

- Every `source_url` in `crates/library/models.json` and `models/*.json`
  names a commit of the model's repository in place of `main`. Each commit
  is one at which the host serves the file with exactly the entry's
  `size_bytes` and `sha256`; for 35 entries that is the newest commit.
- `qwen3.8-27b-q4-k-m`: its file on `main` changed (now 19403678976
  bytes). The entry is pinned to `a316ea5`, the newest commit that still
  serves the recorded file (18973870528 bytes, `c600de03…`), so it installs
  again unchanged. The newer file is not adopted until it has been run.
- `ModelEntry::source_revision()` returns the pinned commit, or `None` for
  a branch, a tag or a malformed address. `crates/library/tests/catalogue.rs`
  fails on any entry without one, and on an address that does not end in
  the entry's file name.
- `cargo xtask check-catalogue [<id>...]` sends one HEAD request per entry
  (redirects not followed, 30 s limit each) and compares the host's
  `x-linked-size` and `x-linked-etag` with the entry, and `x-repo-commit`
  with the pin; a missing header is a failure. It needs the network and is
  run by hand, not in CI; its comparison is unit-tested offline. On
  9 December all 36 entries matched.
- Not done here: the engine could compare a download's `content-length`
  with `size_bytes` before writing anything.

## 2026-12-08 · Protocol: shapes compatible servers send (#72 to #79)

- **Explicit nulls (#72):** `null` in an optional field means absent in
  every format's wire types; a chat chunk with `"error": null` is read as a
  chunk, and a bare error string keeps its message.
- **Messages:** a string `tool_result.content` is one text block (#73); a
  thinking block without a signature keeps its reasoning, and an empty
  signature reads as none (#74); emit drops a citation that is not in the
  format's own location shape, with a diagnostic, the same rule as the
  encoder (#75); tool input given at a block's start is held back and
  replaced by streamed non-empty fragments when they follow; given out
  before the stop if none came, after which a late fragment is left out
  with a notice. The arguments are one JSON value (#79).
- **Chat:** the in-stream error types `request_too_large` and
  `timeout_error` decode to their kinds without an HTTP status (#78).
- **Responses:** only a completed reply (or one with no status) is a
  normal end; `failed`, `cancelled` and other statuses keep their name as
  the stop reason, and a reply's error object becomes a diagnostic (#76).
  After the end, closing events and a trailing `[DONE]` are accepted and
  ignored, and an `error` event is refused as in the other formats (#77).
  A function call added twice at the same output index, or without one,
  is refused (#79).
- The repro tests are no longer ignored; they moved, with tests for the
  edges above, to `crates/protocol/tests/wire_tolerance.rs` and
  `wire_tolerance_server.rs`. Deviation: the messages wire type
  `ContentBlock::Thinking::signature` is now an `Option`; that type is the
  crate's own wire type, not the frozen hub types. No shared contract
  changed.

## 2026-12-08 · Protocol: usage totals and stream encoding cost

- **Usage totals:** the responses format's `total_tokens`, the one count
  the crate adds up from two wire values, is capped at the largest count
  instead of wrapping (whole replies and the stream's closing event). The
  chat and messages formats copy counts and add none. Tests in
  `crates/protocol/tests/usage_totals.rs` carry `u64::MAX` counts through
  every format, both directions.
- **Stream encoding in linear time:** the responses stream encoder appended
  each text or refusal delta by rebuilding the part's whole text, so a long
  reply took time in proportion to the square of its length. Parts now
  keep their text in a growing buffer (`wire/responses/part.rs`). The other
  encoders and the decoders already appended in place.
  `crates/protocol/tests/stream_cost.rs` counts the bytes each encoder and
  decoder allocates, with a counting allocator and no clock: four times the
  deltas must cost under six times the bytes, in every format, for text,
  refusal, reasoning and tool arguments, and 200,000 responses text deltas
  must stay under 16 KiB per delta.
- No wire format, shared contract or frozen type changed.

## 2026-12-08 · Model download: plain file names, a size limit, one download per file

- **File names** (`crates/library/src/file_name.rs`): `ensure_model_with`
  accepts only one plain file name (no separator, not `.` or `..`, not
  absolute, no control character or colon, not hidden, not ending in
  `.part`, a dot or a space, not a device name such as `CON` or `COM1`, at
  most 200 bytes) and returns `ModelError::InvalidFileName`
  before it creates the directory or sends a request. The manifest checks
  its entries with the same rule. A directory or a link at the model's path
  is reported as `ModelError::NotAFile` and left as it is.
- **Size limit:** a download may not exceed the spec's `size_bytes`, nor
  `MAX_DOWNLOAD_BYTES` (256 GiB) when the size is zero. A larger declared
  Content-Length is refused before the body; a longer body is cut off at the
  limit and the connection closed. Both return `ModelError::TooLarge`.
- **One download per file:** calls in one process for the same file (by the
  canonical path of the models directory) run one at a time; the later ones
  find the verified file and report `Verifying`, `Cached`. Every download
  writes its own `<file>.<pid>-<n>.part`, created new, synced and renamed
  into place only after its hash matches, so the returned path is always a
  complete, verified file.
- **No `.part` left behind (#71):** the part file is removed on every
  failure, including a transport error, a size over the limit and a caller
  that drops the download halfway. The repro
  `a_download_cut_off_halfway_leaves_no_part_file` runs without `#[ignore]`.
- Tests: `crates/library/tests/download.rs` (the former unit tests),
  `download_limits.rs`, `download_concurrent.rs`, `download_failures.rs`,
  all against local servers on loopback.
- Deferred: the per-file lock is per process. Two processes sharing one
  models directory still never return a partial file, but may both
  download. A part file left by a process that was killed is not swept.
  On Windows, a part file that is still open when a download is dropped
  cannot be removed at once and may stay; the CI runs Linux and macOS.
  The lock key is not case-folded on case-insensitive file systems.
  Of F13 (`architecture-backlog-2.md`), one download per file and the sync
  before the rename are done; resume, the free-space check, the stall limit
  and hashing off the async threads remain. Until resume exists, a dropped
  download removes its part file rather than keeping it.
  No shared contract, wire format or the frozen trait changed.

## 2026-12-09 · Tool calls without an index; a refused chunk changes nothing

Fixes #70.

- The local provider keeps a `ToolIndexer` per stream
  (`crates/provider/src/sse.rs`). A fragment with an index goes there; one
  without an index but with an id goes where that id went before, or else
  to the next index not yet used. A server that sends each call in its own
  event without an index now gets one call per id instead of a refused
  stream. A fragment with neither is still refused.
- `ToolCallAssembler::push` applies a chunk whole or not at all: a refused
  chunk leaves the assembler as it was.
- `ToolCallAssembler::finish` never gives a call an id (`call_<index>`)
  that the model gave another call; it adds a suffix instead.

## 2026-12-08 · A failed or cut-off chat stream ends with an error

Fixes #69.

- `parse_sse_line` (`crates/provider/src/sse.rs`) turns an event with an
  `error` object, and a line starting `error:`, into
  `GatewayError::Protocol` with the server's message. A null `error` field
  is not an error.
- `LocalLlama::chat` ends the stream with `GatewayError::Protocol` when the
  body ends without `[DONE]`, so a reply cut short no longer looks
  complete.
- `LineBuffer` ends a line at LF, CRLF or a bare CR (a CRLF split across
  two reads is one ending), and `finish` hands back a last line that had
  no ending.
- Deviation: both failures use the existing `Protocol` variant. Separate
  typed variants belong to F6, which changes the frozen `GatewayError` and
  waits for a decision.
- The two repros in `crates/provider/tests/stress.rs` are no longer
  ignored; unit tests cover the line endings and both error forms.

## 2026-12-08 · xtask: quiet on a closed pipe, start timeout of at least 1 s

Fixes #80.

- `cargo xtask` writes to stdout through `say!` and `note!`. For a listing
  or the usage, a closed stdout (for example `cargo xtask models | head -1`)
  ends the task with success instead of a panic. Progress lines of `fetch`
  and the smoke report are dropped on a closed stdout and the task goes
  on, so its exit status still says whether it worked.
- `--start-timeout` must be from 1 to 86400 seconds and `--max-tokens`
  from 1 to the largest 32-bit value; anything else is refused before the
  smoke test starts.
- `WorkerError::Degraded` and `WorkerError::StartFailed` now point at "the
  worker's last log lines" instead of naming a function.

## 2026-12-08 · Launch checks: the secret goes only to the worker

- **The API key comes only from the supervisor.** `LLAMA_API_KEY` is no
  longer on the llama worker's environment allow-list: a configuration
  that sets it is refused before anything starts, with or without a
  per-launch secret (`ApiKeyMode::Disabled` included). The supervisor
  still hands each launch its own secret.
- **Health probes go without the secret.** `HttpProbe::get` no longer
  sends the launch secret; the llama server's `/health` is public, so the
  secret is only sent once the worker has answered as healthy.
  `HttpProbe::get_with_secret` is there for a worker whose health path
  needs it.
- **An answer counts only from a live worker.** If the worker has exited
  by the time a start probe is answered, the answer came from something
  else on the port: the start fails (`StartFailed`), or a restart is
  counted as a crash, and the endpoint is not handed out.
- **The steady probe's kill goes through the child handle**, which only
  signals a process that has not been reaped yet, instead of a raw pid.
- Tests: `crates/llama/tests/hardening.rs` (API key in the environment
  with no secret), `crates/worker/tests/probe.rs` (an answer after the
  worker exited, with a probe the test releases), `crates/worker/src/spec.rs`
  (which probe sends the secret). The crash stand-in in the llama tests now
  stays up until its first start is done, since an early exit is no
  longer taken for a start.
- Still open: the port is chosen and released before the worker binds it
  (F22). A process that takes the port in between and answers while the
  worker is alive is not detected.

## 2026-12-08 · Memory held for a start until its server is healthy

Fixes #68.

- `RamGate` gains `reserve(model_bytes) -> Result<Reservation, RamDenial>`
  with a default that only calls `admit` and holds nothing, so an existing
  gate, the engine's included, keeps working unchanged.
- `ReservingGate` (`crates/inference-core/src/gate/reserving.rs`) wraps a
  gate: each admission asks the wrapped gate about its own bytes plus
  every reservation still held, one admission at a time. A refusal says
  how much is held for models still starting.
- The supervisor asks through `reserve` on every start and restart and
  keeps the `Reservation` in the launch: released once the start probe
  says healthy (the memory is then in use, and a gate that reads the
  machine sees it), or when the launch ends or is stopped.
- To get the effect, the engine wraps its gate in one `ReservingGate` and
  hands it to every supervisor. Without that, behaviour is as before.
- Tests: unit tests for reservations (including eight threads racing for a
  budget of three), and `crates/llama/tests/gate.rs`: two supervisors
  sharing a gate with room for one, and a stopped start giving its memory
  back.
- `gate.rs` became `gate/mod.rs` plus `gate/reserving.rs`.
