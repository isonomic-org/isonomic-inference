# Isonomic Inference: status

What is actually built, newest first, with every deviation and deferral.
The spec is [spec.md](spec.md).


## 2026-12-06 · One stream parser; requests hold the model; log capture that cannot stall

Local commits on `feat/feature-completeness`, not pushed. No frozen type,
wire format or spec timing changed; nothing needs `needs-master`.

- **The local provider decodes its stream with the protocol crate**
  (PROGRESS "next" item 2). `provider/src/sse.rs` is gone. Framing, limits
  and event parsing are the protocol crate's chat format (`SseParser`,
  `Chat::parse_event`); `provider/src/stream.rs` maps each typed event to
  `ChatChunk`. A line over 1 MiB or an event over 4 MiB is a `Protocol`
  error, the line buffer is no longer rescanned, and no JSON tree is built
  per token. The existing provider tests pass unchanged.
  - *Deviation from the brief's wording:* the provider uses the chat
    format's framing and typed events, not `ChatDecoder`'s deltas. The
    deltas drop a later fragment's id and name and turn the finish reason
    into the hub's enum; `ChatChunk` needs both as sent, and
    `ToolCallAssembler` needs the id and name to refuse a spliced call.
  - *Stricter:* a tool-call fragment with no index is now a protocol error
    even when it has an id (27 Nov: it took its position). The chat format
    requires the index and the llama.cpp server always sends it.
  - *New errors instead of a quiet end:* an error event inside the stream
    is `Unavailable` with the server's message (before: an empty chunk);
    a stream that ends with neither a finish reason nor the closing frame
    is a `Protocol` error. An event with no first choice yields no chunk.
- **Requests in flight keep the model loaded.** `WorkerSupervisor::lease()`
  returns a `Lease`; while one is alive the idle watcher does not unload,
  and dropping the last one restarts the idle timer. `in_flight()` reports
  the count. The local provider holds a lease for the life of a chat stream
  and across an embeddings call. Before, a stream that was silent for one
  idle timeout (a long prompt on a slow machine) or a long embeddings call
  lost its worker mid-request. `ensure_running` is unchanged; the lease is
  an addition.
- **Log capture survives any bytes.** Output that is not UTF-8 ended the
  log pump, after which the worker would block on a full pipe; a line of
  any length was held in full. Lines are now decoded lossily and at most
  4 KB of a line is kept (`LOG_LINE_MAX_BYTES`), marked `[line cut]`.
- **Embeddings** are read straight into `f32` vectors, put in the order of
  the inputs by the server's index, and a reply that does not hold exactly
  one vector per input is a `Protocol` error (before: handed on as it came,
  with a number that was not a number read as 0).
- Tests: the stream decoder (split characters, reasoning, tool calls and a
  spliced call, bad indexes, limits, an error event, a cut reply); a held
  lease over two idle timeouts at the worker and through a quiet chat
  stream; a stand-in that prints bytes that are not text and a 1 MB line;
  embedding order and mismatches.
- Not done, and why: a request during a crash-restart backoff can still
  start a second worker (changes a ported module: Omar); typed
  context-overflow and bad-request errors (the error type sits with the
  frozen trait: numbered decision); embedding batches; download resume,
  stall limit and per-file lock; the fuzz targets under the address
  sanitizer (no nightly toolchain here); the real-model tool-call run and
  the Intel re-benchmark (need the machine).
- This file was rotated: the entries from #17 to #39 moved, unchanged, to
  [status-2026-11.md](status-2026-11.md).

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
- No production code, shared contract or wire format changed; nothing needs
  `needs-master`.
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

- **Decision 5 is approved** (Omar, 27 Nov, recorded after #49 merged): the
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

Deviation: the rules ask before the frozen types change. This change was
asked for in the brief for the engine's tool offer; it has no numbered
decision yet and is additive only, so Omar or the master session confirms
it before merge. Not done: no real-model tool-call run yet, and the local
provider still parses the stream itself rather than through the protocol
crate.

Older entries: November 2026 (#17 to #39, the benchmark, reasoning, the
protocol crate pointer) in [status-2026-11.md](status-2026-11.md); the
Milestone 0 build in [status-milestone-0.md](status-milestone-0.md); the
protocol crate in [status-protocol.md](status-protocol.md).
