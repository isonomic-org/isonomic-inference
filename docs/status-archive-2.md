# Isonomic Inference: status, entries from 6 to 8 December 2026

Entries moved out of [status.md](status.md) to keep it small, newest first.
Older ones are in [status-archive.md](status-archive.md).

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
  protocol #72 to #79 (since fixed); overlapping stops #83; F1 #84, F2
  #85, F3 #86 and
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
