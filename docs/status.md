# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Entries of 13 and 14 December 2026 are in
[status-archive-5.md](status-archive-5.md), those of 9 December in
[status-archive-4.md](status-archive-4.md) and, before those,
[status-archive-3.md](status-archive-3.md); those from 6 to 8 December in
[status-archive-2.md](status-archive-2.md), and earlier ones in
[status-archive.md](status-archive.md).

## 2026-12-29 · Smoke replies

The greeting and both turns must contain an answer. Only fresh prompt
counts from the follow-up can demonstrate reuse.

## 2026-12-28 · Eight more catalogue models confirmed

Every draft entry for llama-server that fits a Linux x86_64 machine with 4
Xeon threads at 2.1 GHz, 16 GB and no GPU was downloaded with `cargo xtask
fetch` (each file matched its recorded size and SHA-256) and run with
`cargo xtask smoke` on the tested server build 12387. Embedding and reranking models
were run with MiniCPM5 2B as the chat model; chat models with BGE Small as
the embedding model. Speeds are from the second turn, reading and writing
tokens per second.

| Model | Load | Speed | Result |
| --- | --- | --- | --- |
| MiniCPM5 2B | 3.6 s | 93.0 / 15.2 | PASS |
| Nanbeige4.3 3B | 4.6 s | 27.1 / 4.1 | PASS |
| Llama 3.1 8B | 9.4 s | 30.0 / 5.7 | PASS |
| Llama 3.2 3B | 4.4 s | 63.3 / 12.4 | chat ok; after a tool call, no answer from the result (two runs) |
| LFM3 1.7B | 5.4 s | 255 / 23.0 | FAIL: the second turn read the whole conversation again (two runs) |
| MiniCPM5 15B | | | FAIL: build 12387 does not know the `minicpm5_moe` architecture |

Embedding models, one vector each: BGE Small EN v1.5 (384), Harrier OSS
v1 0.6B (1024), Qwen3 Embedding 8B (4096). Reranking: BGE Reranker v2 M3
scored three passages (-11.03, 0.81, -10.12). All PASS.

- These eight are no longer drafts: MiniCPM5 2B, Nanbeige4.3 3B, Llama 3.1
  8B, Llama 3.2 3B, BGE Small EN v1.5, Harrier OSS v1 0.6B, Qwen3
  Embedding 8B and BGE Reranker v2 M3.
- Llama 3.2 3B made the tool call but then answered with nothing, or with
  text that ignored the result. Like Phi-4 mini, it loses `tools` and is
  listed for chat without tools.
- LFM3 1.7B stays a draft: its template renders earlier turns differently
  the second time, so the server cannot reuse what it has already read.
  It needs a catalogue template first.
- MiniCPM5 15B stays a draft until the tested server build moves to one
  that loads its architecture.
- Hashes now confirmed without a run, by streaming each file through
  SHA-256 and comparing size and hash: Kokoro 82M, ACE-Step 1.5 Turbo,
  Z-Image Turbo, FLUX.2 klein 4B and Wan 2.2 5B (every part), Qwen4
  35B-A3B (both parts), Muse Glimmer 1.5 30B, Inkling 2 Mini, Nemotron 3.5
  Lightning 30B-A3B and LFM2.5 24B-A2B. The five picture, video, voice and
  music entries stay drafts until their engines (`sd-server`,
  `audio-cpp`, both not ready) have run them; the chat ones need more
  memory than this machine has.
- Still drafts, 35 in all. Need more memory (24 GB or more): the ten
  listed on 25 December, Qwen4 35B-A3B, Muse Glimmer 1.5 30B,
  Inkling 2 Mini, Nemotron 3.5 Lightning, LFM2.5 24B, Nemotron 3.5 Super
  VL 120B, NemoChonk Nano 95B, gpt-oss 120B, Llama 3.3 70B, and the
  128 GB and 256 GB entries (Ling 3.2 Air, Command A Plus, Qwen3.8 Flash
  Next, Hy4.1 Flash, Inkling 2 Small, GLM 5.3 Flash, MiMo v2.6 Flash,
  Intellect 4, MiniMax M3.1 Flash). Need an engine: the five above. Need
  a fix first: LFM3 1.7B and MiniCPM5 15B.

## 2026-12-26 · gpt-oss 20B confirmed; it always reasons

- gpt-oss 20B (MXFP4, 12.1 GB) was downloaded with `cargo xtask fetch`
  (size and SHA-256 matched) and passed `cargo xtask smoke --max-tokens
  1024` on the tested server build 12387, on a Linux x86_64 machine with 4
  Xeon threads at 2.1 GHz, 16 GB and no GPU: load 14.2 s, a chat answer, a
  second turn reusing 500 prompt tokens (15.0 read and 9.3 written per
  second), a tool call, and an embedding. It is no longer a draft.
- With `enable_thinking` false it still reasoned before answering, and
  with the smoke run's default limit of 64 tokens it wrote no text at all.
  The entry is now `always_reasons`.
- Gemma 4 26B-A4B (estimate 15.9 GB) was stopped by the system for lack
  of memory on the same machine. It and the other nine drafts of 14 GB or
  more still need a machine with more memory.

## 2026-12-26 · Speech to text checked in all 14 languages

Spec: [spec-speech.md](spec-speech.md).

Cohere Transcribe 2.0 Nano was run with `examples/transcribe.rs` on the
first three clips of each language's test set in FLEURS (42 clips, 8
minutes of read speech), on a Linux x86_64 machine with 4 Xeon threads at
2.1 GHz and no GPU. Errors are counted after lowercasing and removing
punctuation, by word, or by character for Chinese and Japanese. Speed is
seconds of sound per second of work.

| Language | Counted by | Errors, Q8_0 | Errors, Q4_K_M | Speed, Q8_0 / Q4_K_M |
| --- | --- | --- | --- | --- |
| Arabic | words | 22% | 22% | 13× / 19× |
| Chinese | characters | 2% | 2% | 16× / 21× |
| Dutch | words | 2% | 2% | 13× / 18× |
| English | words | 7% | 7% | 15× / 22× |
| French | words | 4% | 4% | 15× / 20× |
| German | words | 3% | 3% | 16× / 22× |
| Greek | words | 7% | 7% | 11× / 18× |
| Italian | words | 0% | 0% | 15× / 21× |
| Japanese | characters | 6% | 4% | 13× / 20× |
| Korean | words | 25% | 25% | 16× / 20× |
| Polish | words | 6% | 6% | 15× / 18× |
| Portuguese | words | 5% | 8% | 16× / 21× |
| Spanish | words | 2% | 2% | 15× / 21× |
| Vietnamese | words | 5% | 5% | 15× / 19× |

- Every language gives the right text. Most of what is counted as an
  error in Arabic and Korean is spelling, not hearing: Arabic references
  carry vowel marks the model leaves out, and Korean ones write numbers
  and spaces differently (`15미터` and `15m`, `일만` and `1만`). The one
  real slip in Arabic was a time, "06:30 and 07:30", heard as "36 and 37".
- With the speech detector, a French clip was cut to its one stretch of
  speech and gave the same text.
- Three clips a language is a check that each works, not a measure of
  accuracy. The clips were downloaded for the run and are not in the
  repository.

## 2026-12-26 · A package holds only its own facts

Spec: [spec-catalogue.md](spec-catalogue.md).

- The package files no longer repeat their model record: `capabilities`,
  `license`, `publisher`, `about` and `tags` are filled in from it when
  the catalogue loads, and a package file that spells one out is refused.
  `Manifest::builtin()` is now `Catalogue::builtin().into_manifest()`.
- `CatalogueFiles` names the package files too; `Catalogue::from_files`
  takes no manifest. The checks that a package agreed with its record are
  gone, because it cannot disagree.
- Tests: `crates/library/src/model_catalogue/tests.rs`.

What a reader of an entry sees change:

- No entry has the `vision` tag (17 had it; reading pictures is not built).
- A licence's URL is the licence text, not the model's page.
- Eight entries' lines are now their record's, which were written later:
  EmbeddingGemma 2, Qwen3 Reranker 0.6B, Gemma 4 E4B and 26B-A4B, Phi-4
  mini (which no longer claims function calling), DeepSeek R1 0528 Qwen3
  8B, Qwen3.5 4B and the smaller Cohere Transcribe package.

## 2026-12-25 · Draft catalogue models downloaded and tried

Every entry still marked as a draft was downloaded with `cargo xtask fetch`
on a Linux x86_64 machine (4 Xeon threads at 2.1 GHz, 16 GB, no GPU), and
each of the 25 files matched its recorded size and SHA-256. Those that fit
the machine's memory were then run with `cargo xtask smoke` on the tested
server build 12387 (embedding models with Qwen3.5 0.8B as the chat model).
Speeds are from the second turn, reading and writing tokens per second.

| Model | Load | Speed | Result |
| --- | --- | --- | --- |
| Gemma 4 E2B | 1.9 s | 152 / 21.8 | PASS |
| Gemma 4 12B | 4.7 s | 13.3 / 5.9 | PASS |
| Ministral 3 3B | 3.1 s | 27.9 / 10.5 | PASS |
| Ministral 3 8B | 3.6 s | 14.7 / 4.9 | PASS |
| Ministral 3 14B | 6.3 s | 8.4 / 2.7 | PASS |
| Granite 4.2 3B | 2.2 s | 53.8 / 10.0 | PASS |
| Granite 4.2 8B | 3.0 s | 17.8 / 3.6 | PASS |
| DeepSeek R1 0528 Qwen3 8B | 3.9 s | 15.8 / 4.3 | PASS |
| Phi-4 mini | 2.6 s | 27.8 / 5.4 | chat ok, no tool call |
| Phi-4 | 6.7 s | 13.3 / 2.3 | chat ok, no tool call |

Embedding models, one vector each: EmbeddingGemma 2 (768), Nomic Embed
Text v2 MoE (768), BGE-M3 (1024), Qwen3 Embedding 4B (2560). All PASS.

- These 14 entries are no longer drafts.
- Phi-4 mini answered but made no tool call in two runs, so it loses its
  `tools` tag. Phi-4 never had one.
- Still drafts, with their hashes now confirmed: Gemma 4 26B-A4B and 31B,
  Mistral Small 3.2 24B, Devstral Small 2 24B, gpt-oss 20B (confirmed on
  26 December), Granite 4.2
  30B, GLM 4.7 Flash, Qwen3.6 27B and 35B-A3B, Qwen3.8 27B, Qwen3 Coder
  30B-A3B. They need 12 GB or more and did not fit this machine's memory,
  and an entry joins the catalogue only once it has been loaded and has
  answered.
- Two runs failed on a request timeout while the machine ran a second
  model at the same time. Run alone, both passed.
- `cargo xtask check-catalogue` was refused by the model host (HTTP 429
  for every HEAD request) from this machine; the downloads themselves were
  not.

## 2026-12-23 · How fast a model runs: a table, a calibration, real replies

Spec: [spec-rates.md](spec-rates.md).

- `isonomic-rates` (new crate): `table_rate`, `RateBook`, `Load`, `RunsOn`.
- `LocalLlama::calibrate`; `WorkerSupervisor::in_flight` and `clock`.
- `cargo xtask bench` measures a model and prints a line for the table.
- Tests: `crates/rates/tests/book.rs`, `crates/provider/tests/calibrate.rs`.

Deviations and deferrals, stated plainly:

- The table has one machine: the Intel test machine's runs of 14 and 15
  November, all lower bounds because the machine was busy. The reference
  devices, and every accelerator, are still to be measured.
- Nothing calls `calibrate` or keeps a `RateBook` yet; both are for the
  engine, which knows when a first load is done and where its files are.
- The bench and the calibration were tried on the tested server build with
  a small generated model only.
- A calibration writes after a short prompt, and a model writes more slowly
  the longer the conversation: in that trial 239 tokens per second against
  144 after a prompt of some 900 tokens. Real replies correct the figure.

## 2026-12-23 · Launch tuning: whole inputs for embeddings, a bounded cache

Spec: [spec-local.md](spec-local.md), "Tuning from the probe".

- Fixed: an embedding or reranking launch refused every input over 512
  tokens, whatever its context. It is now sent `-b` and `-ub` for the
  context of one slot. On the tested server build `-ub` alone still stopped
  at 2,048 tokens, so both are sent.
- `LaunchTuning::micro_batch` and `prompt_cache_mib`; `from_probe` fills the
  second. `-ub` and `--cache-ram` are reserved: `extra_args` can no longer
  set them.
- `LoadShape::micro_batch`, `plan_with_batch`: the larger step is priced.
- Tests: `crates/llama/tests/launch_tuning.rs`,
  `crates/estimate/src/tests.rs`.

Deviations and deferrals, stated plainly:

- The memory gate and `plan` do not count set-aside conversations.
- An embedding launch with a large context now takes more scratch memory.
  The engine should ask for the context its inputs need.
- For large steps the estimate is somewhat low: with a small generated
  model and a step of 4,096 tokens the server reserved 76 MiB of scratch
  where the formula gives 64. It has not been measured on a real embedding
  model.

## 2026-12-23 · What a reply cost, and reuse of the prompt between turns

Spec: [spec.md](spec.md), "provider".

- `ReplyTimings` (inference-core): prompt tokens reused and read, tokens
  written, and the time each took, as the server reports them with a
  reply's last chunk. `WorkerMetrics::last_reply` has the last one.
- `cargo xtask smoke` has a second-turn step: it fails when a follow-up
  question makes the server read most of the conversation again.
- Tests: `crates/provider/src/timings.rs`,
  `crates/provider/tests/first_chunk.rs`.

Deviations and deferrals, stated plainly:

- `ChatChunk` is unchanged: the figures are in the worker's metrics, not in
  the stream. With overlapping requests they are the last finished one's.
- Reuse was measured on the tested server build with a small generated
  model that has plain attention (507 tokens reused, 44 read). It has not
  been measured on every catalogue model; the smoke step is how to do it.

## 2026-12-23 · Importing a model file the person already has

Spec: [spec-store.md](spec-store.md), "Importing a file the person has".

- `ModelStore::import`, `StoredModel::imported`, `StoredModel::model_ref`,
  `StoreUse::elsewhere`.
- Tests: `crates/library/tests/import.rs`.

Deviations and deferrals, stated plainly:

- The file is read twice, once to hash it and once to copy it with the
  hash checked again, and it is a full copy, also where the file system
  could share the bytes. The person can delete the original afterwards.
- An imported embedding model has no prefixes: its file does not say which
  text it expects before a query or a document.
- `isonomic-model-library` now depends on `isonomic-estimate`, which reads
  the header.

## 2026-12-23 · The model store: files named by hash, an index, a limit

Spec: [spec-store.md](spec-store.md).

- `WeightsId` (inference-core) and `weights_id`: one id for a model on every
  device. `ModelEntry::weights_hash` gives the same text as before.
- `ModelStore` (`crates/library/src/store/`): weight files under their
  SHA-256, an index with pins and the order of use, links for split models,
  and room made before a fetch by removing the models used longest ago.
- `ModelStore::adopt` takes over a models directory of an earlier version by
  renaming its files; unfinished downloads are resumed.
- Tests: `crates/library/tests/store.rs`, `store_room.rs`.

Deviations and deferrals, stated plainly:

- `ensure_model` and the rest of the downloader's interface are unchanged,
  so nothing changes for the engine until it uses `ModelStore`.
- A cached file is hashed on every `ensure`, as the spec says; skipping
  that needs a spec change.
- `<file>.lock` and `<id>.fetch.lock` files stay after a model is removed.
  They are empty.
- `<file>.lock` files stay after a model is removed. They are empty.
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
- One recording in one language. The 13 other languages were checked on
  26 December (see that entry).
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

