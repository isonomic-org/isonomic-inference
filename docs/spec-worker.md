# Worker: one model server, supervised

Part of [spec.md](spec.md). The crate `isonomic-worker`.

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
  must be a real folder of this user that no one else can open, under
  folders (links resolved, and the socket named on the resolved path)
  that belong to this user or root and that no
  one else can write in unless they have the sticky bit, or the
  start is refused with a permission error, naming the folder, before
  anything runs. A group-writable folder above is refused too, since the
  group may hold other users. The path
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

## Clients of a worker on a socket

The crate `isonomic-worker-client` is the client side every worker on a
socket shares.

- **`request`.** One HTTP/1.1 request over the socket, with `Host:
  localhost` and a JSON body when one is given. Nothing is read from the
  environment, so no proxy setting can redirect it. An answer longer than
  the caller's cap fails. Dropping the request ends its connection. A
  failure (`RequestError`) says whether the request may have reached the
  server (`sent`): one that could not connect cannot have started a job.
- **`Turns`.** A worker's server runs one job at a time, so its requests
  take turns. A turn keeps the model loaded from when it is asked for,
  waits for the turns before it, starts the server if needed, and then has
  at most its limit on the supervisor's clock. A turn that runs out of
  time, or whose caller gives up once it has started, has the server
  stopped (it may still be busy with the job, and every later turn would
  wait behind it). The turn is held until the server is gone, so the next
  turn starts a fresh one and never reaches one being stopped. Not if the
  server has meanwhile crashed and been started again. One `Turns` per
  supervisor.
- **A job that ends with the server busy.** `Turns::take_settled` takes a
  job that says, as it ends, whether the server may still be at it
  (`Settled::Busy`, such as a job whose progress could no longer be read).
  That server is stopped before the next turn, as for one out of time.

