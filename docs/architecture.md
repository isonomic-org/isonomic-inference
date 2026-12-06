# Isonomic Inference: architecture review and optimization plan

Reviewed 2026-12-06 at `eaf48a0` (main after #52). Sources: `CLAUDE.md`,
[spec.md](spec.md), [status.md](status.md), [PROGRESS.md](PROGRESS.md) and
every source file outside `crates/protocol/src/wire`, which was read through
its status document and limits only. This is a review: no code changed.

How to read the findings. **Confirmed** means reproduced with a throwaway
test that was deleted afterwards. **Read** means it follows from the code as
written but was not run. **To verify** means it depends on the behavior of
the model server build (b12387 is the only one tested) and must be checked
against that build before anyone acts on it.

## 1. Current architecture

A Rust workspace of seven crates and `xtask`. No UI, no HTTP endpoint, no
router. The engine links the library, supplies the server binary path, the
real memory gate and the models directory, and owns everything remote.

```
engine (out of repo): gateway, router, hardware profile, real RamGate
   │ InferenceProvider (frozen)                │ WireClient (pure)
   ▼                                           ▼
provider ── LocalLlama ── reqwest ──┐       protocol  (no dependency on,
   │                                │        or from, any other crate here)
   ▼                                │ loopback HTTP + bearer secret
llama (command line, /health)       ▼
   ▼                        llama.cpp server process (one model, one job)
worker (lifecycle, guardian) ── spawns ──▲
   ▼
inference-core (types, RamGate, Clock)      library (manifest, download)
```

Dependency direction is strictly downward: `provider → llama → worker →
inference-core`; `library → inference-core`; `protocol` stands alone.

## 2. Components

| Crate | Size | Responsibility | State |
| --- | --- | --- | --- |
| `inference-core` | 0.9 k lines | Frozen chat and embedding types, tool types and `ToolCallAssembler`, `RamGate` with `FixedGate`, `Clock` with `SystemClock` and `ManualClock` | Stable; approved additions: Decisions 4 and 5 |
| `library` | 0.7 k | 36-entry manifest compiled in (30 chat, 6 embedding; 8 confirmed, 28 draft), defaults by memory, download with streaming SHA-256 and `.part` rename | Works; no resume, no stall limit |
| `worker` | 1.2 k | One external process per `WorkerSpec`: lazy start, gate, probes, backoff, breaker, idle unload, allow-listed environment, loopback, per-launch secret, process group, guardian | Works; three lifecycle defects (section 5) |
| `llama` | 0.5 k | The server's command line (`--host --port -m -c -np -rea --jinja`, `--embeddings`), `/health`, `LLAMA_API_KEY`, reserved arguments | Thin and correct |
| `provider` | 0.6 k | Frozen `InferenceProvider`; `LocalLlama`: streaming chat, embeddings, reasoning policy, typed errors, no proxy | Works; own stream parser, no limits |
| `protocol` | 5.4 k | Hub `Conversation`; messages and chat client direction; server direction and responses behind `server`; limits; constant-memory decoders; fuzz targets | P1a gate met; not yet used by `provider` |
| `testkit` | 0.5 k | Fake model server, stand-in scripts, `DeadPort`, wait helpers | Deterministic since #52 |
| `xtask` | — | `smoke`, `models`, `fetch` | Smoke passed once, on Intel |

## 3. Data flow

**Chat request.** `LocalLlama::chat` → capability check → `ensure_running`
(touch; if not healthy: validate spec, ask the gate with the model file's
size, pick a loopback port and a 32-byte secret, spawn with a cleared
environment in a new process group, start the guardian, probe `/health`
until 200 or the start deadline) → POST `/v1/chat/completions` with
`stream: true` and the bearer secret → bytes → `LineBuffer` →
`parse_sse_line` → `ChatChunk { delta, reasoning, finish_reason,
tool_calls }`. Every chunk touches the idle timer. Dropping the stream
drops the connection, which is the only cancellation there is.

**Embeddings.** Same start path against an instance launched with
`--embeddings`; one POST, the whole reply parsed as a JSON tree, then copied
into `Vec<Vec<f32>>`.

**Lifecycle.** After the first healthy probe three tasks run per launch
generation: the monitor (owns the child; reap, breaker window, backoff,
gate, relaunch, probe), the steady probe (every 30 s; two failures kill the
process so the monitor restarts it) and the idle watcher (checks at half
the idle timeout; stops the group after 5 minutes without a touch). A
deliberate stop bumps the generation so older tasks exit.

**Model files.** `Manifest::builtin` → `ModelEntry::spec` → `ensure_model`:
re-hash a cached file, otherwise stream to `.part`, hash while writing,
rename on a match. The engine passes the resulting path to `LlamaConfig`.

**Remote calls (engine).** `Conversation` → `WireClient::emit` → the
engine's HTTP → `StreamDecoder` → deltas. Nothing in this repo sends them.

## 4. References

- Lifecycle: `crates/worker/src/supervisor.rs` (`ensure_running`, `launch`,
  log pump), `tasks.rs` (monitor, steady probe, idle watcher, stop),
  `process.rs` (guardian, port, secret), `health.rs`, `spec.rs`.
- Server: `crates/llama/src/config.rs` (`owned_args`, `RESERVED_ARGS`,
  `ENV_ALLOW_LIST`, `DEFAULT_CONTEXT_SIZE`).
- Provider: `crates/provider/src/provider.rs` (frozen), `local.rs`, `sse.rs`.
- Types: `crates/inference-core/src/chat.rs` (frozen), `tools.rs`, `gate.rs`,
  `clock.rs`.
- Library: `crates/library/src/manifest.rs`, `download.rs`, `models.json`,
  `models/*.json`.
- Protocol: `crates/protocol/src/limits.rs`, `sse.rs`, `wire/chat/decode.rs`;
  [status-protocol.md](status-protocol.md).
- Measurements: status.md entries #21, #23 and #39 (Intel i7-8850H, 16 GB,
  CPU only). Every number below comes from them; this review measured
  nothing new.

## 5. Risks

Ordered by how much damage they do to a user.

**R1. A request during a crash restart starts a second server.
Confirmed.** While the monitor waits out its backoff the state is
`Starting` and nobody holds the control lock. `ensure_running` treats
`Starting` like `Stopped`: it asks the gate and launches. When the backoff
ends the monitor launches as well. The throwaway test (kill the worker,
call `ensure_running` during the 1 s backoff, advance the clock) ended with
two live processes and two `spawned` log lines; only the later one is
tracked in `pid`, `pgid` and `endpoint`. With a real model that is the
weights loaded twice, exactly when the machine is already in trouble, and
two monitors of the same generation. A crash while Chat is retrying is the
ordinary way to reach it.

**R2. Idle unload can stop a worker that is busy. Read.** The idle watcher
looks only at `last_used`. That is touched when a request starts and on
each streamed chunk, never while the server is still reading the prompt and
never during an embedding call. On the Intel machine prompt speed for
Qwen3.5 9B was 2.5 tokens per second (#39), so a 1,000-token prompt takes
over six minutes to its first token and the 5-minute unload kills it. Large
embedding batches hit the same wall. Nothing counts requests in flight.

**R3. Non-UTF-8 worker output ends log capture and can kill the worker.
Read.** `spawn_log_pump` uses `lines()` and loops `while let Ok(Some(..))`.
An invalid byte sequence returns an error, the task ends and the pipe's
read end closes; the worker's next write to that stream fails or raises
SIGPIPE. Model servers log token fragments, which can split a character.
The line length is also unbounded.

**R4. The provider's stream parser has no limits. Read.**
`LineBuffer::pending` grows without bound until a newline arrives, and each
push rescans it from the start. The protocol crate already caps lines at
1 MB and events at 4 MB. The peer is our own worker, so this is a
robustness gap rather than an attack surface, but it is the same gap
PROGRESS item 2 closes.

**R5. The memory gate is asked the wrong question. Read.** `admit` receives
the file size only. Real use is weights plus the context cache plus compute
buffers, and it scales with `-c` and `-np`: #21 recorded gigabytes and 127 s
of load at the full 262K context. The gate cannot see `context_size`, the
mode, or that a chat and an embedding instance are loaded together.

**R6. Errors from a live server are flattened. Read.**
`error_for_status()` discards the body, so a prompt over the context window,
a bad tool schema and a real fault all surface as `GatewayError::Http`. A
connection lost mid-stream is also `Http`, not `ServerCrashed`. Chat cannot
tell "shorten the conversation" from "the model died".
`GatewayError::ModelDownloading` is never produced.

**R7. Start latency is quantized to 5 s. Read.** The first probe runs
before the server listens and fails; the next is 5 s later. The embedding
model that loads in 0.8 s (#23, measured with the smoke test's 250 ms
interval) becomes usable after about 5 s in production.

**R8. A slow machine can kill a healthy server. Read.** Steady probes time
out after 2 s; two misses kill the process. #39 recorded load averages of
42 to 360 with swap full. A server that is generating but slow to answer
`/health` is restarted, and six such restarts trip the breaker.

**R9. Port hand-off. Read.** With no port given the supervisor binds port
0, closes it and passes the number on (deferred in status, 4 Dec). In the
start loop a passing probe is accepted before the child is checked, so
whoever took the port in that window receives the bearer secret and the
first prompt.

**R10. Cancelled start. Read.** If the caller drops `ensure_running`
mid-start, the child is killed by `kill_on_drop` but the state stays
`Starting`, `pid`/`pgid`/`live` keep the dead pid, and only the leader is
signalled, not its group.

**R11. Defaults contradict the benchmark. Read.** `default_chat_by_ram`
gives an 8 GB machine Qwen3.5 4B and a 16 GB machine Qwen3.5 9B. #39
measured those at 1.8 and 1.5 tokens per second on a 16 GB Intel Mac and
recommended 0.8B there. The table knows memory, not whether there is a GPU.
The 32 and 64 GB defaults are still drafts (hashes unconfirmed).

**R12. Evidence is thin.** One real-model run, on one CPU-only Intel
machine, under load. No Apple silicon number, no tool-call run against a
real model (open since #49), no sanitizer fuzzing, no pinned server build.

**R13. Docs drift.** PROGRESS.md still lists #49 as in review and the #52
work as "committed locally, not pushed". status.md is 17.3 KB against the
20 KB limit; the next entry needs a rotation first.

## 6. Concrete optimizations

### Performance

- **P1. Ramp the start probe** (R7): 100 ms, doubling to the 5 s ceiling.
  Saves up to 5 s on every cold start and every reload after idle unload.
  The spec says "every 5 s while starting", so this is a behavior change to
  a ported module: Omar decides.
- **P2. Keep the prompt cache warm. To verify.** With one slot, a follow-up
  turn should only process the new suffix if the server reuses the slot's
  cache. Verify that b12387 does so by default and that a side request (a
  title, a summary) between two turns does not evict it. If it does, the
  engine should serialize side requests after the turn or the launch should
  give them their own slot. At 2.5 to 50 prompt tokens per second this
  matters more than anything else on Intel.
- **P3. Make threads and GPU offload first-class launch settings. To
  verify.** `LlamaConfig` has no field for thread count or offloaded layers;
  the engine can only pass `extra_args`. Add typed fields the engine's
  hardware profile fills, reserve the arguments, and record the server's
  defaults for the pinned build in status.
- **P4. Stop rescanning the line buffer** (R4): moving the provider onto the
  protocol crate's chat decoder removes the quadratic scan and one
  `serde_json::Value` tree per token.
- **P5. Typed embedding decode.** Deserialize straight into `Vec<f32>`
  instead of a `Value` tree of `f64` numbers: roughly a tenth of the peak
  memory for a large batch and no second copy.

### Memory

- **M1. Give the gate the whole load** (R5): `admit` takes a `LoadRequest
  { model_bytes, context_tokens, slots, mode }`, or the estimate is computed
  here and passed as bytes. The engine implements `RamGate`, so this is a
  cross-repo contract: label `needs-master`.
- **M2. Requests in flight hold the model** (R2): `ensure_running` returns a
  lease whose drop touches the timer; the idle watcher never unloads while
  a lease is alive. The chat stream and the embedding call hold it.
- **M3. One launch at a time** (R1): a request that finds `Starting` waits
  on the state channel for `Healthy`, `Stopped` or `Degraded` rather than
  launching. This also frees the control lock during a start, so `stop`,
  `pid` and `endpoint` no longer block for up to the 120 s start timeout.
- **M4. Bound what is kept**: cap log lines (for example 4 KB) and decode
  them lossily (R3); cap stream lines through the protocol limits (R4).
- **M5. Context per profile.** 8,192 tokens is a safe default; the engine
  should set `context_size` from the profile and the model's
  `context_length`, and M1 lets the gate price the choice.

### Model loading

- **L1. Resume downloads.** A dropped connection at 20 GB of a 22.4 GB file
  starts again from zero. Keep the `.part`, re-hash it, continue with a
  range request, and fall back to a fresh download when the server refuses.
- **L2. Check before fetching.** Compare free disk space and the reply's
  length against `size_bytes`; refuse early with a typed error.
- **L3. Stall limit.** No wait bounds a download that stops sending. Add an
  inactivity limit through `Clock`, as CLAUDE.md requires for policy waits.
- **L4. One download per file.** Two concurrent `ensure_model` calls for
  the same entry write the same `.part`. Lock per file name.
- **L5. Re-hash cost.** The cached file is hashed in full before each reuse
  (spec, gate item 5): tens of seconds for the 22.4 GB entry if the engine
  calls `ensure_model` before every launch. Either the engine verifies once
  per session, or a sidecar records size, modification time and hash. The
  second changes specified behavior: Omar decides.
- **L6. Sync before rename.** The `.part` is flushed but not synced, so a
  power loss can leave a renamed file with missing blocks. The re-hash
  catches it later; a sync avoids the second download.
- **L7. Defaults by profile, not only by memory** (R11): add a CPU-only
  column to the defaults, and confirm the 32 and 64 GB hashes.

### Batching

- **B1. Embedding batches.** `EmbedRequest::input` is sent as one call of
  any size. Split it in the provider by count and bytes, hold the lease
  (M2) across the parts, and report a part that exceeds the model's context
  as a typed error.
- **B2. Slots for embeddings. To verify.** Chat keeps `-np 1`. The
  embedding instance could run several slots so an indexing job and a query
  do not queue behind each other. Verify how the build divides `-c` among
  slots before choosing a number.
- **B3. Queue visibility.** With one slot a second chat request waits
  inside the server, unseen. Either the provider queues explicitly (so the
  engine can show "waiting" and cancel) or it exposes how many requests are
  in flight. The lease count from M2 gives the second for free.

### API surface

All of A1 to A3 touch the frozen types: each needs a numbered decision.

- **A1. Usage and timings.** `ChatChunk` carries no token counts, so the
  engine cannot manage the context window or show speed. Add an optional
  `usage` on the final chunk (prompt, completion, and the server's timings
  when present).
- **A2. Sampling and output control.** `ChatRequest` has temperature and
  `max_tokens` only: no stop sequences, `top_p`, seed or response format.
  Structured output is already in the protocol hub; the local path cannot
  ask for it.
- **A3. Typed request errors** (R6): read the error body and add
  `ContextOverflow { limit, got }` and `BadRequest(String)`; map a
  connection lost mid-stream to `ServerCrashed` with the last log lines.
- **A4. One stream parser.** PROGRESS item 2: `provider` depends on
  `protocol` and maps deltas to `ChatChunk`. Removes `sse.rs` and R4.
- **A5. Vision.** The catalogue tags vision models, and nothing launches a
  projector file. Needs manifest fields for the second file and a launch
  argument; not before A1 to A4.
- **A6. Log privacy.** `ServerCrashed::last_logs` can carry prompt text if
  the server logs it. State in the spec that these lines are user data and
  must not leave the machine unreviewed.

## 7. Prioritized next steps

Each is one branch and one pull request. The issue-ready briefs (acceptance
criteria, files in scope, out of scope) are in
[architecture-next-steps.md](architecture-next-steps.md).

| # | Title | Covers | Needs first |
| --- | --- | --- | --- |
| 1 | A request during a restart waits instead of launching | R1, M3 | Omar: ported behavior |
| 2 | Requests in flight keep the model loaded | R2, M2 | — |
| 3 | Log capture survives any bytes | R3, M4 | — |
| 4 | Local provider on the protocol chat decoder | R4, A4, P4 | — |
| 5 | Typed errors from a live server | R6, A3 | Numbered decision |
| 6 | Ramped start probe | R7, P1 | Omar: spec change |
| 7 | Steady probe tolerant of a busy server | R8 | Omar: spec change |
| 8 | Gate sees context, slots and mode | R5, M1 | `needs-master` |
| 9 | Download: resume, checks, stall limit, lock, sync | L1–L4, L6 | — |
| 10 | Usage on the final chunk; sampling and response format | A1, A2 | Decision 6 |
| 11 | Embedding batches and typed decode | B1, P5 | — |
| 12 | Evidence run on Apple silicon; pin the server build | R12, P2, P3, B2 | The machine |
| 13 | Start hand-off and cancelled start | R9, R10 | — |
| 14 | Defaults by profile; confirm draft hashes | R11, L7 | Omar: catalogue |
| 15 | PROGRESS.md brought up to date; status.md rotated | R13 | — |

Order: 1 to 3 first (each is a way a user loses a running model), then 4
and 5 (what Chat needs to behave well), then 6 to 9. Items 10 and 8 wait on
decisions and should be raised now so they do not block later. Item 15 can
ride with the first pull request that touches the docs.

## Deferred from this review

- `crates/protocol/src/wire` was not read line by line; its losses are taken
  from status-protocol.md.
- No benchmark was run. Every "to verify" item needs the real server.
- The organization's research-sweep conventions were not available in this
  checkout; the sections follow the brief for this review.
