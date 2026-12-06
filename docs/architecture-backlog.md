# Isonomic Inference: remaining features, F1 to F12

Issue-ready briefs for the list in [architecture.md](architecture.md),
section 6. One issue per brief, label `feature`, title as the heading. F13
to F23 are in [architecture-backlog-2.md](architecture-backlog-2.md). Every
brief follows the repo's shape: Context, Acceptance criteria, Files in scope,
Out of scope. All tests are hermetic and move time with `ManualClock`.

## F1 · One start at a time: a request during a restart joins it (P0)

**Context.** While the monitor waits out a crash backoff the state is
`Starting`. `ensure_running` only returns early on `Healthy`, so a request
in that window passes the gate and launches a second worker; the monitor
then launches its own. Reproduced by the test
`a_request_during_a_crash_backoff_joins_the_restart` in
`crates/llama/tests/lifecycle.rs`, which is `#[ignore]`d because it fails
today: three launches recorded, two workers alive.

**Acceptance criteria.**
- A request that arrives while a start or restart is in progress waits for
  it and gets its endpoint or its error; no second process is ever spawned.
- The gate is asked once per launch.
- The ignored test above loses its `#[ignore]` and passes: it kills the
  worker, calls `ensure_running` during the backoff, advances the clock, and
  asserts two launches in all, one live worker and `restart_total == 1`.
- A waiting request is released with a typed error when the breaker trips or
  the gate refuses the restart.

**Files in scope.** `crates/worker/src/supervisor.rs`, `tasks.rs`, tests in
`crates/llama/tests/lifecycle.rs`, `docs/status.md`.

**Out of scope.** Changing backoff numbers or the breaker.

## F2 · Requests in flight keep the model loaded (P0)

**Context.** Idle unload looks at the last `touch` only. A long prompt
evaluation or embedding batch yields no chunk, so the idle watcher can stop
the worker in the middle of a request.

**Acceptance criteria.**
- The supervisor hands out an activity guard; while any guard is alive the
  idle watcher does not unload. Dropping the last guard restarts the timer.
- `LocalLlama` holds a guard from request start until the stream ends or is
  dropped, and for the whole embeddings call.
- Test: a fake server that delays its first byte past the idle timeout; the
  worker is still running when the reply arrives, and unloads afterwards.

**Files in scope.** `crates/worker/src/supervisor.rs`, `tasks.rs`,
`crates/provider/src/local.rs`, `crates/testkit/src/fake_server.rs`, tests.

**Out of scope.** Per-request keep-alive (F19).

## F3 · Stop interrupts a start; endpoint without the lock (P0)

**Context.** `ensure_running` holds the control lock for the whole start, up
to the 120 s start timeout. `stop`, `pid`, `endpoint` and the steady probe
wait behind it, so quitting during a slow load blocks until the load ends.

**Acceptance criteria.**
- `stop` during a start kills the starting worker within the stop grace and
  the pending `ensure_running` returns a typed "stopped" error.
- The endpoint and pid are published on a watch channel; the healthy path of
  `ensure_running` takes no async lock.
- Test: a stand-in that never becomes healthy, `stop` called mid-start,
  process gone and state `Stopped` without advancing to the start deadline.

**Files in scope.** `crates/worker/src/supervisor.rs`, `tasks.rs`,
`spec.rs` (error variant), lifecycle tests.

**Out of scope.** F1's joining logic, which lands first.

## F4 · Local provider decodes its stream with the protocol crate (P1)

**Context.** `provider/src/sse.rs` is a second, unbounded parser for the
chat stream. The protocol crate's chat decoder is bounded, fuzzed and
already handles reasoning and tool-call fragments. This is the follow-up
named in `docs/PROGRESS.md`.

**Acceptance criteria.**
- `LocalLlama::chat` feeds bytes to the protocol chat `StreamDecoder` and
  maps deltas to `ChatChunk`; `sse.rs` is deleted or reduced to the mapping.
- A line or event over the limit is a `GatewayError::Protocol`, with a test.
- Existing provider tests pass unchanged; frozen types are untouched.

**Files in scope.** `crates/provider/**`, `docs/status.md`.

**Out of scope.** Changes to the protocol crate's public surface.

## F5 · Token usage and timings on the stream (P1, needs a decision)

**Context.** `ChatChunk` carries no token counts. Chat cannot show speed or
context fill and the engine cannot meter local use.

**Acceptance criteria.**
- Omar approves the addition as a numbered decision before code is written.
- An optional `usage` (prompt, completion and reasoning tokens) on the final
  chunk, empty by default and additive; the request asks the server to
  include usage in the stream.
- The fake server emits a usage event; a test reads it from the last chunk.
- Server timing fields, if present on the tested build, are surfaced or
  explicitly deferred in `docs/status.md`.

**Files in scope.** `crates/inference-core/src/chat.rs`, `crates/provider`,
`crates/testkit`, docs. Label `needs-master`.

**Out of scope.** Pricing; `cost` stays zero for local inference.

## F6 · Typed errors: context overflow, mid-stream crash, time-out (P1)

**Context.** `error_for_status` discards the server's error body; a crash
mid-stream is a transport error; nothing bounds the wait for the first byte.

**Acceptance criteria.**
- A non-2xx reply is decoded (protocol `decode_error`) into a typed error; a
  prompt over the context window is its own `GatewayError` variant carrying
  the limit when the server reports it.
- A stream that ends because the worker died yields `ServerCrashed` with the
  last log lines.
- A time-to-first-byte limit, waited through the `Clock`, with a test that
  advances the clock.

**Files in scope.** `crates/provider/src/provider.rs` (`GatewayError` only,
not the trait), `local.rs`, `crates/testkit`, tests. The engine matches on
`GatewayError`, so new variants change a shared contract: label
`needs-master`.

**Out of scope.** Retrying a failed request.

## F7 · Memory gate is asked about the whole load, not the file (P1)

**Context.** `admit` passes the model file's size. Context window, slots and
a projector also reserve memory, so a gate with headroom for the file can
still admit a load that swaps.

**Acceptance criteria.**
- The gate receives a load estimate: file bytes, context tokens, slots and
  extra file bytes. The old single-number call keeps working through a
  default method, so existing gates compile.
- `LlamaConfig` fills the estimate; `FixedGate` uses file bytes as before.
- Tests: the estimate reaches the gate on a first start and on a restart.

**Files in scope.** `crates/inference-core/src/gate.rs`,
`crates/worker/src/{spec,tasks}.rs`, `crates/llama/src/config.rs`. The gate
is a contract with the engine: label `needs-master`.

**Out of scope.** The formula that turns an estimate into bytes: the
engine's real gate owns it.

## F8 · Launch tuning owned by the config; network-fetch arguments reserved (P1)

**Context.** GPU layers, threads, batch size and memory locking are passed
as free-form `extra_args`, and the server's own "download this model"
arguments are not reserved, which would bypass the verified download.

**Acceptance criteria.**
- Typed optional fields on `LlamaConfig` for GPU layers, threads, batch size
  and memory locking; unset sends nothing, so today's command line is
  unchanged byte for byte (existing test).
- Their flags and every argument that makes the server fetch a model or read
  a remote URL are added to `RESERVED_ARGS`, each checked against the tested
  build's help output and listed in `docs/status.md`.
- Tests for each field's arguments and for a refused fetch argument.

**Files in scope.** `crates/llama/src/config.rs`, `crates/llama/tests`,
`docs/spec.md`, `docs/status.md`.

**Out of scope.** Choosing values: the engine's hardware profile does.

## F9 · Faster readiness: start probe backs off from 100 ms (P1)

**Context.** The start loop probes every 5 s, so a model that loads in under
a second is reported ready up to 5 s late. The smoke test already overrides
the interval to 250 ms.

**Acceptance criteria.**
- While starting, probes run at 100 ms doubling to the configured ceiling
  (5 s); steady-state probing is unchanged.
- `docs/spec.md` states the new schedule in the same pull request.
- Test on `ManualClock`: a worker healthy after 300 ms is reported healthy
  by 400 ms; the 120 s deadline still holds.

**Files in scope.** `crates/worker/src/{spec,supervisor,tasks}.rs`,
`crates/worker/tests/spec.rs`, `xtask/src/smoke.rs`, docs.

**Out of scope.** Changing the start timeout.

## F10 · Embeddings: batching, typed parsing, pooling and dimensions (P1)

**Context.** The whole input list goes out as one request; the reply is
parsed through a JSON tree, and a value that is not a number becomes `0.0`.

**Acceptance criteria.**
- Inputs are sent in batches (a configurable count), order preserved, with
  activity kept alive between batches.
- The reply deserializes straight into `f32` vectors; a non-number, a
  missing vector or vectors of different lengths is a protocol error.
- An input the server rejects as too long is reported with its index.
- Pooling is a typed field on `LlamaConfig` for embedding launches.
- Tests for each of the above against the fake server.

**Files in scope.** `crates/provider/src/local.rs`,
`crates/llama/src/config.rs`, `crates/testkit/src/fake_server.rs`, tests.

**Out of scope.** Changing `EmbedRequest` or `Embeddings` (frozen).

## F11 · Server build check at launch (P1)

**Context.** No server build is pinned; #49 found a default that differs
between builds. A wrong build fails late and unclearly.

**Acceptance criteria.**
- A function reads the binary's version output (same allow-listed
  environment, bounded through the `Clock`) and returns the build number.
- `LlamaConfig` takes an optional minimum build; an older or unreadable
  build is a typed error before the gate is asked.
- The tested build number lives in one constant and in `docs/status.md`.
- Tests with stand-ins: new enough, too old, garbage output, hang.

**Files in scope.** `crates/llama/src/**`, `crates/worker/src/spec.rs`
(error variant), `xtask/src/smoke.rs`, docs.

**Out of scope.** Bundling or downloading the binary.

## F12 · Restart backoff resets after a stable period (P1)

**Context.** The monitor's attempt counter only grows for as long as one
monitor task lives. A stop, an idle unload, a refused restart or a `reset`
ends that task, and the next start counts from 1 s again. A worker that is
never unloaded (idle unload off, or in constant use) keeps its counter, so
from its seventh crash on every restart waits the full 60 s, however far
apart the crashes are.

**Acceptance criteria.**
- After the worker has been healthy for the breaker window (10 minutes)
  without being unloaded, the next crash restarts after 1 s again.
- The breaker's count is unchanged.
- Test: crash, restart, advance 10 minutes healthy, crash, assert a 1 s
  backoff.

**Files in scope.** `crates/worker/src/tasks.rs`, lifecycle tests,
`docs/spec.md`.

**Out of scope.** The breaker thresholds.
