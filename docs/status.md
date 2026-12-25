# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Entries of 9 December 2026 are in
[status-archive-4.md](status-archive-4.md) and, before those,
[status-archive-3.md](status-archive-3.md); those from 6 to 8 December in
[status-archive-2.md](status-archive-2.md), and earlier ones in
[status-archive.md](status-archive.md).

## 2026-12-25 · Speech to text: the models

Spec: [spec-speech.md](spec-speech.md), "Models".

- Catalogue entries for Cohere Transcribe 2.0 Nano (Q8_0 and Q4_K_M) and
  Silero VAD v6.2, in `crates/library/models/speech.json`. Each address is
  pinned to a commit; each SHA-256 was computed from the downloaded file
  and matches the hash the host records. Licences checked on the model
  cards: Apache-2.0 for Nano, inherited from its base model; MIT for Silero.
- New capabilities `transcription` and `speech_detection`.
- New example `dictate`: a WAV file through the worker, 20 ms at a time
  at the speed it was spoken.
- Run on Linux (4 cores, Xeon at 2.1 GHz, release build) with an 11 s
  recording of a speech in English: the text is right word for word,
  with Q8 and with Q4, whole and in segments, directly and through the
  worker.

| | Q8_0 | Q4_K_M |
| --- | --- | --- |
| Load | 31 ms | 28 ms |
| 11 s of sound at once | 755 ms | 561 ms |
| Most memory in use | 610 MB | 428 MB |

  Through the worker with Q8, the worker is ready in about 100 ms and the
  last text arrives about 480 ms after the sound ends.

Deviations and deferrals, stated plainly:

- Not run on a Mac yet.
- One recording in one language. The 13 other languages are not checked.
- Adding capabilities to `Capability` breaks an exhaustive `match` on it
  in another crate.

## 2026-12-23 · Probe: thermal state, kind of computer, free memory of AMD GPUs

Spec: [spec-local.md](spec-local.md), "probe".

- `Sample::thermal`: four levels, from the trip points of Linux's thermal
  zones and from the thermal pressure level macOS publishes.
- `ProbeRecord::form` (laptop, desktop, server) and `hardware_model`, from
  the firmware's tables or the device tree on Linux, and from `pmset` and
  `sysctl` on macOS. Placeholders firmware ships with count as nothing.
- Free memory of AMD GPUs, from the driver's total and used figures.
  `accelerator_free_bytes` now has one entry per accelerator of the
  record, `None` where the system does not say; it was the NVIDIA GPUs
  only.
- Fixed: the battery of a mouse or a headset made a desktop report that it
  ran on battery.
- `cargo xtask smoke` prints the new figures.

Deviations and deferrals, stated plainly:

- The macOS readings are tested with stand-in commands, not on a Mac.
- For the engine: the two records have new public fields, so struct
  literals need them (or `..Default::default()`). Records serialized
  before this change are still read.
## 2026-12-23 · Speech to text: the worker

Spec: [spec-speech.md](spec-speech.md), "The worker".

- `isonomic-speech-worker`, a binary of `crates/speech`: streams of sound
  over HTTP on loopback, cut and transcribed, behind the existing
  supervisor, which is unchanged.
- New crate `isonomic-speech-client` for the engine: `SpeechWorker`,
  `SpeechStream`, the worker's `WorkerSpec` and the messages. It does not
  link the speech library. `isonomic-speech` without its `worker` feature
  is a plain library without an async runtime.
- Tests (`crates/speech/src/worker/tests.rs`) run the real server as a real
  process behind the real supervisor, with a stand-in for the models: a
  worker killed while it transcribes is restarted once and the caller gets
  `speech.failed`; sound past a minute of waiting is reported lost;
  abandoned streams are dropped.

Deviations and deferrals, stated plainly:

- Not yet run with real models; no figures for load time or speed.
- A crash loses the sound the worker held. It is not kept elsewhere, by
  design: the caller has `speech.failed` and the text it was given before.
- Words are not sent while they are spoken, only whole segments.

## 2026-12-23 · Speech to text: speech or silence, and segments

Spec: [spec-speech.md](spec-speech.md), "Segments".

- `Speech::listen` returns a `Listener`: sound in, segments out, by the
  rules for dictation or for a meeting. `Segmenter` holds the rules and is
  pure; `Waiting` holds up to 60 s of segments and reports what it drops.
- The detection model runs on the processor and is loaded beside the text
  model (`SpeechModels::with_detection`).
- Tests: `crates/speech/src/segment_tests.rs` (tables of made-up
  probabilities; five minutes without a pause, cut with no gap and no
  overlap), `listener.rs` (pieces of any size give the same segments; a
  detector that fails loses nothing) and `waiting.rs`.

Deviations and deferrals, stated plainly:

- Not yet run with a real detection model.
- Decided here: 200 ms of the closing silence stay in a segment, and the
  shortest-segment rule counts speech only, not the lead and the tail.

## 2026-12-23 · Speech to text: the runner

Spec: [spec-speech.md](spec-speech.md).

- New crate `isonomic-speech`. `Speech::load` loads a speech model once and
  keeps one session; `transcribe` turns 16 kHz mono sound in memory into
  text, and `transcribe_until` can be stopped from another thread.
- It wraps `transcribe-cpp` 0.6.0 (MIT, pinned exactly), which builds its
  own C++ sources with CMake and contains its own copy of ggml.
- The language is always passed. `en-US` finds `en`; a language the model
  does not know is refused with `speech.language` before the model runs.
- A model that stops before the end of the sound returns the text so far
  with `complete: false`, instead of an error that would lose it.
- `examples/transcribe.rs` runs a real model on a WAV file.

Deviations and deferrals, stated plainly:

- Not yet run with a real model, on Linux or on a Mac. The tests use a
  stand-in for the model.
- `complete` repeats what the library reports. Its Whisper decoder does not
  report a window it cut short, so there `complete` can be true wrongly.
- The speech models are not in the catalogue yet: an entry needs the hash
  of a file that was fetched and loaded.

## 2026-12-14 · Models on the person's other devices: device list, placement fit, transfer

Spec: [spec-compute.md](spec-compute.md). This repository's part of the
first release, whole models between two computers. Built on the probe and
the estimate of the entry below.

- `crates/probe`: `ProbeRecord::add_runtime_devices` and
  `AcceleratorApi::from_backend` add the model server's own figures where
  the probe has none; `Sampler` keeps the last live sample.
- `crates/estimate`: `Reserve`, `Budget::lending` (with what is already
  loaded counted once) and `Fit` for placing a model on another device, with the need and what
  is available.
- `crates/llama`: `server_devices` and `parse_devices` read the model
  server's `--list-devices`, run like the build check.
- `crates/library`: a download reads from any `WeightSource`. The HTTP
  code moved unchanged into `PublishedSource`; `StoreSource` reads another
  store. `ensure_model_from_any` and `ensure_model_files_from` try sources
  in order and resume across them. `WeightStore` serves catalogue files by
  hash; a read that fails partway through the holder's file is the
  source's failure (`ModelError::Source`), so the receiver goes on to the
  next source. An offset past the end is answered from the start.
  `plan_eviction` and `default_keep_free` are the store's limit; a file
  listed under several models is counted once and kept while any of them
  needs it. New error `ModelError::Source`, and `ModelError::is_source_failure`.
- The model server is still reached on loopback only; the spec says so.
- Tests: `crates/probe/src/runtime_tests.rs`,
  `crates/estimate/src/fit_tests.rs`, `crates/llama/tests/devices.rs`,
  `crates/library/src/serve_tests.rs` (the holder's file failing partway,
  and the next source finishing the file), `crates/library/tests/peer.rs`
  (two stores, catalogue-only serving, a link refused, a corrupt copy
  dropped and the next source used, a lost device resumed by the next
  source, a reply from the wrong offset refused, a silent device given up
  on at the stall limit on the manual clock),
  `crates/library/tests/store_limit.rs` (a file shared by a pinned
  model kept), and a part file longer than the file restarting from a
  device source. Every earlier download test
  passes unchanged.

Deviations and deferrals, stated plainly:

- The stall limit now covers the whole request to a source. For the
  published address, a refused range and the request for the whole file
  that follows share one limit instead of one each.
- The budget counts the first (best) accelerator only, although the model
  server spreads a load over all its devices by default: a machine with
  two GPUs may fit more than the budget says. When the first
  accelerator's memory is unknown it is not used even if another's is
  known, until the server's device list fills it in.
- The frame a holder's read error broke is not sent; the receiver resumes
  from the last whole frame.
- Not done here: builds of the model server for CUDA and Vulkan (packaged
  with the engine), the benchmark table and self-calibration, files named
  by hash with an index, a check per chunk before it is written, and
  splitting a model across devices (the server's flag stays reserved).
- The `weights` stream's framing belongs to the SDK and the role check and
  priority to the engine. Neither exists yet. The interfaces they must match
  are in the spec.

## 2026-12-13 · Probe, memory estimate, reranking, embedding kinds, catalogue fields

Spec: [spec-local.md](spec-local.md).

- New crate `isonomic-probe`: the machine's record (processor, memory,
  accelerators with their memory kind) and a live sample (memory
  available, load, power, free NVIDIA memory). Linux reads `/proc`, `/sys`
  and the NVIDIA tool; macOS runs `sysctl`, `vm_stat` and `pmset`.
- New crate `isonomic-estimate`: reads a GGUF header (bounded, nothing
  after the tensor table) and prices a launch: weights, cache per token or
  state per slot, scratch, and the accelerator's part; a budget from the
  probe and a plan with the most layers that fit.
- `ServerMode::Rerank` (`--reranking`, now reserved), `Capability::Rerank`,
  `LocalLlama::rerank`; the fake server answers `/v1/rerank`.
- `LaunchTuning::from_probe` and `LaunchTuning::from_plan`.
- Catalogue: `family`, `format`, `quantisation` on every entry,
  `weights_hash()`, `embed_prefixes` for the Nomic and Qwen3 embedding
  models, `default_rerank`, and one reranking entry
  (`qwen3-reranker-0.6b-q8`, Apache-2.0), not a draft: downloaded, its
  hash matched, and it answered on the tested server build.
- `LocalLlama::embed_as(kind, inputs)`: prefixes per kind, and the vectors'
  model, weights hash and length.
- `cargo xtask smoke` prints the probe and the estimate, takes tuning from
  the probe, and runs a tool call round trip and (with `--rerank-model`) a
  rerank.

**Verified on a real server.** `cargo xtask smoke` passed on 13 December
2026 with build 12387 on Linux arm64 (8 threads, 32 GB, no GPU), with the
default chat model Qwen3.5 4B, the default embedding model and the new
reranker: the chat model called `get_weather({"city":"Paris"})` and
answered from the tool's result, the passage that answers the query scored
best, embeddings came back with 768 dimensions. The estimate for the chat
model at 8,192 tokens was 3.79 GB; the server reported 3,613 MiB (3.79 GB)
of buffers (weights 3,218 MiB, attention cache 256 MiB, recurrent state
50 MiB, scratch 88 MiB). For the reranker at 8,192 tokens: 1,552 MiB
estimated, 1,536 MiB reported; for a BERT-style reranker, 468 MiB
estimated, 431 MiB reported. On that build `-ngl` defaults to `auto` and `--fit` to on, so the
server already offloads by default; tuning from the probe makes the choice
explicit and the same on every build.

**Deviations and deferrals.**

- Not run on a Mac: the Metal path, the macOS probe on a real system and
  the unified-memory budget are tested with stand-in commands and fixed
  records only. The default working-set share on Apple silicon (two
  thirds, three quarters above 36 GiB) is an assumption until the system's
  own figure is read; the probe reports only a limit someone has set.
- The estimate is checked against two models on one machine, not the
  benchmark set. Sliding-window layers are priced as full attention when
  the file does not say which layers use the window (an upper bound).
- The memory gate is still asked with file bytes: asking it with an
  estimate (the rest of F7) changes the gate's contract, which the engine
  implements. The estimate is ready for it.
- Free GPU memory is read for NVIDIA only (through its tool, not its
  library); thermal state is not read. Windows: only the platform.
- Reranking and `embed_as` are methods of `LocalLlama`, not of the frozen
  provider trait. The wire calls for them belong to the engine.
- For the engine: `Capability` and `ServerMode` have a new variant, and
  `ModelEntry` new public fields, so exhaustive matches and struct
  literals there need the new cases.
- Embedding prefixes come from each model's card as read on 13 December;
  their effect on recall is not measured. EmbeddingGemma 2's card names
  none, so it has none here.
- Not done, unchanged: usage and timings (F5), typed errors (F6), request
  controls (F15) and vision input (F17) need decisions on the frozen
  types; the verified marker (F14) needs a spec change; the models still
  marked as drafts are unconfirmed; the default for 8 GB machines is
  unchanged until it is decided.

## 2026-12-13 · Architecture documents moved out; the state of the work

Fixes #54.

- `docs/architecture.md`, `docs/architecture-backlog.md` and
  `docs/architecture-backlog-2.md` are no longer in this repository; the
  README says the architecture documentation is maintained outside it.
  No architecture document is added here from now on.
- What they said about remaining work is kept as a table in
  [PROGRESS.md](PROGRESS.md): fifteen of the features F1 to F23 are done,
  and F5, F6, F14, F15, F17, F21, F23 and the rest of F7 remain.
- Deferral, stated plainly: none of the eight was done here. F5, F15 and
  F17 add fields to the frozen chat types and need a numbered decision;
  F6 and the rest of F7 change `GatewayError` and the memory gate, which
  the engine matches on and implements; F14 contradicts the spec's
  re-hash on every call until that is approved; F21 needs the test
  machine, real models and the network; F23 needs a spec.
- Every issue of this repository is closed with this change; no test is
  ignored because of a known defect. A stale comment on
  `a_request_during_a_crash_backoff_joins_the_restart` that still called
  the test ignored is corrected.
- No production code changed.
