# Isonomic Inference: spec

What this repo is supposed to do. What is actually built, with every
deviation, is in [status.md](status.md).

## Purpose

Isonomic is a native Rust desktop platform. A background engine runs the
user's databases, files, keys and models; a window shows apps as tabs. This
repo is the part that runs AI models on the user's own machine. It is a Rust
library plus worker processes, with no UI, and everything in it is testable
without a Mac and without a GPU.

The engine depends on this repo, never the reverse. The engine supplies three
things this repo does not know about: the path to the model server binary,
the real memory gate, and the directory models are stored in.

## Crates

The probe, the memory estimate, reranking and the catalogue's descriptive
fields are specified in [spec-local.md](spec-local.md). Makers, families,
licences, engines and one record for each model are specified in
[spec-catalogue.md](spec-catalogue.md).

Running a model on another of the person's devices (the server's device
list and the transfer of model files between devices) is specified in
[spec-compute.md](spec-compute.md); the store that names files by hash is
in [spec-store.md](spec-store.md); how fast each model runs is in
[spec-rates.md](spec-rates.md). The model server stays reachable on
loopback only; another device reaches a model only through the engine.

### inference-core

Types every other crate agrees on. No process, network or file-system code.

- `ModelRef`, `ModelMetadata`, `License`, `Capability` (chat, embeddings,
  rerank, transcription or speech detection), `EmbedKind` and `EmbedPrefixes`.
- The chat and embedding wire types: `ChatRequest`, `ChatMessage`,
  `ChatChunk`, `EmbedRequest`, `Embeddings`, `ModelInfo`, `ProviderHealth`,
  `ProviderId`, `CostEstimate`. Their shape is frozen.
- `RamGate`: the memory gate trait, asked before a worker is started.
  `RamDenial`: required bytes, available bytes, a readable reason.
  `FixedGate`: a fixed-budget gate for tests and tools. The real gate is the
  engine's. `RamGate::reserve` admits a load and holds its memory until the
  returned `Reservation` is dropped; its default only asks `admit`.
  `ReservingGate` wraps any gate and counts loads still starting against
  later admissions; share one across the supervisors of a machine.
- `Clock`: a monotonic clock that can also wait. `SystemClock` for
  production, `ManualClock` for tests.

### library

- A manifest of known models, compiled in from `crates/library/models.json`
  and `models/*.json`: name, source URL, SHA-256, size, context length.
  Capabilities, license, publisher, one line and tags are filled in from
  the model's catalogue record ([spec-catalogue.md](spec-catalogue.md)).
- Every entry records its license. An entry whose license does not allow
  commercial use is rejected when the manifest is loaded.
- An entry is a draft until its hash has been confirmed against a real
  download. The hash is enforced either way.
- Every source URL is pinned to a commit of the model's repository
  (`…/resolve/<40-hex commit>/<file>`), never a branch, so the file behind
  it cannot change; a test enforces it. `cargo xtask check-catalogue` asks
  the host, by hand and without a download, whether each address still
  serves the recorded size and SHA-256.
- An entry joins the catalogue only once its file has been loaded by the
  bundled model server and has answered (a chat turn, or an embedding).
  A chat model whose own template does not render a conversation stays out
  until the catalogue can give it a template that does.
- `always_reasons` (optional, default false): the model reasons before
  every answer and its template ignores the switch that turns reasoning
  off. The local provider refuses a request with reasoning off for it (see
  provider), and a list can say so.
- An entry may list several files (`files`: name, URL, SHA-256, size
  each) for a model whose weights are split; the first is the entry's own
  file and the one the server loads, the names follow the server's split
  naming, and the sizes add up to the entry's size. All files are verified
  before the model is present, and progress covers the set.
- Download with streaming hash verification. Bytes go to a `.part` file of
  their own that is synced and renamed only after the hash of the whole
  file matches. A part file with wrong bytes or too many is removed. An
  interrupted download (lost connection, stalled server, a caller that gave
  up) keeps its part file where the models directory has the lock across
  processes, and the next call hashes its bytes again and then resumes it
  with a range request; a server that ignores or refuses the range is read
  from zero, and resumed bytes that fail the hash are fetched once more
  from zero. Without that lock a part file is removed on every outcome but the
  rename. A cached file is hashed again before it is reused; a corrupt one
  is discarded and fetched again. Writing and hashing run off the async
  threads.
- Before the first byte, an injected free-space probe is asked; less room
  than the rest of the file is a typed error with required and available
  bytes. No byte from the server for the stall limit (waited on the
  injected clock, 60 s by default) is a typed error.
- A model's file name is one plain name inside the models directory;
  anything else is refused before any file is touched. Something other than
  a regular file at that path is left alone and reported.
- A download may not be longer than the size the spec expects, and never
  longer than a fixed upper limit; reading stops as soon as it is.
- One call at a time works on a given model file, within a process and
  across processes that share the models directory (an advisory lock on
  `<file>.lock`, which stays next to the model); the others wait and then
  reuse the verified file. While the lock is held, the longest part file
  of that model is resumed and the others are removed. Without a lock file
  (read-only directory, no file locks), only one process is ordered; locks
  that are local to one machine do not order machines sharing a directory.
- Progress events: started, received, verifying, cached, done. Received
  is reported at most once per interval (100 ms by default, on the clock)
  and for the last byte.

### worker

The lifecycle of one external program that serves one model, parameterized
by a `WorkerSpec`: binary, arguments and health probe.

State machine: `Stopped → Starting → Healthy → Stopping → Stopped`, and
`Degraded` when the breaker trips. One task per supervisor owns the
process and handles starts, stops, restarts and unloads one at a time.

- **Lazy start.** Nothing runs until the first request calls
  `ensure_running`. A request that arrives while a start or a crash
  restart is under way joins it: one process, one gate check. A request
  during a stop waits for it and gets the next start. A caller that gives
  up waiting changes nothing; a first start that no caller waits for any
  more is ended.
- **Memory gate.** Asked with the model's size before every start (for a
  model split into several files, the sum of all of them): the
  first lazy start and every crash restart. A refusal carries required
  bytes, available bytes and a reason, and nothing is started. A refused
  restart leaves the worker `Stopped`; the next request asks again. The
  supervisor asks through `reserve` and holds what was admitted until the
  server is healthy or the launch ends, so with a `ReservingGate` two
  starts at the same time are asked about together.
- **Health.** A port (or socket) check, then a protocol probe. A healthy answer
  during a start counts only once the server has logged that it listens
  on its own address (`listening on http://<address>`, on by default,
  `wait_for_listening_line`). While starting, the
  first probe runs at once and each failed one is followed by a wait of
  100 ms, doubling to 5 s (`first_probe_interval`, `probe_interval`); the
  start timeout, 120 s, is checked after each failed probe: the first
  probe at or past it ends the start. Every 30 s after.
- **Hung worker.** Two failed steady-state probes with the process alive:
  kill it and let the crash path restart it.
- **Crash recovery.** Backoff from 1 s doubling to 60 s. A worker that has
  stayed healthy for ten minutes (the breaker window) since its last start
  restarts after 1 s again, whether or not it was ever unloaded. More than
  five restarts in ten minutes trips the breaker: the worker is
  `Degraded`, its last 50 log lines are kept, and `reset` allows another
  attempt.
- **Idle unload.** After the idle timeout with no activity the worker is
  stopped on purpose. This is not counted as a crash, and the next request
  starts it again. Activity (`touch`, and every streamed token) keeps the
  model loaded, and so does every request in flight: it holds an
  `ActivityGuard` from before its start until its reply ends.
- **Keep-alive and unload.** `keep_loaded_for(duration)` holds off idle
  unload until that long from now; the longest extension asked for wins,
  and a shorter one never shortens it. The worker is then unloaded at the
  first idle check after both the idle timeout and the extension have
  passed. An extension longer than a year counts as a year
  (`LONGEST_KEEP_ALIVE`). `unload()` frees the memory at once: it stops
  the worker as soon as no request is in flight, that is no
  `ActivityGuard` is held (a request that starts meanwhile keeps it until
  it ends), returns once the worker is gone, and drops pending
  extensions, as `stop` does. The next request starts the worker again.
- **Stop.** SIGTERM to the process group, a 5 s grace, then SIGKILL. Returns
  once the worker is gone. A stop ends a start or a restart under way (its
  callers get `WorkerError::Stopped`); overlapping stops all return
  together, once the worker is gone. A stop asked while the binary's
  preflight check runs waits for that check to end (for the server build
  check, at most its `version_timeout`). `pid` and `endpoint` never wait.

- **Metrics.** `metrics()` is a snapshot on the supervisor's clock: the
  state and why it was entered (`StateReason`: lazy start, ready, crash,
  hung, idle, stop, unload, gate, start failed, breaker), launches,
  restarts, the last load time (spawn to first passing probe), the last
  exit status, the last refusal by the memory gate, the time since last
  activity, the local provider's last time to first chunk (request sent to
  first streamed chunk), and what the server says the last reply cost
  (`last_reply`: prompt tokens reused and read, tokens written, times).
  `subscribe_changes` streams each state with its reason. Log lines are cut at `MAX_LOG_LINE` (4096 bytes).
  Nothing is exported: the engine reads the snapshot.

How a worker is started:

- **Environment.** Built from an allow-list. Nothing is inherited from the
  parent process. A variable off the list is refused before anything starts.
- **Settings file.** The model server would read settings from a file in
  the user's configuration directory. The supervisor sets that directory
  itself (`SETTINGS_DIR_ENV`, to a path under `/dev/null`, which can never
  exist), so the server runs with the command line it is given and nothing
  else; a configuration may not set that variable.
- **Exposure.** Loopback only, on a port chosen at every launch, never
  hardcoded. A random secret per launch, handed to the worker through its
  environment and sent on every request.
- **Socket.** A server that takes no secret is put on a Unix socket
  instead (`ListenOn::UnixSocket`, set by its spec; the default is a
  port): a fresh name at every launch
  (`<name>-<random>.sock`), in a folder that is made with mode 0700 and
  must be a real folder of this user that no one else can open, or the
  start is refused with a permission error before anything runs. The path
  may be at most 100 bytes (`MAX_SOCKET_PATH`). The endpoint is then
  `WorkerAddress::Unix`; the probe and clients connect to the socket, with
  `Host: localhost`, and `base_url` is `None`. The socket keeps out other
  users, not other programs of the same user. No listening line is waited for and no taken port is
  retried, since no other program holds a fresh name. The file is removed
  once its launch ends.
- **Process group.** The worker leads its own process group and dies with
  its parent, including when the parent is killed outright.
- **Platforms.** Workers run on Unix only: macOS and Linux, where the
  guardian and process groups exist. Elsewhere every start is refused with
  `WorkerError::UnsupportedPlatform` before the gate is asked or anything
  is spawned.
- **Arguments.** The supervisor owns where to listen, what to load, and the
  secret. Those arguments are refused in the caller's extra arguments.
- **Preflight.** A spec may carry a check of the binary, run before every
  start and restart asks the gate; a failure ends the start with its error.

### llama

The llama.cpp server as a worker: its command line (`--host`, `--port`,
`-m`), its health endpoint (`/health`: 503 while loading, 200 when ready),
its API key variable (`LLAMA_API_KEY`).

**Launch settings the supervisor owns:** where to listen, what to load,
the mode, the context window (`-c`, 8,192 tokens by default), the number of
request slots (`-np 1`) and, for chat, whether the model thinks before it
answers (`-rea`, off by default). That is the launch default; a request can
override it (see provider). Launch tuning, chosen by the engine's hardware
profile or taken from the probe (spec-local.md): GPU layers (`-ngl`),
CPU threads (`-t`), batch sizes (`-b`, `-ub`), memory for set-aside
conversations (`--cache-ram`) and memory locking (`--load-mode`); unset,
nothing is sent, except batch sizes for embedding and reranking.

**No fetching, no other machines.** The server's own arguments for
downloading a model (from an address, a model repository or a built-in
preset) and for reaching another machine (remote compute, tool servers,
remote tool runtimes, private media addresses) are reserved, as are its
built-in tools. Models come only from the verified download.

**Server build.** The build this crate was checked against is one
constant (`TESTED_BUILD`). With a minimum build configured, a start reads
the binary's build from its version output (run like a worker, bounded on
the clock) before it asks the memory gate, and refuses an older or
unreadable build with a typed error.

**One server, one job.** The llama.cpp server restricts an instance to
embeddings when started with `--embeddings` and refuses embeddings otherwise.
So an instance is started for chat, for embeddings or for reranking
(`ServerMode`), and serving two of them takes two instances.

### provider

- The frozen provider trait: `id`, `models`, `health`, `chat`, `embeddings`,
  `cost`. One trait, N providers, OpenAI-compatible wire format end to end.
- The local provider, `LocalLlama`:
  - streaming chat: the server's event stream is parsed into chunks as it
    arrives, without buffering the full response; a model's reasoning
    arrives in `ChatChunk::reasoning`, apart from the answer in `delta`;
  - per-request reasoning: `ChatRequest::reasoning` (off or on) is sent as
    the chat template's `enable_thinking`, over the launch default; unset
    keeps the launch default. `ReasoningPolicy::AlwaysOff` keeps reasoning
    off for every request; it is the default on Intel Macs. For a model
    marked `always_reasons` (`LocalLlama::with_always_reasons`), a request
    whose choice resolves to off is refused before the server starts
    (`GatewayError::Unavailable`, naming the model and saying to ask with
    reasoning on), instead of reasoning until the token limit and answering
    with no text. An unset choice still keeps the launch default and is
    served; the model reasons either way, so the token limit has to leave
    room for the answer after the reasoning;
  - embeddings; reranking and embeddings of one kind with their identity
    (spec-local.md);
  - model listing with the capability of the server instance;
  - health from the worker's state;
  - a cost of zero for local inference;
  - typed errors a caller can render directly: model missing, insufficient
    RAM, server crashed.
- Requests to the local server never go through a proxy, whatever the
  environment says.

Not here: the router, remote providers and the HTTP endpoint. They belong to
the engine's model gateway.

### protocol

`isonomic-model-protocol`: one internal vocabulary for a conversation with a
model, and translation between it and the wire formats programs use to talk
to models. The engine's model gateway uses it to call models, and Chat gets
reasoning streamed apart from the answer.

- **Pure.** No network, files, processes or clocks; no HTTP client or
  server. It depends only on serde, serde_json and the pure crates on
  `crates/protocol/deps-allow.txt`, and on no other crate in this repo.
- **One hub.** `Conversation` holds system instructions; turns of blocks
  (text, reasoning, image, file, tool use, tool result, citation), each turn
  with an optional server ID; tool specs and tool choice; a response format
  (JSON Schema or an opaque constraint); reasoning effort and budget;
  sampling limits; metadata; usage; and the stop reason. Fields a format has
  and the hub lacks live in per-format extensions and are written back on
  the way out.
- **Lossless, or it says so.** Every lossy step returns a diagnostic.
- **Images and files are references.** A blob is resolved by the caller;
  inline data is size-capped.
- **One effort table** maps reasoning levels and budgets between formats.
- **Streams decode in constant memory**: only the current line and event are
  held, each under a limit.
- **Limits** on body size, JSON depth, turns, blocks, tools, schema size,
  inline blobs, stream lines, stream events and streamed tool calls.

**The client direction** (`WireClient`), for the messages and chat
formats:

- `emit`: conversation → wire request, with its diagnostics;
- `parse` / `parse_body`: whole reply → a conversation holding it as one
  assistant turn, with model, usage and stop reason;
- `decoder` with `StreamDecoder`: server-sent events → deltas; and
  `decode_error`: error bodies → the hub's error kinds.

**The server direction** (`WireServer: WireClient`: accept and encode)
and the **responses** format are behind the `server` feature, off by
default. They are built and tested (CI runs every feature) but are not part
of the client surface.

Fixtures in `crates/protocol/fixtures` cover messages and chat (and, with
`server`, responses) × {text, single tool call, parallel tool calls,
reasoning, image input, structured output, error, stop mid-stream}. Fuzz
targets `decode`, `parse` and `accept` live in `crates/protocol/fuzz`,
outside the workspace.

### Reserved

`image` will be a worker on top of `worker`. It is not built. Speech to
text is specified in [spec-speech.md](spec-speech.md).

## Verification

- **Hermetic tests are the default.** Stand-in binaries, a fake model
  server, an injected clock. No test may depend on the machine's free
  memory, real timers, a GPU or the network.
- **One real smoke test, opt-in.** `cargo xtask smoke` takes a path to a real
  model server binary and a small model, runs one chat completion, one tool
  call round trip, one embedding and, given a reranking model, one rerank,
  with launch tuning from the probe, and prints a block to paste back: the
  machine, the memory estimate, versions, load time, tokens per second, and
  the last log lines on failure.
- Before pushing: `cargo fmt --all`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`.

## The gate for Milestone 0

The hermetic suite proves all of these:

1. The first chat request starts the worker; tokens arrive as a stream.
2. After the idle timeout the worker stops; the next request starts it again.
3. Killing the worker makes it restart on its own; repeated crashes trip the
   breaker and keep the log lines.
4. A model too large for the gate is refused with required bytes, available
   bytes and a readable reason, and the worker is not started.
5. A download with a wrong hash is rejected and leaves no usable file; a
   cached file is re-verified before use.
6. The worker's environment contains only allow-listed variables.

And the smoke test has run once against a real server and model.

Which test proves which item is listed in the worker entry of
[status-milestone-0.md](status-milestone-0.md).

## Out of scope

The router, remote providers, API keys for remote services, the HTTP
endpoint (the protocol crate translates; the engine serves and calls), the
hardware profile on the wire (the engine derives it; the probe it reads
is here), placement across devices, the device network, the real memory
gate, binary bundling, image and video models, and anything with a
UI.
