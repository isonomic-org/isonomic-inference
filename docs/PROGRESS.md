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

## Features F1 to F23

The features found by the review of 6 December. Fifteen are done; eight
remain, and each of those waits on something this repository cannot decide
alone.

| Feature | Issue | State |
| --- | --- | --- |
| F1 · One start at a time: a request during a restart joins it | #84 | done |
| F2 · Requests in flight keep the model loaded | #85 | done |
| F3 · Stop interrupts a start; endpoint without the lock | #86 | done |
| F4 · Local provider decodes its stream with the protocol crate | #116 | done |
| F5 · Token usage and timings on the stream | none | open: needs a numbered decision (adds a field to the frozen `ChatChunk`) |
| F6 · Typed errors: context overflow, crash during a stream, time to first byte | none | open: new `GatewayError` variants change a shared contract |
| F7 · Memory gate is asked about the whole load | none | part done (#136: every file of a split model); context and slots change the gate, a shared contract |
| F8 · Launch tuning owned by the config; fetch arguments reserved | #113 | done |
| F9 · Start probes back off from 100 ms | #109 | done |
| F10 · Embeddings: batching, typed parsing, pooling | #87 | done |
| F11 · Server build check at launch | #115 | done |
| F12 · Restart backoff resets after a stable period | #110 | done |
| F13 · Downloads: resume, free-space check, stall limit, single flight | #130 | done |
| F14 · Verified marker for cached models | none | open: the spec requires the hash on every call; needs approval |
| F15 · Request controls: stop, top-p, seed, structured output | none | open: needs a numbered decision (adds fields to the frozen `ChatRequest`) |
| F16 · Worker metrics and state reasons | #120 | done |
| F17 · Vision input: projector file and image content | none | open: needs a numbered decision (image content on the frozen `ChatMessage`) |
| F18 · Models split into several files | #134 | done |
| F19 · Keep-alive per request and explicit unload | #121 | done |
| F20 · No worker where there is no guardian | #111 | done |
| F21 · Verification on real hardware | none | smoke requires visible answers and fresh follow-up timings. Hardware runs remain open (below) |
| F22 · A start whose port was taken goes on on a new port | #104 | done |
| F23 · Speech and image workers | none | speech: built and run with real models on Linux ([spec-speech.md](spec-speech.md)); image: open, needs a spec |

## Local inference: the machine, memory and reranking

| Order | Task | State |
| --- | --- | --- |
| 1 | Probe crate: machine record and live sample | done |
| 2 | Estimate crate: GGUF header, memory estimate, budget, plan | done |
| 3 | Launch tuning from the probe and from a plan | done |
| 4 | Reranking: mode, capability, provider call, catalogue entry | done |
| 5 | Catalogue: family, format, quantisation, weights hash, embedding prefixes | done |
| 6 | Embeddings of one kind, with the vectors' identity | done |
| 7 | Smoke test: probe, estimate, tool call, rerank | done; passed on Linux arm64, not yet on a Mac |
| 8 | Gate asked with the estimate (rest of F7) | open: changes the gate's contract |

## Models on the person's other devices

This repository's part of the first release, whole models between two
computers. Spec: [spec-compute.md](spec-compute.md).

| Step | Task | State |
| --- | --- | --- |
| Loopback only | The spec says the model server is reached by other devices only through the engine | done |
| Probe | The model server's device figures added to the record; the last live sample kept | done |
| Device list | Accelerator memory from the model server itself | done |
| Placement fit | Reserve on a lending device, budget with what is loaded counted once, fit with need and available | done; first accelerator only |
| Weight sources | One downloader for the published address and another device; holder side by hash | done |
| Store limit | Keep-free default, eviction choice, removal under the lock | done |
| Store by hash | One id per model, files named by hash, an index, room made before a fetch ([spec-store.md](spec-store.md)) | done |
| Server builds | CUDA and Vulkan | open: packaged with the engine |
| Rates | Table of rates, self-calibration, `cargo xtask bench` ([spec-rates.md](spec-rates.md)) | done; the table has one processor so far, the reference devices are to be measured |
| Per-chunk check | A bad chunk refused before it is written | open: second release |
| Split models | Stage server | open: not offered; the flag stays reserved |

## Speech to text

Spec: [spec-speech.md](spec-speech.md).

| Step | Task | State |
| --- | --- | --- |
| 1 | Runner: text from recorded sound | done |
| 2 | Speech or silence, and cutting into segments | done |
| 3 | The runner as a supervised worker | done |
| 4 | Catalogue entries for the speech models | done; run on Linux, not yet on a Mac |

## State on 13 December 2026

- Every issue is closed. The probe, the estimate, reranking, embedding
  kinds and the catalogue's descriptive fields are built
  (`docs/status.md`, newest entry); the smoke test, with a tool call and a
  rerank, passed on a real server on Linux arm64.
- The defects found on 8 December (#61 to #80, #83) and after (#101, #118,
  #124, #128) are fixed, each with a test that runs by default. No test is
  ignored because of a known defect.
- The worker lifecycle has one owner per supervisor
  (`crates/worker/src/actor/`): starts join, stops pre-empt, requests in
  flight keep the model loaded.
- Launch: the API key comes only from the supervisor; a start counts only
  after the server logs that it listens on its own address; the server
  reads no settings file; its fetch and remote-reach arguments are
  reserved.
- Downloads: plain file names only, a size limit, one download per file
  across processes, resume, a free-space check and a stall limit.
- Catalogue: every address is pinned to a commit
  (`cargo xtask check-catalogue`). Three entries that could not answer
  were left out (#56, #58, #60). For #59 the engine has to pass
  `always_reasons` to `LocalLlama::with_always_reasons`.
- Protocol crate: the client direction meets its gate
  (`docs/status-protocol.md`). The server direction and the responses
  format are in main behind the `server` feature; whether they stay is an
  open decision.
- Recommended chat default per hardware profile (#39): Qwen3.5 0.8B on
  Intel Macs (CPU only), with Qwen3.5 2B or Phi-3 mini as an opt-in;
  Qwen3.5 4B everywhere else. The engine makes the choice.
- Status docs: `docs/status.md` holds the newest entries; older ones are
  in `docs/status-archive-4.md` and `docs/status-archive-3.md` (9 Dec),
  `docs/status-archive-2.md` (6 to 8 Dec) and `docs/status-archive.md`
  (before that).

## What remains

Nothing here can be finished inside this repository alone.

1. Decisions on the frozen types: F5, F15 and F17. Decisions on shared
   contracts: F6 and the rest of F7. Approval of a spec change: F14. A
   spec: the image worker (F23).
2. Verification on real hardware (F21): the catalogue entries still
   marked as drafts that need 24 GB or more (status.md, 28 December, lists
   them all) are to be loaded on a machine with the memory for them;
   `cargo xtask smoke`, now with a tool call and a rerank, is to run on a Mac (Metal, the macOS probe)
   and the estimate to be compared with more models; the fuzz targets are to run under the address sanitizer once a
   nightly toolchain is available; the Intel benchmark (#39) is to be run
   again after a restart, with swap empty, to replace its lower bounds;
   `cargo xtask bench` is to fill the table of rates on the reference
   devices.
3. The engine's side: it takes launch tuning from the probe and the plan,
   offers reranking and embeddings by kind on its wire; its model gateway
   calls models through the protocol crate (`Messages`/`Chat::emit`, `StreamDecoder`, `parse_body`,
   `decode_error`, a `BlobStore` over its content store), and it injects
   the real memory gate.

## How to resume

1. Read `CONTRIBUTING.md`, then `docs/spec.md`, then the newest entry in
   `docs/status.md`.
2. Run the three commands in `CONTRIBUTING.md`. They must
   pass before any change.
3. Take the first item under
   "What remains" that has its decision.
