# Isonomic Inference: next steps from the architecture review

The issue-ready briefs for section 7 of [architecture.md](architecture.md),
in priority order. R, M, L, B, A and P numbers refer to that document. Files
are under `crates/`. "Decision" names what must be approved before work
starts.

| # | Title | Acceptance criteria | Files in scope | Out of scope | Decision |
| --- | --- | --- | --- | --- | --- |
| 1 | A request during a restart waits instead of launching (R1, M3) | Hermetic test: kill, request during backoff, advance; exactly one `spawned` line after the crash and one live process; `stop` during a start returns within the grace period | `worker/src/supervisor.rs`, `tasks.rs`, `worker/tests` | Probe timing | Behavior of a ported module: ask Omar |
| 2 | Requests in flight keep the model loaded (R2, M2) | Test: a stream with no chunk for longer than the idle timeout is not unloaded; unload happens one timeout after the lease drops; same for embeddings | `worker/src/supervisor.rs`, `tasks.rs`, `provider/src/local.rs` | Queueing | None: `ensure_running` gains a return type, not the frozen trait |
| 3 | Log capture survives any bytes (R3, M4) | Test with a stand-in that prints invalid UTF-8 and a 1 MB line: the worker stays up, later lines are captured, each kept line is capped | `worker/src/supervisor.rs`, `testkit` | Log redaction | None |
| 4 | Local provider on the protocol chat decoder (R4, A4, P4) | `provider/src/sse.rs` deleted; existing provider tests pass unchanged; a line over the limit is a `Protocol` error | `provider`, `provider/Cargo.toml` | New chunk fields | None |
| 5 | Typed errors from a live server (R6, A3) | Fake server returns a context-overflow body and drops a stream mid-reply; each maps to its own variant | `provider/src/provider.rs`, `local.rs`, `testkit/src/fake_server.rs` | Retry policy | `GatewayError` sits with the frozen trait: numbered decision |
| 6 | Ramped start probe (R7, P1) | With `ManualClock`: a worker healthy at 300 ms is `Healthy` by 400 ms; the ceiling stays 5 s; spec updated | `worker/src/spec.rs`, `supervisor.rs`, `tasks.rs`, `docs/spec.md` | Steady probe | Spec change: ask Omar |
| 7 | Steady probe tolerant of a busy server (R8) | A worker with a lease in flight is not killed by missed probes until a longer limit; a hung idle worker still is | `worker/src/tasks.rs`, `spec.rs` | — | Spec change: ask Omar |
| 8 | Gate sees context, slots and mode (R5, M1) | `RamGate` receives a load description; `FixedGate` and every test updated; estimate documented | `inference-core/src/gate.rs`, `worker`, `llama` | The engine's gate | `needs-master` |
| 9 | Download: resume, size and space checks, stall limit, per-file lock, sync (L1–L4, L6) | Tests: resume after a cut connection, wrong length refused, stall ends through `ManualClock`, two callers produce one fetch | `library/src/download.rs` (split: it will pass 20 KB) | Mirrors | None |
| 10 | Usage on the final chunk; sampling and response format on the request (A1, A2) | Additive fields, empty by default, absent from the wire when unset; fake server reports usage | `inference-core/src/chat.rs`, `provider` | Vision | Decision 6 (frozen types) |
| 11 | Embedding batches and typed decode (B1, P5) | A 10,000-input request is split; vectors come back in order; no `Value` tree | `provider/src/local.rs` | Slots | None |
| 12 | Evidence run on Apple silicon; pin the server build (R12, P2, P3, B2) | Smoke and `llama-bench` on one Apple silicon machine; a real tool-call run; the "to verify" items in this document answered in status | `xtask`, `docs/status.md` | Bundling | Needs the machine |
| 13 | Start hand-off and cancelled start (R9, R10) | The child is checked before a passing probe is accepted; a dropped start leaves `Stopped` and no group member alive | `worker/src/supervisor.rs`, `process.rs` | Passing a bound socket to the server | None |
| 14 | Defaults by profile; confirm draft hashes (R11, L7) | CPU-only defaults in the manifest; the 32 and 64 GB defaults confirmed by download | `library/models*.json`, `manifest.rs` | New models | Catalogue choice: Omar |
| 15 | Docs: PROGRESS.md brought up to date; status.md rotated (R13) | #49 and #52 marked merged; status.md under 14 KB | `docs/` | — | None |

