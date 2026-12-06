# Progress

Updated at every issue boundary. A successor session resumes from here.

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
| 6 | #36 | Protocol: align with the P1a brief (client trait, parse, server code behind a feature) | done |
| 7 | #39 | Benchmark every chat model on the Intel test machine | done |
| 8 | #49 | Tool calls on the local provider: tools, calls, results, streamed fragments | done (Decision 5) |
| 9 | #50 | Join tool-call fragments safely | done |
| 10 | #51 | The 36-model catalogue | done |
| 11 | #52 | Deterministic test harness | done |
| 12 | — | Provider stream on the protocol crate; leases; log capture; typed embeddings | committed on `feat/feature-completeness`, not pushed |

Work the issues in this order. Each one is a brief: Context, Acceptance
criteria, Files in scope, Out of scope.

## Open

- The P1a gate is met; item by item in `docs/status-protocol.md`.
- P1b code (server direction, responses format) is in main behind the
  `server` feature, merged early in #35. The master session decides whether
  to keep it or revert it.
- Merge rule: merge your own pull request once every check is green;
  shared-contract changes get `needs-master` and wait. Open issues labelled
  `master` come first.
- Cargo.lock (#29) is committed; pushes that carry it go through git from
  the Mac with this repository's deploy key.
- Tool calls (#49): `ChatRequest::tools`/`tool_choice`,
  `ChatMessage::tool_calls`/`tool_call_id`, `ChatChunk::tool_calls`; chat
  launches pass `--jinja`. A real-model tool-call run is still to do.
- Recommended chat default per hardware profile (#39): Qwen3.5 0.8B on
  Intel Macs (CPU only), with Qwen3.5 2B or Phi-3 mini as an opt-in;
  Qwen3.5 4B everywhere else. The engine makes the choice.

- Test harness (#52, merged 4 Dec): stand-in scripts no longer fail with
  "Text file busy" and dead ports stay reserved (`DeadPort`).
- 6 Dec, branch `feat/feature-completeness` (local commits, no pull request:
  that job could not push): the local provider decodes its stream with the
  protocol crate; `WorkerSupervisor::lease()` keeps the model loaded while a
  request is in flight; log capture survives any bytes; embeddings are
  decoded typed and in input order. Details and deviations in
  `docs/status.md`.
- Pull request 43 could not be read from that job (no GitHub access). The
  one unmerged branch of 20 Nov is `docs/public-repo`, which replaces "Repos
  stay private" in `CLAUDE.md` with "This repository is public". Whether
  that is true is Omar's to say; it was neither applied nor dropped.
- An architecture review with 15 briefs sits unmerged on
  `docs/architecture-review-v2`. Its briefs 2, 3 and 4 (and the typed half
  of 11) are what the 6 Dec work did.

## Needs Omar

- Pull request 43 (`docs/public-repo`): merge or close.
- A request during a crash-restart backoff starts a second worker (review
  R1). The fix makes `ensure_running` wait on a start in progress: a
  behavior change to a ported module.
- Typed request errors (context overflow, bad request, server lost
  mid-stream) and usage, sampling and response format on the chat types:
  each touches the frozen types and needs a numbered decision.
- Ramped start probe and a steady probe that tolerates a busy server: spec
  timings. The gate seeing context, slots and mode: `needs-master`.

## Next three issues

1. The engine's model gateway calls models through this crate: it needs
   `Messages`/`Chat::emit` for remote providers, `StreamDecoder` for their
   streams, `parse_body` for whole replies and `decode_error` for failures,
   plus a `BlobStore` over the engine's content store. All of that exists
   here; the work is the engine's.
2. No decision needed, not started: download resume, size check, stall
   limit through `Clock`, one download per file and a sync before rename
   (`library/src/download.rs`, to be split); embedding batches in the
   provider; checking the child before a passing start probe is accepted.
3. Needs a machine or a toolchain: the fuzz targets under the address
   sanitizer (nightly); a real-model tool-call run; the Intel benchmark
   (#39) re-run after a restart, with swap empty.

## How to resume

1. Read `CLAUDE.md`, then `docs/spec.md`, then the newest entry in
   `docs/status.md`.
2. Run the three commands under "Before pushing" in `CLAUDE.md`. They must
   pass before any change.
3. Take the first task above that is not merged.
