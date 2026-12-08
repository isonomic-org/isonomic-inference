# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md). Entries up to and including #29 are in
[status-archive.md](status-archive.md).

## 2026-12-08 · Model download: plain file names, a size limit, one download per file

- **File names** (`crates/library/src/file_name.rs`): `ensure_model_with`
  accepts only one plain file name (no separator, not `.` or `..`, not
  absolute, no control character or colon, not hidden, not ending in
  `.part`, a dot or a space, not a device name such as `CON` or `COM1`, at
  most 200 bytes) and returns `ModelError::InvalidFileName`
  before it creates the directory or sends a request. The manifest checks
  its entries with the same rule. A directory or a link at the model's path
  is reported as `ModelError::NotAFile` and left as it is.
- **Size limit:** a download may not exceed the spec's `size_bytes`, nor
  `MAX_DOWNLOAD_BYTES` (256 GiB) when the size is zero. A larger declared
  Content-Length is refused before the body; a longer body is cut off at the
  limit and the connection closed. Both return `ModelError::TooLarge`.
- **One download per file:** calls in one process for the same file (by the
  canonical path of the models directory) run one at a time; the later ones
  find the verified file and report `Verifying`, `Cached`. Every download
  writes its own `<file>.<pid>-<n>.part`, created new, synced and renamed
  into place only after its hash matches, so the returned path is always a
  complete, verified file.
- **No `.part` left behind (#71):** the part file is removed on every
  failure, including a transport error, a size over the limit and a caller
  that drops the download halfway. The repro
  `a_download_cut_off_halfway_leaves_no_part_file` runs without `#[ignore]`.
- Tests: `crates/library/tests/download.rs` (the former unit tests),
  `download_limits.rs`, `download_concurrent.rs`, `download_failures.rs`,
  all against local servers on loopback.
- Deferred: the per-file lock is per process. Two processes sharing one
  models directory still never return a partial file, but may both
  download. A part file left by a process that was killed is not swept.
  On Windows, a part file that is still open when a download is dropped
  cannot be removed at once and may stay; the CI runs Linux and macOS.
  The lock key is not case-folded on case-insensitive file systems.
  Of F13 (`architecture-backlog-2.md`), one download per file and the sync
  before the rename are done; resume, the free-space check, the stall limit
  and hashing off the async threads remain. Until resume exists, a dropped
  download removes its part file rather than keeping it.
  No shared contract, wire format or the frozen trait changed.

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
  `crates/llama/tests/stress.rs`; it fails the same way on every run. The
  cause is in `stop_with` and `terminate` in `crates/worker/src/tasks.rs`,
  the same code as #62 and #64.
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

## 2026-11-27 · Decision 5: tool calls on the chat types; joining fragments

- **Decision 5 is approved** (27 Nov, recorded after #49 merged): the
  tool fields #49 added to the frozen chat types stay. They are additive:
  `ChatRequest::tools` and `tool_choice`, `ChatMessage::tool_calls` and
  `tool_call_id`, `ChatChunk::tool_calls`, all empty by default and left off
  the wire when empty. The provider trait is unchanged. Code that builds these
  types with a struct literal must add `..Default::default()` (or use the
  constructors): a source change for callers, not a wire change.
- **`ToolCallAssembler`** (`inference-core::tools`) joins streamed fragments
  into whole calls in index order. A later fragment of the same index with a
  different id or name is refused, since it would splice two calls together;
  a call with no name is refused at the end, and one with no id is given
  `call_<index>`.
- **A fragment with neither an index nor an id is refused** as a protocol
  error. Before, it took its position in the event, so a server that sent one
  fragment per event without indexes would have merged every call into the
  first. A first fragment with an id and no index still takes its position.
- Tests: the assembler's order, conflicts and missing name or id, and the
  refused fragment.

## Tool calls on the local provider (#49)

The engine needs to offer tools to Chat on local models. Additions to the
frozen chat types, all optional, nothing removed or renamed; the provider
trait is unchanged:

- `ChatRequest::tools: Vec<ChatTool>` and `ChatRequest::tool_choice:
  Option<String>` (`"auto"`, `"none"` or `"required"`). `ChatTool { name,
  description, parameters }` goes out as `{"type": "function", "function":
  {name, description, parameters}}`. Empty tools and an unset choice send
  nothing, so a request without tools is byte for byte what it was.
- `ChatMessage::tool_calls: Vec<ChatToolCall>` and
  `ChatMessage::tool_call_id: Option<String>`. `ChatToolCall { id, name,
  arguments }` goes out as `{"id", "type": "function", "function": {name,
  arguments}}`, with the arguments as the model's JSON text, unparsed.
  Constructors: `ChatMessage::text`, `assistant_tool_calls`, `tool_result`.
- `ChatChunk::tool_calls: Vec<ToolCallDelta>`. `ToolCallDelta { index, id,
  name, arguments }`: fragments with the same index are one call, the first
  carries id and name, every fragment may add argument text. The local
  provider fills it from `choices[0].delta.tool_calls`; `finish_reason`
  reads `"tool_calls"` when the model stops to call tools.
- `ChatMessage`, `ChatChunk` now derive `Default`, so callers can write
  `..Default::default()` and stay source-compatible with later optional
  fields.
- The tool types live in `inference-core/src/tools.rs`, re-exported from
  `chat` and from the provider crate. `inference-core` now depends on
  `serde_json` (for the tool's parameter schema).

Findings and decisions:

- **Template engine.** The server refuses `tools`, and any `tool_choice`
  but `"auto"`, unless its template engine is on. In the tested build
  (b12387) it is on by default for the server, with `--jinja` and
  `--no-jinja` to set it. Chat launches now pass `--jinja` anyway, so tool
  calling does not depend on a build's default, and both spellings are
  reserved arguments. Embedding launches do not get it. No build is pinned
  in this repo; b12387 is the one the gate and the benchmarks used.
- **Empty content.** The server accepts an assistant message whose content
  is a string (empty included) or null when it has tool calls, and requires
  content on every other role. `content` stays a `String` and is always
  sent; an assistant message that only calls tools sends `""`. `null` reads
  back as empty.
- **Stream parsing.** A missing tool-call index takes its position in the
  event; an index that is not a whole number below 2^32 is a protocol error.
  An empty id or name on a later fragment counts as absent.
- The fake server answers a request that offers tools with two calls whose
  arguments interleave, then `finish_reason: "tool_calls"`.
- Tests: JSON of a request with tools, of an assistant tool-call message and
  of a tool result; a two-call interleaved stream reassembled; bad indexes;
  the launch arguments; and the provider end to end against the fake server.

Deviation: the rules ask before the frozen types change. This change is
needed for the engine's tool offer; it had no numbered decision when it
was written and is additive only (approved since as Decision 5, above).
Not done: no real-model tool-call run yet, and the local
provider still parses the stream itself rather than through the protocol
crate.

Older entries: [status-archive.md](status-archive.md), then the Milestone 0
build in [status-milestone-0.md](status-milestone-0.md).
