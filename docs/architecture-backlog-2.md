# Isonomic Inference: remaining features, F13 to F23

Continues [architecture-backlog.md](architecture-backlog.md). One issue per
entry, label `feature`, title as the heading.

## F13 · Downloads: resume, free-space check, cancel, single flight (P1)

**Context.** A dropped connection restarts a multi-gigabyte download from
zero; nothing checks free space; hashing runs on the async threads; progress fires
once per network chunk.

**Acceptance criteria.**
- An existing `.part` is resumed with a range request after its bytes are
  re-hashed; a server that ignores the range restarts cleanly.
- Free space is checked through an injected probe before the first byte; a
  shortfall is a typed error with required and available bytes.
- Two concurrent calls for one file share one download.
- Dropping the future leaves a resumable `.part` and no final file.
- A stall limit (no bytes for a period) waited through the `Clock`.
- Hashing runs off the async threads; progress is coalesced.
- The file is synced before the rename.
- Tests for each, against a local listener; no network.

Done on 8 Dec: one download per file within a process, each in its own
`.part` file, synced before the rename.
Done on 9 Dec (#130): one download per file across processes; resume with
a range request; the free-space probe; the stall limit on the clock;
writing and hashing on a blocking thread; coalesced progress.

**Files in scope.** `crates/library/src/download.rs` (split to stay under
the size limit), `crates/library/Cargo.toml`, `docs/spec.md`, status.

**Out of scope.** Mirrors; multi-file models (F18).

## F14 · Verified marker for cached models (P2, needs approval)

**Context.** `ensure_model` hashes the whole cached file on every call: 3 GB
for the default chat model, 22 GB for the largest. The spec currently
requires the re-hash, so this changes spec wording.

**Acceptance criteria.**
- The spec change is approved first.
- After a successful verification a marker records size, modification time
  and hash. A later call with a matching marker and unchanged size and time
  skips the hash; anything else re-hashes.
- A `verify: full` option forces the hash.
- Tests: unchanged file skips, a touched or resized file re-hashes, a
  tampered marker cannot make a wrong file pass a full verify.

**Files in scope.** `crates/library/src/download.rs`, `docs/spec.md`.

**Out of scope.** Signing the marker.

## F15 · Request controls: stop, top-p, seed, structured output (P2, needs a decision)

**Context.** `ChatRequest` has temperature and max tokens only. The protocol
hub already models the rest; local chat cannot use them.

**Acceptance criteria.**
- A numbered decision approves the additive fields first.
- Optional `stop`, `top_p`, `seed` and a response format (JSON schema), all
  left off the wire when unset, so today's requests are byte for byte the
  same (test).
- The fake server echoes what it received; tests assert each field.

**Files in scope.** `crates/inference-core/src/chat.rs`,
`crates/provider/src/local.rs`, `crates/testkit`. A shared-contract change.

**Out of scope.** Grammar constraints beyond a JSON schema.

## F16 · Worker metrics and state reasons (P2)

**Context.** The supervisor exposes a state and 50 log lines. Load time,
restart reasons and probe failures are only visible as text.

**Acceptance criteria.**
- A snapshot with last load duration, launches, restarts, last exit status,
  last refusal, and time since last activity, all measured on the `Clock`.
- State changes carry a reason (lazy start, crash, hung, idle, stop, gate).
- Log lines are truncated at a fixed length.
- `LocalLlama` records time to first chunk per request.
- Tests assert the snapshot across a start, a crash and an idle unload.

**Files in scope.** `crates/worker/src/**`, `crates/provider/src/local.rs`.

**Out of scope.** Exporting metrics anywhere: the engine reads the snapshot.

## F17 · Vision input: projector file and image content (P2, needs a decision)

**Context.** Several catalogue models are text and vision models; only text
is served. Vision needs a second projector file per model and image content
on a chat message, which is a frozen type.

**Acceptance criteria.**
- A numbered decision approves image content on `ChatMessage` first.
- A catalogue entry can name a projector file with its own URL, hash and
  size; download verifies both files.
- `LlamaConfig` takes the projector path; its flag is reserved; its size is
  in the gate's estimate (F7).
- Images are size-capped references resolved by the caller, as in the
  protocol crate.
- Tests with the fake server; a real-model run recorded in status.

**Files in scope.** `crates/inference-core`, `crates/library`,
`crates/llama`, `crates/provider`, `crates/testkit`, docs.

**Out of scope.** Image generation (F23).

## F18 · Multi-file weights in the catalogue and downloader (P2)

**Context.** The catalogue leaves out sharded models because an entry has
exactly one file.

**Acceptance criteria.**
- An entry may list several files, each with URL, hash and size; a
  single-file entry reads as before (the built-in catalogue test passes
  unchanged).
- All files are verified before the model counts as present; progress
  totals cover the set.
- The launch points the server at the first shard.

**Files in scope.** `crates/library/src/**`, `crates/llama/src/config.rs`.

**Out of scope.** Adding such models to the catalogue.

## F19 · Per-request keep-alive and explicit unload (P2)

**Context.** The idle timeout is fixed per supervisor. The engine cannot
keep a model warm for a conversation or free memory at once without `stop`.

**Acceptance criteria.**
- `keep_loaded_for(duration)` extends the idle deadline; the longest pending
  extension wins.
- `unload()` stops the worker once no request is in flight.
- Tests on `ManualClock`.

**Files in scope.** `crates/worker/src/**`, lifecycle tests.

**Out of scope.** Fields on `ChatRequest`.

## F20 · Refuse to start a worker where no guardian exists (P3)

**Context.** Off Unix the guardian is a no-op and there is no process
group; the launch rules forbid such a path. Nothing targets it today.

**Acceptance criteria.**
- On a platform without a guardian, starting a worker returns a typed
  "unsupported platform" error before anything is spawned.
- `docs/spec.md` names the supported platforms.

**Files in scope.** `crates/worker/src/process.rs`, `spec.rs`, docs.

**Out of scope.** Implementing a guardian for another platform.

## F21 · Verification debt: drafts, tool-call run, sanitizer fuzz, benchmark (P3)

**Context.** 28 catalogue entries are still drafts; tool calls have never
run against a real model; fuzzing ran without a sanitizer; the #39 numbers
are lower bounds taken under load.

**Acceptance criteria.**
- Each draft entry that fits the test machine is downloaded with
  `cargo xtask fetch` and its flag cleared; the rest are listed.
- `cargo xtask smoke` gains a tool-call step and its output is recorded.
- The three fuzz targets run ten minutes each under the address sanitizer.
- The benchmark is rerun after a restart with swap empty.
- Results in `docs/status.md`.

**Files in scope.** `crates/library/models*`, `xtask/src/smoke.rs`, docs.

**Out of scope.** New models.

## F22 · Port handoff without the bind race (P3)

**Context.** The supervisor binds port 0, releases it and tells the worker
to bind it; another process can take it in between (documented deferral).

**Acceptance criteria.**
- A launch whose worker exits at once with the port in use is retried on a
  new port, at most three times, without counting toward the breaker.
- Test: a stand-in that fails the first launch.

**Files in scope.** `crates/worker/src/{process,supervisor,tasks}.rs`.

**Out of scope.** Passing a listening socket to the worker.

## F23 · Speech and image workers (P3, needs a spec)

**Context.** `speech` and `image` are reserved crate names, to be workers on
top of `crates/worker`. The spec lists them as out of scope for now.

**Acceptance criteria.**
- A spec per worker is agreed first (which program, which wire surface,
  whether the frozen trait grows or a second trait is added).
- Then: a `WorkerSpec` per worker under the same launch rules, a fake
  server, hermetic lifecycle tests, an opt-in smoke step.

**Files in scope.** New `crates/speech`, `crates/image`; `docs/spec.md`.

**Out of scope.** Anything before the spec exists.
