# Isonomic Inference: spec for running models on the person's devices

The engine can run a whole model on another of the person's own devices
and call it from this one, over the device network. The engine decides
where a model runs and carries every call. This repository supplies the
three pieces that are about models and machines: what a device has, how
much memory a load needs, and how a model file gets from one device to
another. What is built, with every deviation, is in
[status.md](status.md); the rest of the spec is [spec.md](spec.md).

## The first release

Whole models only, between two computers, macOS and Linux. A model is
never split across devices. No new dependency: the weight files move with
the downloader this repository already has, checked by the SHA-256 the
catalogue pins.

## How the model server is reached

Nothing changes. The model server listens on loopback only, with a port
and a secret chosen at each launch. Another device never reaches it: a
call from another device arrives at the engine over the device network,
and the engine's gateway calls the model server here as it calls it for
its own sessions.

## crates/probe

The hardware probe: the fixed and live halves of the capacity record.

- Fixed half (`FixedRecord`): record version, operating system and its
  release, processor architecture, device class (desktop, laptop, server,
  phone), the maker's model identifier, logical processors and their split
  into performance and efficiency cores, total memory and whether the
  accelerator shares it, and the accelerators with their memory.
- Live half (`LiveRecord`): power source and charge, thermal state, free
  memory, processor use between two samples.
- A value the platform does not give is unknown, never guessed. The
  planner treats unknown power as battery and unknown thermal state as
  nominal.
- It reads files and system values only: no program run, no connection,
  no driver library. On Linux it reads `/proc`, `/sys` and
  `/etc/os-release` under a root that tests replace with a prepared tree.
  On macOS it reads `sysctl` values.
- `Sampler` keeps the last live sample. A model request reads it and never
  waits for a sample; the engine refreshes it on its own schedule.
- `FixedRecord::add_runtime_device` adds what the model server says about
  a device (see the llama crate below) where the probe could not read it.

The engine adds what only it knows (store, limits, measured rates,
residents, queue, sandboxes) and maps the record onto the SDK's wire
types. This crate defines no wire format.

## crates/estimate

The one fit rule, which placement, the memory gate and the model list use.

- `Need`: weights (every file of the model), context cache, and working
  buffers with a fixed overhead. Read from the GGUF metadata at the head
  of the model's first file: layers, width, heads, context-cache heads
  (also per layer, and only every n-th layer for hybrid models), key and
  value widths, trained context, vocabulary. The context cache is 16-bit
  over the whole context the server is started with.
- When the metadata lacks a value it needs, the label rule: the file size
  plus a fifth plus half a GiB.
- The GGUF reader is defensive: it reads only the key-value section, at
  most 256 MiB of it, and checks every length before it allocates.
- `Budget`: memory for models on a device, from its record. Unified
  memory: all of it less a reserve kept for the person's own programs (the
  larger of 8 GiB and a quarter, unless set; none on a dedicated device).
  An accelerator with its own memory: the largest one's memory less 5 %.
  No accelerator: system memory less the reserve. Unknown memory gives no
  budget.
- `Budget::fit` answers fits or does not fit, with the need and what is
  available ("needs 38 GB, 24 GB available").
- `FitEstimator` is the trait the engine calls; `GgufEstimator` is this
  crate's implementation.

## crates/llama: the device list

`server_devices` runs the configured model server with `--list-devices`,
the way the build check runs it (validated configuration, allow-listed
environment, its own process group and guardian, the version timeout), and
`parse_devices` reads each device's name, description, memory and free
memory. For unified memory the server reports the share the system lets
the accelerator use, which the probe cannot read.

## crates/library: weights between devices

- **One downloader, any source.** A download reads from a `WeightSource`:
  the published address (`PublishedSource`), another of the person's
  devices (the engine's end of a `weights` stream), or another store on
  this machine (`StoreSource`). Every source feeds the same part file,
  resume, stall limit, free-space check and hash check. A source is
  trusted for bytes only: the whole file's SHA-256 against the catalogue
  decides, and a file that does not match is removed and never loaded.
- A source answers from the offset asked for, or from zero; any other
  start is refused.
- `ensure_model_from_any` and `ensure_model_files_from` try sources in
  order. A failure of the source (wrong hash, a stall, an error from the
  source, too many bytes, an HTTP error) hands over to the next, which
  resumes what arrived, hashed again. A problem here (the name, the path,
  the disk, free space) stops at once.
- **The holder's side.** `WeightStore` knows the catalogue's files by
  SHA-256 and serves only those, from their final name, which exists only
  after the hash matched: never a path a caller gives, never a link, never
  a file of the wrong size, never a download in progress. `held` answers
  which of a list of hashes are here; `open_range` gives the bytes from an
  offset; `RangeRead::frames` cuts them into frames of at most
  `WEIGHTS_FRAME_BYTES` (16 MiB).
- **The store's limit.** `default_keep_free` keeps the larger of 20 GiB
  and 15 % of the disk free. `plan_eviction` chooses which files make room
  for a fetch: least recently used first, never a pinned or loaded model's
  files, never the last copy of a model with no published source.
  `WeightStore::remove` removes one under the file's lock.

## What the other repositories must match

The engine (`isonomic-capsule`):

- Publishes the record from `probe::fixed()` plus
  `add_runtime_device(AcceleratorKind::from_backend(d.backend()),
  &d.description, d.total_bytes)` for each device of `server_devices`,
  and live figures from `Sampler::latest()`. Only to devices that hold a
  compute role on this host.
- Places with `GgufEstimator`, `Budget::of` and `Budget::fit`; a refusal
  carries their need and available bytes.
- On the `weights` stream, as holder: checks the caller holds `compute`
  here, answers "which of these hashes" with `WeightStore::held`, and
  "send this hash from this offset" with `open_range`, then each frame of
  `frames(WEIGHTS_FRAME_BYTES)` as one binary frame. As receiver:
  implements `WeightSource` over the stream and calls
  `ensure_model_files_from` with the device first and the published
  source after it. Priority below model calls and pausing on a relayed or
  metered path are the engine's.
- Keeps when each file was last used, which are pinned and loaded, and
  calls `plan_eviction` and `WeightStore::remove`.

The SDK (`isonomic-sdk`): the `weights` stream's framing. This repository
needs four messages: a list of SHA-256 hashes asked about and the list
held; a hash and an offset asked for; the reply's start and total size,
followed by binary frames of at most 16 MiB until the end of the file; a
refusal (not held, offset past the end, read error). The hardware profile
on the wire gains the fields of the record above.

The sandbox host (`isonomic-sandbox`): nothing in this release. An agent
sandbox never reaches the store, the weights stream or the model server.
When sandboxes are placed on other devices, the engine expects a sandbox
requirement answered the way `FitEstimator` answers for a model:
processors, memory and volume bytes, from one function.

## Not in this repository, or not yet

- Split models across devices: not offered. The model server's flag for
  it stays reserved.
- Builds of the model server for CUDA and Vulkan: packaged with the
  engine's bundle.
- A benchmark table and the self-calibration run (measured rates).
- Files named by hash with an index, and a check per chunk before it is
  written.
