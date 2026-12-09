# Isonomic Inference: architecture review and optimization plan

Reviewed on 2026-12-06 at `eaf48a0`, from [spec.md](spec.md), the status
docs and the code. The spec says what the repo must do and
[status.md](status.md) what is built; this file says how the parts fit, where
the risks are, and what to do next. Every remaining feature has an issue-ready
description in [architecture-backlog.md](architecture-backlog.md) (F1 to F12) and
[architecture-backlog-2.md](architecture-backlog-2.md) (F13 to F23).

How to read the findings: **confirmed** means reproduced or read directly in
the code named; **to verify** means it depends on the model server build and
must be checked against the tested build (b12387) before work starts.

## 1. Architecture

A Rust library plus one supervised process per loaded model. The engine owns
everything about the machine and the user (binary path, memory gate, model
directory, hardware profile, router, HTTP endpoint); this repo owns running a
model safely and speaking to it.

```
engine (out of repo)
  │ binary path · RamGate · models dir · LlamaConfig
  ▼
provider ── InferenceProvider (frozen) ── LocalLlama
  │ ensure_running / touch            │ HTTP on loopback, bearer secret
  ▼                                   ▼
llama ── LlamaConfig → WorkerSpec    model server process (own group,
  ▼                                   allow-listed env, guardian)
worker ── WorkerSupervisor: gate → launch → probe → monitor/probe/idle tasks
  ▼
inference-core ── chat types (frozen) · RamGate · Clock · tool-call assembler

library ── manifest (36 models, compiled in) · verified download
protocol ── Conversation hub ↔ messages / chat / responses (pure; used by
            the engine's gateway, not yet by the local provider)
testkit · xtask ── fake server, stand-ins, DeadPort · smoke, fetch
```

Dependency direction is strictly downward; `protocol` depends on no other
crate here and `inference-core` has no process, network or file code.

## 2. Components

| Crate | Responsibility | Key types | Size |
| --- | --- | --- | --- |
| `inference-core` | Shared vocabulary and seams | `ChatRequest`, `ChatChunk`, `RamGate`, `Clock`, `ToolCallAssembler` | 1.1k lines |
| `worker` | Lifecycle of one external program serving one model | `WorkerSpec`, `WorkerSupervisor`, `ServiceState`, `Guardian` | 1.5k |
| `llama` | The model server's command line, health path, key variable | `LlamaConfig`, `ServerMode`, `LlamaSupervisor` | 0.5k |
| `provider` | Frozen trait and the local provider | `InferenceProvider`, `LocalLlama`, `GatewayError` | 0.7k |
| `library` | Catalogue and hash-verified download | `Manifest`, `ModelEntry`, `ensure_model` | 0.7k |
| `protocol` | Pure translation between a hub conversation and three wire formats | `Conversation`, `WireClient`, `StreamDecoder` | 6.5k |
| `testkit`, `xtask` | Hermetic test support; smoke test and fetch | `FakeModelServer`, `DeadPort` | 0.9k |

What is solid and should not be reopened: the launch hardening (environment
from an allow-list, loopback, per-launch port and secret kept off the command
line, process group, guardian that survives SIGKILL of the parent); the
single task that owns each worker and orders its starts, stops and
restarts (`crates/worker/src/actor/`, since #84); the injected clock on every policy wait; the `.part`-then-rename download; and
the protocol crate's limits, diagnostics and constant-memory decoders.

## 3. Data flow

**Chat request.** `LocalLlama::chat` → capability check → `ensure_running`
(fast path if `Healthy`; otherwise validate spec → `RamGate::admit(file
size)` → spawn → probe until 200 or the start deadline) → `POST
/v1/chat/completions` with `stream: true` and the launch secret → bytes →
the protocol crate's `SseParser` and chat decoder, under its limits →
`ChatStreamDecoder` → one `ChatChunk` per event (answer, reasoning,
tool-call fragments) → caller. Every chunk calls `touch`, which resets the idle timer.

**Embeddings.** Same start path against an instance launched with
`--embeddings` (and `--pooling` when `LlamaConfig::pooling` is set); one
`POST /v1/embeddings` per batch of inputs, in order, each reply read
straight into `f32` vectors and checked for count and length; a refused
batch is retried one input at a time to name the input.

**Lifecycle.** Three tasks per healthy worker: the *monitor* owns the child
(reap → breaker window → backoff → gate → relaunch → probe), the *steady
probe* kills a hung server after two failed probes, the *idle watcher* stops
the worker after the idle timeout. State is a `watch` channel.

**Model acquisition.** `Manifest::builtin()` → `ModelEntry::spec()` →
`ensure_model`: hash the cached file if present, else stream to `.part`
hashing as it goes, rename on match.

**Remote models (engine side).** `Conversation` → `WireClient::emit` →
engine's HTTP → `StreamDecoder` / `parse_body` / `decode_error`.

## 4. Risks

Ordered by severity. R1 to R3 are defects in merged code.

| # | Risk | Evidence | Fix |
| --- | --- | --- | --- |
| R1 | **A request during a crash restart starts a second worker.** While the monitor waits out its backoff the state is `Starting`; `ensure_running` only short-circuits on `Healthy`, so it passes the gate and launches again, and one second later the monitor launches too. Two servers hold the same model in memory, the gate was asked about one, and two monitors now write the same state channel. | **Confirmed** by the test `a_request_during_a_crash_backoff_joins_the_restart` in `crates/llama/tests/lifecycle.rs`, which is `#[ignore]`d until the fix: after a kill and a request during backoff the stand-in records three launches and two workers are alive (`supervisor.rs` `ensure_running`, `tasks.rs` `run_monitor`). | F1 |
| R2 | **Idle unload can stop a model mid-request.** Activity is recorded at request start and on each streamed chunk only. A long prompt evaluation or a large embedding batch produces no chunk; on the Intel test machine a 9B model reads 2.5 tokens per second, so an 8K prompt takes far longer than the 5-minute idle timeout. | Confirmed by reading: `run_idle_watcher` looks at `last_used` only; nothing counts requests in flight. | F2 |
| R3 | **`stop` cannot interrupt a first start.** `ensure_running` holds the control lock for the whole start (up to 120 s); `stop`, `pid`, `endpoint` and the steady probe all wait on it. Quitting the app during a slow load waits for the load. | Confirmed by reading `supervisor.rs`. | F3 |
| R4 | The gate is asked about the file size only. Context window, request slots and (later) a vision projector also reserve memory; #21 measured the difference between an 8K and a 262K context as minutes of load time. | `tasks::admit`. | F7 |
| R5 | A crash mid-stream surfaces as a transport error, not `ServerCrashed`; an HTTP error body from the server (for example a prompt over the context window) is discarded by `error_for_status`. Requests have no time-to-first-byte limit. | `local.rs`. | F6 |
| R6 | The local provider's stream parser has no line limit and silently reads a non-numeric embedding value as `0.0`. The protocol crate already has bounded decoding. | `sse.rs` `LineBuffer`, `local.rs` embeddings. | F4, F10 |
| R7 | Arguments that make the server fetch a model from the network itself were not reserved, so `extra_args` could bypass the verified download. Fixed (F8, 9 Dec): every such argument of b12387 is reserved, with `_` read as `-` as the server does. | `RESERVED_ARGS`. | F8 |
| R8 | No server build was pinned or checked at launch; flags have changed meaning between builds (#49 found the template engine default). Fixed (F11, 9 Dec): a configured minimum build is checked before the gate. | status.md, #49 entry. | F11 |
| R9 | Off Unix the guardian is a no-op and there is no process group, which the launch rules forbid. Not reachable today (CI and targets are Linux and macOS) but nothing refuses it. | `process.rs` `cfg(not(unix))`. | F20 |
| R10 | The restart backoff does not reset while a worker stays loaded. The attempt counter lives as long as one monitor task: it starts again at 1 s after a stop, an idle unload, a refused restart or a `reset`, but a worker that is never unloaded (idle unload off, or in constant use) waits the full 60 s from its seventh crash on, however far apart the crashes are. | `run_monitor`, `attempt`. | F12 |
| R11 | Verification debt: 28 catalogue entries are still drafts, no real-model tool-call run, fuzzing has not run under a sanitizer, the benchmark numbers are lower bounds. | status.md. | F21 |
| R12 | Port chosen then released before the worker binds it. A launch whose port was taken is retried on a new port (F22, 9 Dec); a holder that answers while the worker is still alive is not taken for the worker: a healthy answer counts only after the worker logs that it listens on its address (9 Dec). | `alloc_loopback_addr`, `retry_on_taken_port`. | F22 |

## 5. Optimizations

### Model loading

- **Probe faster while starting (F9).** The start loop probes, then sleeps
  5 s, so with the production default a model that loads in 0.8 s (the
  embedding model in #23) is reported ready up to 5 s late. The smoke test
  already overrides the interval to 250 ms for this reason. Probe at 100 ms
  doubling to the 5 s ceiling: readiness shortly after the true load time
  for a handful of extra loopback probes.
- **Tell the gate the real cost (F7).** Pass an estimate (file + context +
  slots) so the gate can refuse a load that would swap; swapping is what
  turned the #39 benchmark into lower bounds.
- **Own the launch tuning (F8).** GPU layers, threads, batch size and memory
  locking are today free-form `extra_args`. Typed fields let the engine's
  hardware profile set them and let tests pin the command line. On Apple
  silicon and GPUs, offloading layers is the single largest speed lever; the
  Intel build is CPU only. **To verify** flag names per build.
- **Preload.** `ensure_running` is already callable by the engine before the
  first message; document it as the preload entry point rather than add API.

### Memory

- **One start at a time (F1)** is also the largest memory fix: today a crash
  under load can double resident model memory.
- **Stream buffer (F4).** `LineBuffer::push` allocates a `Vec` per line by
  `drain().collect()`, a `String` per line, a `Vec<String>` per network read
  and a full JSON tree per event; the protocol decoder holds one line and one
  event under limits. Moving onto it removes the duplicate parser.
- **Embeddings (F10).** Deserialize straight into `Vec<f32>` instead of a
  JSON tree of `f64` (roughly 4× less transient memory per vector), and cap
  the input batch.
- **Log ring.** 50 lines without a per-line cap: a server that prints one
  very long line holds it. Truncate lines at a fixed length (part of F16).

### Performance

- **Fast path lock.** A healthy `ensure_running` takes the async control
  lock to clone the endpoint on every request. Publishing the endpoint on a
  `watch` channel removes the lock from the request path and is what makes
  F3 possible.
- **Cached-model check (F14).** `ensure_model` re-hashes the whole file on
  every call: about 3 GB for the default chat model and 22 GB for the
  largest, read and hashed before each use. A verified marker (size, mtime,
  hash) keeps the guarantee for an unchanged file at the cost of one `stat`.
  This changes spec wording, so it needs approval.
- **Hashing off the async threads.** Download and cache hashing run SHA-256
  inline on runtime worker threads in 1 MB steps; move to `spawn_blocking`
  (part of F13).
- **Progress events.** One callback per network chunk (thousands per
  second on a fast link); coalesce to a fixed rate through the clock (F13).

### Batching

- **Embedding batches (F10).** The whole input list goes out as one request
  to a one-slot server. Split by count and by estimated tokens against the
  context window, keep order, and surface which input was too long.
- **Slots.** `-np 1` is right for chat on a desktop. For an embedding
  instance, more slots raise throughput for indexing jobs at a memory cost;
  make it a profile decision once F7 lets the gate price it. **To verify**
  the gain on real hardware before changing any default.
- **Prompt reuse.** Multi-turn chat resends the whole history. **To
  verify** that the tested build reuses the cached prefix by default with
  one slot; if not, send the request flag for it (part of F8).

### API

- **Usage and timings (F5).** The stream carries no token counts, so Chat
  cannot show tokens per second or context fill, and the engine cannot meter.
- **Request controls (F15).** `ChatRequest` has temperature and max tokens
  only: no stop sequences, top-p, seed or structured output, all of which
  the protocol hub already models.
- **Typed failures (F6).** Context overflow, mid-stream crash and time-out
  should be states a caller renders, like the existing three.
- **One parser (F4).** Local and remote paths then agree on reasoning,
  tool-call and limit behavior by construction.
- F5, F15 and F17 touch the frozen chat types and need a numbered decision
  each (the next is Decision 6); F6 adds `GatewayError` variants, which the
  engine matches on, so it is a shared-contract change. The backlog entries
  say so.

## 6. Remaining features, prioritized

P0 is correctness of what is merged; P1 is what Chat and the engine need for
a complete local experience; P2 widens capability; P3 is reserved scope and
verification debt. Each row is one issue (label `feature`); the descriptions
are in the backlog files.

| # | P | Feature | Size | Needs |
| --- | --- | --- | --- | --- |
| F1 | P0 | One start at a time: a request during a restart joins it | M | — |
| F2 | P0 | Requests in flight keep the model loaded | S | — |
| F3 | P0 | Stop interrupts a start; endpoint without the lock | M | F1 |
| F4 | P1 | Local provider decodes its stream with the protocol crate | M | done (9 Dec) |
| F5 | P1 | Token usage and timings on the stream | M | Decision; F4 |
| F6 | P1 | Typed errors: context overflow, mid-stream crash, time-out | M | Shared contract |
| F7 | P1 | Memory gate is asked about the whole load, not the file | S | Shared contract |
| F8 | P1 | Launch tuning owned by the config; network-fetch arguments reserved | M | done (9 Dec): `LaunchTuning`, fetch arguments reserved |
| F9 | P1 | Faster readiness: start probe backs off from 100 ms | S | done (9 Dec) |
| F10 | P1 | Embeddings: batching, typed parsing, pooling and dimensions | M | done (9 Dec): batches by count |
| F11 | P1 | Server build check at launch | S | done (9 Dec): `minimum_build`, `TESTED_BUILD` |
| F12 | P1 | Restart backoff resets after a stable period | S | done (9 Dec) |
| F13 | P1 | Downloads: resume, free-space check, cancel, single flight | L | done (9 Dec): resume, free space, stall limit |
| F14 | P2 | Verified marker for cached models | S | Approval (spec) |
| F15 | P2 | Request controls: stop, top-p, seed, structured output | M | Decision |
| F16 | P2 | Worker metrics and state reasons | M | done (9 Dec) |
| F17 | P2 | Vision input: projector file and image content | L | Decision |
| F18 | P2 | Multi-file weights in the catalogue and downloader | M | done (9 Dec): `files`, `ensure_model_files` |
| F19 | P2 | Per-request keep-alive and explicit unload | S | done (9 Dec) |
| F20 | P3 | Refuse to start a worker where no guardian exists | S | done (9 Dec) |
| F21 | P3 | Verification debt: drafts, tool-call run, sanitizer fuzz, benchmark | M | Hardware |
| F22 | P3 | Port handoff without the bind race | S | done (9 Dec): retry on a new port |
| F23 | P3 | Speech and image workers (reserved crates) | L | A spec per worker |

Suggested batches, in this order: **A** F1, F2, F3 (the P0 defects, all in
the supervisor; nothing else starts before these); **B** F4, F9, F12
(provider and readiness, no contract change); **C** F6, F7, F8, F11 (errors,
launch and gate; F6 and F7 change a shared contract); **D** F10, F13; then
decisions for F5, F15, F17.

Not issues here, because they belong to the engine or are decisions about a
shared contract:
the model gateway and its blob store, the router and remote providers, the
real memory gate and hardware profile, whether the protocol crate's server direction stays, and
catalogue updates without a release.

## 7. Method and limits of this review

- Read in full: `worker`, `llama`, `provider`, `library/download`,
  `inference-core` gate, clock and chat types. Read by structure and status
  doc: `protocol` (its own gate is met and fuzzed).
- R1 is reproduced by a hermetic test that is in the tree but `#[ignore]`d
  because it fails until F1 is fixed (kill the worker, call `ensure_running`
  during the backoff, advance the clock): the stand-in records three
  launches and two workers stay alive. Run it with
  `cargo test -p isonomic-llama --test lifecycle -- --ignored`. R2 and R3
  were found by reading and have no test yet.
- Nothing was run against a real model server or model. Every statement
  about the server's flags or defaults is marked **to verify**.
