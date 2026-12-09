# Progress

Updated at every issue boundary. Work resumes from here.

## Milestone 0

| Order | Issue | Task | State |
| --- | --- | --- | --- |
| 1 | #1 | Workspace scaffold, docs and CI | done |
| 2 | #2 | inference-core: shared types, the memory gate and clocks | done |
| 3 | #3 | library: model manifest and verified download | done |
| 4 | #4 | llama: port the model server supervisor | done |
| 5 | #5 | provider: the frozen trait and the local provider | done |
| 6 | #6 | xtask: smoke test against a real server | done |
| 7 | #7 | worker: extract the reusable lifecycle | done |
| 8 | #15 | CI: never cancel a run on main | done |
| 9 | #17 | Ask the memory gate before every start | done |
| 10 | #19 | Model library refresh, November 2026 | done |
| 11 | #21 | Server launch defaults: context, slots, reasoning | done |
| 12 | #23 | Milestone 0 gate: real-model smoke on the Intel test machine | done |
| 13 | #25 | Small Qwen3.5 models; manifest hashes confirmed | done |

## Model protocol and reasoning

| Order | Issue | Task | State |
| --- | --- | --- | --- |
| 1 | #27 | Protocol crate: hub types, plus emit and decode for messages and chat | done |
| 2 | #28 | Reasoning on streamed chunks, with a per-request control | done |
| 3 | #29 | Commit Cargo.lock | done |
| 4 | #32 | Protocol: accept and encode for messages and chat; cross-format tests; fuzz targets | done |
| 5 | #33 | Protocol: the responses format, both directions | done, behind the `server` feature |
| 6 | #36 | Protocol: client trait and parse; server code behind a feature | done |
| 7 | #39 | Benchmark every chat model on the Intel test machine | done |
| 8 | #49 | Tool calls on the local provider: tools, calls, results, streamed fragments | done |

Work the issues in this order. Each one states its Context, Acceptance
criteria, Files in scope and Out of scope.

## Open

- The gate for the protocol crate's client direction is met; item by item
  in `docs/status-protocol.md`.
- The server direction and the responses format are in main behind the
  `server` feature, merged early in #35. Whether they stay is an open
  decision.
- Cargo.lock (#29) is committed.
- Tool calls (#49): `ChatRequest::tools`/`tool_choice`,
  `ChatMessage::tool_calls`/`tool_call_id`, `ChatChunk::tool_calls`; chat
  launches pass `--jinja`. A real-model tool-call run is still to do.
- Recommended chat default per hardware profile (#39): Qwen3.5 0.8B on
  Intel Macs (CPU only), with Qwen3.5 2B or Phi-3 mini as an opt-in;
  Qwen3.5 4B everywhere else. The engine makes the choice.

- Test harness (#52, on main as `eaf48a0`, 4 Dec): stand-in scripts no
  longer fail with "Text file busy" and dead ports stay reserved
  (`DeadPort`); the suite is deterministic again.
  `ManualClock::sleeping_for` (#101, 9 Dec) lets a test wait for one
  particular sleep, such as the wait between start probes.
- Stream errors (9 Dec, #118, #124): an `error:` line ends a chat,
  messages or responses stream with the server's message.
- Model server settings (9 Dec): the server reads no settings file; the
  supervisor sets its settings directory (`WorkerSpec::owned_env`).
- Model download (9 Dec): one download per file across processes that
  share a models directory (`<file>.lock`); part files of a killed
  download are removed.
- F18 (9 Dec, #134): a catalogue entry may list split `files`;
  `ensure_model_files` verifies all before the model is present;
  `LlamaConfig::for_model_files` loads the first. The gate still sees the
  first file only (with F7).
- F13 (9 Dec, #130): an interrupted download keeps its part file and the
  next call resumes it with a range request (whole file hashed again);
  free space is checked through `FreeSpace` before the first byte; a
  silent server is given up on after the stall limit on the clock;
  `ensure_model_using` takes `DownloadOptions`.
- F9 (9 Dec): start probes wait 100 ms, doubling to 5 s, so a model that
  loads fast is ready fast.
- F12 (9 Dec): a worker healthy for ten minutes restarts after 1 s again.
- F20 (9 Dec): off Unix a worker start is refused with a typed error.
- F16 (9 Dec): `WorkerSupervisor::metrics()` and a reason with every
  state change; the local provider records time to first chunk.
- F19 (9 Dec): `keep_loaded_for` holds off idle unload; `unload` frees
  the worker once no request is in flight.
- F22 (9 Dec): a start whose port another process took is launched again
  on a new port, at most three times, without counting a crash.
- F8 (9 Dec): launch tuning is `LlamaConfig::tuning` (GPU layers, threads,
  batch size, memory locking); the server's fetch and remote-reach
  arguments are reserved, checked against build b12387.
- F10 (9 Dec, #87): embeddings go out in batches, are read straight into
  `f32` vectors (anything else is a protocol error), a refused input is
  named by its index, and `LlamaConfig::pooling` sets the pooling.
- F11 (9 Dec, #115): `LlamaConfig::minimum_build` checks the server build
  (`TESTED_BUILD` = 12387) before a start asks the gate.
- F4 (9 Dec, #116): the local provider decodes its chat stream with the
  protocol crate's framing and chat decoder, under its limits; the
  provider's own line parser is gone.

- **P0 lifecycle defects fixed** (8 Dec): F1 (#84), F2 (#85) and F3 (#86),
  with #61 to #64, #66, #67 and #83. One task per supervisor now owns the
  worker (`crates/worker/src/actor/`); see the newest entry in
  `docs/status.md`.
- **Launch checks** (8 Dec): the API key comes only from the supervisor,
  health probes go without the secret, and an answer only counts from a
  live worker; see the newest entry in `docs/status.md`.
- The same review (`docs/architecture.md`) lists 23 remaining features,
  F1 to F23 in `docs/architecture-backlog*.md`. Issues are open for F1
  (#84), F2 (#85), F3 (#86) and F10 (#87), label `enhancement`; the
  others are opened one per feature as they come up.

- Protocol: usage totals are capped instead of wrapping, and the responses
  stream encoder runs in linear time (`tests/usage_totals.rs`,
  `tests/stream_cost.rs`).

- Model download (8 Dec): one plain file name inside the models
  directory, a size limit from the spec, one download per file in a
  process, and no `.part` left after a failure (#71 fixed).

- Protocol defects #72 to #79 are fixed; their tests run by default
  (`crates/protocol/tests/wire_tolerance*.rs`).

- Status docs: `docs/status.md` holds the newest entries; older ones are
  in `docs/status-archive-3.md` (older ones of 9 Dec),
  `docs/status-archive-2.md` (6 to 8 Dec) and `docs/status-archive.md`
  (before that), moved to stay under the size limit. The ignored repros wait on the test clock only
  (`advance_while_waiting` in the testkit); none depends on real time.

## Next issues

Bugs first, in this order:

1. The defects found on 8 December (#61 to #80) are fixed. Catalogue:
   #57 is fixed (every address is pinned to a commit; check them with
   `cargo xtask check-catalogue`), #56 and #58 are fixed by leaving the
   three entries out, and #59 needs the engine to pass `always_reasons` to
   `LocalLlama::with_always_reasons`.

Then:

1. The engine's model gateway calls models through this crate: it needs
   `Messages`/`Chat::emit` for remote providers, `StreamDecoder` for their
   streams, `parse_body` for whole replies and `decode_error` for failures,
   plus a `BlobStore` over the engine's content store.
2. Run the fuzz targets under the address sanitizer once a nightly
   toolchain is available. Re-run the Intel benchmark (#39) after a restart,
   with swap empty, to replace its lower bounds.

## How to resume

1. Read `CLAUDE.md`, then `docs/spec.md`, then the newest entry in
   `docs/status.md`.
2. Run the three commands under "Before pushing" in `CLAUDE.md`. They must
   pass before any change.
3. Take the first open item under "Next issues" above.
