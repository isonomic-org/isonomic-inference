# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Older entries are in
[status-archive-3.md](status-archive-3.md) (9 December 2026),
[status-archive-2.md](status-archive-2.md) (6 to 8 December) and
[status-archive.md](status-archive.md) (before that).

## 2026-12-09 · Keep a model loaded longer, or unload it now (F19)

Fixes #121.

- `WorkerSupervisor::keep_loaded_for(duration)` holds off idle unload
  until that long from now. The longest extension asked for wins; a
  shorter one asked later never shortens it. The worker is unloaded at the
  first idle check (every half idle timeout) after both the idle timeout
  and the extension have passed. It does not start the worker, and holds
  across crash restarts.
- `WorkerSupervisor::unload()` frees the memory without waiting for the
  idle timeout: it stops the worker as soon as no request is in flight (no
  `ActivityGuard` held). A request that starts meanwhile keeps it loaded
  until that request ends; the same check as idle unload decides a
  request that starts at that moment. It returns once the worker is gone,
  at once if nothing runs, and ends a start or a restart under way when no
  request waits on it. The state's reason is the new `StateReason::Unload`.
- `unload` and `stop` drop pending extensions, so the next start gets the
  plain idle timeout. Nothing changes on `ChatRequest`: the engine calls
  these on the supervisor.
- Tests: `crates/worker/tests/keep_alive.rs` on `ManualClock` (an
  extension holds the worker past the idle timeout until it ends and a
  shorter one does not shorten it; without one the timeout is unchanged;
  unload waits for the request in flight and then stops the worker without
  the clock moving; unload drops the extension). 100 runs in a row passed
  with all cores busy.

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
  start), gate, start failed, breaker. `subscribe_changes()` streams each
  state with its reason; `subscribe()` is unchanged.
- Every log line, the worker's and the supervisor's own, is cut at
  `MAX_LOG_LINE` (4096 bytes) at a character boundary. Before, only the
  worker's output was cut, and its `[stderr] ` prefix came on top.
- `LocalLlama::chat` records the time from sending a request to its first
  streamed chunk with `WorkerSupervisor::record_first_chunk`, measured on
  the supervisor's clock (`now()`). Only the last request's time is kept;
  the engine reads it from the snapshot. Nothing is exported.
- Tests: `crates/worker/tests/metrics.rs` (the snapshot across a start, a
  crash and an idle unload; the gate, hung and stop reasons; long log
  lines) and `crates/provider/tests/first_chunk.rs`, on `ManualClock`.
  100 runs in a row passed with all cores busy.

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
