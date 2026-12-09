# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Entries up to and including Decision 5
(#49) are in [status-archive.md](status-archive.md).

## 2026-12-09 · Catalogue: entries that cannot answer left out; always-reasoning models

Fixes #56 and #58; part of #59.

- **Left out until a chat template override exists:**
  `olmo-3-7b-instruct-q4-k-m` and `olmo-3.1-32b-instruct-q4-k-m` (their
  built-in template fails to parse with `--jinja` when a request has no
  tools: the 7B never loads, the 32B answers every chat request 400), and
  `magistral-small-2509-q4-k-m` (its file's template is only the name
  `mistral-v7-tekken`, so the prompt is that text and the replies are
  unrelated to the conversation). The catalogue now has 27 chat models and
  6 embedding models. A test keeps the three out.
- **Catalogue rule** (`docs/spec.md`): an entry joins once its file has
  loaded on the bundled server and answered.
- **`always_reasons`** (optional row field, default false) on `ModelEntry`:
  the model reasons before every answer and ignores the switch that turns
  reasoning off. Set on `deepseek-r1-0528-qwen3-8b-q4-k-m`, whose `about`
  now says so.
- **`LocalLlama::with_always_reasons`**: for such a model, a chat request
  that would go out with reasoning off (asked by the request, or forced by
  `ReasoningPolicy::AlwaysOff`) is refused before the server starts, with
  `GatewayError::Unavailable` naming the model and saying to ask with
  reasoning on. Before, it reasoned until the token limit and the reply had
  no text. Requests with reasoning on or unset are served as before. Tests
  in `crates/provider/tests/always_reasons.rs`. Neither frozen file
  changes.
- **Still open in #59:** the engine has to pass the catalogue's
  `always_reasons` to `with_always_reasons` when it builds the provider,
  and decide how its own reasoning-off requests use such a model (on an
  Intel Mac, where reasoning is always off, the model is refused every
  time). A way to stop this model's reasoning that it honours is not found.
- `cargo xtask models` notes an always-reasoning entry.

## 2026-12-09 · Catalogue addresses pinned to a commit

Fixes #57.

- Every `source_url` in `crates/library/models.json` and `models/*.json`
  names a commit of the model's repository in place of `main`. Each commit
  is one at which the host serves the file with exactly the entry's
  `size_bytes` and `sha256`; for 35 entries that is the newest commit.
- `qwen3.8-27b-q4-k-m`: its file on `main` changed (now 19403678976
  bytes). The entry is pinned to `a316ea5`, the newest commit that still
  serves the recorded file (18973870528 bytes, `c600de03…`), so it installs
  again unchanged. The newer file is not adopted until it has been run.
- `ModelEntry::source_revision()` returns the pinned commit, or `None` for
  a branch, a tag or a malformed address. `crates/library/tests/catalogue.rs`
  fails on any entry without one, and on an address that does not end in
  the entry's file name.
- `cargo xtask check-catalogue [<id>...]` sends one HEAD request per entry
  (redirects not followed) and compares the host's `x-linked-size` and
  `x-linked-etag` with the entry, and `x-repo-commit` with the pin. It needs
  the network and is run by hand, not in CI; its comparison is unit-tested
  offline. On 9 December all 36 entries matched.
- Not done here: the engine could compare a download's `content-length`
  with `size_bytes` before writing anything.

## 2026-12-08 · Log capture reads every line to the end

Fixes #65.

- The worker's stdout and stderr are read as bytes
  (`read_log_line` in `crates/worker/src/launch.rs`). A line that is not
  UTF-8 is decoded lossily, a trailing `\r` is dropped, and a line longer
  than 4 KiB (`MAX_LOG_LINE`) is cut, the rest of it read and dropped.
  Reading goes on to the end of the stream (or a read error), so the pipe
  stays open and the worker is not ended by SIGPIPE.
- `a_log_line_that_is_not_utf8_does_not_end_log_capture` in
  `crates/llama/tests/races.rs` is no longer ignored; unit tests cover
  lossy decoding, the last line without an ending, and the cut.

## 2026-12-08 · One task owns each worker: P0 lifecycle fixes

Fixes #84 (F1), #86 (F3), #85 (F2), #61, #62, #63, #64, #66, #67 and #83.

- **One owner.** `crates/worker/src/actor/` replaces `tasks.rs`, the
  control lock, the generation counter and the stopping flag. One task per
  supervisor, started on first use, owns the process and handles each
  event in turn: a command (start, stop, a caller that gave up), the
  process's exit, the start probe, the backoff or stop-grace timer, the
  steady probe and the idle check. Callers send a command and wait for
  the answer.
- **Starts join.** A request during a first start or a crash backoff waits
  for that launch: one process, one gate check (#84). A request during a
  stop waits and gets the next start (#64).
- **Stops pre-empt.** A stop ends a start or restart under way; its
  callers get the new `WorkerError::Stopped` (#86). A stop asked while the
  memory gate is consulted ends the start before anything launches (#62);
  a start asked after that stop gets a launch and a gate check of its own.
  A stop during a backoff, or during the restart's gate check, cancels
  the restart (#63). Overlapping stops all
  return once the worker is gone (#83). A deliberate exit is never taken
  for a crash.
- **Cancel-safe start.** A caller that gives up on `ensure_running` only
  ends its own wait; a first start no caller waits for any more is ended,
  so the state returns to `Stopped` and a later stop returns (#61).
- **New state `Stopping`** (string `stopping`), published while a stop or
  an idle unload ends the worker. The local provider reports it as
  `Stopped`. `pid` and `endpoint` read a watch channel and never wait.
- **Activity guard (#85).** `WorkerSupervisor::activity()` returns an
  `ActivityGuard`; idle unload never stops the worker while one is alive,
  and dropping the last restarts the idle timer. The idle check says
  `Stopping` before it looks at the guard count a last time, so a request
  that starts at that moment is either seen or waits for the next start.
  `LocalLlama` takes the guard before its start and holds it for the whole
  stream or embeddings call.
- **Per-launch upkeep.** The steady probe's failure count starts at zero
  for every launch (#66); nothing of an ended launch keeps running into
  the next (#67).
- **Behavior changes.** A start overtaken by a stop returns `Stopped`
  instead of succeeding. While a start probe runs, the process's exit is
  looked at only once the probe has failed, as before.
- **Tests.** The ten ignored repros for these issues pass and lost their
  `#[ignore]`. The #62 repro now expects `Stopped` and no launch. New:
  `a_stop_during_a_crash_backoff_cancels_the_restart` (#63),
  `a_start_asked_after_a_stop_at_the_gate_gets_one_launch`,
  `a_steady_probe_failure_does_not_carry_over_to_the_restarted_worker`
  (#66), and a sleeper count at the end of the gate's refused-restart test
  (#67); the last two fail on the code before this change. The lifecycle,
  stress, race and gate tests passed 25 runs in a row.
- Not done: #68 (two starts admitted against the same free memory) needs a
  change to `RamGate` and stays open. `reset` clears the breaker window
  after its stop returns, so a start that lands in between still counts
  the old restarts; and a supervisor whose runtime has ended answers every
  later start with `Stopped`. No shared contract changed:
  `ServiceState` and `WorkerError` are this repo's own; the frozen
  provider trait and chat types are untouched.

## 2026-12-08 · Docs wording

- The docs, `CLAUDE.md` and the README describe the product and the
  contribution rules only; the protocol crate's two scopes are named the
  client direction and the server direction throughout. No behavior, API
  or test changed.

## 2026-12-08 · Stress tests, cross-crate tests and known-defect repros

- **Stress tests that pass** (`crates/llama/tests/stress.rs`,
  `crates/provider/tests/stress.rs`): concurrent cold starts (one worker,
  one gate check), start/stop churn, mixed requests and stops, kill -9 and
  crash-on-start loops through the breaker and `reset`, idle unload churn
  and steady load, 48 concurrent chat streams on one worker and one secret,
  streams dropped halfway. Each counts launches with the stand-in; the
  supervisor tests that stop their worker check none is left alive. The whole set passed ten consecutive runs,
  and the mixed test in its current form passed 80 runs in a row on a
  busy machine. It runs ten rounds of one `stop` against seven requests
  on a running worker, so it never enters a stop that overlaps a start
  or another stop; those are defects below, and its first form, with stops from several
  callers at once, failed on them from time to time.
- **New defect, found by that test (#83):** a `stop` that arrives
  while another `stop` is waiting for the worker to exit returns at once
  and reports `Stopped`. The next request then starts a second worker next
  to the first, and the first `stop` returns without ending its worker,
  which stays running. Ignored test
  `overlapping_stops_never_leave_two_workers` in
  `crates/llama/tests/stress.rs`; it failed the same way on every run.
  Fixed since by the lifecycle entry above.
- **No test outcome rests on real time.** The repros that wait for a
  `stop` move the clock only while a task waits on it
  (`advance_while_waiting` in the testkit), so a slow machine cannot use
  up the time they allow. The stop-during-start repro (#62) runs on one
  thread, with the stop begun by the memory gate itself, and checks
  whether a restart is waiting on the clock. The idle-unload repro (F2)
  follows each idle check on the clock. The scripted server reads a
  request up to its Content-Length before it answers.
- **Known defects, one `#[ignore]`d test each, with the issue in the
  reason:** supervisor #61, #62, #64, #65; local provider #69; download #71;
  protocol #72 to #79; overlapping stops #83; F1 #84, F2 #85, F3 #86 and
  F10 #87 of `architecture-backlog.md`. Run them with `cargo test -- --ignored` (protocol server-side
  ones need `--features server`). Found by reading, no test yet: #63, #66,
  #67, #68, #70; the xtask CLI items are #80.
- No production code changed; no shared contract, wire format or the
  frozen trait changed, so nothing needs `needs-master`. Deviation: the
  defects are reported and not fixed here, because each fix changes the
  behavior of a ported module and needs its own branch.

## 2026-12-06 · Architecture review, feature backlog, a test for the restart defect

- **[architecture.md](architecture.md):** architecture, components, data
  flow, twelve risks, optimizations (loading, memory, performance, batching,
  API) and 23 prioritized remaining features. Issue-ready descriptions are in
  [architecture-backlog.md](architecture-backlog.md) and
  [architecture-backlog-2.md](architecture-backlog-2.md).
- **Defect found, not fixed here (P0, F1):** a request that arrives while
  the monitor waits out a crash backoff launches a second worker. The test
  `a_request_during_a_crash_backoff_joins_the_restart` in
  `crates/llama/tests/lifecycle.rs` reproduces it and is `#[ignore]`d until
  the fix, so `cargo test` skips it; run it with
  `cargo test -p isonomic-llama --test lifecycle -- --ignored` (today: three
  launches, two workers alive). Two more P0 defects by reading, with no test
  yet: idle unload can stop a model mid-request (F2) and `stop` cannot
  interrupt a first start (F3). These three come before any other work.
- **Testkit:** `COUNTING_STANDIN` records each launch itself and `Launches`
  reads the count and the live workers; dropping it kills every recorded
  worker still running, so a failing test leaves no process behind.
- No production code changed. Deviations: the defects are documented and
  not fixed, because the fix changes the behavior of a ported module and
  each needs its own branch and test; the issues for F1 to F23 are not
  opened yet (one per feature, label `feature`; F5, F6, F7, F15 and F17
  wait for a decision on a shared contract); nothing was run against a real server,
  so statements about server flags are marked "to verify".

## 2026-12-04 · Deterministic test harness: no busy stand-ins, no freed ports

- **Two flakes fixed in testkit**, each failing roughly once in 15 full runs:
  - *"Text file busy" on spawn.* `write_script` opened the stand-in for
    writing in the test process; a parallel test forking at that moment
    carried the writable descriptor into its child until the child exec'd,
    and launching the script then failed with `ETXTBSY`. The body now goes
    to a staging file and a separate `/bin/cp` process creates the
    executable, so the test process never holds it open for writing.
  - *A "dead" port that came back to life.* `dead_port()` bound port 0 and
    closed it; a parallel test's fake server could take that port and answer
    the probe, so the start-deadline test hung to its 30 s safety limit.
    `DeadPort` (testkit) keeps the port bound without listening: connections
    are refused and no one else can bind it while the guard lives. Used by
    the lifecycle tests and the worker's health-probe test.
- No production code, shared contract or wire format changed.
- Deferred, unchanged: the worker's own port allocation with no port given
  still has the drop-then-bind window documented in `process.rs`.
- Checked: 150 runs of the lifecycle tests and 40 full `cargo test` runs,
  no failures (before: 2 failures in 30 full runs).

## 2026-11-27 · The model catalogue: 36 models, with row fields

- **36 entries:** 30 chat models and 6 embedding models, single-file weights
  from each publisher's official repository, in `models.json` plus
  `models/google.json`, `mistral.json`, `more.json` and `qwen.json` (split to
  keep each file under the size limit). Phi-3 mini is replaced by Phi-4 mini.
  Left out: models whose licences are outside the allow-list, and sharded or
  very large ones.
- **New entries are `draft: true`** until a real download confirms the
  hash. Hashes and sizes were read twice from the model host and agreed; the
  hash is enforced on every download either way.
- **Row fields:** `publisher`, `about`, `min_ram_gb` and `tags` (tools,
  vision, code, reasoning) on every entry, all optional in the format.
- **`default_chat_by_ram`:** the default chat model by memory (8, 16, 32 and
  64 GB). `Manifest::default_chat_for_ram(gb)` takes the entry for the largest
  memory at or below the machine's, else `default_chat`.
- **`Manifest::from_parts`** reads the main file and the others; an id listed
  twice anywhere is refused.
- Tests: the built-in catalogue loads with every row field, the default by
  memory and its fallback, a duplicate across files.
