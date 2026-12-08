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

- **P0 defects in merged code, first in line** (architecture review,
  6 Dec): F1 a request during a crash restart starts a second worker; F2
  idle unload can stop a model mid-request; F3 `stop` cannot interrupt a
  first start. Described in `docs/architecture-backlog.md`. F1 has a test,
  `a_request_during_a_crash_backoff_joins_the_restart` in
  `crates/llama/tests/lifecycle.rs`, `#[ignore]`d until the fix.
- The same review (`docs/architecture.md`) lists 23 remaining features,
  F1 to F23 in `docs/architecture-backlog*.md`. Issues are open for F1
  (#84), F2 (#85), F3 (#86) and F10 (#87), label `enhancement`; the
  others are opened one per feature as they come up.

- Model download (8 Dec): one plain file name inside the models
  directory, a size limit from the spec, one download per file in a
  process, and no `.part` left after a failure (#71 fixed).

- Status docs: `docs/status.md` holds the entries after #29; older ones
  are in `docs/status-archive.md` (split on 8 Dec to stay under the size
  limit). The ignored repros wait on the test clock only
  (`advance_while_waiting` in the testkit); none depends on real time.

## Next issues

P0 first, in this order, before anything else:

1. F1 (#84): one start at a time; a request during a restart joins it. Done when
   the ignored test passes without `#[ignore]`.
2. F2 (#85): requests in flight keep the model loaded.
3. F3 (#86): `stop` interrupts a start; the endpoint is read without the lock.

Each P0 item now has an ignored test (F1 in `lifecycle.rs`, F2 in
`crates/provider/tests/stress.rs`, F3 in `crates/llama/tests/stress.rs`).
The supervisor defects #61, #62, #63 and #64 sit in the same code and are
best fixed with F1 and F3, and so is the worker left running by two
overlapping stops (#83; ignored test
`overlapping_stops_never_leave_two_workers` in
`crates/llama/tests/stress.rs`). The other defects found on 8 December
(#65 to #80, except #71, which is fixed) come after the P0 items.

Then:

1. The engine's model gateway calls models through this crate: it needs
   `Messages`/`Chat::emit` for remote providers, `StreamDecoder` for their
   streams, `parse_body` for whole replies and `decode_error` for failures,
   plus a `BlobStore` over the engine's content store.
2. Move the local provider's stream parsing onto the protocol crate's chat
   decoder (F4).
3. Run the fuzz targets under the address sanitizer once a nightly
   toolchain is available. Re-run the Intel benchmark (#39) after a restart,
   with swap empty, to replace its lower bounds.

## How to resume

1. Read `CLAUDE.md`, then `docs/spec.md`, then the newest entry in
   `docs/status.md`.
2. Run the three commands under "Before pushing" in `CLAUDE.md`. They must
   pass before any change.
3. Take the first P0 defect (F1, F2, F3) that is not merged. Only when
   all three are merged, take the first other task above.
