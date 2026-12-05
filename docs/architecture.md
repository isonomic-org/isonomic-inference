# Inference: architecture review and optimization plan

| | |
| --- | --- |
| Area | Inference (local models) |
| Repository | `isonomic-inference`, reviewed at `eaf48a0` on `main` |
| Date | 2026-12-05 |
| Inputs | `CLAUDE.md`, `docs/spec.md`, `docs/status.md`, `docs/status-protocol.md`, the source, and the SDK's `docs/interfaces/models.md` |
| Kind | Review and plan. No code was changed. |

Paths are relative to the repository root. Findings marked **(read)** come
from reading the code and have no test yet. Writing that test is the
first step of the fix.

## 1. Summary

The layering is sound. Pure types and protocol sit at the bottom. One
generic worker lifecycle sits above them, with a thin llama.cpp adapter, and
the provider implements the frozen trait on top. Hermetic tests run on an
injected clock. The weak points are at the edges of the lifecycle. A crash
restart can race a request (R1). Idle unload ignores requests that are still
in flight (R2). The memory gate is shown only the file size (R4). Extra
arguments are checked against a deny-list (R5). The chat stream can end
silently (R3). The Rust side costs microseconds per token against 2 to 16
tokens per second on the Intel test machine. Speed therefore comes from how
the server is launched and when it is loaded, not from Rust hot paths.

## 2. Current architecture

```
engine (model gateway, real RamGate, model dir, binary path)
  │  InferenceProvider (frozen)            protocol (pure, used by the gateway)
  ▼
provider::LocalLlama ── reqwest, no proxy ──► llama-server (loopback, secret)
  │ ensure_running / touch                      ▲ spawn, probe, signal
  ▼                                             │
llama::LlamaSupervisor (args, /health, mode) ──► worker::WorkerSupervisor
                                                  monitor · steady probe · idle
inference-core: chat types (frozen), RamGate, Clock, ToolCallAssembler
library: manifest (36 models), verified download
```

| Crate | Responsibility | Key files |
| --- | --- | --- |
| `inference-core` | Shared types. `RamGate`, `Clock` (`SystemClock`, `ManualClock`), tool-call assembly | `src/chat.rs` (frozen), `src/gate.rs`, `src/clock.rs`, `src/tools.rs` |
| `library` | Compiled-in manifest with licence check and default by memory. Streaming SHA-256 download to `.part`, then rename | `src/manifest.rs`, `src/download.rs` |
| `worker` | One process, one model: lazy start, probes, backoff, breaker, idle unload, allow-listed env, process group, guardian | `src/supervisor.rs`, `src/tasks.rs`, `src/process.rs`, `src/spec.rs` |
| `llama` | llama-server command line (`-c 8192 -np 1 -rea off --jinja`), reserved args, chat or embeddings mode | `src/config.rs` |
| `provider` | Frozen trait. `LocalLlama`: SSE parsing, reasoning policy, embeddings, typed errors | `src/provider.rs`, `src/local.rs`, `src/sse.rs` |
| `protocol` | Pure hub `Conversation` and the messages, chat and responses wire formats. Limits, diagnostics, fuzz targets | `src/lib.rs`, `src/wire/*` |
| `testkit`, `xtask` | Fake server and stand-in binaries. Real smoke test and fetch | `src/fake_server.rs`, `xtask/src/smoke.rs` |

## 3. Data flow

**Chat.**
1. `LocalLlama::chat` checks the capability and calls `ensure_running`.
2. The fast path returns the endpoint if the worker is `Healthy`. Otherwise,
   under the control lock: validate, ask the gate about the file size, spawn,
   then probe every 5 s until `/health` returns 200. The start timeout is
   120 s.
3. The provider builds the JSON body, adds `chat_template_kwargs` for
   reasoning and POSTs to `/v1/chat/completions` with the launch secret.
4. `LineBuffer` splits the byte stream into lines. `parse_sse_line` maps each
   line to a `ChatChunk`, and each chunk calls `touch()`. `[DONE]` ends the
   stream. Dropping the stream closes the connection, and the server stops
   generating.

**Embeddings.** The same start path in an instance started with
`--embeddings`. The whole JSON reply is parsed into a `serde_json::Value` and
copied into `Vec<Vec<f32>>`.

**Lifecycle.** The monitor owns the `Child`. On an unexpected exit it
records the restart against a 10-minute window. It either trips into
`Degraded`, or sets `Starting`, backs off, asks the gate, relaunches on a new
port with a new secret, and probes. The steady probe kills a worker after
two failed probes 30 s apart. The idle watcher stops the worker after
`idle_unload` (5 min) without a `touch`. A deliberate stop bumps
`generation` so that stale tasks exit.

**Download.** If the file exists, hash it in full. On a match it is cached;
otherwise delete it and download it again: GET, then hash and write to
`.part`, compare, rename.

## 4. Risks

| # | Risk | Where | Impact | Severity |
| --- | --- | --- | --- | --- |
| R1 | **A crash restart races a lazy start (read).** During the monitor's backoff and relaunch the state is `Starting`, and the monitor does not hold the control lock. A request sees `Starting`, takes the lock, sees `Starting` again and launches its own worker. Two servers then hold the model. `pgid` and `ctl.pid` keep only the last one. | `worker/src/supervisor.rs:188-205`, `worker/src/tasks.rs:141-170` | Double memory, an orphaned process group, wrong teardown | High |
| R2 | **Idle unload ignores in-flight work (read).** `touch` runs before the POST and then only on each chunk. Processing the prompt sends no chunks. At 5.7 prompt tokens/s (Qwen3.5 4B on Intel), a 2K-token prompt takes about 6 min, longer than the 5-minute timeout. A slow consumer has the same problem. | `worker/src/tasks.rs:254`, `provider/src/local.rs:125` | A long request is killed mid-flight | High |
| R3 | **Silent or unreadable failures.** A stream that ends without `[DONE]` or `finish_reason` looks complete. A JSON `error` event inside the stream becomes an empty chunk. `error_for_status` drops the server's error body, such as "context exceeded". Embeddings turn a value that is not a number into `0.0`. | `provider/src/local.rs:219-265`, `provider/src/sse.rs` | Truncated answers, wrong vectors, errors that cannot be shown to the user | High |
| R4 | **The memory gate under-counts.** It is asked about the file size only. The KV cache (2 × layers × KV heads × head dim × context × 2 bytes) and compute buffers are not counted. A dense 4B-class model with 36 layers and 8 KV heads of 128 at 8K context needs about 1.2 GB of KV in f16, roughly 40 % on top of the weights. Admissions are not reserved, so chat and embedding workers starting together are each admitted against the same free memory. | `worker/src/tasks.rs:88`, `inference-core/src/gate.rs:38` | Swapping, which is exactly what the gate exists to prevent | High |
| R5 | **Extra arguments use a deny-list.** `RESERVED_ARGS` blocks host, port, model and key flags, but not flags that reach the network or write files: `-hf`/`--hf-repo`, `-mu`/`--model-url`, `--rpc`, `--path`, `--log-file`, `--slot-save-path`, `--lora`. The web UI is served unless `--no-webui` is given. | `llama/src/config.rs:32` | Bypasses verified download and the loopback-only rule | Medium |
| R6 | **Download robustness.** No resume (`File::create` truncates). No cap at `size_bytes`. No lock against two concurrent fetches of one file. No stall timeout. Every reuse hashes the whole file: about 50 s for 22 GB at about 450 MB/s on a CPU without SHA extensions. A progress event goes out for every chunk. | `library/src/download.rs:79-120` | Slow cold paths. The SDK's attach and cancel model (`models.download`) is not supported | Medium |
| R7 | **The probe can kill a busy server.** The 2 s probe timeout fails twice on a saturated machine. The Intel benchmark saw load averages of 42 to 360. The server is then killed mid-generation. | `worker/src/tasks.rs:234` | A spurious crash restart | Medium |
| R8 | **Two SSE parsers.** The provider has its own; the protocol crate has a limited, fuzzed one. `LineBuffer` has no line cap and rescans the buffer from the start on every push. | `provider/src/sse.rs:105-118` | Memory is not bounded. Maintenance cost | Medium |
| R9 | **Embedding batch size.** Embedding launches set `-c 8192` but not `-b` or `-ub`. Non-causal embedding models need an input to fit in one micro-batch, 512 tokens by default, so longer inputs probably fail. | `llama/src/config.rs:237` | Long documents cannot be embedded | Medium (verify) |
| R10 | **No requirements on the server build.** No build is pinned and its version is not logged. `-ngl`, flash attention and threads are left at the build's defaults. Only Intel CPU has been measured. | `llama/src/config.rs` | Behaviour drifts between builds. Apple silicon is unmeasured | Medium |
| R11 | **Port window.** The port is freed and then bound by the server (documented). | `worker/src/process.rs:176` | A rare start failure; the retry covers it | Low |
| R12 | **The frozen trait exposes `reqwest::Error`** through `GatewayError::Http`. | `provider/src/provider.rs` | A dependency upgrade becomes a contract change | Low |

## 5. Optimization recommendations

### 5.1 Performance (latency the user sees)

- **P1. Probe faster while starting.** Probe at 100 ms, then back off to
  1 s, instead of a flat 5 s. Nomic Embed loads in 0.8 s but becomes usable
  only at the next probe, up to 5 s later. All waits go through `Clock`. This
  changes the spec's "every 5 s while starting".
- **P2. Pre-warm on intent.** `ensure_running` is already public. Document
  that the engine calls it when Chat opens or a composer gets focus. Add a
  non-blocking `prewarm()` that starts the worker and returns at once.
- **P3. Keep prompt caching effective.** With `-np 1` the server reuses the
  common prefix of the previous request (`cache_prompt` is on by default).
  Measure `--cache-reuse 256`. Evaluate the host-memory prompt cache in the
  pinned build, and `--slot-save-path` with save and restore around idle
  unload, so that switching conversations does not process the whole prompt
  again.
- **P4. Own the performance flags per profile.** `-t`/`-tb` (physical cores;
  P-cores on Apple silicon), `-ngl` (0 on Intel, all layers on Metal) and
  `-fa`. Reserve them and record them in the smoke block. Run the #39
  benchmark on Apple silicon before keeping "Qwen3.5 4B everywhere else".
- **P5. Speculative decoding, as an experiment.** Qwen3.5 0.8B as the draft
  model for 4B or 9B on profiles with headroom. Adopt it only if the
  benchmark shows more than 1.3× generation speed.
- **P6. Rust hot paths: leave them alone,** except for these:
  - deserialize embeddings into a typed struct and drop the `Value` tree,
    which for 1,000 × 768 floats is tens of MB of temporary memory;
  - scan `LineBuffer` from the last offset;
  - throttle download progress to at most 10 events per second.

### 5.2 Memory

- **M1. Estimate the load and gate on it.** Add a pure GGUF header reader in
  `library`: layers, KV heads, head dim and attention type. Compute
  `LoadEstimate { weights, kv, compute }` for a context size and KV type,
  and pass the total to `admit`. The gate's signature stays `u64`, but its
  meaning changes from file size to estimated bytes. Agree that with the
  engine. The same estimate gives the SDK's `fits` and `fit_reason`.
- **M2. Reserve memory.** Have `admit` return a guard that releases the
  memory when the worker stops. This changes the `RamGate` trait, which is
  not frozen but is the engine's contract: one small decision.
- **M3. Quantize the KV cache.** Use `-ctk q8_0 -ctv q8_0` with flash
  attention on to halve the KV memory. Use it on 8 GB and 16 GB profiles
  after a quality spot-check.
- **M4. Unload on memory pressure, not only on a timer.** Add
  `unload_if_idle()` for the engine to call on a pressure signal. Then the
  idle timeout can grow on large machines: a 13 s reload costs more than idle
  memory there. Keep mmap (the default): after an unload the file pages stay
  in the page cache, so a reload is faster than a cold start.

### 5.3 Model loading and the library

- **L1. Verify once.** After a verified download, write a sidecar holding the
  hash, size, mtime and inode. Reuse checks the sidecar; a full re-hash
  happens only when it does not match, or on request. This changes the spec
  ("a cached file is hashed again before it is reused"), so it needs Omar's
  decision. Turn on the `sha2` `asm` feature either way.
- **L2. Resume and cap.** Resume `.part` files with HTTP `Range` and check
  the partial file again before appending. Stop writing beyond `size_bytes`.
  Abort when no bytes arrive for 60 s. Allow one download per file, with
  attach and cancel, as `models.download` in the SDK describes.
- **L3. Check the binary.** Run `llama-server --version` once per supervisor
  and log the result. Refuse builds older than a minimum that the repo
  records.

### 5.4 Batching and concurrency

- **B1. Admission and priority in the provider.** With `-np 1` the server
  queues requests first come, first served, so an agent's long generation
  blocks Chat. Add a small queue in `LocalLlama` with two classes,
  interactive and background. Hold background requests while interactive
  ones are waiting. Give background requests a default `max_tokens`.
  Cancelling still works by dropping the stream.
- **B2. Parallel slots on large profiles only.** On profiles with 32 GB or
  more, measure `-np 2 --kv-unified`, which shares one KV budget between the
  slots. Keep `-np 1` on Intel.
- **B3. Throughput for embeddings.** Set `-b` and `-ub` to the context size
  in embedding mode (fixes R9). Measure `-np 2..4`. Split large `input`
  lists on the client into batches of a bounded token count.

### 5.5 API surface

- **A1. Usage and stop reasons.** The SDK's `model_chunk` carries `usage`
  (input, output and reasoning tokens) and the stops `end`, `max_tokens`,
  `tool_calls`, `cancelled` and `error`. `ChatChunk` has no usage field.
  Ask for the stream option `include_usage` and add
  `ChatChunk::usage: Option<Usage>`. That is a change to a frozen type and
  needs Decision 6. Until then, keep `finish_reason` as is and document the
  gap.
- **A2. Errors at the end of a stream.** A stream that ends without `[DONE]`
  should yield `GatewayError::Protocol("stream ended early")`. An `error`
  event should yield an error carrying its message. On HTTP 4xx and 5xx,
  read the body (capped at 64 KB) into `Unavailable` or `Protocol`. None of
  this changes the trait.
- **A3. One stream parser.** Move `LocalLlama` onto the protocol crate's
  `Chat` decoder (already the second item in PROGRESS). That removes R8 and
  gives the provider the same limits.
- **A4. Activity guard.** `ensure_running` returns, or the stream holds, an
  `InFlight` guard. Idle unload waits while any guard is alive (fixes R2).
  The trait is unchanged.
- **A5. Allow-list extra arguments.** Accept only known-safe flags (threads,
  batch sizes, flash attention, KV types, `--pooling`, sampling defaults).
  Always pass `--no-webui`, and `--offline` if the pinned build has it
  (fixes R5).
- **A6. Model pool, later.** One supervisor per model is right for now. A
  `WorkerPool` in this repo would evict least recently used models under the
  gate. The server's own multi-model router mode is not recommended: it
  bypasses the per-model gate and the lifecycle tests.

## 6. Prioritized next steps (issue-ready)

Each item is one branch and one pull request. All tests are hermetic and
use `ManualClock` unless the item says otherwise.

1. **Fix the duplicate launch on a crash restart (R1).** *Context:* R1.
   *Acceptance:* a test with a crash, then a request during the backoff,
   shows one process and one endpoint. `ensure_running` waits on the state
   channel while the monitor restarts, or the monitor holds the control lock
   across the relaunch. *Files:* `worker/src/supervisor.rs`,
   `worker/src/tasks.rs`, `worker/tests/`. *Out:* probe timing.
2. **Guard in-flight requests against idle unload (R2, A4).** *Acceptance:* a
   request with no chunks for longer than `idle_unload` is not unloaded. The
   worker unloads `idle_unload` after the last guard is dropped. *Files:*
   `worker/src/{supervisor,tasks}.rs`, `provider/src/local.rs`. *Out:* memory
   pressure (M4).
3. **Report every way a stream can end (R3, A2).** *Acceptance:* tests with
   the fake server for: an early end, an `error` event, a 400 with a body, and
   a non-numeric embedding value. Each gives a typed error with the server's
   message. *Files:* `provider/src/{local,sse}.rs`, `testkit/src/fake_server.rs`.
   *Out:* usage (A1).
4. **Allow-list extra arguments and stop serving the web UI (R5, A5).**
   *Acceptance:* `-hf`, `--model-url`, `--rpc` and `--path` are refused;
   `--no-webui` is on every launch. *Files:* `llama/src/config.rs`,
   `llama/tests/hardening.rs`. *Out:* performance flags.
5. **Embedding batch sizes (R9, B3).** *Acceptance:* embedding launches pass
   `-b`/`-ub` equal to `-c`. A real smoke run in `xtask` embeds a
   2,000-token input. *Files:* `llama/src/config.rs`, `xtask/src/smoke.rs`.
6. **Probe faster while starting (P1).** *Acceptance:* a worker that is
   ready 300 ms after spawn is `Healthy` before 500 ms of `ManualClock` time.
   Spec and status are updated. *Files:* `worker/src/{spec,supervisor,tasks}.rs`.
7. **Load estimate from the GGUF header (M1).** *Acceptance:* a pure parser
   with fixture headers. The estimate covers weights, KV and compute. The
   gate is asked about the estimate. *Files:* `library/src/gguf.rs` (new),
   `worker/src/tasks.rs`. *Out:* reservations (M2), which need the engine.
8. **Download resume, cap, single flight and stall timeout (L2, R6).**
   *Acceptance:* hermetic tests with a fake HTTP server that cuts the
   connection, sends too many bytes, or stalls. *Files:*
   `library/src/download.rs`. *Out:* the verify-once sidecar (L1), which
   waits for Omar's decision.
9. **Move the provider onto the protocol decoder (A3, R8).** *Acceptance:*
   `provider/src/sse.rs` is deleted and every provider test passes unchanged.
   *Files:* `provider/`, and `crates/protocol` only if a gap is found.
10. **Interactive and background priority (B1).** *Acceptance:* with one
    background stream running and one interactive request queued, the
    interactive one is sent first. *Files:* `provider/src/local.rs` and a
    new `provider/src/queue.rs`.
11. **Benchmark the server flags (P3, P4, B2, M3) on Apple silicon and
    Intel.** Real hardware, outside CI. *Acceptance:* a table in
    `docs/status.md` covering `-t`, `-ngl`, `-fa`, KV types, `--cache-reuse`
    and `-np 2 --kv-unified`, with defaults per profile.
12. **Decisions for Omar.** Decision 6 (`ChatChunk::usage`, A1). A verified
    sidecar instead of re-hashing (L1). A reservation guard on `RamGate`
    (M2). The minimum supported server build (L3).

## 7. References

- In this repo: `docs/spec.md`, `docs/status.md` (#21 launch defaults, #23
  gate run, #39 Intel benchmark), `docs/status-protocol.md`, `CLAUDE.md`.
- The SDK contract: `isonomic-sdk/docs/interfaces/models.md` (streaming
  chunks, usage, stops, download attach and cancel, `fits`).
- The llama.cpp server README (flags, `/health`, slots, prompt cache):
  https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md
- The GGUF format: https://github.com/ggml-org/ggml/blob/master/docs/gguf.md
- HTTP range requests: RFC 9110, section 14.
- Server-sent events: the HTML Living Standard, "Server-sent events".
