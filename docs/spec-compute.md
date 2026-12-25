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

## crates/probe and crates/estimate

Both crates are specified in [spec-local.md](spec-local.md); the probe and
the estimate there are the ones placement uses. This release adds:

- `ProbeRecord::add_runtime_devices` adds what the model server says
  about its devices (see the llama crate below), all in one call, where
  the probe could not read it: the memory of a separate GPU, or the share
  of unified memory the GPU may hold. Each device is matched to a
  different accelerator: by name first, over the whole list; a device
  left over takes the first free accelerator of its interface whose
  memory is unknown, an unnamed one before one of another name. Figures the probe read are kept; a
  device with no match is added, so two cards of one name stay two.
  `AcceleratorApi::from_backend` maps the server's backend names.
- `Sampler` keeps the last live sample of a `ProbeSource`. A model request
  reads `latest()` and never waits for a sample; the engine calls
  `refresh()` off the async threads on its own schedule.
- `Reserve`: memory a device keeps for the person's own programs when it
  runs models for their other devices: the larger of 8 GiB and a quarter
  of memory unless set, none on a dedicated device.
- `Budget::lending(record, sample, reserve, in_use)`: what a device
  offers with `in_use` bytes of system memory already held by loaded
  models (all they hold with unified memory; with a separate GPU, only
  the part not on it). System memory is the smaller
  of the live available figure less the system's reserve (which already
  leaves out what is loaded) and the total less the reserve less
  `in_use`. Unified memory's share for the GPU is fixed, so `in_use`
  comes off it, and it is capped at the same figure. A separate GPU's free
  memory is live and taken as it is.
- `Fit::of(plan, budget)` answers fits, does not fit or unknown, with the
  need and what is available ("needs 38 GB, 24 GB available"). It agrees
  with `Plan::fits`.
- The budget counts the first (best) accelerator only. The model server
  spreads a load over all its devices by default, so a machine with two
  GPUs may fit more than the budget says; the estimate errs on the side
  of refusing. When the first accelerator's memory is unknown it is not
  used, even if another's is known; the server's device list fills it in.

The engine adds what only it knows (store, limits, measured rates,
residents, queue, sandboxes) and maps the record onto the SDK's wire
types. Neither crate defines a wire format.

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
  a file of the wrong size (where the catalogue gives a size), never a
  download in progress. `held` answers
  which of a list of hashes are here; `open_range` gives the bytes from an
  offset, or from the start when the offset is past the end; `RangeRead::frames` cuts them into frames of at most
  `WEIGHTS_FRAME_BYTES` (16 MiB).
- **The store's limit.** `default_keep_free` keeps the larger of 20 GiB
  and 15 % of the disk free. `plan_eviction` chooses which files make room
  for a fetch: least recently used first, never a pinned or loaded model's
  files, never the last copy of a model with no published source. A file listed
  under several models is counted once and goes only if every listing
  may go.
  `WeightStore::remove` removes one under the file's lock.

## What the other repositories must match

The engine (`isonomic-capsule`):

- Publishes the record from `SystemSource::record()` plus
  `add_runtime_devices` with every device of `server_devices` whose
  `AcceleratorApi::from_backend(d.backend())` is known, with
  `d.description` and `d.total_bytes`, and live figures from
  `Sampler::latest()`. Only to devices that hold a compute role on this
  host.
- Places with `read_model`, `Budget::lending`, `plan` and `Fit::of`; a refusal carries the need and available bytes.
- On the `weights` stream, as holder: checks the caller holds `compute`
  here, answers "which of these hashes" with `WeightStore::held`, and
  "send this hash from this offset" with `open_range`, then each frame of
  `frames(WEIGHTS_FRAME_BYTES)` as one binary frame. As receiver:
  implements `WeightSource` over the stream and calls
  `ensure_model_files_from` with the device first and the published
  source after it. Priority below model calls and pausing on a relayed or
  metered path are the engine's.
- Keeps models in a `ModelStore` ([spec-store.md](spec-store.md)) and tells
  it which are loaded and what the person's limit is; or keeps the files
  itself and calls `plan_eviction` and `WeightStore::remove`.

The SDK (`isonomic-sdk`): the `weights` stream's framing. This repository
needs four messages: a list of SHA-256 hashes asked about and the list
held; a hash and an offset asked for; the reply's start and total size,
followed by binary frames of at most 16 MiB until the end of the file; a
refusal (not held, read error). The hardware profile
on the wire gains the fields of the record above.

The sandbox host (`isonomic-sandbox`): nothing in this release. An agent
sandbox never reaches the store, the weights stream or the model server.
When sandboxes are placed on other devices, the engine expects a sandbox
requirement answered the way the estimate answers for a model:
processors, memory and volume bytes, from one function.

## Not in this repository, or not yet

- Split models across devices: not offered. The model server's flag for
  it stays reserved.
- Builds of the model server for CUDA and Vulkan: packaged with the
  engine's bundle.
- Benchmark figures for the reference devices ([spec-rates.md](spec-rates.md)
  has the table and the calibration run).
- A check per chunk before it is written.
